//! The exact no-op check for a plain `kite install`.
//!
//! When a plain `kite install` (no package arguments) finds nothing to do,
//! it records in Kite's store (never in the project: npm leaves no such
//! file in node_modules) every fact that let it conclude so, and the next
//! plain install re-checks those facts instead of resolving again:
//!
//! - The run's key: every setting and environment fact that can change the
//!   result (see `key`).
//! - The bytes of package.json, package-lock.json and
//!   node_modules/.package-lock.json, and of every other project file the
//!   run read (the package.json of each linked folder), by SHA-256.
//! - The node version, when an `engines` check asked for it.
//! - The locations the hidden lockfile lists, for arborist's freshness walk
//!   (no folder newer than the hidden lockfile, every folder listed, every
//!   listed folder present), which runs again in full every time.
//! - The bin links whose absence would make a package count as changed,
//!   and the folders reify would create.
//! - The links npm rebuilds on every install: their scripts and bin links
//!   run again exactly as on the slow path.
//!
//! A state is recorded only after a run that trusted the hidden lockfile,
//! placed, removed and rewrote nothing, asked the registry nothing and kept
//! package-lock.json. Given the same facts the slow path would conclude the
//! same, so the check can only miss (and take the slow path), never answer
//! "nothing to do" wrongly. Every install that is not a recorded no-op
//! removes the state before it touches anything.

use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::io::Read;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Instant;

use sha2::{Digest, Sha256};

use crate::install::CiOptions;

const FORMAT: &str = "kite-noop 1";
/// Recorded states kept per store; the oldest beyond this are removed.
const MAX_STATES: usize = 256;

pub fn digest(bytes: &[u8]) -> String {
    Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect()
}

/// Project files a run read, with the digest of the bytes it saw (`-` when
/// the file was absent or unreadable).
#[derive(Default)]
pub struct Reads {
    files: Mutex<ReadSet>,
}

#[derive(Default)]
struct ReadSet {
    seen: BTreeMap<PathBuf, String>,
    /// A file read twice with different contents: no state can describe
    /// this run.
    conflict: bool,
}

impl ReadSet {
    fn insert(&mut self, path: PathBuf, d: String) {
        match self.seen.get(&path) {
            Some(old) if *old != d => self.conflict = true,
            Some(_) => {}
            None => {
                self.seen.insert(path, d);
            }
        }
    }
}

impl Reads {
    pub fn note(&self, path: &Path, bytes: Option<&[u8]>) {
        let d = bytes.map(digest).unwrap_or_else(|| "-".into());
        self.files.lock().unwrap().insert(path.to_path_buf(), d);
    }

    /// Reads a file and notes what was read.
    pub fn read(&self, path: &Path) -> std::io::Result<Vec<u8>> {
        let bytes = fs::read(path);
        self.note(path, bytes.as_ref().ok().map(Vec::as_slice));
        bytes
    }

    pub fn merge(&self, other: Reads) {
        let other = other.files.into_inner().unwrap();
        let mut set = self.files.lock().unwrap();
        set.conflict |= other.conflict;
        for (path, d) in other.seen {
            set.insert(path, d);
        }
    }
}

/// A link that rebuild.js runs again on every install.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RebuiltLink {
    pub location: String,
    /// The linked folder, relative to the project.
    pub target: String,
    pub optional: bool,
}

/// What a no-op run saw in node_modules, from reify.
pub struct Observed {
    pub hidden_digest: String,
    pub listed: Vec<String>,
    pub bins: Vec<String>,
    pub dirs: Vec<String>,
    pub links: Vec<RebuiltLink>,
    pub installed: usize,
    pub reads: Reads,
}

/// What the resolver adds to reify's observations.
pub struct Run<'a> {
    pub opts: &'a CiOptions,
    pub settings: &'a str,
    pub package_json: &'a [u8],
    pub package_lock: &'a [u8],
    pub entries: usize,
    /// The node binary's identity when the run started.
    pub node_at_start: Option<String>,
}

/// Everything outside the project files that can change the result of a
/// plain install. A mismatch only costs a slow run, so when in doubt a fact
/// belongs here.
fn key(opts: &CiOptions, settings: &str) -> String {
    key_with(opts, settings, std::env::vars_os())
}

