//! A content-addressable store of verified, extracted packages.
//!
//! Layout: `<root>/v2/u<umask>/<algorithm>-<hex digest>/` holding
//! `package/` (the extracted files, modes already applied) and `index`
//! (one `<octal mode> <path>` line per file). An entry only appears under
//! its final name after it is complete, so a present entry is trusted:
//! its whole tarball matched the lockfile integrity before the entry was
//! renamed into place, and its files are checked against the index (mode,
//! size, modification time) before every reuse.

use std::fs;
use std::io::{self, Write};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use crate::dirfd::Dir;
use crate::extract::{self, ExtractedFile};
use crate::fetch;
use crate::integrity::Integrity;

pub struct Store {
    root: PathBuf,
    umask: u32,
}

pub struct StoredPackage {
    pub dir: PathBuf,
    pub files: Vec<ExtractedFile>,
    pub downloaded: bool,
}

static COUNTER: AtomicU64 = AtomicU64::new(0);
pub static DOWNLOAD_US: AtomicU64 = AtomicU64::new(0);
pub static BYTES: AtomicU64 = AtomicU64::new(0);
pub static TAMPERED: AtomicU64 = AtomicU64::new(0);

impl Store {
    pub fn new(root: PathBuf, umask: u32) -> Store {
        Store { root, umask }
    }

