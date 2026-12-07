//! An open directory that per-file system calls are made relative to.
//!
//! Linking, unpacking and checking a package make a few calls per file.
//! Given two absolute paths, the kernel walks every component of both on
//! each call (store paths are 100 to 200 bytes long); relative to an open
//! descriptor of the package folder it walks only the path inside the
//! package. The `*at` calls are POSIX, so this is the same on Linux and
//! macOS; only how the folder is opened differs.

use std::ffi::{CStr, CString};
use std::fs::{File, OpenOptions};
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;

pub struct Dir(OwnedFd);

/// Linux opens the folder for path lookups only (`O_PATH`): no read
/// access is needed and nothing is loaded for it.
#[cfg(target_os = "linux")]
const DIR_FLAGS: libc::c_int = libc::O_PATH | libc::O_DIRECTORY;
#[cfg(not(target_os = "linux"))]
const DIR_FLAGS: libc::c_int = libc::O_DIRECTORY;

impl Dir {
    pub fn open(path: &Path) -> io::Result<Dir> {
        let file = OpenOptions::new().read(true).custom_flags(DIR_FLAGS).open(path)?;
        Ok(Dir(file.into()))
    }

    fn fd(&self) -> libc::c_int {
        self.0.as_raw_fd()
    }

    /// `mkdir(rel, 0o777)`: the process umask gives the folder its mode,
    /// as for npm, which never chmods the folders it creates.
    pub fn mkdir(&self, rel: &str) -> io::Result<()> {
        // SAFETY: the descriptor is open and the path is NUL-terminated.
        with_cstr(rel, |p| cvt(unsafe { libc::mkdirat(self.fd(), p.as_ptr(), 0o777) }))
    }

    pub fn chmod(&self, rel: &str, mode: u32) -> io::Result<()> {
        // SAFETY: as in `mkdir`.
        with_cstr(rel, |p| {
            cvt(unsafe { libc::fchmodat(self.fd(), p.as_ptr(), mode as libc::mode_t, 0) })
        })
    }

    pub fn unlink(&self, rel: &str) -> io::Result<()> {
        // SAFETY: as in `mkdir`.
        with_cstr(rel, |p| cvt(unsafe { libc::unlinkat(self.fd(), p.as_ptr(), 0) }))
    }

    /// Hard-links `rel` inside `from` to the same `rel` inside this folder.
    pub fn link_from(&self, from: &Dir, rel: &str) -> io::Result<()> {
        // SAFETY: both descriptors are open and the path is NUL-terminated.
        with_cstr(rel, |p| {
            cvt(unsafe { libc::linkat(from.fd(), p.as_ptr(), self.fd(), p.as_ptr(), 0) })
        })
    }

    /// `lstat` of `rel`: a symlink is described, not followed.
    // The field types differ between platforms (mode_t is 16 bits on macOS).
    #[allow(clippy::unnecessary_cast)]
    pub fn stat(&self, rel: &str) -> io::Result<Meta> {
        with_cstr(rel, |p| {
            // SAFETY: an all-zero `stat` is a valid value to be overwritten.
            let mut st: libc::stat = unsafe { std::mem::zeroed() };
            // SAFETY: as in `mkdir`, and `st` is a valid out pointer.
            cvt(unsafe { libc::fstatat(self.fd(), p.as_ptr(), &mut st, libc::AT_SYMLINK_NOFOLLOW) })?;
            Ok(Meta {
                kind: st.st_mode as u32 & libc::S_IFMT as u32,
                mode: st.st_mode as u32 & 0o7777,
                size: st.st_size as u64,
                mtime: (st.st_mtime as i64, st.st_mtime_nsec as i64),
            })
        })
    }

    pub fn open_read(&self, rel: &str) -> io::Result<File> {
        self.open_file(rel, libc::O_RDONLY, 0)
    }

    /// Creates `rel` with `mode` (less the process umask); fails with
    /// `AlreadyExists` if anything is there, without following a symlink.
    pub fn create_new(&self, rel: &str, mode: u32) -> io::Result<File> {
        self.open_file(rel, libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL, mode)
    }

    /// Opens `rel` for writing from the start, creating it with `mode` if
    /// it is missing; an existing file keeps its mode.
    pub fn create_or_truncate(&self, rel: &str, mode: u32) -> io::Result<File> {
        self.open_file(rel, libc::O_WRONLY | libc::O_CREAT | libc::O_TRUNC, mode)
    }