fn key_with(
    opts: &CiOptions,
    settings: &str,
    env: impl Iterator<Item = (std::ffi::OsString, std::ffi::OsString)>,
) -> String {
    let platform = crate::platform::Platform::current();
    let exe = exe_identity();
    // Kite's own knobs, present and future (KITE_TIMING only prints), and
    // NODE_ENV, which config already folds into `omit`.
    let mut env: Vec<String> = env
        .filter_map(|(k, v)| {
            let k = k.to_str()?;
            ((k.starts_with("KITE_") && k != "KITE_TIMING") || k == "NODE_ENV")
                .then(|| format!("{k}={}", v.to_string_lossy()))
        })
        .collect();
    env.sort();
    let mut material = String::new();
    for line in [
        format!("kite {}", env!("CARGO_PKG_VERSION")),
        format!("exe {exe}"),
        format!("umask {:03o}", crate::install::current_umask()),
        format!(
            "platform {} {} {}",
            platform.os,
            platform.cpu,
            platform.libc.as_deref().unwrap_or("-")
        ),
        format!(
            "omit {} {} {} ignore-scripts {}",
            opts.omit.dev, opts.omit.optional, opts.omit.peer, opts.ignore_scripts
        ),
        format!("store {}", opts.store.display()),
        format!("settings {settings}"),
        format!("env {}", env.join("\u{0}")),
    ] {
        material.push_str(&line);
        material.push('\n');
    }
    digest(material.as_bytes())
}

/// The running executable, by size, mtime and inode: a rebuilt Kite of the
/// same version may decide differently.
fn exe_identity() -> String {
    std::env::current_exe()
        .and_then(fs::metadata)
        .map(|m| format!("{} {}.{} {}", m.len(), m.mtime(), m.mtime_nsec(), m.ino()))
        .unwrap_or_else(|_| "-".into())
}

/// `node` as `Command::new("node")` finds it on PATH, identified by its
/// real path, inode, size and change times. None when that identity would
/// not pin the version: a version-manager shim (a script, or a binary not
/// named `node` such as volta-shim) picks a version per project.
pub fn node_identity() -> Option<String> {
    use std::os::unix::ffi::OsStrExt;
    let path = std::env::var_os("PATH")?;
    let found = std::env::split_paths(&path).map(|d| d.join("node")).find(|p| {
        let Ok(c) = std::ffi::CString::new(p.as_os_str().as_bytes()) else {
            return false;
        };
        // SAFETY: `c` is a valid NUL-terminated path.
        fs::metadata(p).is_ok_and(|m| m.is_file()) && unsafe { libc::access(c.as_ptr(), libc::X_OK) } == 0
    })?;
    let real = fs::canonicalize(&found).ok()?;
    if real.file_name()? != "node" {
        return None;
    }
    let mut magic = [0u8; 4];
    fs::File::open(&real).ok()?.read_exact(&mut magic).ok()?;
    let native = magic == *b"\x7fELF"
        || matches!(
            u32::from_be_bytes(magic),
            0xfeedface | 0xfeedfacf | 0xcefaedfe | 0xcffaedfe | 0xcafebabe
        );
    if !native {
        return None;
    }
    let m = fs::metadata(&real).ok()?;
    Some(format!(
        "{} {} {} {} {}.{} {}.{}",
        real.display(),
        m.dev(),
        m.ino(),
        m.len(),
        m.mtime(),
        m.mtime_nsec(),
        m.ctime(),
        m.ctime_nsec()
    ))
}

fn state_path(opts: &CiOptions) -> Option<(PathBuf, PathBuf)> {
    let project = fs::canonicalize(&opts.dir).ok()?;
    let id = digest(project.as_os_str().as_encoded_bytes());
    Some((opts.store.join("state").join(&id[..32]), project))
}

/// Removes the recorded state: called before anything changes the project.
pub fn forget(opts: &CiOptions) {
    if let Some((path, _)) = state_path(opts) {
        let _ = fs::remove_file(path);
    }
}

