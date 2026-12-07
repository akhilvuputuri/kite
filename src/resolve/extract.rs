//! The on-disk extract of a cached packument: `<name>.kx<FORMAT>` next to
//! `<name>.json`, holding the compact document (`Packument::compact`), about
//! a fifth of the full one. Loading it instead of re-reading and re-indexing
//! the full body is most of what a warm-cache resolve costs.
//!
//! The full body stays the source of truth (older Kite versions read it,
//! and revalidation needs it), so an extract is trusted only while it
//! provably belongs to that body. Its header records:
//!
//! - the format version, also in the file name, so that Kite versions with
//!   different `KEEP` lists sharing one store never read each other's
//!   extracts (and do not keep overwriting them either);
//! - the ETag and the length and modification time of the body it was cut
//!   from: a new upstream document, or a body rewritten by anything else,
//!   no longer matches;
//! - the payload's length and checksum, so a truncated or damaged file is
//!   rebuilt rather than parsed.
//!
//! Any mismatch or doubt means "no extract": the caller rebuilds it from the
//! body. Nothing here can make a resolve use different metadata.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

/// Bump whenever what a compact document holds changes (`packument::KEEP`,
/// `KEEP_SCRIPTS`, `KEEP_DIST`, or the layout); a test pins it to them.
pub const FORMAT: u32 = 1;
const MAGIC: &str = "kite-packument-extract";

pub fn path(cache_dir: &Path, safe_name: &str) -> PathBuf {
    cache_dir.join(format!("{safe_name}.kx{FORMAT}"))
}

/// What an extract must match: the body's ETag, length and modification
/// time (nanoseconds since the epoch).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Key {
    etag: String,
    body_len: u64,
    body_mtime: u128,
}

impl Key {
    /// `None` when the body's metadata cannot identify it, or the ETag
    /// cannot be written on one header line; then no extract is used.
    pub fn new(etag: Option<&str>, body: &fs::Metadata) -> Option<Key> {
        let etag = etag.unwrap_or("");
        if etag.contains(['\t', '\n', '\r']) {
            return None;
        }
        let mtime = body.modified().ok()?.duration_since(UNIX_EPOCH).ok()?.as_nanos();
        Some(Key {
            etag: etag.to_string(),
            body_len: body.len(),
            body_mtime: mtime,
        })
    }

    fn header(&self, payload: &[u8]) -> String {
        format!(
            "{MAGIC}\t{FORMAT}\t{}\t{}\t{}\t{:016x}\t{}\n",
            self.body_len,
            self.body_mtime,
            payload.len(),
            checksum(payload),
            self.etag
        )
    }
}

/// The extract file's bytes.
pub fn encode(key: &Key, payload: &[u8]) -> Vec<u8> {
    let mut out = key.header(payload).into_bytes();
    out.extend_from_slice(payload);
    out
}

/// The payload of an extract file, if the file is whole and was made for
/// exactly this key.
pub fn decode(mut bytes: Vec<u8>, key: &Key) -> Option<Vec<u8>> {
    let end = bytes.iter().position(|&b| b == b'\n')?;
    let header = std::str::from_utf8(&bytes[..end]).ok()?;
    let mut f = header.splitn(7, '\t');
    let (magic, format, len, mtime, payload_len, sum, etag) = (
        f.next()?,
        f.next()?,
        f.next()?,
        f.next()?,
        f.next()?,
        f.next()?,
        f.next()?,
    );
    let payload = &bytes[end + 1..];
    let ok = magic == MAGIC
        && format.parse::<u32>().ok()? == FORMAT
        && len.parse::<u64>().ok()? == key.body_len
        && mtime.parse::<u128>().ok()? == key.body_mtime
        && etag == key.etag
        && payload_len.parse::<usize>().ok()? == payload.len()
        && u64::from_str_radix(sum, 16).ok()? == checksum(payload);
    if !ok {
        return None;
    }
    bytes.drain(..=end);
    Some(bytes)
}

/// Reads the extract at `path` for `key`.
pub fn read(path: &Path, key: &Key) -> Option<Vec<u8>> {
    decode(fs::read(path).ok()?, key)
}

/// Writes an extract atomically (temporary file and rename). Failure is not
/// an error: a read-only store just goes without.
pub fn write(path: &Path, key: &Key, payload: &[u8]) {
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(format!(".{}.{:?}", std::process::id(), std::thread::current().id()));
    let tmp = PathBuf::from(tmp);
    if fs::write(&tmp, encode(key, payload)).is_err() || fs::rename(&tmp, path).is_err() {
        let _ = fs::remove_file(&tmp);
    }
}