    fn open_file(&self, rel: &str, flags: libc::c_int, mode: u32) -> io::Result<File> {
        with_cstr(rel, |p| {
            // SAFETY: as in `mkdir`; the mode is passed as the variadic
            // argument open(2) expects.
            let fd =
                cvt_fd(unsafe { libc::openat(self.fd(), p.as_ptr(), flags | libc::O_CLOEXEC, mode as libc::c_uint) })?;
            // SAFETY: openat returned a new descriptor that nothing else owns.
            Ok(unsafe { File::from_raw_fd(fd) })
        })
    }
}

/// What `stat` reports, in the same terms on every platform.
pub struct Meta {
    kind: u32,
    /// Permission bits, with setuid, setgid and sticky.
    pub mode: u32,
    pub size: u64,
    /// Seconds and nanoseconds.
    pub mtime: (i64, i64),
}

// The constants' type differs between platforms (mode_t is 16 bits on macOS).
#[allow(clippy::unnecessary_cast)]
impl Meta {
    pub fn is_file(&self) -> bool {
        self.kind == libc::S_IFREG as u32
    }

    pub fn is_dir(&self) -> bool {
        self.kind == libc::S_IFDIR as u32
    }
}

fn cvt(rc: libc::c_int) -> io::Result<()> {
    cvt_fd(rc).map(drop)
}

fn cvt_fd(rc: libc::c_int) -> io::Result<libc::c_int> {
    if rc < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(rc)
    }
}

/// Runs `f` with `rel` as a C string, on the stack for the usual short
/// paths so the per-file loops do not allocate.
fn with_cstr<T>(rel: &str, f: impl FnOnce(&CStr) -> io::Result<T>) -> io::Result<T> {
    const STACK: usize = 384;
    let nul = || io::Error::new(io::ErrorKind::InvalidInput, format!("{rel:?} contains a NUL byte"));
    let bytes = rel.as_bytes();
    if bytes.len() < STACK {
        let mut buf = [0u8; STACK];
        buf[..bytes.len()].copy_from_slice(bytes);
        f(CStr::from_bytes_with_nul(&buf[..=bytes.len()]).map_err(|_| nul())?)
    } else {
        f(&CString::new(bytes).map_err(|_| nul())?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::io::{Read, Write};
    use std::os::unix::fs::{MetadataExt, PermissionsExt};

    #[test]
    fn calls_resolve_inside_the_folder() {
        let root = std::env::temp_dir().join(format!("kite-dirfd-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("a")).unwrap();
        fs::create_dir_all(root.join("b")).unwrap();
        let a = Dir::open(&root.join("a")).unwrap();
        let b = Dir::open(&root.join("b")).unwrap();
        a.mkdir("lib").unwrap();
        assert_eq!(a.mkdir("lib").unwrap_err().kind(), io::ErrorKind::AlreadyExists);
        a.create_new("lib/x.js", 0o644).unwrap().write_all(b"x").unwrap();
        assert_eq!(
            a.create_new("lib/x.js", 0o644).unwrap_err().kind(),
            io::ErrorKind::AlreadyExists
        );
        b.mkdir("lib").unwrap();
        b.link_from(&a, "lib/x.js").unwrap();
        assert_eq!(fs::metadata(root.join("b/lib/x.js")).unwrap().nlink(), 2);
        let mut s = String::new();
        b.open_read("lib/x.js").unwrap().read_to_string(&mut s).unwrap();
        assert_eq!(s, "x");
        b.chmod("lib", 0o700).unwrap();
        assert_eq!(
            fs::metadata(root.join("b/lib")).unwrap().permissions().mode() & 0o777,
            0o700
        );
        b.unlink("lib/x.js").unwrap();
        assert!(!root.join("b/lib/x.js").exists());
        // Long paths take the allocating route; a NUL is refused.
        let long = format!("{}.js", "n".repeat(200));
        let deep = format!("lib/{long}/{long}");
        a.mkdir(&format!("lib/{long}")).unwrap();
        a.create_new(&deep, 0o644).unwrap();
        assert!(root.join("a").join(&deep).is_file());
        assert_eq!(a.mkdir("x\0y").unwrap_err().kind(), io::ErrorKind::InvalidInput);
        fs::remove_dir_all(&root).unwrap();
    }
}