/// Records a no-op run. Nothing is recorded if any fact cannot be written.
pub fn record(run: &Run, seen: Observed) {
    let Some((path, project)) = state_path(run.opts) else {
        return;
    };
    let reads = seen.reads.files.into_inner().unwrap();
    if reads.conflict {
        return;
    }
    // The node version only matters if an engines check asked for it.
    let node = if crate::resolve::node_version_asked() {
        let version = crate::resolve::node_version().map_or_else(|| "-".to_string(), |v| v.to_string());
        let identity = node_identity().filter(|now| run.node_at_start.as_ref() == Some(now));
        format!("1 {version} {}", identity.as_deref().unwrap_or("-"))
    } else {
        "0".to_string()
    };
    let mut out = String::new();
    let mut line = |s: String| -> bool {
        if s.contains('\n') {
            return false;
        }
        out.push_str(&s);
        out.push('\n');
        true
    };
    let mut ok = true;
    ok &= line(FORMAT.to_string());
    ok &= line(format!("key {}", key(run.opts, run.settings)));
    ok &= line(format!("project {}", project.display()));
    ok &= line(format!("package.json {}", digest(run.package_json)));
    ok &= line(format!("package-lock.json {}", digest(run.package_lock)));
    ok &= line(format!("hidden {}", seen.hidden_digest));
    ok &= line(format!("entries {}", run.entries));
    ok &= line(format!("installed {}", seen.installed));
    ok &= line(format!("node {node}"));
    for (file, d) in &reads.seen {
        // A path that would not read back as itself cannot be checked.
        ok &= file.to_str().is_some_and(|f| line(format!("R {d} {f}")));
    }
    for l in &seen.listed {
        ok &= line(format!("L {l}"));
    }
    for b in &seen.bins {
        ok &= line(format!("B {b}"));
    }
    for d in &seen.dirs {
        ok &= line(format!("D {d}"));
    }
    for l in &seen.links {
        ok &= !l.target.contains(' ') && line(format!("K {} {} {}", l.optional as u8, l.target, l.location));
    }
    ok &= line("end".to_string());
    if !ok {
        return;
    }
    let Some(dir) = path.parent() else { return };
    if fs::create_dir_all(dir).is_err() {
        return;
    }
    let _ = crate::json::write_atomic(&path, out.as_bytes());
    prune(dir);
}

/// Keeps the state folder from growing without bound (CI runs in fresh
/// temporary folders each time): the oldest states beyond MAX_STATES go.
fn prune(dir: &Path) {
    let Ok(entries) = fs::read_dir(dir) else { return };
    let mut states: Vec<(std::time::SystemTime, PathBuf)> = entries
        .flatten()
        .filter(|e| !e.file_name().to_string_lossy().starts_with('.'))
        .filter_map(|e| Some((e.metadata().ok()?.modified().ok()?, e.path())))
        .collect();
    if states.len() <= MAX_STATES {
        return;
    }
    states.sort();
    for (_, p) in &states[..states.len() - MAX_STATES] {
        let _ = fs::remove_file(p);
    }
}

/// A parsed state file.
struct State<'a> {
    fields: BTreeMap<&'a str, &'a str>,
    reads: Vec<(&'a str, &'a str)>,
    listed: HashSet<String>,
    bins: Vec<&'a str>,
    dirs: Vec<&'a str>,
    links: Vec<RebuiltLink>,
}

fn parse(text: &str) -> Option<State<'_>> {
    let mut lines = text.lines();
    if lines.next()? != FORMAT {
        return None;
    }
    let mut s = State {
        fields: BTreeMap::new(),
        reads: Vec::new(),
        listed: HashSet::new(),
        bins: Vec::new(),
        dirs: Vec::new(),
        links: Vec::new(),
    };
    let mut ended = false;
    for line in lines {
        if line == "end" {
            ended = true;
            break;
        }
        let (tag, rest) = line.split_once(' ')?;
        match tag {
            "R" => s.reads.push(rest.split_once(' ')?),
            "L" => {
                s.listed.insert(rest.to_string());
            }
            "B" => s.bins.push(rest),
            "D" => s.dirs.push(rest),
            "K" => {
                let (optional, rest) = rest.split_once(' ')?;
                let (target, location) = rest.split_once(' ')?;
                s.links.push(RebuiltLink {
                    location: location.to_string(),
                    target: target.to_string(),
                    optional: optional == "1",
                });
            }
            _ => {
                s.fields.insert(tag, rest);
            }
        }
    }
    ended.then_some(s)
}

fn file_digest(path: &Path) -> String {
    fs::read(path).map(|b| digest(&b)).unwrap_or_else(|_| "-".into())
}

