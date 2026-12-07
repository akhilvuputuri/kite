//! How files get from the store into `node_modules`: `KITE_LINK_MODE`.
//!
//! `auto` (the default) hard-links, as before, except where a hard link
//! would not share anything:
//! - The store and `node_modules` are on different filesystems, so links
//!   fail. Every file is copied.
//! - The store is on overlayfs, as in a Docker image whose store came from
//!   an earlier layer. Hard-linking a file from a lower layer makes the
//!   kernel copy it up into the new layer first, syncing each file, which
//!   costs seconds and puts the store folders in the layer too. Entries
//!   that were already in the store are copied instead; entries this run
//!   downloaded are in the current layer and are still hard-linked.
//!
//! `hardlink`, `copy` and `clone` force one way. `clone` uses reflinks
//! (`FICLONE`) and copies where the filesystem cannot clone.

use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::Once;
use std::sync::atomic::{AtomicBool, Ordering};

/// How one store entry is placed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum How {
    Hardlink,
    Copy,
    Clone,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LinkMode {
    Auto,
    Fixed(How),
}

pub fn parse(value: Option<&str>) -> Result<LinkMode, String> {
    match value.filter(|v| !v.is_empty()) {
        None | Some("auto") => Ok(LinkMode::Auto),
        Some("hardlink") => Ok(LinkMode::Fixed(How::Hardlink)),
        Some("copy") => Ok(LinkMode::Fixed(How::Copy)),
        Some("clone") => Ok(LinkMode::Fixed(How::Clone)),
        Some(v) => Err(format!(
            "KITE_LINK_MODE={v:?} is not supported: use auto, hardlink, copy or clone"
        )),
    }
}

/// Reads `KITE_LINK_MODE`; call before anything is changed on disk.
pub fn from_env() -> Result<LinkMode, String> {
    parse(std::env::var("KITE_LINK_MODE").ok().as_deref())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reason {
    OtherFilesystem,
    Overlay,
}

/// The decision for one install.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Policy {
    /// For entries this run downloaded.
    pub fresh: How,
    /// For entries that were already in the store.
    pub existing: How,
    /// Why an entry is copied in auto mode, told once when it first applies.
    pub reason: Option<Reason>,
}

/// What `auto` does, given whether the store and `node_modules` share a
/// filesystem (None if unknown) and whether the store is on overlayfs.
pub fn decide_with(mode: LinkMode, same_filesystem: Option<bool>, store_on_overlay: bool) -> Policy {
    let all = |how, reason| Policy {
        fresh: how,
        existing: how,
        reason,
    };
    match mode {
        LinkMode::Fixed(how) => all(how, None),
        LinkMode::Auto if same_filesystem == Some(false) => all(How::Copy, Some(Reason::OtherFilesystem)),
        LinkMode::Auto if store_on_overlay => Policy {
            fresh: How::Hardlink,
            existing: How::Copy,
            reason: Some(Reason::Overlay),
        },
        LinkMode::Auto => all(How::Hardlink, None),
    }
}

static QUIET: AtomicBool = AtomicBool::new(false);

impl Policy {
    pub fn decide(mode: LinkMode, store: &Path, node_modules: &Path, quiet: bool) -> Policy {
        QUIET.store(quiet, Ordering::Relaxed);
        if mode != LinkMode::Auto {
            return decide_with(mode, None, false);
        }
        let store_at = nearest_existing(store);
        let dev = |p: &Option<PathBuf>| p.as_ref().and_then(|p| fs::metadata(p).ok()).map(|m| m.dev());
        let same = match (dev(&store_at), dev(&nearest_existing(node_modules))) {
            (Some(a), Some(b)) => Some(a == b),
            _ => None,
        };
        decide_with(mode, same, store_at.as_deref().is_some_and(is_overlayfs))
    }

    pub fn for_entry(&self, downloaded: bool) -> How {
        let how = if downloaded { self.fresh } else { self.existing };
        if how != How::Hardlink {
            match self.reason {
                Some(Reason::OtherFilesystem) => notice(
                    &OTHER_FS,
                    "the store is on a different filesystem than node_modules, so files are copied instead \
                     of hard-linked (KITE_LINK_MODE=copy silences this)",
                ),
                Some(Reason::Overlay) => notice(
                    &OVERLAY,
                    "the store is on overlayfs, so packages that were already in it are copied instead of \
                     hard-linked: they may be in an earlier image layer, and linking them would copy them \
                     into this layer anyway (KITE_LINK_MODE=hardlink overrides)",
                ),
                None => {}
            }
        }
        how
    }
}

