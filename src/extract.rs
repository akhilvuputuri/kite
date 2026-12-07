//! Unpacking a package tarball the way pacote does (pacote/lib/fetcher.js
//! `#tarxOptions` and `#entryMode`, node-tar with `strip: 1`).
//!
//! - Only file entries are written. Directory entries are dropped by pacote's
//!   filter, so directories are created implicitly with mode 0777 & ~umask.
//!   Symlinks and hard links are skipped.
//! - File mode is `((mode | 0o666) | 0o600) & ~umask`. pacote's own `umask`
//!   option is 0 and `noChmod` leaves the process umask to the OS.
//! - A `.gitignore` is renamed to `.npmignore` unless a `.npmignore` for the
//!   same folder came earlier in the archive, in which case it is skipped.
//! - Paths containing `..` are skipped and absolute paths are made relative,
//!   as node-tar does.

use std::collections::HashSet;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExtractedFile {
    /// Path relative to the package folder, `/`-separated.
    pub path: String,
    pub mode: u32,
}

const MAX_FILE: u64 = 1 << 30;
const MAX_PACKAGE: u64 = 4 << 30;

pub fn file_mode(tar_mode: u32, umask: u32) -> u32 {
    ((tar_mode | 0o666) | 0o600) & !umask & 0o7777
}

pub fn dir_mode(umask: u32) -> u32 {
    0o777 & !umask
}

/// Splits off the first path component (node-tar `strip: 1`) and applies
/// node-tar's path safety rules. Returns None when the entry is skipped.
fn strip_path(raw: &str) -> Option<String> {
    let raw = raw.trim_start_matches('/');
    let mut parts = raw.split('/');
    parts.next()?;
    let rest: Vec<&str> = parts.collect();
    if rest.contains(&"..") {
        return None;
    }
    let joined: Vec<&str> = rest.into_iter().filter(|p| !p.is_empty() && *p != ".").collect();
    if joined.is_empty() {
        return None;
    }
    Some(joined.join("/"))
}

#[cfg(test)]
pub fn extract_tgz(data: &[u8], dest: &Path, umask: u32) -> io::Result<Vec<ExtractedFile>> {
    let mut reader = data;
    extract_stream(&mut reader, dest, umask)
}

/// Unpacks a gzipped tarball read from `input`, then reads `input` to the
/// end so that a hash wrapped around it sees every byte.
pub fn extract_stream<R: Read>(input: &mut R, dest: &Path, umask: u32) -> io::Result<Vec<ExtractedFile>> {
    let counted = Counting {
        inner: &mut *input,
        bytes: 0,
    };
    let mut archive = tar::Archive::new(Gunzip::new(io::BufReader::with_capacity(64 * 1024, counted)));
    let files = extract_archive(&mut archive, dest, umask)?;
    // The rest of the gzip stream is decoded too: npm fails on a corrupt
    // member or trailing data even after the tar end-of-archive blocks.
    let mut decoder = archive.into_inner();
    io::copy(&mut decoder, &mut io::sink())?;
    let unpacked = decoder.unpacked;
    let mut rest = decoder.inner.into_inner();
    io::copy(&mut rest, &mut io::sink())?;
    // node-tar's Parser aborts once unpacked bytes pass 1000 times the bytes
    // read (MAX_DECOMPRESSION_RATIO). It checks as data arrives, against the
    // input chunks seen so far, so a tarball over the ratio as a whole always
    // fails under npm.
    if unpacked > rest.bytes.saturating_mul(MAX_RATIO) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("max decompression ratio exceeded: {unpacked} bytes from {}", rest.bytes),
        ));
    }
    Ok(files)
}

const MAX_RATIO: u64 = 1000;

struct Counting<R> {
    inner: R,
    bytes: u64,
}

impl<R: Read> Read for Counting<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.inner.read(buf)?;
        self.bytes += n as u64;
        Ok(n)
    }
}

/// Gunzip with the rules of Node's zlib as node-tar drives it (minizlib
/// `Unzip`, which Node switches to gzip mode on the magic bytes, with zlib's
/// auto-detecting window bits):
///
/// - The first member must be gzip.
/// - After a member ends, input whose next byte is 0 is padding: it and
///   everything after it is ignored.
/// - Any other input starts another member, gzip if it begins with 0x1f and
///   zlib otherwise, so trailing junk fails as a bad zlib header.
/// - Header, CRC and length checks are zlib's, and input that ends inside a
///   member is an error ("unexpected end of file").
struct Gunzip<R> {
    inner: R,
    member: Option<flate2::Decompress>,
    started: bool,
    finished: bool,
    unpacked: u64,
}