/// Finishes a plain install that has nothing to do, as the slow path would
/// (summary, rebuilt links, root lifecycle scripts). Returns false, having
/// changed nothing, when any recorded fact no longer holds.
pub fn try_noop(opts: &CiOptions, settings: &str, started: Instant) -> Result<bool, String> {
    let Some((path, project)) = state_path(opts) else {
        return Ok(false);
    };
    let Ok(text) = fs::read_to_string(&path) else {
        return Ok(false);
    };
    let Some(state) = parse(&text) else { return Ok(false) };
    let field = |k: &str| state.fields.get(k).copied();
    if field("key") != Some(key(opts, settings).as_str()) || field("project") != Some(&*project.to_string_lossy()) {
        return Ok(false);
    }
    let dir = &opts.dir;
    if dir.join("npm-shrinkwrap.json").exists() {
        return Ok(false);
    }
    let Ok(package_json) = fs::read(dir.join("package.json")) else {
        return Ok(false);
    };
    if field("package.json") != Some(digest(&package_json).as_str())
        || field("package-lock.json") != Some(file_digest(&dir.join("package-lock.json")).as_str())
    {
        return Ok(false);
    }
    // The walk compares folder times with the hidden lockfile's, taken
    // before its bytes are read: a rewrite in between only makes it stricter.
    let hidden = dir.join("node_modules/.package-lock.json");
    let Ok(hidden_time) = fs::metadata(&hidden).and_then(|m| m.modified()) else {
        return Ok(false);
    };
    if field("hidden") != Some(file_digest(&hidden).as_str()) {
        return Ok(false);
    }
    if !state.reads.iter().all(|(d, file)| file_digest(Path::new(file)) == *d) {
        return Ok(false);
    }
    if !node_unchanged(field("node")) {
        return Ok(false);
    }
    if !crate::resolve::fresh_walk(dir, hidden_time, &state.listed, true) {
        return Ok(false);
    }
    // diff.js: a missing or dangling bin link makes its package change.
    if !state.bins.iter().all(|b| fs::metadata(dir.join(b)).is_ok()) {
        return Ok(false);
    }
    if !state.dirs.iter().all(|d| dir.join(d).is_dir()) {
        return Ok(false);
    }
    let (Some(entries), Some(installed)) = (field("entries"), field("installed")) else {
        return Ok(false);
    };
    // The slow path runs these links' scripts and links their bins on every
    // install; when that would do anything, it is the slow path's to do (a
    // run that did it rewrites the hidden lockfile, as npm does).
    let reads = Reads::default();
    let indexes: Vec<usize> = (0..state.links.len()).collect();
    // A recorded run installed the lockfile it started from, so no link is
    // new; nothing runs, so the scripts' environment does not matter.
    match crate::install::LinkRebuild::prepare(dir, &state.links, &indexes, &[], &reads) {
        Ok(links) if links.idle(opts.ignore_scripts) => {}
        _ => return Ok(false),
    }
    if std::env::var_os("KITE_TIMING").is_some() {
        eprintln!(
            "kite: no-op check   {:>7.1} ms (nothing changed since the last install)",
            started.elapsed().as_secs_f64() * 1000.0
        );
    }
    if !opts.quiet {
        eprintln!("kite: kept package-lock.json ({entries} entries)");
    }
    if !opts.ignore_scripts {
        let ctx = crate::scripts::Context {
            command: "install",
            node_env_production: opts.omit.dev,
        };
        let manifest =
            crate::install::Manifest::parse(&dir.join("package.json"), &String::from_utf8_lossy(&package_json))?;
        crate::scripts::run_root(dir, &manifest.map, crate::install::ROOT_INSTALL_SCRIPTS, &ctx)?;
    }
    if !opts.quiet {
        eprintln!(
            "kite: {installed} packages, 0 placed, 0 removed (0 downloaded) in {:.2}s",
            started.elapsed().as_secs_f64()
        );
    }
    Ok(true)
}

/// The recorded `node` line still holds: either no engines check asked for
/// the version, or the same native binary is on PATH, or `node --version`
/// reports the recorded version.
fn node_unchanged(recorded: Option<&str>) -> bool {
    let Some(recorded) = recorded else { return false };
    if recorded == "0" {
        return true;
    }
    let Some(rest) = recorded.strip_prefix("1 ") else {
        return false;
    };
    let Some((version, identity)) = rest.split_once(' ') else {
        return false;
    };
    if identity != "-" && node_identity().as_deref() == Some(identity) {
        return true;
    }
    crate::resolve::node_version().map_or_else(|| "-".to_string(), |v| v.to_string()) == version
}

/// The cache of npm ci's validation: the dependency flags of the ideal tree
/// built from package.json and the lockfile.
///
/// That build is a function of its inputs, each covered here:
/// - The code: the Kite version and the executable's identity.
/// - Its arguments: the project path, package.json and package-lock.json
///   (by digest; the parsed forms come from those bytes).
/// - The platform (os, cpu, libc), for checkEngineAndPlatform.
/// - Files it reads (linked folders' package.json, at any depth): every
///   path and digest is recorded and compared on lookup.
/// - Registry metadata and the node version (engines): a build that asked
///   for either is not cached.
///
/// Only a successful validation is cached; a failing one writes nothing.
pub mod ci_flags {
    use super::*;
    use crate::resolve::NodeFlags;
    use std::collections::HashMap;

    const FORMAT: &str = "kite-ci-flags 1";

    pub struct Key {
        id: String,
        pub(super) path: PathBuf,
    }

