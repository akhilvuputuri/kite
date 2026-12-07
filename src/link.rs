//! Placing stored package files into `node_modules`.
//!
//! macOS clones the whole package folder with `clonefile` (copy-on-write on
//! APFS). Linux hard-links each file from the store, or copies or clones it
//! as `link_policy` decides. A file that cannot be hard-linked is copied;
//! that is how the bytes get there, not a different installer. A package
//! that may change its own files (install scripts, bin fixes) gets private
//! copies so the store stays intact. Nothing here writes to a store entry
//! except the `linked` marker, and only before a hard link.

use std::collections::HashSet;
use std::fs;
use std::io;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use crate::extract::{ExtractedFile, dir_mode};
use crate::link_policy::{self, How};

/// Set after a hard link fails with EXDEV: the store and node_modules are
/// on different filesystems, so no later link can succeed either.
static OTHER_FILESYSTEM: AtomicBool = AtomicBool::new(false);
/// Set after FICLONE fails: the filesystem cannot clone.
#[cfg(target_os = "linux")]
static NO_CLONE: AtomicBool = AtomicBool::new(false);

/// `before_hard_link` runs once, before the first file is hard-linked from
/// the store, so the store can record that this entry now shares inodes
/// with a node_modules folder.
pub fn materialize(
    src: &Path,
    files: &[ExtractedFile],
    dest: &Path,
    umask: u32,
    private: bool,
    how: How,
    before_hard_link: &dyn Fn() -> io::Result<()>,
) -> io::Result<()> {
    #[cfg(target_os = "macos")]
    {
        if !dest.exists() && clone_tree(src, dest).is_ok() {
            return Ok(());
        }
    }
    let dmode = dir_mode(umask);
    create_dir(dest, dmode)?;
    let mut made: HashSet<PathBuf> = HashSet::new();
    made.insert(dest.to_path_buf());
    let mut marked = false;
    let mut copy_only = private || how != How::Hardlink;
    for file in files {
        let target = dest.join(&file.path);
        if let Some(parent) = target.parent() {
            create_dirs(dest, parent, dmode, &mut made)?;
        }
        let source = src.join(&file.path);
        if !copy_only && !marked {
            marked = true;
            // Without the marker the store could not tell that this
            // entry is shared, so fall back to private copies.
            if before_hard_link().is_err() {
                copy_only = true;
            }
        }
        if !copy_only && !OTHER_FILESYSTEM.load(Ordering::Relaxed) {
            match hard_link(&source, &target) {
                Ok(()) => continue,
                Err(e) if e.raw_os_error() == Some(libc::EXDEV) => {
                    OTHER_FILESYSTEM.store(true, Ordering::Relaxed);
                    link_policy::notice(
                        &link_policy::LINK_FAILED,
                        "the store is on a different filesystem than node_modules, so files are copied \
                         instead of hard-linked (KITE_LINK_MODE=copy silences this)",
                    );
                }
                // EMLINK, EPERM and the like concern this file only: copy it
                // and keep linking the others.
                Err(e) => link_policy::notice(
                    &link_policy::LINK_FAILED,
                    &format!(
                        "cannot hard-link {} from the store ({e}); copying the files that cannot be linked",
                        target.display()
                    ),
                ),
            }
        }
        copy_file(&source, &target, file.mode, how == How::Clone)?;
    }
    Ok(())
}

fn hard_link(source: &Path, target: &Path) -> io::Result<()> {
    match fs::hard_link(source, target) {
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
            fs::remove_file(target)?;
            fs::hard_link(source, target)
        }
        other => other,
    }
}