impl<R: io::BufRead> Gunzip<R> {
    fn new(inner: R) -> Self {
        Gunzip {
            inner,
            member: None,
            started: false,
            finished: false,
            unpacked: 0,
        }
    }

    fn start_member(&mut self) -> io::Result<()> {
        let next = self.inner.fill_buf()?.first().copied();
        self.member = match (next, self.started) {
            (None, false) => return Err(io::Error::new(io::ErrorKind::InvalidData, "the tarball is empty")),
            (Some(0x1f), _) => Some(flate2::Decompress::new_gzip(15)),
            (_, false) => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "the tarball is not gzip-compressed (npm also reads plain, zstd and brotli tarballs; Kite does not)",
                ));
            }
            (None | Some(0), true) => {
                self.finished = true;
                None
            }
            (Some(_), true) => Some(flate2::Decompress::new(true)),
        };
        self.started = true;
        Ok(())
    }
}

fn gzip_error(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, format!("zlib: {message}"))
}

impl<R: io::BufRead> Read for Gunzip<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        loop {
            if self.finished {
                return Ok(0);
            }
            if self.member.is_none() {
                self.start_member()?;
                continue;
            }
            let member = self.member.as_mut().expect("member");
            let input = self.inner.fill_buf()?;
            let eof = input.is_empty();
            let (in0, out0) = (member.total_in(), member.total_out());
            let flush = if eof {
                flate2::FlushDecompress::Finish
            } else {
                flate2::FlushDecompress::None
            };
            let status = member.decompress(input, buf, flush).map_err(|e| {
                gzip_error(e.message().unwrap_or(match e.needs_dictionary() {
                    Some(_) => "Missing dictionary",
                    None => "invalid data",
                }))
            })?;
            let consumed = (member.total_in() - in0) as usize;
            let produced = (member.total_out() - out0) as usize;
            self.inner.consume(consumed);
            self.unpacked += produced as u64;
            if status == flate2::Status::StreamEnd {
                self.member = None;
            } else if eof && produced == 0 {
                return Err(gzip_error("unexpected end of file"));
            }
            if produced > 0 {
                return Ok(produced);
            }
        }
    }
}

fn extract_archive<R: Read>(archive: &mut tar::Archive<R>, dest: &Path, umask: u32) -> io::Result<Vec<ExtractedFile>> {
    archive.set_ignore_zeros(false);
    let mut seen_npmignore: HashSet<String> = HashSet::new();
    let mut made_dirs: HashSet<PathBuf> = HashSet::new();
    let mut files: Vec<ExtractedFile> = Vec::new();
    let mut index: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    let dmode = dir_mode(umask);
    let mut total: u64 = 0;

    for entry in archive.entries()? {
        let mut entry = entry?;
        let kind = entry.header().entry_type();
        let is_file = matches!(kind, tar::EntryType::Regular | tar::EntryType::Continuous) || kind.as_byte() == b'\0';
        if !is_file {
            continue;
        }
        let raw = String::from_utf8_lossy(&entry.path_bytes()).into_owned();
        let mut raw_path = raw.replace('\\', "/");
        let base = raw_path.rsplit('/').next().unwrap_or("").to_string();
        if base == ".npmignore" {
            seen_npmignore.insert(raw_path.clone());
        } else if base == ".gitignore" {
            let renamed = format!("{}.npmignore", &raw_path[..raw_path.len() - ".gitignore".len()]);
            if seen_npmignore.contains(&renamed) {
                continue;
            }
            raw_path = renamed;
        }
        let Some(rel) = strip_path(&raw_path) else {
            continue;
        };
        let tar_mode = entry.header().mode().unwrap_or(0o644);
        let mode = file_mode(tar_mode, umask);
        let target = dest.join(&rel);
        if let Some(parent) = target.parent() {
            ensure_dirs(dest, parent, dmode, &mut made_dirs)?;
        }
        // Unpacked bytes are not trusted until the hash is checked, so their
        // size is bounded: 1 GiB per file, 4 GiB per package.
        let size = entry.size();
        total = total.saturating_add(size);
        if size > MAX_FILE || total > MAX_PACKAGE {
            return Err(io::Error::other("package is too large to unpack"));
        }
        write_file(&target, &mut (&mut entry).take(MAX_FILE), mode)?;
        match index.get(&rel) {
            // A later duplicate replaces the content; node-tar keeps the
            // first file's mode because it does not chmod (noChmod).
            Some(_) => {}
            None => {
                index.insert(rel.clone(), files.len());
                files.push(ExtractedFile { path: rel, mode });
            }
        }
    }
    Ok(files)
}