    /// None when the inputs cannot be pinned (an unknown executable or a
    /// relative project path).
    pub fn key(store: &Path, dir: &Path, package_json: &[u8], package_lock: &[u8]) -> Option<Key> {
        let exe = exe_identity();
        if exe == "-" || !dir.is_absolute() {
            return None;
        }
        let platform = crate::platform::Platform::current();
        let material = format!(
            "{FORMAT}\nkite {}\nexe {exe}\nplatform {} {} {}\nproject {}\npackage.json {}\npackage-lock.json {}\n",
            env!("CARGO_PKG_VERSION"),
            platform.os,
            platform.cpu,
            platform.libc.as_deref().unwrap_or("-"),
            dir.to_string_lossy().trim_end_matches('/'),
            digest(package_json),
            digest(package_lock),
        );
        let id = digest(material.as_bytes());
        let path = store.join("ci-flags").join(&id[..32]);
        Some(Key { id, path })
    }

    fn bits(f: &NodeFlags) -> u8 {
        f.dev as u8 | (f.optional as u8) << 1 | (f.dev_optional as u8) << 2 | (f.peer as u8) << 3
    }

    /// The cached flags, if every file the build read is unchanged.
    pub fn lookup(key: &Key) -> Option<HashMap<String, NodeFlags>> {
        let text = fs::read_to_string(&key.path).ok()?;
        let mut lines = text.lines();
        if lines.next()? != FORMAT || lines.next()? != format!("key {}", key.id) {
            return None;
        }
        let mut flags = HashMap::new();
        for line in lines {
            if line == "end" {
                return Some(flags);
            }
            let (tag, rest) = line.split_once(' ')?;
            let (a, b) = rest.split_once(' ')?;
            match tag {
                "R" if file_digest(Path::new(b)) == a => {}
                "F" => {
                    let n: u8 = a.parse().ok()?;
                    let f = NodeFlags {
                        dev: n & 1 != 0,
                        optional: n & 2 != 0,
                        dev_optional: n & 4 != 0,
                        peer: n & 8 != 0,
                    };
                    flags.insert(b.to_string(), f);
                }
                _ => return None,
            }
        }
        None
    }