    pub fn default_root() -> PathBuf {
        // LOCKSTEP_STORE is the 0.1.0 name, still honoured for one release.
        let set = |k: &str| std::env::var_os(k).filter(|v| !v.is_empty());
        if let Some(dir) = set("KITE_STORE").or_else(|| set("LOCKSTEP_STORE")) {
            return PathBuf::from(dir);
        }
        if let Some(dir) = std::env::var_os("XDG_CACHE_HOME").filter(|v| !v.is_empty()) {
            return PathBuf::from(dir).join("kite");
        }
        let home = std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("/tmp"));
        if cfg!(target_os = "macos") {
            home.join("Library/Caches/kite")
        } else {
            home.join(".cache/kite")
        }
    }

    fn entries_dir(&self) -> PathBuf {
        self.root.join("v2").join(format!("u{:03o}", self.umask))
    }

    fn entry_dir(&self, integrity: &Integrity) -> PathBuf {
        self.entries_dir().join(integrity.store_key())
    }

    /// Returns the stored package, downloading and verifying it first if
    /// needed. A stored entry whose files no longer match its index (edited
    /// through a hard link, for example) is discarded and fetched again.
    pub fn ensure(&self, integrity: &Integrity, url: &str) -> Result<StoredPackage, String> {
        let dir = self.entry_dir(integrity);
        // The entry this process inspected, by inode, so a concurrent
        // process's fresh replacement is never discarded by mistake.
        let inode = |d: &Path| fs::metadata(d.join("index")).map(|m| m.ino()).ok();
        let seen = inode(&dir);
        // An index means the folder exists; without one, look.
        if seen.is_some() || dir.exists() {
            match read_index(&dir.join("index")) {
                // Only entries that were ever hard-linked can have been
                // changed through node_modules; clones are copy-on-write.
                Some(files) if !dir.join("linked").exists() || verify(&dir.join("package"), &files) => {
                    return Ok(StoredPackage {
                        dir: dir.join("package"),
                        files,
                        downloaded: false,
                    });
                }
                // Changed or unreadable: move it aside atomically (another
                // process may be linking from it) and fetch it again.
                _ => {
                    TAMPERED.fetch_add(1, Ordering::Relaxed);
                    if inode(&dir) == seen {
                        match self.discard(&dir) {
                            Ok(()) => {}
                            // Another process discarded it first.
                            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                            Err(e) => {
                                return Err(format!("cannot replace damaged store entry {}: {e}", dir.display()));
                            }
                        }
                    } else if let Some(files) = read_index(&dir.join("index"))
                        && verify(&dir.join("package"), &files)
                    {
                        // Replaced by another process meanwhile, and good.
                        return Ok(StoredPackage {
                            dir: dir.join("package"),
                            files,
                            downloaded: false,
                        });
                    }
                }
            }
        }
        fetch::check_registry_url(url)?;
        let mut last = String::new();
        for attempt in 0..3 {
            if attempt > 0 {
                std::thread::sleep(std::time::Duration::from_millis(500 * (1 << attempt)));
            }
            match self.download(integrity, url) {
                Ok((dir, files)) => {
                    return Ok(StoredPackage {
                        dir,
                        files,
                        downloaded: true,
                    });
                }
                Err(Failure::Fatal(e)) => return Err(e),
                Err(Failure::Retry(e)) => last = e,
            }
        }
        Err(last)
    }

    /// Streams the tarball through the integrity hash and the unpacker into a
    /// private temporary folder, which becomes the store entry only after the
    /// whole tarball matched the lockfile's integrity.
    fn download(&self, integrity: &Integrity, url: &str) -> Result<(PathBuf, Vec<ExtractedFile>), Failure> {
        let io_err = |e: io::Error| Failure::Retry(format!("{url}: {e}"));
        let final_dir = self.entry_dir(integrity);
        let tmp = self.root.join("tmp").join(format!(
            "{}.{}.{}",
            integrity.store_key(),
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        new_dir(&tmp).map_err(io_err)?;
        let cleanup = TmpDir(tmp.clone());
        let package = tmp.join("package");
        fs::create_dir(&package).map_err(io_err)?;
        // mkdir gave it 0o777 less the process umask, which is the store's
        // umask unless they differ.
        let mode = extract::dir_mode(self.umask);
        if mode != 0o777 & !crate::install::current_umask() {
            fs::set_permissions(&package, std::os::unix::fs::PermissionsExt::from_mode(mode)).map_err(io_err)?;
        }
        let t0 = std::time::Instant::now();
        let body = fetch::open(url).map_err(|e| match e.status {
            Some(s) if s != 408 && s != 429 && s < 500 => Failure::Fatal(e.message),
            _ => Failure::Retry(e.message),
        })?;
        let mut hashing = HashingReader {
            inner: io::BufReader::with_capacity(256 * 1024, body),
            hasher: Some(integrity.hasher()),
            bytes: 0,
        };
        let files = extract::extract_stream(&mut hashing, &package, self.umask).map_err(io_err)?;
        let digest = hashing.hasher.take().expect("hasher").finish();
        DOWNLOAD_US.fetch_add(t0.elapsed().as_micros() as u64, Ordering::Relaxed);
        BYTES.fetch_add(hashing.bytes, Ordering::Relaxed);
        if !integrity.matches(&digest) {
            return Err(Failure::Fatal(format!(
                "integrity mismatch for {url}: the lockfile expects {}",
                integrity.to_sri()
            )));
        }
        // Sizes and times come from each file as it was written; nothing
        // writes in the private folder after that.
        let mut index = Vec::new();
        for file in &files {
            writeln!(
                index,
                "{:o} {} {}.{} {}",
                file.mode, file.size, file.mtime.0, file.mtime.1, file.path
            )
            .map_err(io_err)?;
        }
        fs::write(tmp.join("index"), index).map_err(io_err)?;
        let mut renamed = fs::rename(&tmp, &final_dir);
        if matches!(&renamed, Err(e) if e.kind() == io::ErrorKind::NotFound) {
            // The first entry stored under this umask.
            fs::create_dir_all(self.entries_dir()).map_err(io_err)?;
            renamed = fs::rename(&tmp, &final_dir);
        }
        match renamed {
            Ok(()) => {}
            // Another process stored the same content first: use its entry
            // only if it verifies.
            Err(_) if final_dir.exists() => {
                let winner = read_index(&final_dir.join("index"));
                match winner {
                    Some(w) if verify(&final_dir.join("package"), &w) => {}
                    _ => {
                        return Err(Failure::Fatal(format!(
                            "store entry {} changed while it was being written; run again",
                            final_dir.display()
                        )));
                    }
                }
            }
            Err(e) => return Err(io_err(e)),
        }
        drop(cleanup);
        Ok((final_dir.join("package"), files))
    }
}

/// Records that files of the entry holding `package_dir` are about to be
/// shared by hard link, so later reuse verifies them.
pub fn mark_linked(package_dir: &Path) -> io::Result<()> {
    let marker = package_dir
        .parent()
        .map(|p| p.join("linked"))
        .ok_or_else(|| io::Error::other("bad store path"))?;
    if !marker.exists() {
        fs::write(marker, b"")?;
    }
    Ok(())
}

impl Store {
    fn discard(&self, dir: &Path) -> io::Result<()> {
        let tmp_root = self.root.join("tmp");
        fs::create_dir_all(&tmp_root)?;
        let aside = tmp_root.join(format!(
            "discarded.{}.{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        match fs::rename(dir, &aside) {
            Ok(()) => {
                let _ = fs::remove_dir_all(&aside);
                Ok(())
            }
            // overlayfs without redirect_dir (Docker's containerd snapshotter)
            // cannot rename a folder that came from a lower image layer, so
            // the entry is removed where it is.
            // The index goes first: if removal stops part-way, the entry
            // reads as unreadable and is discarded again, never trusted.
            Err(e) if e.kind() == io::ErrorKind::CrossesDevices => {
                match fs::remove_file(dir.join("index")) {
                    Ok(()) => {}
                    Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                    Err(e) => return Err(e),
                }
                fs::remove_dir_all(dir)
            }
            Err(e) => Err(e),
        }
    }
}

enum Failure {
    Retry(String),
    Fatal(String),
}

/// Creates the folder `path`, whose name is unique to this process: the
/// parent exists after the first package, and only a leftover from an
/// earlier process with the same pid needs removing first.
fn new_dir(path: &Path) -> io::Result<()> {
    match fs::create_dir(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            fs::create_dir_all(path.parent().unwrap_or(path))?;
            fs::create_dir(path)
        }
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
            fs::remove_dir_all(path)?;
            fs::create_dir(path)
        }
        other => other,
    }
}