/// Copies (or clones) a store file to a new file with `mode`, keeping the
/// store file's modification time as a hard link would. Docker's
/// containerd image store leaves files that match the layer below out of a
/// new layer, and a fresh time would make every copied file differ. The
/// source is only read.
fn copy_file(source: &Path, target: &Path, mode: u32, clone: bool) -> io::Result<()> {
    if fs::symlink_metadata(target).is_ok() {
        fs::remove_file(target)?;
    }
    let mut from = fs::File::open(source)?;
    let modified = from.metadata()?.modified()?;
    let mut to = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(mode)
        .open(target)?;
    if !(clone && try_clone(&from, &to)) {
        // Between files this is copy_file_range on Linux, which shares
        // extents where the filesystem can (XFS, btrfs).
        io::copy(&mut from, &mut to)?;
    }
    // The umask applied at create time; npm's mode is the one wanted.
    to.set_permissions(fs::Permissions::from_mode(mode))?;
    to.set_times(fs::FileTimes::new().set_modified(modified))
}

#[cfg(target_os = "linux")]
fn try_clone(from: &fs::File, to: &fs::File) -> bool {
    use std::os::unix::io::AsRawFd;
    if NO_CLONE.load(Ordering::Relaxed) {
        return false;
    }
    // SAFETY: FICLONE takes the source descriptor; both are open files.
    if unsafe { libc::ioctl(to.as_raw_fd(), libc::FICLONE, from.as_raw_fd()) } == 0 {
        return true;
    }
    let e = io::Error::last_os_error();
    NO_CLONE.store(true, Ordering::Relaxed);
    link_policy::notice(
        &link_policy::CLONE_FAILED,
        &format!("KITE_LINK_MODE=clone: this filesystem cannot clone files ({e}), so they are copied"),
    );
    false
}

/// macOS clones whole folders before files are placed one by one; a file
/// that still gets here is copied.
#[cfg(not(target_os = "linux"))]
fn try_clone(_: &fs::File, _: &fs::File) -> bool {
    false
}

fn create_dir(dir: &Path, mode: u32) -> io::Result<()> {
    match fs::create_dir(dir) {
        Ok(()) => fs::set_permissions(dir, fs::Permissions::from_mode(mode)),
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => Ok(()),
        Err(e) => Err(e),
    }
}

fn create_dirs(root: &Path, dir: &Path, mode: u32, made: &mut HashSet<PathBuf>) -> io::Result<()> {
    if made.contains(dir) {
        return Ok(());
    }
    if let Some(parent) = dir.parent()
        && parent.starts_with(root)
    {
        create_dirs(root, parent, mode, made)?;
    }
    create_dir(dir, mode)?;
    made.insert(dir.to_path_buf());
    Ok(())
}

/// Creates `dir` and missing parents with npm's directory mode.
pub fn mkdirp(dir: &Path, umask: u32) -> io::Result<()> {
    if dir.is_dir() {
        return Ok(());
    }
    if let Some(parent) = dir.parent() {
        mkdirp(parent, umask)?;
    }
    create_dir(dir, dir_mode(umask))
}

/// Gives `path` its own inode so changing it cannot change the store.
pub fn make_private(path: &Path) -> io::Result<()> {
    let meta = fs::symlink_metadata(path)?;
    if !meta.is_file() || meta.nlink() <= 1 {
        return Ok(());
    }
    let tmp = path.with_file_name(format!(
        ".{}.kite-tmp",
        path.file_name().and_then(|n| n.to_str()).unwrap_or("file")
    ));
    fs::copy(path, &tmp)?;
    fs::set_permissions(&tmp, fs::Permissions::from_mode(meta.mode() & 0o7777))?;
    fs::rename(&tmp, path)
}