fn nearest_existing(p: &Path) -> Option<PathBuf> {
    p.ancestors().find(|a| a.exists()).map(Path::to_path_buf)
}

#[cfg(target_os = "linux")]
fn is_overlayfs(p: &Path) -> bool {
    use std::os::unix::ffi::OsStrExt;
    const OVERLAYFS_SUPER_MAGIC: libc::c_long = 0x794c_7630;
    let Ok(path) = std::ffi::CString::new(p.as_os_str().as_bytes()) else {
        return false;
    };
    // SAFETY: `path` is NUL-terminated and `buf` is a writable statfs.
    let mut buf: libc::statfs = unsafe { std::mem::zeroed() };
    let rc = unsafe { libc::statfs(path.as_ptr(), &mut buf) };
    rc == 0 && buf.f_type as libc::c_long == OVERLAYFS_SUPER_MAGIC
}

#[cfg(not(target_os = "linux"))]
fn is_overlayfs(_: &Path) -> bool {
    false
}

static OTHER_FS: Once = Once::new();
static OVERLAY: Once = Once::new();
pub static LINK_FAILED: Once = Once::new();
pub static CLONE_FAILED: Once = Once::new();

/// Prints `message` once per run for each kind, unless `--quiet`.
pub fn notice(once: &Once, message: &str) {
    once.call_once(|| {
        if !QUIET.load(Ordering::Relaxed) {
            eprintln!("kite: {message}");
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_the_setting() {
        assert_eq!(parse(None), Ok(LinkMode::Auto));
        assert_eq!(parse(Some("")), Ok(LinkMode::Auto));
        assert_eq!(parse(Some("auto")), Ok(LinkMode::Auto));
        assert_eq!(parse(Some("hardlink")), Ok(LinkMode::Fixed(How::Hardlink)));
        assert_eq!(parse(Some("copy")), Ok(LinkMode::Fixed(How::Copy)));
        assert_eq!(parse(Some("clone")), Ok(LinkMode::Fixed(How::Clone)));
        let e = parse(Some("symlink")).unwrap_err();
        assert!(
            e.contains("KITE_LINK_MODE=\"symlink\"") && e.contains("auto, hardlink, copy or clone"),
            "{e}"
        );
    }

    #[test]
    fn auto_links_unless_linking_would_not_share() {
        let p = decide_with(LinkMode::Auto, Some(true), false);
        assert_eq!((p.fresh, p.existing, p.reason), (How::Hardlink, How::Hardlink, None));
        // Unknown (nothing to stat): link, and fall back per file if needed.
        assert_eq!(decide_with(LinkMode::Auto, None, false).existing, How::Hardlink);
        let p = decide_with(LinkMode::Auto, Some(false), false);
        assert_eq!((p.fresh, p.existing), (How::Copy, How::Copy));
        assert_eq!(p.reason, Some(Reason::OtherFilesystem));
        // Another filesystem wins over overlayfs: nothing can be linked.
        assert_eq!(decide_with(LinkMode::Auto, Some(false), true).fresh, How::Copy);
        let p = decide_with(LinkMode::Auto, Some(true), true);
        assert_eq!((p.fresh, p.existing), (How::Hardlink, How::Copy));
        assert_eq!(p.reason, Some(Reason::Overlay));
    }

    #[test]
    fn a_fixed_mode_applies_to_every_entry_without_a_notice() {
        for how in [How::Hardlink, How::Copy, How::Clone] {
            let p = decide_with(LinkMode::Fixed(how), Some(false), true);
            assert_eq!((p.fresh, p.existing, p.reason), (how, how, None));
        }
    }

    #[test]
    fn decide_reads_the_filesystems() {
        let dir = std::env::temp_dir().join(format!("kite-link-policy-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        // Paths that do not exist yet are judged by their nearest ancestor.
        let p = Policy::decide(
            LinkMode::Auto,
            &dir.join("store/v2"),
            &dir.join("app/node_modules"),
            true,
        );
        assert_ne!(p.reason, Some(Reason::OtherFilesystem));
        assert_eq!(p.fresh, How::Hardlink);
        fs::remove_dir_all(&dir).unwrap();
    }
}