    /// Caches a build that read `reads` and asked neither the registry nor
    /// for the node version.
    pub fn record(key: &Key, flags: &HashMap<String, NodeFlags>, reads: Reads) {
        let reads = reads.files.into_inner().unwrap();
        if reads.conflict {
            return;
        }
        let mut out = format!("{FORMAT}\nkey {}\n", key.id);
        for (file, d) in &reads.seen {
            // A path that would not read back as itself cannot be checked.
            let Some(file) = file.to_str().filter(|f| !f.contains('\n')) else {
                return;
            };
            out.push_str(&format!("R {d} {file}\n"));
        }
        let mut sorted: Vec<_> = flags.iter().collect();
        sorted.sort_by(|a, b| a.0.cmp(b.0));
        for (loc, f) in sorted {
            if loc.contains('\n') {
                return;
            }
            out.push_str(&format!("F {} {loc}\n", bits(f)));
        }
        out.push_str("end\n");
        let Some(dir) = key.path.parent() else { return };
        if fs::create_dir_all(dir).is_err() {
            return;
        }
        let _ = crate::json::write_atomic(&key.path, out.as_bytes());
        prune(dir);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn state_round_trip() {
        let text = "kite-noop 1\nkey k\nproject /p\nR abc /p/a b/package.json\nL node_modules/a\nB node_modules/.bin/x\nD node_modules/@s\nK 1 packages/a node_modules/a\nend\n";
        let s = parse(text).unwrap();
        assert_eq!(s.fields["key"], "k");
        assert_eq!(s.reads, vec![("abc", "/p/a b/package.json")]);
        assert!(s.listed.contains("node_modules/a"));
        assert_eq!(s.bins, vec!["node_modules/.bin/x"]);
        assert_eq!(s.dirs, vec!["node_modules/@s"]);
        assert_eq!(
            s.links,
            vec![RebuiltLink {
                location: "node_modules/a".into(),
                target: "packages/a".into(),
                optional: true
            }]
        );
        // A file cut short (no `end`) or of another format is no state.
        assert!(parse(&text.replace("end\n", "")).is_none());
        assert!(parse(&text.replace("kite-noop 1", "kite-noop 0")).is_none());
    }

    use crate::install::test_project::{Project, set_mtime};
    use std::time::Duration;

    /// A project whose last plain install found nothing to do.
    fn recorded(tag: &str, opts: impl Fn(&Project) -> CiOptions) -> Project {
        record(Project::new(tag), tag, opts)
    }

    fn record(p: Project, tag: &str, opts: impl Fn(&Project) -> CiOptions) -> Project {
        p.install_with(opts(&p));
        assert!(
            !state_path(&opts(&p)).unwrap().0.exists(),
            "{tag}: recorded after a run that wrote"
        );
        // The test must not depend on the filesystem's timestamp granularity.
        p.date_ahead("node_modules/.package-lock.json");
        p.install_with(opts(&p));
        assert!(
            state_path(&opts(&p)).unwrap().0.exists(),
            "{tag}: no state after a no-op"
        );
        p
    }

    fn hits(opts: &CiOptions) -> bool {
        try_noop(opts, "", Instant::now()).unwrap()
    }

    #[test]
    fn a_recorded_no_op_is_taken_and_changes_nothing() {
        let p = recorded("noop-hit", Project::options);
        let hidden = p.mtime("node_modules/.package-lock.json");
        assert!(hits(&p.options()));
        assert!(hits(&p.options()));
        assert_eq!(p.mtime("node_modules/.package-lock.json"), hidden);
        // Through the command, too.
        p.install();
        assert!(hits(&p.options()));
    }

    #[test]
    fn any_change_the_slow_path_would_see_misses() {
        let append = |p: &Project, rel: &str, extra: &str| {
            let text = fs::read_to_string(p.path(rel)).unwrap();
            fs::write(p.path(rel), format!("{text}{extra}")).unwrap();
        };
        let ahead = |p: &Project, rel: &str, secs: u64| {
            let t = p.mtime("node_modules/.package-lock.json") + Duration::from_secs(secs);
            set_mtime(&p.path(rel), t);
        };
        type Mutation = Box<dyn Fn(&Project)>;
        let cases: Vec<(&str, Mutation)> = vec![
            ("package.json bytes", Box::new(move |p| append(p, "package.json", " "))),
            (
                "package-lock.json bytes",
                Box::new(move |p| append(p, "package-lock.json", " ")),
            ),
            (
                "hidden lockfile bytes, still newest",
                Box::new(move |p| {
                    append(p, "node_modules/.package-lock.json", " ");
                    p.date_ahead("node_modules/.package-lock.json");
                }),
            ),
            (
                // Same size, same mtime: only the content says so.
                "linked folder's package.json",
                Box::new(|p| {
                    let path = p.path("a/package.json");
                    let t = fs::metadata(&path).unwrap().modified().unwrap();
                    let text = fs::read_to_string(&path).unwrap().replace("1.0.0", "1.0.1");
                    fs::write(&path, text).unwrap();
                    set_mtime(&path, t);
                }),
            ),
            (
                "deleted package",
                Box::new(|p| fs::remove_dir_all(p.path("node_modules/b")).unwrap()),
            ),
            (
                // The folder's time moves past the hidden lockfile's, as it
                // does outside a test whose hidden lockfile is dated ahead.
                "deleted package.json in a package",
                Box::new(move |p| {
                    fs::remove_file(p.path("node_modules/b/package.json")).unwrap();
                    ahead(p, "node_modules/b", 1);
                }),
            ),
            (
                "unlisted empty folder",
                Box::new(|p| fs::create_dir(p.path("node_modules/zz")).unwrap()),
            ),
            (
                // npm install removes it once the hidden lockfile is stale,
                // which adding it to node_modules makes it.
                "stray file",
                Box::new(move |p| {
                    fs::write(p.path("node_modules/zz-file"), "x").unwrap();
                    ahead(p, "node_modules", 1);
                }),
            ),
            (
                "unlisted folder in a package's node_modules",
                Box::new(|p| fs::create_dir_all(p.path("node_modules/b/node_modules/empty")).unwrap()),
            ),
            (
                "folder newer than the hidden lockfile",
                Box::new(move |p| ahead(p, "node_modules/b", 1)),
            ),
            (
                "deleted link",
                Box::new(|p| fs::remove_file(p.path("node_modules/a")).unwrap()),
            ),
            (
                "deleted bin",
                Box::new(|p| fs::remove_file(p.path("node_modules/.bin/b")).unwrap()),
            ),
            (
                "dangling bin",
                Box::new(|p| {
                    fs::remove_file(p.path("node_modules/.bin/b")).unwrap();
                    std::os::unix::fs::symlink("../b/gone.js", p.path("node_modules/.bin/b")).unwrap();
                }),
            ),
            (
                "deleted bin of a link",
                Box::new(|p| fs::remove_file(p.path("node_modules/.bin/a-cli")).unwrap()),
            ),
            (
                "nested folder left by an interrupted install",
                Box::new(|p| fs::create_dir(p.path("node_modules/.b.kite-nested-1-0")).unwrap()),
            ),
            (
                "npm-shrinkwrap.json",
                Box::new(|p| fs::write(p.path("npm-shrinkwrap.json"), "{}").unwrap()),
            ),
        ];
        for (name, mutate) in cases {
            let p = recorded("noop-miss", Project::options);
            mutate(&p);
            assert!(!hits(&p.options()), "{name}: taken");
        }
    }

    #[test]
    fn the_key_covers_settings_and_the_store() {
        let p = recorded("noop-key", Project::options);
        assert!(hits(&p.options()));
        let with = |f: &dyn Fn(&mut CiOptions)| {
            let mut o = p.options();
            f(&mut o);
            o
        };
        assert!(!hits(&with(&|o| o.omit.dev = true)));
        assert!(!hits(&with(&|o| o.omit.optional = true)));
        assert!(!hits(&with(&|o| o.omit.peer = true)));
        assert!(!hits(&with(&|o| o.ignore_scripts = false)));
        assert!(!hits(&with(&|o| o.store = o.store.join("other"))));
        assert!(!try_noop(&p.options(), "Config { save_exact: true }", Instant::now()).unwrap());
        assert!(hits(&p.options()));
    }

    #[test]
    fn the_key_covers_kite_variables_and_node_env() {
        let p = Project::new("noop-env");
        let o = p.options();
        let key_of = |vars: &[(&str, &str)]| {
            let env = vars.iter().map(|(k, v)| ((*k).into(), (*v).into())).collect::<Vec<_>>();
            key_with(&o, "", env.into_iter())
        };
        let base = key_of(&[("PATH", "/bin"), ("HOME", "/h")]);
        assert_eq!(base, key_of(&[("HOME", "/x")]));
        assert_eq!(base, key_of(&[("KITE_TIMING", "1")]));
        assert_ne!(base, key_of(&[("KITE_LINK_MODE", "copy")]));
        assert_ne!(base, key_of(&[("KITE_ANYTHING_NEW", "")]));
        assert_ne!(base, key_of(&[("NODE_ENV", "production")]));
        assert_ne!(key_of(&[("KITE_A", "1")]), key_of(&[("KITE_A", "2")]));
    }

    #[test]
    fn a_link_with_work_to_do_takes_the_slow_path() {
        let scripts = |p: &Project| CiOptions {
            ignore_scripts: false,
            ..p.options()
        };
        // A linked folder whose package.json has a `scripts` object.
        let with_scripts = |tag: &str| {
            let p = Project::new(tag);
            fs::write(
                p.path("a/package.json"),
                "{\"name\":\"a\",\"version\":\"1.0.0\",\"bin\":{\"a-cli\":\"cli.js\"},\"scripts\":{\"build\":\"x\"}}\n",
            )
            .unwrap();
            p
        };
        let p = record(with_scripts("noop-link"), "noop-link", scripts);
        assert!(hits(&scripts(&p)));
        // node-gyp's implicit install script for the linked folder.
        fs::write(p.path("a/binding.gyp"), "{}").unwrap();
        assert!(!hits(&scripts(&p)));
        // npm gives a link loaded from package-lock.json that build only
        // through its target's `scripts`: without them nothing would run.
        let plain = recorded("noop-link-plain", scripts);
        fs::write(plain.path("a/binding.gyp"), "{}").unwrap();
        assert!(hits(&scripts(&plain)));
        // With scripts ignored only `prepare` runs for links.
        let ignoring = record(with_scripts("noop-link-ignore"), "noop-link-ignore", Project::options);
        fs::write(ignoring.path("a/binding.gyp"), "{}").unwrap();
        assert!(hits(&ignoring.options()));
    }

    #[test]
    fn an_omitted_package_s_parent_folder_must_exist() {
        let omit_dev = |p: &Project| {
            let mut o = p.options();
            o.omit.dev = true;
            o
        };
        let p = recorded("noop-omit", omit_dev);
        assert!(p.path("node_modules/@s").is_dir());
        assert!(!p.path("node_modules/@s/d").exists());
        assert!(hits(&omit_dev(&p)));
        // Gone, with the hidden lockfile still newest: only this check sees it.
        fs::remove_dir(p.path("node_modules/@s")).unwrap();
        p.date_ahead("node_modules/.package-lock.json");
        assert!(!hits(&omit_dev(&p)));
        // The slow path makes it again, which is a change: nothing recorded.
        p.install_with(omit_dev(&p));
        assert!(p.path("node_modules/@s").is_dir());
        assert!(!state_path(&omit_dev(&p)).unwrap().0.exists());
    }

    #[test]
    fn other_installs_forget_the_state() {
        let p = recorded("noop-forget", Project::options);
        crate::install::ci(&p.options()).unwrap();
        assert!(!state_path(&p.options()).unwrap().0.exists());
        let p = recorded("noop-forget-change", Project::options);
        fs::remove_dir_all(p.path("node_modules/b")).unwrap();
        p.install();
        assert!(p.path("node_modules/b/cli.js").exists());
        assert!(!state_path(&p.options()).unwrap().0.exists());
        // The run after that one is a no-op again, and records.
        p.date_ahead("node_modules/.package-lock.json");
        p.install();
        assert!(hits(&p.options()));
    }

    #[test]
    fn reads_detect_a_file_that_changed_during_the_run() {
        let r = Reads::default();
        r.note(Path::new("/x"), Some(b"1"));
        r.note(Path::new("/x"), Some(b"1"));
        assert!(!r.files.lock().unwrap().conflict);
        r.note(Path::new("/x"), None);
        assert!(r.files.lock().unwrap().conflict);
    }

    #[test]
    fn ci_flags_are_reused_only_for_the_same_inputs() {
        let p = Project::new("ci-flags");
        let read = |rel: &str| fs::read(p.path(rel)).unwrap();
        let parse = || {
            let manifest = crate::install::Manifest::parse(
                &p.path("package.json"),
                &String::from_utf8(read("package.json")).unwrap(),
            )
            .unwrap();
            let lock =
                crate::lockfile::Lockfile::parse(&String::from_utf8(read("package-lock.json")).unwrap()).unwrap();
            (manifest, lock)
        };
        let (manifest, lock) = parse();
        let key = || ci_flags::key(&p.store, &p.dir, &read("package.json"), &read("package-lock.json")).unwrap();
        assert!(ci_flags::lookup(&key()).is_none());
        let (flags, reads, consulted) =
            crate::resolve::ci_ideal_build(&p.dir, manifest.map.clone(), &lock, &p.store).unwrap();
        assert!(!consulted);
        // The linked folder's package.json is among the files the build read.
        assert!(reads.files.lock().unwrap().seen.contains_key(&p.path("a/package.json")));
        assert_eq!(flags.get("node_modules/@s/d").map(|f| f.dev), Some(true));
        ci_flags::record(&key(), &flags, reads);
        assert_eq!(ci_flags::lookup(&key()), Some(flags.clone()));

        // A file the build read changes: a miss until it is back.
        let a = read("a/package.json");
        fs::write(p.path("a/package.json"), "{\"name\":\"a\",\"version\":\"1.0.1\"}\n").unwrap();
        assert!(ci_flags::lookup(&key()).is_none());
        fs::write(p.path("a/package.json"), &a).unwrap();
        assert_eq!(ci_flags::lookup(&key()), Some(flags.clone()));

        // package.json, the lockfile and the project path are in the key.
        let pkg = read("package.json");
        fs::write(p.path("package.json"), [&pkg[..], b" "].concat()).unwrap();
        assert!(ci_flags::lookup(&key()).is_none());
        fs::write(p.path("package.json"), &pkg).unwrap();
        let lock_bytes = read("package-lock.json");
        fs::write(p.path("package-lock.json"), [&lock_bytes[..], b" "].concat()).unwrap();
        assert!(ci_flags::lookup(&key()).is_none());
        fs::write(p.path("package-lock.json"), &lock_bytes).unwrap();
        let elsewhere = ci_flags::key(&p.store, &p.path("a"), &pkg, &lock_bytes).unwrap();
        assert!(ci_flags::lookup(&elsewhere).is_none());
        assert!(ci_flags::key(&p.store, Path::new("project"), &pkg, &lock_bytes).is_none());

        // A cut-short cache file is no cache.
        let k = key();
        let text = fs::read_to_string(&k.path).unwrap();
        fs::write(&k.path, text.replace("end\n", "")).unwrap();
        assert!(ci_flags::lookup(&k).is_none());

        // A run that saw a file change while it read is not recorded.
        fs::remove_file(&k.path).unwrap();
        let reads = Reads::default();
        reads.note(&p.path("a/package.json"), Some(b"1"));
        reads.note(&p.path("a/package.json"), Some(b"2"));
        ci_flags::record(&k, &flags, reads);
        assert!(ci_flags::lookup(&k).is_none());

        // Through the cached entry point the answer is the same either way.
        let (manifest, lock) = parse();
        let cached = |s: &Path| {
            crate::resolve::ci_ideal_flags_cached(&p.dir, &manifest.map, &pkg, &lock, &lock_bytes, s).unwrap()
        };
        assert_eq!(cached(&p.store), flags);
        assert_eq!(cached(&p.store), flags);
    }
}