#[cfg(target_os = "macos")]
fn clone_tree(src: &Path, dest: &Path) -> io::Result<()> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    unsafe extern "C" {
        fn clonefile(src: *const libc::c_char, dst: *const libc::c_char, flags: u32) -> libc::c_int;
    }
    const CLONE_NOFOLLOW: u32 = 0x0001;
    const CLONE_NOOWNERCOPY: u32 = 0x0002;
    let src = CString::new(src.as_os_str().as_bytes())?;
    let dst = CString::new(dest.as_os_str().as_bytes())?;
    // SAFETY: both arguments are valid NUL-terminated paths.
    let rc = unsafe { clonefile(src.as_ptr(), dst.as_ptr(), CLONE_NOFOLLOW | CLONE_NOOWNERCOPY) };
    if rc == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    use std::time::{Duration, SystemTime};

    fn store_entry(name: &str) -> (PathBuf, Vec<ExtractedFile>) {
        let root = std::env::temp_dir().join(format!("kite-link-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let src = root.join("store/package");
        fs::create_dir_all(src.join("lib")).unwrap();
        fs::write(src.join("package.json"), "{}").unwrap();
        fs::write(src.join("lib/cli.js"), "#!/usr/bin/env node\n").unwrap();
        let old = SystemTime::UNIX_EPOCH + Duration::from_secs(499_162_500);
        for (f, mode) in [("package.json", 0o644), ("lib/cli.js", 0o755)] {
            let file = fs::File::options().write(true).open(src.join(f)).unwrap();
            file.set_times(fs::FileTimes::new().set_modified(old)).unwrap();
            fs::set_permissions(src.join(f), fs::Permissions::from_mode(mode)).unwrap();
        }
        let files = vec![
            ExtractedFile {
                path: "package.json".into(),
                mode: 0o644,
            },
            ExtractedFile {
                path: "lib/cli.js".into(),
                mode: 0o755,
            },
        ];
        (root, files)
    }

    fn meta(p: &Path) -> (u64, u32, i64, u64) {
        let m = fs::metadata(p).unwrap();
        (m.nlink(), m.mode() & 0o7777, m.mtime(), m.ino())
    }

    // On macOS the folder is cloned whole before these paths are reached.
    #[cfg(target_os = "linux")]
    #[test]
    fn copies_keep_mode_and_modification_time_and_never_mark_the_store() {
        for how in [How::Copy, How::Clone] {
            let (root, files) = store_entry(&format!("{how:?}"));
            let src = root.join("store/package");
            let dest = root.join("app/node_modules/x");
            // An existing file is replaced, not written through.
            fs::create_dir_all(&dest).unwrap();
            fs::write(dest.join("package.json"), "old").unwrap();
            let marked = Cell::new(0);
            materialize(&src, &files, &dest, 0o022, false, how, &|| {
                marked.set(marked.get() + 1);
                Ok(())
            })
            .unwrap();
            assert_eq!(marked.get(), 0, "{how:?} must not mark the store entry");
            for f in &files {
                let (nlink, mode, mtime, ino) = meta(&dest.join(&f.path));
                let (_, _, src_mtime, src_ino) = meta(&src.join(&f.path));
                assert_eq!((nlink, mode, mtime), (1, f.mode, src_mtime), "{how:?} {}", f.path);
                assert_ne!(ino, src_ino);
                assert_eq!(
                    fs::read(dest.join(&f.path)).unwrap(),
                    fs::read(src.join(&f.path)).unwrap()
                );
            }
            assert_eq!(meta(&src.join("package.json")).0, 1, "the store file is untouched");
            fs::remove_dir_all(&root).unwrap();
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn hard_links_mark_the_entry_once_and_private_packages_get_copies() {
        let (root, files) = store_entry("hardlink");
        let src = root.join("store/package");
        let marked = Cell::new(0);
        let mark = || {
            marked.set(marked.get() + 1);
            Ok(())
        };
        let linked = root.join("app/node_modules/x");
        fs::create_dir_all(root.join("app/node_modules")).unwrap();
        materialize(&src, &files, &linked, 0o022, false, How::Hardlink, &mark).unwrap();
        assert_eq!(marked.get(), 1);
        assert_eq!(meta(&linked.join("lib/cli.js")).0, 2);
        let private = root.join("app/node_modules/y");
        materialize(&src, &files, &private, 0o022, true, How::Hardlink, &mark).unwrap();
        assert_eq!(marked.get(), 1);
        assert_eq!(meta(&private.join("lib/cli.js")).0, 1);
        // A store whose marker cannot be written is copied from.
        let unmarked = root.join("app/node_modules/z");
        materialize(&src, &files, &unmarked, 0o022, false, How::Hardlink, &|| {
            Err(io::Error::other("read-only store"))
        })
        .unwrap();
        assert_eq!(meta(&unmarked.join("lib/cli.js")).0, 1);
        fs::remove_dir_all(&root).unwrap();
    }
}