fn ensure_dirs(root: &Path, dir: &Path, mode: u32, made: &mut HashSet<PathBuf>) -> io::Result<()> {
    if dir == root || made.contains(dir) {
        return Ok(());
    }
    if let Some(parent) = dir.parent()
        && parent.starts_with(root)
    {
        ensure_dirs(root, parent, mode, made)?;
    }
    match fs::symlink_metadata(dir) {
        Ok(meta) if meta.is_dir() => {}
        Ok(_) => {
            // A file entry earlier in the archive sits where a folder is
            // needed now; node-tar replaces it.
            fs::remove_file(dir)?;
            create_dir(dir, mode)?;
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => create_dir(dir, mode)?,
        Err(e) => return Err(e),
    }
    made.insert(dir.to_path_buf());
    Ok(())
}

/// mkdir with npm's directory mode; a chmod is only needed when the
/// process umask would not produce that mode by itself.
fn create_dir(dir: &Path, mode: u32) -> io::Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    fs::DirBuilder::new().mode(0o777).create(dir)?;
    if mode != 0o777 & !crate::install::current_umask() {
        fs::set_permissions(dir, fs::Permissions::from_mode(mode))?;
    }
    Ok(())
}

fn write_file(path: &Path, contents: &mut dyn Read, mode: u32) -> io::Result<()> {
    let existing = fs::symlink_metadata(path).ok();
    if let Some(meta) = &existing
        && meta.is_dir()
    {
        fs::remove_dir_all(path)?;
    }
    let mut file: File = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(mode)
        .open(path)?;
    io::copy(contents, &mut file)?;
    // The kernel applies the process umask to `mode`, which already
    // includes it, so no chmod is needed. A file that existed keeps its
    // first mode (node-tar's noChmod).
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn modes() {
        assert_eq!(file_mode(0o644, 0o022), 0o644);
        assert_eq!(file_mode(0o755, 0o022), 0o755);
        assert_eq!(file_mode(0o400, 0o022), 0o644);
        assert_eq!(file_mode(0o700, 0o022), 0o744);
        assert_eq!(file_mode(0o4755, 0o022), 0o4755);
        assert_eq!(file_mode(0o644, 0o002), 0o664);
        assert_eq!(dir_mode(0o022), 0o755);
    }

    #[test]
    fn strips() {
        assert_eq!(strip_path("package/a/b.js").as_deref(), Some("a/b.js"));
        assert_eq!(strip_path("other/x").as_deref(), Some("x"));
        assert_eq!(strip_path("package/"), None);
        assert_eq!(strip_path("package"), None);
        assert_eq!(strip_path("package/../x"), None);
        assert_eq!(strip_path("/package/x").as_deref(), Some("x"));
        assert_eq!(strip_path("package/./a//b").as_deref(), Some("a/b"));
    }

    fn tgz(entries: &[(&str, u32, &[u8])]) -> Vec<u8> {
        let mut builder = tar::Builder::new(Vec::new());
        for (path, mode, data) in entries {
            let mut header = tar::Header::new_gnu();
            header.set_size(data.len() as u64);
            header.set_mode(*mode);
            header.set_entry_type(tar::EntryType::Regular);
            builder.append_data(&mut header, path, *data).unwrap();
        }
        let tar = builder.into_inner().unwrap();
        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        gz.write_all(&tar).unwrap();
        gz.finish().unwrap()
    }

    #[test]
    fn extracts_with_npm_rules() {
        let dir = std::env::temp_dir().join(format!("kite-extract-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let data = tgz(&[
            ("package/package.json", 0o600, b"{}"),
            ("package/bin/cli.js", 0o755, b"#!/usr/bin/env node\n"),
            ("package/lib/.gitignore", 0o644, b"a"),
            ("package/src/.npmignore", 0o644, b"n"),
            ("package/src/.gitignore", 0o644, b"g"),
        ]);
        let files = extract_tgz(&data, &dir, 0o022).unwrap();
        let paths: Vec<_> = files.iter().map(|f| f.path.as_str()).collect();
        assert_eq!(
            paths,
            ["package.json", "bin/cli.js", "lib/.npmignore", "src/.npmignore"]
        );
        let mode = |p: &str| fs::metadata(dir.join(p)).unwrap().permissions().mode() & 0o7777;
        assert_eq!(mode("package.json"), 0o644);
        assert_eq!(mode("bin/cli.js"), 0o755);
        assert_eq!(mode("bin"), 0o755);
        assert_eq!(fs::read(dir.join("src/.npmignore")).unwrap(), b"n");
        fs::remove_dir_all(&dir).unwrap();
    }

    fn tar_entry(path: &str, data: &[u8]) -> Vec<u8> {
        let mut builder = tar::Builder::new(Vec::new());
        let mut header = tar::Header::new_ustar();
        header.set_size(data.len() as u64);
        header.set_mode(0o644);
        header.set_entry_type(tar::EntryType::Regular);
        builder.append_data(&mut header, path, data).unwrap();
        // into_inner appends the two end-of-archive blocks; drop them.
        let mut bytes = builder.into_inner().unwrap();
        bytes.truncate(bytes.len() - 1024);
        bytes
    }

    fn gz(data: &[u8]) -> Vec<u8> {
        let mut e = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        e.write_all(data).unwrap();
        e.finish().unwrap()
    }

    fn zlib(data: &[u8]) -> Vec<u8> {
        let mut e = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
        e.write_all(data).unwrap();
        e.finish().unwrap()
    }

    /// A gzip member with every optional header field and a header CRC.
    fn gz_all_fields(data: &[u8], header_crc_ok: bool) -> Vec<u8> {
        let mut out = vec![0x1f, 0x8b, 8, 0x1e, 0, 0, 0, 0, 0, 3];
        out.extend([4, 0]);
        out.extend(b"abcd");
        out.extend(b"name\0comment\0");
        let mut crc = flate2::Crc::new();
        crc.update(&out);
        let hcrc = (crc.sum() as u16) ^ if header_crc_ok { 0 } else { 0xff };
        out.extend(hcrc.to_le_bytes());
        let mut e = flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::default());
        e.write_all(data).unwrap();
        out.extend(e.finish().unwrap());
        let mut crc = flate2::Crc::new();
        crc.update(data);
        out.extend(crc.sum().to_le_bytes());
        out.extend((data.len() as u32).to_le_bytes());
        out
    }

    /// What npm 10.9.9 (pacote over node-tar 7.5 and minizlib) does with
    /// each tarball, checked by extracting the same bytes with npm's pacote.
    /// `None` means npm fails the install.
    #[test]
    fn gzip_members_and_trailing_data_like_npm() {
        let a = [
            tar_entry("package/package.json", b"{\"name\":\"mm\"}\n"),
            tar_entry("package/a.js", b"module.exports='a'\n"),
        ]
        .concat();
        let b = tar_entry("package/b.js", &b"module.exports='b'\n".repeat(60));
        let end = vec![0u8; 1024];
        let full = [a.clone(), b.clone(), end.clone()].concat();
        let abc: Option<&[&str]> = Some(&["package.json", "a.js", "b.js"]);
        let ab: Option<&[&str]> = Some(&["package.json", "a.js"]);
        let with = |mut v: Vec<u8>, f: &dyn Fn(&mut Vec<u8>)| {
            f(&mut v);
            v
        };
        let mid = a.len() + 512 + 300;
        // (what, input, the files npm unpacks or None when it fails)
        type Case<'a> = (&'a str, Vec<u8>, Option<&'a [&'a str]>);
        let cases: Vec<Case> = vec![
            ("one member", gz(&full), abc),
            (
                "members split at an entry",
                [gz(&a), gz(&[b.clone(), end.clone()].concat())].concat(),
                abc,
            ),
            (
                "members split inside a file",
                [gz(&full[..mid]), gz(&full[mid..])].concat(),
                abc,
            ),
            ("three members", [gz(&a), gz(&b), gz(&end)].concat(), abc),
            ("an empty last member", [gz(&full), gz(b"")].concat(), abc),
            (
                "two whole tars",
                [gz(&[a.clone(), end.clone()].concat()), gz(&full)].concat(),
                ab,
            ),
            (
                "a zlib member after a gzip one",
                [gz(&a), zlib(&[b.clone(), end.clone()].concat())].concat(),
                abc,
            ),
            ("gzip, zlib, gzip", [gz(&a), zlib(&b), gz(&end)].concat(), abc),
            ("trailing zero bytes", [gz(&full), vec![0; 1024]].concat(), abc),
            (
                "anything after a zero byte",
                [gz(&full), b"\0garbage".to_vec()].concat(),
                abc,
            ),
            (
                "a member after zero padding",
                [gz(&a), vec![0; 8], gz(&full)].concat(),
                ab,
            ),
            (
                "an entry after the end blocks",
                gz(&[a.clone(), end.clone(), b.clone(), end.clone()].concat()),
                ab,
            ),
            (
                "junk after the end blocks",
                gz(&[a.clone(), end.clone(), b"junk".repeat(200)].concat()),
                ab,
            ),
            ("every header field", gz_all_fields(&full, true), abc),
            (
                "trailing non-gzip bytes",
                [gz(&full), b"this is not gzip\n".repeat(4)].concat(),
                None,
            ),
            ("a trailing 0x1f byte", [gz(&full), vec![0x1f]].concat(), None),
            ("a trailing gzip magic", [gz(&full), vec![0x1f, 0x8b]].concat(), None),
            (
                "a bad second header",
                [gz(&full), b"\x1f\x8b\x08\x00garbagegarbage".to_vec()].concat(),
                None,
            ),
            ("0x1f, then not gzip", [gz(&full), b"\x1fxyz".to_vec()].concat(), None),
            (
                "a zlib member with a preset dictionary",
                [gz(&full), vec![0x78, 0xbb, 1, 2, 3, 4, 3, 0]].concat(),
                None,
            ),
            (
                "a wrong ISIZE",
                with(gz(&full), &|v| v.last_mut().map(|x| *x ^= 1).unwrap()),
                None,
            ),
            (
                "a wrong CRC",
                with(gz(&full), &|v| v.iter_mut().rev().nth(7).map(|x| *x ^= 1).unwrap()),
                None,
            ),
            (
                "a truncated member",
                with(gz(&full), &|v| v.truncate(v.len() / 2)),
                None,
            ),
            (
                "a truncated trailer",
                with(gz(&full), &|v| v.truncate(v.len() - 3)),
                None,
            ),
            (
                "a truncated second member",
                with([gz(&a), gz(&b)].concat(), &|v| v.truncate(v.len() - 10)),
                None,
            ),
            ("a header CRC mismatch", gz_all_fields(&full, false), None),
            ("reserved header flags", with(gz(&full), &|v| v[3] |= 0x20), None),
            ("an empty file", Vec::new(), None),
            // node-tar aborts once unpacked bytes exceed 1000 times the bytes read.
            ("a 1000:1 bomb", gz(&[full.clone(), vec![0; 50 << 20]].concat()), None),
            ("a 900:1 file", gz(&[full.clone(), vec![0; 4 << 20]].concat()), abc),
        ];
        let dir = std::env::temp_dir().join(format!("kite-gzip-{}", std::process::id()));
        for (name, data, want) in cases {
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            let mut counted = Counted(&data[..], 0);
            let got = extract_stream(&mut counted, &dir, 0o022);
            match (got, want) {
                (Ok(files), Some(want)) => {
                    let paths: Vec<_> = files.iter().map(|f| f.path.as_str()).collect();
                    assert_eq!(paths, want, "{name}");
                    if want.contains(&"b.js") {
                        assert_eq!(fs::read(dir.join("b.js")).unwrap().len(), 19 * 60, "{name}");
                    }
                    // The integrity hash must still see every byte.
                    assert_eq!(counted.1, data.len(), "{name}");
                }
                (Err(e), None) => assert_eq!(e.kind(), io::ErrorKind::InvalidData, "{name}: {e}"),
                (got, want) => panic!("{name}: got {got:?}, npm gives {want:?}"),
            }
        }
        fs::remove_dir_all(&dir).unwrap();
    }

    struct Counted<'a>(&'a [u8], usize);

    impl Read for Counted<'_> {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            let n = self.0.read(buf)?;
            self.1 += n;
            Ok(n)
        }
    }
}