/// Removes a temporary folder when dropped (after a rename it is gone).
struct TmpDir(PathBuf);

impl Drop for TmpDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

struct HashingReader<R> {
    inner: R,
    hasher: Option<crate::integrity::Hasher>,
    bytes: u64,
}

impl<R: io::Read> io::Read for HashingReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.inner.read(buf)?;
        if let Some(h) = self.hasher.as_mut() {
            h.update(&buf[..n]);
        }
        self.bytes += n as u64;
        Ok(n)
    }
}

/// Every file is still the one that was unpacked: same type, mode, size
/// and modification time. Each file is looked up relative to the open
/// package folder, so the kernel walks only the path inside the package.
fn verify(package: &Path, files: &[ExtractedFile]) -> bool {
    if files.is_empty() {
        return true;
    }
    let Ok(dir) = Dir::open(package) else {
        return false;
    };
    files.iter().all(|f| match dir.stat(&f.path) {
        Ok(m) => m.is_file() && m.mode == f.mode && m.size == f.size && mtime_matches(m.mtime, f.mtime),
        Err(_) => false,
    })
}

/// Docker image layers may keep modification times only to the second, so a
/// store carried into the next build step has its nanoseconds zeroed. An edit
/// through a node_modules hard link sets a new time, which still differs.
fn mtime_matches(disk: (i64, i64), indexed: (i64, i64)) -> bool {
    disk == indexed || (disk.1 == 0 && disk.0 == indexed.0)
}