/// A fast checksum against truncation and damage, not tampering (the body
/// it stands in for has no checksum at all). Every step is a bijection of
/// the state for a given input word, so a change confined to one 8-byte word
/// is always detected.
fn checksum(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325 ^ bytes.len() as u64;
    let (words, rest) = bytes.as_chunks::<8>();
    for w in words {
        h = (h ^ u64::from_le_bytes(*w))
            .wrapping_mul(0x9e37_79b9_7f4a_7c15)
            .rotate_left(29);
    }
    for &b in rest {
        h = (h ^ u64::from(b)).wrapping_mul(0x0000_0100_0000_01b3).rotate_left(29);
    }
    h ^ (h >> 32)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(etag: &str, len: u64, mtime: u128) -> Key {
        Key {
            etag: etag.into(),
            body_len: len,
            body_mtime: mtime,
        }
    }

    #[test]
    fn round_trip() {
        let k = key("W/\"abc\"", 10, 1_700_000_000_123_456_789);
        let payload = br#"{"name":"a","versions":{}}"#;
        assert_eq!(decode(encode(&k, payload), &k).as_deref(), Some(&payload[..]));
        let none = key("", 0, 0);
        assert_eq!(decode(encode(&none, b""), &none).as_deref(), Some(&b""[..]));
    }

    #[test]
    fn another_body_or_etag_is_rejected() {
        let k = key("\"1\"", 10, 5);
        let file = encode(&k, b"{}");
        assert!(decode(file.clone(), &key("\"2\"", 10, 5)).is_none());
        assert!(decode(file.clone(), &key("", 10, 5)).is_none());
        assert!(decode(file.clone(), &key("\"1\"", 11, 5)).is_none());
        assert!(decode(file, &key("\"1\"", 10, 6)).is_none());
    }

    #[test]
    fn truncation_and_damage_are_rejected() {
        let k = key("\"1\"", 10, 5);
        let payload = br#"{"name":"a","versions":{"1.0.0":{"version":"1.0.0"}}}"#;
        let file = encode(&k, payload);
        for cut in 0..file.len() {
            assert!(decode(file[..cut].to_vec(), &k).is_none(), "cut at {cut}");
        }
        let start = file.len() - payload.len();
        for i in start..file.len() {
            for bit in 0..8 {
                let mut bad = file.clone();
                bad[i] ^= 1 << bit;
                assert!(decode(bad, &k).is_none(), "flip {i}/{bit}");
            }
        }
        let mut longer = file.clone();
        longer.push(b' ');
        assert!(decode(longer, &k).is_none());
    }

    #[test]
    fn other_formats_are_rejected() {
        let k = key("\"1\"", 10, 5);
        let file = String::from_utf8(encode(&k, b"{}")).unwrap();
        let other = file.replacen(&format!("\t{FORMAT}\t"), &format!("\t{}\t", FORMAT + 1), 1);
        assert!(decode(other.into_bytes(), &k).is_none());
        assert!(decode(b"{}".to_vec(), &k).is_none());
        assert!(
            path(Path::new("/c"), "x")
                .to_string_lossy()
                .ends_with(&format!(".kx{FORMAT}"))
        );
    }

    #[test]
    fn etags_that_do_not_fit_a_header_line_get_no_key() {
        let dir = std::env::temp_dir();
        let meta = fs::metadata(&dir).unwrap();
        assert!(Key::new(Some("a\nb"), &meta).is_none());
        assert!(Key::new(Some("a\tb"), &meta).is_none());
        assert!(Key::new(Some("W/\"x\""), &meta).is_some());
        assert!(Key::new(None, &meta).is_some());
    }

    #[test]
    fn write_then_read() {
        let dir = std::env::temp_dir().join(format!("kite-extract-test-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let body = dir.join("a.json");
        fs::write(&body, b"{\"name\":\"a\"}").unwrap();
        let k = Key::new(Some("\"e\""), &fs::metadata(&body).unwrap()).unwrap();
        let p = path(&dir, "a");
        write(&p, &k, b"{}");
        assert_eq!(read(&p, &k).as_deref(), Some(&b"{}"[..]));
        // Another program rewrites the body: the key no longer matches.
        std::thread::sleep(std::time::Duration::from_millis(20));
        fs::write(&body, b"{\"name\":\"b\"}").unwrap();
        let k2 = Key::new(Some("\"e\""), &fs::metadata(&body).unwrap()).unwrap();
        assert!(read(&p, &k2).is_none());
        fs::remove_dir_all(&dir).unwrap();
    }
}