fn read_index(path: &Path) -> Option<Vec<ExtractedFile>> {
    let text = fs::read_to_string(path).ok()?;
    let mut files = Vec::new();
    for line in text.lines() {
        let mut parts = line.splitn(4, ' ');
        let mode = u32::from_str_radix(parts.next()?, 8).ok()?;
        let size: u64 = parts.next()?.parse().ok()?;
        let (secs, nanos) = parts.next()?.split_once('.')?;
        let path = parts.next()?;
        files.push(ExtractedFile {
            path: path.to_string(),
            mode,
            size,
            mtime: (secs.parse().ok()?, nanos.parse().ok()?),
        });
    }
    Some(files)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use std::time::{Duration, UNIX_EPOCH};

    #[test]
    fn verify_accepts_times_kept_to_the_second() {
        let dir = std::env::temp_dir().join(format!("kite-verify-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let file = dir.join("a.js");
        fs::write(&file, "x").unwrap();
        fs::set_permissions(&file, fs::Permissions::from_mode(0o644)).unwrap();
        let entry = |secs: i64, nanos: i64| ExtractedFile {
            path: "a.js".to_string(),
            mode: 0o644,
            size: 1,
            mtime: (secs, nanos),
        };
        // The layer kept whole seconds only.
        let whole = UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        fs::File::options()
            .write(true)
            .open(&file)
            .unwrap()
            .set_modified(whole)
            .unwrap();
        assert!(verify(&dir, &[entry(1_700_000_000, 123_456_789)]));
        assert!(verify(&dir, &[entry(1_700_000_000, 0)]));
        // A different second, or a size change, is still a change.
        assert!(!verify(&dir, &[entry(1_700_000_001, 123_456_789)]));
        fs::write(&file, "xy").unwrap();
        fs::File::options()
            .write(true)
            .open(&file)
            .unwrap()
            .set_modified(whole)
            .unwrap();
        assert!(!verify(&dir, &[entry(1_700_000_000, 123_456_789)]));
        // Nanoseconds on disk must match exactly.
        fs::write(&file, "x").unwrap();
        let precise = whole + Duration::from_nanos(5);
        fs::File::options()
            .write(true)
            .open(&file)
            .unwrap()
            .set_modified(precise)
            .unwrap();
        assert!(!verify(&dir, &[entry(1_700_000_000, 123_456_789)]));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn verify_checks_type_mode_size_and_time_of_every_file() {
        let dir = std::env::temp_dir().join(format!("kite-verify-all-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("lib/deep")).unwrap();
        let time = UNIX_EPOCH + Duration::new(1_700_000_000, 42);
        let put = |rel: &str, text: &str, mode: u32| {
            fs::write(dir.join(rel), text).unwrap();
            fs::set_permissions(dir.join(rel), fs::Permissions::from_mode(mode)).unwrap();
            fs::File::options()
                .write(true)
                .open(dir.join(rel))
                .unwrap()
                .set_modified(time)
                .unwrap();
        };
        put("package.json", "{}", 0o644);
        put("lib/deep/cli.js", "#!", 0o755);
        let entry = |path: &str, mode: u32, size: u64| ExtractedFile {
            path: path.to_string(),
            mode,
            size,
            mtime: (1_700_000_000, 42),
        };
        let good = [entry("package.json", 0o644, 2), entry("lib/deep/cli.js", 0o755, 2)];
        assert!(verify(&dir, &good));
        assert!(!verify(
            &dir,
            &[entry("package.json", 0o644, 2), entry("lib/deep/cli.js", 0o644, 2)]
        ));
        assert!(!verify(&dir, &[entry("lib/deep/cli.js", 0o755, 3)]));
        assert!(!verify(&dir, &[entry("lib/deep/gone.js", 0o644, 0)]));
        // A symlink is not followed, even to an identical file.
        fs::remove_file(dir.join("lib/deep/cli.js")).unwrap();
        std::os::unix::fs::symlink("../../package.json", dir.join("lib/deep/cli.js")).unwrap();
        assert!(!verify(&dir, &[entry("lib/deep/cli.js", 0o644, 2)]));
        // A folder where a file was.
        fs::remove_file(dir.join("lib/deep/cli.js")).unwrap();
        fs::create_dir(dir.join("lib/deep/cli.js")).unwrap();
        assert!(!verify(&dir, &[entry("lib/deep/cli.js", 0o755, 2)]));
        // A missing package folder fails; an entry with no files has nothing to check.
        assert!(!verify(&dir.join("missing"), &good));
        assert!(verify(&dir.join("missing"), &[]));
        let _ = fs::remove_dir_all(&dir);
    }
}
