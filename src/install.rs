//! `kite ci`: install exactly what `package-lock.json` describes.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::Instant;

use serde_json::{Map, Value};

use crate::bins::{self, BinLinker};
use crate::collate;
use crate::graph::Graph;
use crate::integrity::Integrity;
use crate::json;
use crate::link;
use crate::lockfile::{Entry, Lockfile};
use crate::lockmeta;
use crate::platform::Platform;
use crate::pool;
use crate::scripts;
use crate::semver;
use crate::store::Store;

#[derive(Clone, Debug, Default)]
pub struct Omit {
    pub dev: bool,
    pub optional: bool,
    pub peer: bool,
}

impl Omit {
    pub fn excludes(&self, e: &Entry) -> bool {
        (e.dev && self.dev)
            || (e.optional && self.optional)
            || (e.dev_optional && self.dev && self.optional)
            || (e.peer && self.peer)
    }
}

#[derive(Clone)]
pub struct CiOptions {
    pub dir: PathBuf,
    pub omit: Omit,
    pub ignore_scripts: bool,
    pub store: PathBuf,
    pub jobs: usize,
    pub quiet: bool,
}

/// The process umask, read once: reading it means setting it, which must
/// not race with threads creating files.
pub fn current_umask() -> u32 {
    static UMASK: std::sync::OnceLock<u32> = std::sync::OnceLock::new();
    *UMASK.get_or_init(|| {
        // SAFETY: umask has no failure mode; it is set back immediately,
        // and the first call happens in main before any worker starts.
        unsafe {
            let old = libc::umask(0o022);
            libc::umask(old);
            old as u32
        }
    })
}

pub fn read_manifest(dir: &Path) -> Result<Map<String, Value>, String> {
    let path = dir.join("package.json");
    let text = fs::read_to_string(&path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    parse_manifest(&path, &text)
}

fn parse_manifest(path: &Path, text: &str) -> Result<Map<String, Value>, String> {
    match serde_json::from_str(text) {
        Ok(Value::Object(map)) => Ok(map),
        Ok(_) => Err(format!("{} is not a JSON object", path.display())),
        Err(e) => Err(format!("{}: invalid JSON: {e}", path.display())),
    }
}

/// The project's package.json, read once per run.
pub struct Manifest {
    pub map: Map<String, Value>,
    /// Its formatting, which the hidden lockfile copies.
    pub style: json::Style,
}

impl Manifest {
    pub fn read(dir: &Path) -> Result<Manifest, String> {
        let path = dir.join("package.json");
        let text = fs::read_to_string(&path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
        Manifest::parse(&path, &text)
    }

    pub fn parse(path: &Path, text: &str) -> Result<Manifest, String> {
        Ok(Manifest {
            map: parse_manifest(path, text)?,
            style: json::Style::detect(text),
        })
    }
}

/// What `reify` installs: package.json, the lockfile, and the dependency
/// flags npm ci's ideal tree computed for each of its locations (building
/// that tree is also what proved the lockfile in sync with package.json).
pub struct Input {
    pub manifest: Manifest,
    pub lock: Lockfile,
    pub ideal: HashMap<String, crate::resolve::NodeFlags>,
}

impl Input {
    /// npm ci's validation, with package.json and package-lock.json read once.
    pub fn validate(dir: &Path, store: &Path) -> Result<Input, String> {
        let read = |name: &str| -> Result<(PathBuf, String), String> {
            let path = dir.join(name);
            let text = fs::read_to_string(&path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
            Ok((path, text))
        };
        let (manifest_path, manifest_text) = read("package.json")?;
        let manifest = Manifest::parse(&manifest_path, &manifest_text)?;
        let (lock_path, lock_text) = read("package-lock.json")?;
        let lock = Lockfile::parse(&lock_text).map_err(|e| format!("{}: {e}", lock_path.display()))?;
        lock.root().ok_or("lockfile has no root entry (\"\")")?;
        let ideal = crate::resolve::ci_ideal_flags_cached(
            dir,
            &manifest.map,
            manifest_text.as_bytes(),
            &lock,
            lock_text.as_bytes(),
            store,
        )?;
        Ok(Input { manifest, lock, ideal })
    }
}

/// The lockfile `npm install` started from. It supplies integrity for
/// installed packages when the hidden lockfile cannot be trusted.
#[derive(Clone, Copy)]
pub enum Previous<'a> {
    None,
    /// The lockfile being installed is the one the run started from.
    Same,
    Old(&'a Lockfile),
}

struct Plan {
    /// Indexes of entries placed in a node_modules folder, in lockfile order.
    install: Vec<usize>,
    /// Entries that end up in the tree (installed plus link targets).
    present: HashSet<usize>,
    /// Entries in the lockfile that are not installed (omitted or skipped).
    skipped: Vec<usize>,
}

/// The node version that `node` on PATH reports, for engines checks.
fn node_version() -> Option<semver::Version> {
    crate::resolve::node_version()
}

fn engines_ok(e: &Entry, node: &mut Option<Option<semver::Version>>) -> bool {
    // npm checks engines.npm against its own version too.
    if let Some(npm) = e.raw.get("engines").and_then(|v| v.get("npm")).and_then(Value::as_str) {
        let ok = match (
            semver::Range::parse(npm),
            semver::Version::parse(crate::resolve::NPM_VERSION),
        ) {
            (Some(r), Some(v)) => r.satisfies_including_prerelease(&v),
            _ => false,
        };
        if !ok {
            return false;
        }
    }
    let Some(range) = e.raw.get("engines").and_then(|v| v.get("node")).and_then(Value::as_str) else {
        return true;
    };
    let version = node.get_or_insert_with(node_version);
    match (version, semver::Range::parse(range)) {
        (Some(v), Some(r)) => r.satisfies_including_prerelease(v),
        // npm-install-checks treats an unparseable range as unsatisfied;
        // an unknown node version cannot be checked, so it passes.
        (Some(_), None) => false,
        (None, _) => true,
    }
}

fn plan(lock: &Lockfile, omit: &Omit, platform: &Platform) -> Result<Plan, String> {
    let entries = &lock.entries;
    let graph = Graph::build(entries);
    let mut skipped = vec![false; entries.len()];
    // reify.js #addOmitsToTrashList: only nodes whose top is the project
    // root are filtered, so a link target's own dependencies always stay.
    for (i, e) in entries.iter().enumerate() {
        if e.path.starts_with("node_modules/") && omit.excludes(e) {
            skipped[i] = true;
        }
    }
    let mut node: Option<Option<semver::Version>> = None;
    for (i, e) in entries.iter().enumerate() {
        if e.is_root() || skipped[i] || e.link || !e.in_node_modules() {
            continue;
        }
        let platform_ok = platform.accepts(&e.os, &e.cpu, &e.libc);
        if !e.optional {
            // build-ideal-tree #checkEngineAndPlatform throws for these.
            if !platform_ok {
                return Err(format!(
                    "EBADPLATFORM: {} is for os {:?} cpu {:?}, but this machine is {} {}",
                    e.path, e.os, e.cpu, platform.os, platform.cpu
                ));
            }
            continue;
        }
        if platform_ok && engines_ok(e, &mut node) {
            continue;
        }
        for j in graph.optional_set(i) {
            skipped[j] = true;
        }
    }
    let mut install = Vec::new();
    let mut present = HashSet::new();
    let mut skipped_list = Vec::new();
    for (i, e) in entries.iter().enumerate() {
        if e.is_root() {
            continue;
        }
        if skipped[i] {
            skipped_list.push(i);
            continue;
        }
        present.insert(i);
        if e.in_node_modules() {
            install.push(i);
        }
    }
    Ok(Plan {
        install,
        present,
        skipped: skipped_list,
    })
}

fn depth(path: &str) -> usize {
    path.matches("node_modules/").count()
}

fn remove_contents(dir: &Path) -> io::Result<()> {
    let read = match fs::read_dir(dir) {
        Ok(r) => r,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    for entry in read {
        let entry = entry?;
        let path = entry.path();
        if entry.file_type()?.is_dir() {
            remove_dir_tree(&path)?;
        } else {
            fs::remove_file(&path)?;
        }
    }
    Ok(())
}

fn sort_nodes(lock: &Lockfile, indexes: &mut [usize]) {
    // rebuild.js sortNodes: depth, then ICU 'en' order of the path.
    indexes.sort_by(|&a, &b| {
        let (pa, pb) = (&lock.entries[a].path, &lock.entries[b].path);
        depth(pa).cmp(&depth(pb)).then_with(|| collate::compare(pa, pb))
    });
}

/// rebuild.js: what a package's build scripts learn about its node (the
/// link target, for a link). A folder has no resolved or integrity, which
/// Node passes on as "null".
fn node_env(e: &Entry) -> Vec<(String, String)> {
    let flag = |b: bool| if b { "1".to_string() } else { String::new() };
    let or_null = |v: &Option<String>| v.clone().unwrap_or_else(|| "null".into());
    vec![
        ("npm_package_resolved".into(), or_null(&e.resolved)),
        ("npm_package_integrity".into(), or_null(&e.integrity)),
        ("npm_package_optional".into(), flag(e.optional)),
        ("npm_package_dev".into(), flag(e.dev)),
        ("npm_package_peer".into(), flag(e.peer)),
        ("npm_package_dev_optional".into(), flag(e.dev_optional)),
    ]
}

fn link_target<'a>(lock: &'a Lockfile, e: &Entry) -> Option<&'a Entry> {
    let target = e.resolved.as_deref()?;
    lock.entries.iter().find(|t| t.path == target)
}

/// How many downloads run at once: KITE_NETWORK_CONCURRENCY, default 64.
pub fn network_concurrency() -> Result<usize, String> {
    match std::env::var("KITE_NETWORK_CONCURRENCY") {
        Ok(v) => match v.parse::<usize>() {
            Ok(n) if n > 0 => Ok(n),
            _ => Err(format!("KITE_NETWORK_CONCURRENCY={v:?} is not a positive number")),
        },
        Err(_) => Ok(64),
    }
}

/// How `reify` treats an existing node_modules.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// `npm ci`: empty node_modules and install everything.
    Clean,
    /// `npm install`: diff the installed tree against the lockfile and only
    /// add, change or remove what differs. `root_scripts` runs the root's
    /// install lifecycle, as `npm install` with no package arguments does.
    Incremental { root_scripts: bool, command: &'static str },
}

pub fn ci(opts: &CiOptions) -> Result<(), String> {
    crate::fastpath::forget(opts);
    let input = Input::validate(&opts.dir, &opts.store)?;
    reify(opts, Mode::Clean, input, Previous::None)?;
    Ok(())
}

/// The root's install lifecycle, as `npm install` runs it.
pub const ROOT_INSTALL_SCRIPTS: &[&str] = &[
    "preinstall",
    "install",
    "postinstall",
    "prepublish",
    "preprepare",
    "prepare",
    "postprepare",
];

static ASIDE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Removes nested folders an interrupted install set aside
/// (`.<name>.kite-nested-*` next to a package). Returns whether it found any.
fn sweep_aside_leftovers(dir: &Path, local_roots: &[String]) -> bool {
    let mut found = false;
    let mut folders: Vec<PathBuf> = vec![dir.join("node_modules")];
    folders.extend(local_roots.iter().map(|r| dir.join(r).join("node_modules")));
    while let Some(folder) = folders.pop() {
        let Ok(entries) = fs::read_dir(&folder) else { continue };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            let Ok(ft) = entry.file_type() else { continue };
            if !ft.is_dir() {
                continue;
            }
            if name.starts_with('.') && name.contains(".kite-nested-") {
                found = true;
                let _ = fs::remove_dir_all(entry.path());
            } else if name.starts_with('@') {
                folders.push(entry.path());
            } else if !name.starts_with('.') {
                folders.push(entry.path().join("node_modules"));
            }
        }
    }
    found
}

/// A linked folder's package.json, noting what was read for the no-op check.
fn read_project_manifest(reads: &crate::fastpath::Reads, dir: &Path) -> Result<Map<String, Value>, String> {
    let path = dir.join("package.json");
    let bytes = reads
        .read(&path)
        .map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    let text = String::from_utf8(bytes)
        .map_err(|_| format!("cannot read {}: stream did not contain valid UTF-8", path.display()))?;
    parse_manifest(&path, &text)
}

/// The links rebuild.js runs on an install, with their package.json read:
/// for `npm install` this includes the unchanged links from the project
/// root, so they run on every install, including a no-op.
pub struct LinkRebuild<'a> {
    dir: &'a Path,
    reads: &'a crate::fastpath::Reads,
    links: Vec<crate::fastpath::RebuiltLink>,
    nodes: Vec<scripts::ScriptNode>,
}

impl<'a> LinkRebuild<'a> {
    /// `links` in rebuild.js order; `indexes` are what failures report.
    /// `extra` gives, per link, the environment its scripts get from the
    /// target's node and whether npm creates the link in this run (no
    /// lockfile entry before); a link without one gets neither, as on a
    /// repeated install of the same lockfile.
    pub fn prepare(
        dir: &'a Path,
        links: &[crate::fastpath::RebuiltLink],
        indexes: &[usize],
        extra: &[(Vec<(String, String)>, bool)],
        reads: &'a crate::fastpath::Reads,
    ) -> Result<LinkRebuild<'a>, String> {
        let mut nodes = Vec::new();
        for (n, (l, &index)) in links.iter().zip(indexes).enumerate() {
            let cwd = dir.join(&l.target);
            let package = read_project_manifest(reads, &cwd)?;
            let (extra_env, new_link) = extra.get(n).cloned().unwrap_or_default();
            // npm's implicit node-gyp build reaches a link loaded from
            // package-lock.json only through the target's own `scripts`; a
            // link npm creates itself (no lockfile, or a new link) shares them.
            let implicit_gyp = new_link || package.contains_key("scripts");
            nodes.push(scripts::ScriptNode {
                index,
                location: l.location.clone(),
                cwd,
                package,
                extra_env,
                optional: l.optional,
                implicit_gyp,
            });
        }
        Ok(LinkRebuild {
            dir,
            reads,
            links: links.to_vec(),
            nodes,
        })
    }

    fn events(ignore_scripts: bool) -> &'static [&'static str] {
        // rebuild.js runs `prepare` for links even with --ignore-scripts.
        if ignore_scripts {
            &["prepare"]
        } else {
            &["preinstall", "prepare", "install", "postinstall"]
        }
    }

    fn bins(&self, link: &crate::fastpath::RebuiltLink) -> Vec<(String, String)> {
        match read_project_manifest(self.reads, &self.dir.join(&link.target)) {
            Ok(pkg) => bins::normalize(pkg.get("name").and_then(Value::as_str), pkg.get("bin")),
            Err(_) => Vec::new(),
        }
    }

    /// Whether `run` would do nothing: no script to run, and every bin
    /// already linked.
    pub fn idle(&self, ignore_scripts: bool) -> bool {
        let events = Self::events(ignore_scripts);
        let no_scripts = self.nodes.iter().all(|n| events.iter().all(|e| n.script(e).is_none()));
        let linker = BinLinker::new(self.dir, current_umask());
        no_scripts && self.links.iter().all(|l| linker.is_linked(&l.location, &self.bins(l)))
    }

    /// Runs the scripts and links the bins, as rebuild.js does for links.
    /// Returns the optional links whose script failed, and whether any
    /// script ran.
    pub fn run(
        self,
        linker: &mut BinLinker,
        ctx: &scripts::Context,
        ignore_scripts: bool,
    ) -> Result<(Vec<usize>, bool), String> {
        let ran = |event: &str| self.nodes.iter().any(|n| n.script(event).is_some());
        let any_ran = Self::events(ignore_scripts).iter().any(|e| ran(e));
        let mut failed = Vec::new();
        if !ignore_scripts {
            failed.extend(scripts::run_phase(&self.nodes, "preinstall", ctx)?);
        }
        failed.extend(scripts::run_phase(&self.nodes, "prepare", ctx)?);
        for l in &self.links {
            // Read again: `prepare` may have built what the bins point at.
            linker
                .link(&l.location, &self.bins(l))
                .map_err(|err| format!("linking bins of {}: {err}", l.location))?;
        }
        if !ignore_scripts {
            failed.extend(scripts::run_phase(&self.nodes, "install", ctx)?);
            failed.extend(scripts::run_phase(&self.nodes, "postinstall", ctx)?);
        }
        Ok((failed, any_ran))
    }
}

/// What is installed at a location, from the hidden lockfile or the disk.
#[derive(Clone, Debug, Default)]
struct Actual {
    version: Option<String>,
    integrity: Option<String>,
    resolved: Option<String>,
    /// The link target, relative to the project, for a symlinked package.
    link: Option<String>,
    bins: Vec<(String, String)>,
}

/// arborist loadActual: the hidden lockfile when nothing in node_modules is
/// newer than it, otherwise each installed package's package.json (which
/// carries no integrity, so those packages count as changed). Also returns
/// the hidden lockfile's text when it was trusted.
fn load_actual(
    dir: &Path,
    local_roots: &[String],
    previous: Option<&Lockfile>,
) -> (HashMap<String, Actual>, Option<String>) {
    let nm = dir.join("node_modules");
    let hidden = nm.join(".package-lock.json");
    if let Some((h, text)) = crate::resolve::hidden_lockfile_load(dir, &hidden) {
        let actual = h
            .entries
            .iter()
            .filter(|e| !e.is_root())
            .map(|e| {
                let name = e.raw.get("name").and_then(Value::as_str).unwrap_or(e.location_name());
                (
                    e.path.clone(),
                    Actual {
                        version: e.version.clone(),
                        integrity: e.integrity.clone(),
                        resolved: e.resolved.clone(),
                        link: if e.link { e.resolved.clone() } else { None },
                        bins: bins::normalize(Some(name), e.raw.get("bin")),
                    },
                )
            })
            .collect();
        return (actual, Some(text));
    }
    // loadActual reaches a project folder only through a link on disk; with
    // the link gone, that folder's node_modules is not part of the tree.
    let mut out = HashMap::new();
    scan_node_modules(dir, "", &mut out);
    let mut walked: HashSet<String> = HashSet::new();
    loop {
        let next: Vec<String> = out
            .values()
            .filter_map(|a| a.link.clone())
            .filter(|t| local_roots.contains(t) && !walked.contains(t))
            .collect();
        if next.is_empty() {
            break;
        }
        for target in next {
            if walked.insert(target.clone()) {
                scan_node_modules(dir, &target, &mut out);
            }
        }
    }
    // Shrinkwrap.add: package-lock.json supplies resolved and integrity for
    // each installed package whose version matches, so only packages that
    // really differ count as changed.
    if let Some(prev) = previous {
        let by_loc: HashMap<&str, &Entry> = prev.entries.iter().map(|e| (e.path.as_str(), e)).collect();
        for (loc, a) in out.iter_mut() {
            if let Some(e) = by_loc.get(loc.as_str())
                && a.link.is_none()
                && a.version.is_some()
                && a.version == e.version
            {
                a.integrity = e.integrity.clone();
                a.resolved = e.resolved.clone();
            }
        }
    }
    (out, None)
}

fn scan_node_modules(dir: &Path, owner: &str, out: &mut HashMap<String, Actual>) {
    let nm_rel = if owner.is_empty() {
        "node_modules".to_string()
    } else {
        format!("{owner}/node_modules")
    };
    let Ok(entries) = fs::read_dir(dir.join(&nm_rel)) else {
        return;
    };
    let mut names: Vec<String> = Vec::new();
    for e in entries.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') {
            continue;
        }
        if name.starts_with('@') {
            // A symlinked scope is someone else's folder; never walk into it.
            if fs::symlink_metadata(e.path()).map(|m| !m.is_dir()).unwrap_or(true) {
                continue;
            }
            if let Ok(scoped) = fs::read_dir(e.path()) {
                for s in scoped.flatten() {
                    names.push(format!("{name}/{}", s.file_name().to_string_lossy()));
                }
            }
        } else {
            names.push(name);
        }
    }
    for name in names {
        let loc = format!("{nm_rel}/{name}");
        let path = dir.join(&loc);
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.is_symlink() {
            let target = fs::canonicalize(&path).ok().and_then(|t| {
                t.strip_prefix(fs::canonicalize(dir).ok()?)
                    .ok()
                    .map(|r| r.to_string_lossy().into_owned())
            });
            out.insert(
                loc,
                Actual {
                    link: target,
                    ..Default::default()
                },
            );
            continue;
        }
        // loadActual makes a node of whatever is there, so a folder with no
        // usable package.json, or a file, is extraneous and npm removes it.
        let Ok(pkg) = read_manifest(&path) else {
            out.insert(loc.clone(), Actual::default());
            if meta.is_dir() {
                scan_node_modules(dir, &loc, out);
            }
            continue;
        };
        let pname = pkg.get("name").and_then(Value::as_str).map(str::to_string);
        out.insert(
            loc.clone(),
            Actual {
                version: pkg.get("version").and_then(Value::as_str).map(str::to_string),
                bins: bins::normalize(pname.as_deref().or(Some(lockfile_name(&loc))), pkg.get("bin")),
                ..Default::default()
            },
        );
        scan_node_modules(dir, &loc, out);
    }
}

/// A location inside some node_modules folder (never a project folder).
fn in_node_modules(loc: &str) -> bool {
    let parts: Vec<&str> = loc.split('/').collect();
    !loc.is_empty()
        && !parts.iter().any(|p| p.is_empty() || *p == "." || *p == "..")
        && parts.iter().rev().skip(1).take(2).any(|p| *p == "node_modules")
}

fn lockfile_name(loc: &str) -> &str {
    crate::lockfile::location_name(loc)
}

/// arborist diff.js getAction: whether an installed package can stay.
fn unchanged(dir: &Path, e: &Entry, actual: &Actual, bins: &[(String, String)]) -> bool {
    if e.link {
        return actual.link.as_deref() == e.resolved.as_deref();
    }
    if actual.link.is_some() || actual.version != e.version {
        return false;
    }
    let bins_exist = match bins::node_modules_of(&e.path) {
        Some(nm) => bins
            .iter()
            // existsSync follows the link: a dangling bin counts as missing.
            .all(|(name, _)| fs::metadata(dir.join(nm).join(".bin").join(name)).is_ok()),
        None => true,
    };
    if !bins_exist {
        return false;
    }
    match (&e.integrity, &actual.integrity) {
        (None, None) => e.resolved.is_none() && actual.resolved.is_none() || e.resolved == actual.resolved,
        (Some(want), Some(have)) => match (Integrity::parse(want), Integrity::parse(have)) {
            (Ok(w), Ok(h)) => w == h,
            _ => false,
        },
        _ => false,
    }
}

/// Applies npm ci's ideal tree (from `ci_ideal_flags`, which already
/// refused a lockfile out of sync with the root manifest) to the lockfile,
/// and refuses entries kite cannot install.
fn check_lockfile(lock: &mut Lockfile, ideal: &HashMap<String, crate::resolve::NodeFlags>) -> Result<(), String> {
    // Extraneous lockfile entries are pruned from the ideal tree, so they
    // are not installed. (`Previous::Same` does not need them either: a
    // package installed at such a location goes, whatever its integrity.)
    lock.entries.retain(|e| e.is_root() || ideal.contains_key(&e.path));
    for e in &mut lock.entries {
        if let Some(f) = ideal.get(&e.path) {
            e.dev = f.dev;
            e.optional = f.optional;
            e.dev_optional = f.dev_optional;
            e.peer = f.peer;
        }
    }
    for e in &lock.entries {
        if e.is_root() || !e.in_node_modules() || e.link {
            continue;
        }
        if e.in_bundle || e.has_shrinkwrap {
            return Err(format!(
                "{}: bundled dependencies and npm-shrinkwrap.json are not supported",
                e.path
            ));
        }
        let resolved = e
            .resolved
            .as_deref()
            .ok_or_else(|| format!("{}: no resolved URL", e.path))?;
        crate::fetch::check_registry_url(resolved).map_err(|m| format!("{}: {m}", e.path))?;
        if e.integrity.is_none() {
            return Err(format!("{}: no integrity in the lockfile", e.path));
        }
    }
    for e in &lock.entries {
        if e.link && link_target(lock, e).is_none() {
            return Err(format!(
                "{}: link target {:?} is not in the lockfile",
                e.path, e.resolved
            ));
        }
    }
    Ok(())
}

/// `kite fetch`: fills the store with every package `kite ci` would
/// install from `package-lock.json` on this platform, and writes nothing
/// in the project, so an image layer that depends on the lockfile alone
/// can hold the downloads. The lockfile is checked as `kite ci` checks it,
/// against package.json when it is there and otherwise against the
/// lockfile's own root entry, which npm writes from package.json.
pub fn fetch(dir: &Path, store_root: &Path, omit: &Omit, quiet: bool) -> Result<(), String> {
    let started = Instant::now();
    let network_concurrency = network_concurrency()?;
    let mut lock = Lockfile::read(&dir.join("package-lock.json"))?;
    let root = lock.root().ok_or("lockfile has no root entry (\"\")")?.raw.clone();
    let ideal = if dir.join("package.json").exists() {
        crate::resolve::ci_ideal_flags(dir, &read_manifest(dir)?, &lock, store_root)?
    } else {
        crate::resolve::ci_ideal_flags_for(dir, root, &lock, store_root)?
    };
    check_lockfile(&mut lock, &ideal)?;
    let plan = plan(&lock, omit, &Platform::current())?;
    let mut unique: Vec<(Integrity, String)> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for &i in &plan.install {
        let e = &lock.entries[i];
        if e.link {
            continue;
        }
        let integrity =
            Integrity::parse(e.integrity.as_deref().unwrap_or_default()).map_err(|m| format!("{}: {m}", e.path))?;
        if seen.insert(integrity.store_key()) {
            unique.push((integrity, e.resolved.clone().unwrap_or_default()));
        }
    }
    let store = Store::new(store_root.to_path_buf(), current_umask());
    let downloaded = pool::map(&unique, network_concurrency, |(integrity, url)| {
        store.ensure(integrity, url).map(|p| p.downloaded)
    })?;
    if !quiet {
        eprintln!(
            "kite: {} packages in the store ({} downloaded) in {:.2}s",
            downloaded.len(),
            downloaded.iter().filter(|d| **d).count(),
            started.elapsed().as_secs_f64()
        );
    }
    Ok(())
}

/// Installs `input`. For `npm install` that found nothing to do, returns
/// what it observed for the no-op check.
pub fn reify(
    opts: &CiOptions,
    mode: Mode,
    input: Input,
    previous: Previous,
) -> Result<Option<crate::fastpath::Observed>, String> {
    let started = Instant::now();
    // Configuration errors must surface before node_modules is touched.
    let network_concurrency = network_concurrency()?;
    let link_mode = crate::link_policy::from_env()?;
    let timing = std::env::var_os("KITE_TIMING").is_some();
    let mut last = Instant::now();
    let mut mark = |label: &str| {
        if timing {
            eprintln!("kite: {label:<14} {:>7.1} ms", last.elapsed().as_secs_f64() * 1000.0);
            last = Instant::now();
        }
    };
    let dir = &opts.dir;
    let Input {
        manifest,
        mut lock,
        ideal,
    } = input;
    lock.root().ok_or("lockfile has no root entry (\"\")")?;
    check_lockfile(&mut lock, &ideal)?;

    mark("validate");
    let platform = Platform::current();
    let umask = current_umask();
    let mut plan = plan(&lock, &opts.omit, &platform)?;
    let store = Store::new(opts.store.clone(), umask);
    let policy = crate::link_policy::Policy::decide(link_mode, &opts.store, &dir.join("node_modules"), opts.quiet);
    // Linked folders' package.json files this run reads, for the no-op check.
    let reads = crate::fastpath::Reads::default();

    let bins_of = |e: &Entry| -> Vec<(String, String)> {
        if e.link {
            match link_target(&lock, e).and_then(|t| read_project_manifest(&reads, &dir.join(&t.path)).ok()) {
                Some(pkg) => bins::normalize(pkg.get("name").and_then(Value::as_str), pkg.get("bin")),
                None => Vec::new(),
            }
        } else {
            bins::normalize(
                Some(e.raw.get("name").and_then(Value::as_str).unwrap_or(e.location_name())),
                e.raw.get("bin"),
            )
        }
    };

    // The packages to (re)place: everything for ci, only what differs from
    // the installed tree for install.
    // Packages removed from node_modules, and those of them npm's diff
    // counts as removals (an omitted package is not).
    let (mut removed, mut diff_removed) = (0usize, 0usize);
    // Packages to remove after every download succeeded, with their bins.
    let mut gone: Vec<(String, Vec<(String, String)>)> = Vec::new();
    // The bins each replaced package had before, removed when it is placed.
    let mut old_bins: HashMap<String, Vec<(String, String)>> = HashMap::new();
    let in_lockfile: HashSet<&str> = lock.entries.iter().map(|e| e.path.as_str()).collect();
    // The hidden lockfile's text, when it described node_modules at the start.
    let mut hidden_before: Option<String> = None;
    let mut swept = false;
    let changed: HashSet<usize> = match mode {
        Mode::Clean => plan.install.iter().copied().collect(),
        Mode::Incremental { .. } => {
            let local_roots: Vec<String> = lock
                .entries
                .iter()
                .filter(|e| !e.is_root() && !e.in_node_modules() && !e.link)
                .map(|e| e.path.clone())
                .collect();
            swept = sweep_aside_leftovers(dir, &local_roots);
            let previous = match previous {
                Previous::None => None,
                Previous::Same => Some(&lock),
                Previous::Old(l) => Some(l),
            };
            let (actual, hidden_text) = load_actual(dir, &local_roots, previous);
            hidden_before = hidden_text;
            let wanted: HashSet<&str> = plan.install.iter().map(|&i| lock.entries[i].path.as_str()).collect();
            // Installed but no longer wanted, shallowest first. Only packages
            // inside a node_modules folder are ever removed; link targets are
            // the project's own source folders.
            let mut unwanted: Vec<&String> = actual
                .keys()
                .filter(|loc| in_node_modules(loc) && !wanted.contains(loc.as_str()))
                .collect();
            unwanted.sort_by_key(|loc| depth(loc));
            for loc in unwanted {
                removed += 1;
                if !in_lockfile.contains(loc.as_str()) {
                    diff_removed += 1;
                }
                gone.push((loc.clone(), actual[loc].bins.clone()));
            }
            for &i in &plan.install {
                let e = &lock.entries[i];
                if let Some(a) = actual.get(&e.path) {
                    old_bins.insert(e.path.clone(), a.bins.clone());
                }
            }
            plan.install
                .iter()
                .copied()
                .filter(|&i| {
                    let e = &lock.entries[i];
                    match actual.get(&e.path) {
                        Some(a) => !unchanged(dir, e, a, &bins_of(e)),
                        None => true,
                    }
                })
                .collect()
        }
    };

    // Every package to fetch, by integrity.
    let mut unique: Vec<(Integrity, String)> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut integrity_of: HashMap<usize, Integrity> = HashMap::new();
    for &i in plan.install.iter().filter(|i| changed.contains(i)) {
        let e = &lock.entries[i];
        if e.link {
            continue;
        }
        let integrity =
            Integrity::parse(e.integrity.as_deref().unwrap_or_default()).map_err(|m| format!("{}: {m}", e.path))?;
        if seen.insert(integrity.store_key()) {
            unique.push((integrity.clone(), e.resolved.clone().unwrap_or_default()));
        }
        integrity_of.insert(i, integrity);
    }
    // npm ci empties the root node_modules (keeping the folder itself)
    // once the lockfile is validated. Link targets' node_modules are not
    // emptied; their packages are replaced one by one.
    let root_nm = dir.join("node_modules");
    if mode == Mode::Clean {
        remove_contents(&root_nm).map_err(|e| format!("removing {}: {e}", root_nm.display()))?;
    }
    link::mkdirp(&root_nm, umask).map_err(|e| format!("{}: {e}", root_nm.display()))?;

    // reify's sparse tree creates every package folder before omitted and
    // skipped ones are trashed, so their parent folders (such as an empty
    // scope) remain. Creating one again changes node_modules.
    let mut made_dirs = false;
    let mut skipped_parents: Vec<String> = Vec::new();
    let mut skipped_set: HashSet<&str> = HashSet::new();
    for &i in &plan.skipped {
        skipped_set.insert(lock.entries[i].path.as_str());
    }
    for &i in &plan.skipped {
        let e = &lock.entries[i];
        if !e.in_node_modules() || e.link {
            continue;
        }
        let mut ancestor = crate::graph::parent_location(&e.path);
        let mut buried = false;
        while let Some(a) = ancestor {
            if skipped_set.contains(a) {
                buried = true;
                break;
            }
            ancestor = crate::graph::parent_location(a);
        }
        if buried {
            continue;
        }
        if let Some(parent) = Path::new(&e.path).parent() {
            skipped_parents.push(parent.to_string_lossy().into_owned());
            let parent = dir.join(parent);
            made_dirs |= !parent.is_dir();
            link::mkdirp(&parent, umask).map_err(|err| format!("{}: {err}", parent.display()))?;
        }
    }
    mark("clear");

    // Build: rebuild.js runs registry dependencies first, then links.
    let ctx = scripts::Context {
        command: match mode {
            Mode::Clean => "ci",
            Mode::Incremental { command, .. } => command,
        },
        node_env_production: opts.omit.dev,
    };
    let mut linker = BinLinker::new(dir, umask);
    // node_modules/.package-lock.json depends only on the lockfile, the plan
    // and the linked folders' package.json files (which arborist reads
    // before reify too), so its text is built on another thread while
    // packages are placed and linked. It is written last: it must stay the
    // newest thing in node_modules.
    let (outcome, early_hidden_text) = std::thread::scope(|scope| {
        let background = scope.spawn(|| hidden_lockfile_text(dir, &lock, &plan, &manifest.style, &reads));
        let outcome = (|| -> Result<(usize, Vec<usize>, bool, Vec<crate::fastpath::RebuiltLink>), String> {
            // `ci` just emptied the root node_modules, so nothing is at a package
            // location directly inside it until this run places it there: no
            // lookups, removals or bin unlinks are needed. Not where two locations
            // differ only in case (one folder on a case-insensitive filesystem),
            // not for links, and not for nested locations, which are inside a
            // package folder this run just filled.
            let fresh_tree = mode == Mode::Clean && {
                let mut lower = HashSet::new();
                plan.install
                    .iter()
                    .all(|&i| lower.insert(lock.entries[i].path.to_lowercase()))
            };
            let place = |i: usize, pkg: Option<&crate::store::StoredPackage>| -> Result<(), String> {
                let e = &lock.entries[i];
                let dest = dir.join(&e.path);
                let fresh = fresh_tree && !e.link && depth(&e.path) == 1 && e.path.starts_with("node_modules/");
                if let Some(parent) = dest.parent()
                    && !(fresh && parent == root_nm)
                {
                    link::mkdirp(parent, umask).map_err(|err| format!("{}: {err}", parent.display()))?;
                }
                // A replaced package keeps its nested node_modules (unchanged
                // children stay, as arborist moves retired unchanged nodes back).
                // Only a real package folder qualifies: through a symlinked package
                // the path would reach the link target's own node_modules.
                let nested = dest.join("node_modules");
                let is_real_dir = !fresh && fs::symlink_metadata(&dest).is_ok_and(|m| m.is_dir());
                let mut kept = None;
                let mut kept_in_place = false;
                if !e.link && is_real_dir && fs::symlink_metadata(&nested).is_ok_and(|m| m.is_dir()) {
                    let aside = dest.with_file_name(format!(
                        ".{}.kite-nested-{}-{}",
                        dest.file_name().and_then(|n| n.to_str()).unwrap_or("pkg"),
                        std::process::id(),
                        ASIDE.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
                    ));
                    match fs::rename(&nested, &aside) {
                        Ok(()) => kept = Some(aside),
                        // overlayfs without redirect_dir (Docker's containerd image
                        // store) cannot move a folder from a lower image layer, so the
                        // children stay where they are and only the rest is replaced.
                        Err(err) if err.kind() == io::ErrorKind::CrossesDevices => kept_in_place = true,
                        Err(err) => return Err(format!("{}: {err}", nested.display())),
                    }
                }
                let replace = || -> Result<(), String> {
                    if kept_in_place {
                        remove_contents_except(&dest, "node_modules")
                            .map_err(|err| format!("{}: {err}", dest.display()))?;
                    } else if !fresh {
                        remove_path(&dest).map_err(|err| format!("{}: {err}", dest.display()))?;
                    }
                    // The old version's bin links and the new one's are recreated,
                    // so targets are made executable again and dropped bins vanish.
                    if !fresh && let Some(nm) = bins::node_modules_of(&e.path) {
                        let old = old_bins.get(&e.path).cloned().unwrap_or_default();
                        for (name, _) in bins_of(e).into_iter().chain(old) {
                            let _ = fs::remove_file(dir.join(nm).join(".bin").join(name));
                        }
                    }
                    if e.link {
                        let target_abs = dir.join(e.resolved.as_deref().unwrap_or_default());
                        let rel = relative_path(dest.parent().unwrap_or(dir), &target_abs);
                        return std::os::unix::fs::symlink(&rel, &dest)
                            .map_err(|err| format!("{}: {err}", dest.display()));
                    }
                    let pkg = pkg.expect("registry packages are stored before placing");
                    let how = policy.for_entry(pkg.downloaded);
                    link::materialize(&pkg.dir, &pkg.files, &dest, umask, e.has_install_script, how, &|| {
                        crate::store::mark_linked(&pkg.dir)
                    })
                    .map_err(|err| format!("{}: {err}", e.path))
                };
                let result = replace();
                // Put the kept children back whatever happened above.
                if let Some(aside) = &kept {
                    if !dest.is_dir() {
                        let _ = fs::create_dir_all(&dest);
                    }
                    if let Err(err) = fs::rename(aside, &nested) {
                        return Err(format!(
                            "{}: could not restore {} ({err}); it is at {} until the next install",
                            e.path,
                            nested.display(),
                            aside.display()
                        ));
                    }
                }
                result
            };

            // Download, verify and store each package; a package directly under a
            // node_modules root is placed as soon as its store entry exists, while
            // nested ones wait for their parents.
            let mut locations: HashMap<String, Vec<usize>> = HashMap::new();
            for (&i, integrity) in &integrity_of {
                locations.entry(integrity.store_key()).or_default().push(i);
            }
            // Downloads wait on the network, not the CPU: keep many in flight
            // regardless of core count (KITE_NETWORK_CONCURRENCY overrides).
            let fetch_jobs = network_concurrency;
            let stored = pool::map(&unique, fetch_jobs, |(integrity, url)| {
                let key = integrity.store_key();
                let pkg = store.ensure(integrity, url)?;
                for &i in locations.get(&key).map(Vec::as_slice).unwrap_or_default() {
                    if depth(&lock.entries[i].path) == 1 && changed.contains(&i) {
                        place(i, Some(&pkg))?;
                    }
                }
                Ok::<_, String>((key, pkg))
            })?;
            if timing {
                use std::sync::atomic::Ordering::Relaxed;
                eprintln!(
                    "kite:   (thread time: download+unpack {} ms, {} MB, {} store entries replaced)",
                    crate::store::DOWNLOAD_US.load(Relaxed) / 1000,
                    crate::store::BYTES.load(Relaxed) / 1_000_000,
                    crate::store::TAMPERED.load(Relaxed)
                );
            }
            mark("fetch+store");
            let downloaded = stored.iter().filter(|(_, p)| p.downloaded).count();
            let stored: HashMap<String, crate::store::StoredPackage> = stored.into_iter().collect();

            // Downloads succeeded: remove what is no longer wanted. On a
            // case-insensitive filesystem an unwanted `node_modules/FOO` can be the
            // same folder as a wanted `node_modules/foo` that was just placed; that
            // one stays.
            let wanted_by_case: HashMap<String, Vec<&str>> = plan.install.iter().fold(HashMap::new(), |mut m, &i| {
                let loc = lock.entries[i].path.as_str();
                m.entry(loc.to_lowercase()).or_insert_with(Vec::new).push(loc);
                m
            });
            for (loc, loc_bins) in &gone {
                let path = dir.join(loc);
                let Ok(meta) = fs::symlink_metadata(&path) else {
                    continue;
                };
                let same_folder = wanted_by_case.get(&loc.to_lowercase()).is_some_and(|locs| {
                    locs.iter().any(|w| {
                        fs::symlink_metadata(dir.join(w)).is_ok_and(|m| (m.dev(), m.ino()) == (meta.dev(), meta.ino()))
                    })
                });
                if same_folder {
                    continue;
                }
                remove_path(&path).map_err(|e| format!("removing {}: {e}", path.display()))?;
                if let Some(nm) = bins::node_modules_of(loc) {
                    for (name, _) in loc_bins {
                        let _ = fs::remove_file(dir.join(nm).join(".bin").join(name));
                    }
                }
            }

            // Links and nested packages, shallowest first.
            let mut by_depth: Vec<Vec<usize>> = Vec::new();
            for &i in plan.install.iter().filter(|i| changed.contains(i)) {
                let e = &lock.entries[i];
                let d = depth(&e.path);
                if d == 1 && !e.link {
                    continue;
                }
                if by_depth.len() <= d {
                    by_depth.resize(d + 1, Vec::new());
                }
                by_depth[d].push(i);
            }
            for level in &by_depth {
                if level.is_empty() {
                    continue;
                }
                pool::map(level, opts.jobs * 2, |&i| {
                    let pkg = integrity_of.get(&i).map(|k| &stored[&k.store_key()]);
                    place(i, pkg)
                })?;
            }

            mark("place");
            let mut deps: Vec<usize> = plan
                .install
                .iter()
                .copied()
                .filter(|&i| !lock.entries[i].link && changed.contains(&i))
                .collect();
            // rebuild.js: every link for ci; for install, changed links and the
            // unchanged ones linked from the project root.
            let mut links: Vec<usize> = plan
                .install
                .iter()
                .copied()
                .filter(|&i| {
                    let e = &lock.entries[i];
                    e.link
                        && (mode == Mode::Clean
                            || changed.contains(&i)
                            || depth(&e.path) == 1 && e.path.starts_with("node_modules/"))
                })
                .collect();
            sort_nodes(&lock, &mut deps);
            sort_nodes(&lock, &mut links);

            let mut dep_nodes = Vec::new();
            for &i in &deps {
                let e = &lock.entries[i];
                if !e.has_install_script {
                    continue;
                }
                let cwd = dir.join(&e.path);
                let mut package = e.raw.clone();
                package
                    .entry("name")
                    .or_insert_with(|| Value::String(e.location_name().to_string()));
                if let Ok(on_disk) = read_manifest(&cwd)
                    && let Some(scripts) = on_disk.get("scripts")
                {
                    package.insert("scripts".into(), scripts.clone());
                }
                dep_nodes.push(scripts::ScriptNode {
                    index: i,
                    location: e.path.clone(),
                    cwd,
                    package,
                    extra_env: node_env(e),
                    optional: e.optional,
                    implicit_gyp: true,
                });
            }
            let mut failed: Vec<usize> = Vec::new();
            if !opts.ignore_scripts {
                failed.extend(scripts::run_phase(&dep_nodes, "preinstall", &ctx)?);
            }
            for &i in &deps {
                let e = &lock.entries[i];
                linker
                    .link(&e.path, &bins_of(e))
                    .map_err(|err| format!("linking bins of {}: {err}", e.path))?;
            }
            if !opts.ignore_scripts {
                failed.extend(scripts::run_phase(&dep_nodes, "install", &ctx)?);
                failed.extend(scripts::run_phase(&dep_nodes, "postinstall", &ctx)?);
            }

            let rebuilt: Vec<crate::fastpath::RebuiltLink> = links
                .iter()
                .map(|&i| {
                    let e = &lock.entries[i];
                    crate::fastpath::RebuiltLink {
                        location: e.path.clone(),
                        target: link_target(&lock, e).expect("checked above").path.clone(),
                        optional: e.optional,
                    }
                })
                .collect();
            let link_extra: Vec<(Vec<(String, String)>, bool)> = links
                .iter()
                .map(|&i| {
                    let e = &lock.entries[i];
                    let new_link = match mode {
                        Mode::Clean => false,
                        Mode::Incremental { .. } => match previous {
                            Previous::None => true,
                            Previous::Same => false,
                            Previous::Old(p) => p.entries.iter().all(|x| x.path != e.path),
                        },
                    };
                    (node_env(link_target(&lock, e).expect("checked above")), new_link)
                })
                .collect();
            let (link_failed, link_scripts_ran) = LinkRebuild::prepare(dir, &rebuilt, &links, &link_extra, &reads)?
                .run(&mut linker, &ctx, opts.ignore_scripts)?;
            failed.extend(link_failed);
            Ok((downloaded, failed, link_scripts_ran, rebuilt))
        })();
        (outcome, background.join().expect("hidden lockfile thread"))
    });
    let (downloaded, failed, link_scripts_ran, rebuilt) = outcome?;

    mark("bins+scripts");
    // A failed optional package is removed with everything only it needed.
    let any_failed = !failed.is_empty();
    if any_failed {
        let graph = Graph::build(&lock.entries);
        for i in failed {
            for j in graph.optional_set(i) {
                if plan.present.remove(&j) {
                    let path = dir.join(&lock.entries[j].path);
                    remove_path(&path).map_err(|err| format!("{}: {err}", path.display()))?;
                    for (name, _) in bins_of(&lock.entries[j]) {
                        if let Some(nm) = bins::node_modules_of(&lock.entries[j].path) {
                            let _ = fs::remove_file(dir.join(nm).join(".bin").join(name));
                        }
                    }
                }
            }
        }
        plan.install.retain(|i| plan.present.contains(i));
    }

    // npm rewrites the hidden lockfile at the end of every reify, which makes
    // it newer than every folder again. Keeping the old file instead is the
    // same only if it was trusted at the start (so it is already newer than
    // every folder), nothing in node_modules was touched since (no package
    // placed or removed, no folder or bin link made, no link script run,
    // which may write anywhere), and its bytes are what would be written.
    let untouched = changed.is_empty()
        && gone.is_empty()
        && !any_failed
        && !swept
        && !made_dirs
        && !link_scripts_ran
        && !linker.made_links();
    // A failed optional package changed the plan.
    let hidden_text = if any_failed {
        hidden_lockfile_text(dir, &lock, &plan, &manifest.style, &reads)?
    } else {
        early_hidden_text?
    };
    let kept = keep_hidden_lockfile(hidden_before.as_deref(), untouched, &hidden_text);
    if !kept {
        write_hidden_lockfile(dir, &hidden_text)
            .map_err(|e| format!("writing node_modules/.package-lock.json: {e}"))?;
    }
    // A run that trusted the hidden lockfile and found nothing to do: what
    // it checked is what the next plain install can check instead.
    let observed = if kept && matches!(mode, Mode::Incremental { .. }) {
        // diff.js: each of these missing makes its package change.
        let mut bin_links = Vec::new();
        for &i in &plan.install {
            let e = &lock.entries[i];
            if let (false, Some(nm)) = (e.link, bins::node_modules_of(&e.path)) {
                bin_links.extend(bins_of(e).into_iter().map(|(name, _)| format!("{nm}/.bin/{name}")));
            }
        }
        Some(crate::fastpath::Observed {
            hidden_digest: crate::fastpath::digest(hidden_text.as_bytes()),
            listed: plan.present.iter().map(|&i| lock.entries[i].path.clone()).collect(),
            bins: bin_links,
            dirs: skipped_parents,
            links: rebuilt,
            installed: plan.install.len(),
            reads,
        })
    } else {
        None
    };

    mark("hidden-lock");
    let any_change = !changed.is_empty() || diff_removed > 0;
    let root_lifecycle = matches!(mode, Mode::Clean | Mode::Incremental { root_scripts: true, .. });
    if !opts.ignore_scripts {
        if any_change {
            scripts::run_root(
                dir,
                &manifest.map,
                &["predependencies", "dependencies", "postdependencies"],
                &ctx,
            )?;
        }
        if root_lifecycle {
            scripts::run_root(dir, &manifest.map, ROOT_INSTALL_SCRIPTS, &ctx)?;
        }
    }

    if !opts.quiet {
        eprintln!(
            "kite: {} packages, {} placed, {} removed ({} downloaded) in {:.2}s",
            plan.install.len(),
            changed.len(),
            removed,
            downloaded,
            started.elapsed().as_secs_f64()
        );
    }
    Ok(observed)
}

/// Removes everything in `dir` except the child named `keep`.
fn remove_contents_except(dir: &Path, keep: &str) -> io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        if entry.file_name() != keep {
            remove_path(&entry.path())?;
        }
    }
    Ok(())
}

fn remove_path(path: &Path) -> io::Result<()> {
    match fs::symlink_metadata(path) {
        Ok(m) if m.is_dir() => remove_dir_tree(path),
        Ok(_) => fs::remove_file(path),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
    }
}

/// Removes a folder and everything in it. Another program can add a file while this runs
/// (Finder writes `.DS_Store`), which fails the removal with "Directory not empty", so it
/// is tried again.
fn remove_dir_tree(path: &Path) -> io::Result<()> {
    retry_not_empty(|| fs::remove_dir_all(path))
}

/// Runs `remove` up to five times while it fails because the folder is not empty.
fn retry_not_empty(mut remove: impl FnMut() -> io::Result<()>) -> io::Result<()> {
    let mut retries = 4;
    loop {
        match remove() {
            Err(e) if e.kind() == io::ErrorKind::DirectoryNotEmpty && retries > 0 => retries -= 1,
            result => return result,
        }
    }
}

fn relative_path(from_dir: &Path, to: &Path) -> PathBuf {
    let from: Vec<_> = from_dir.components().collect();
    let to_c: Vec<_> = to.components().collect();
    let common = from.iter().zip(to_c.iter()).take_while(|(a, b)| a == b).count();
    let mut out = PathBuf::new();
    for _ in common..from.len() {
        out.push("..");
    }
    for c in &to_c[common..] {
        out.push(c.as_os_str());
    }
    out
}

/// Whether reify may leave node_modules/.package-lock.json as it is: it was
/// trusted when the run started (`current` is its text then), the run
/// touched nothing in node_modules, and the text it would write is the same.
fn keep_hidden_lockfile(current: Option<&str>, untouched: bool, new: &str) -> bool {
    untouched && current == Some(new)
}

fn write_hidden_lockfile(dir: &Path, text: &str) -> io::Result<()> {
    let nm = dir.join("node_modules");
    if !nm.is_dir() {
        return Ok(());
    }
    fs::write(nm.join(".package-lock.json"), text)
}

/// node_modules/.package-lock.json, as reify writes it: the lockfile's
/// top-level keys and a metaFromNode entry for every node in the tree
/// except the root, sorted by json-stringify-nice and formatted like the
/// root package.json.
fn hidden_lockfile_text(
    dir: &Path,
    lock: &Lockfile,
    plan: &Plan,
    style: &json::Style,
    reads: &crate::fastpath::Reads,
) -> Result<String, String> {
    let mut packages = Map::new();
    for (i, e) in lock.entries.iter().enumerate() {
        if !plan.present.contains(&i) {
            continue;
        }
        let meta = if e.link {
            let mut m = Map::new();
            if let Some(r) = &e.resolved {
                m.insert("resolved".into(), Value::String(r.clone()));
            }
            m.insert("link".into(), Value::Bool(true));
            m
        } else if !e.in_node_modules() {
            // A link target: arborist reads its package.json from disk.
            let pkg = read_project_manifest(reads, &dir.join(&e.path))?;
            let mut pkg = pkg;
            normalize_bin(&mut pkg, e.path.rsplit('/').next().unwrap_or(&e.path));
            let scripts = pkg.get("scripts").and_then(Value::as_object);
            let has_install_script = e.has_install_script
                || scripts.is_some_and(|s| {
                    ["preinstall", "install", "postinstall"]
                        .iter()
                        .any(|k| s.contains_key(*k))
                });
            lockmeta::meta_from_node(&lockmeta::NodeInfo {
                package: &pkg,
                node_name: e.path.rsplit('/').next().unwrap_or(&e.path),
                is_top: true,
                integrity: None,
                resolved: None,
                in_bundle: false,
                has_shrinkwrap: false,
                has_install_script,
                extraneous: e.raw.get("extraneous").and_then(Value::as_bool).unwrap_or(false),
                dev: e.dev,
                optional: e.optional,
                dev_optional: e.dev_optional,
                peer: e.peer,
            })
        } else {
            let mut pkg = e.raw.clone();
            normalize_bin(&mut pkg, e.location_name());
            lockmeta::meta_from_node(&lockmeta::NodeInfo {
                package: &pkg,
                node_name: e.location_name(),
                is_top: false,
                integrity: e.integrity.as_deref(),
                resolved: e.resolved.as_deref(),
                in_bundle: e.in_bundle,
                has_shrinkwrap: e.has_shrinkwrap,
                has_install_script: e.has_install_script,
                extraneous: e.raw.get("extraneous").and_then(Value::as_bool).unwrap_or(false),
                dev: e.dev,
                optional: e.optional,
                dev_optional: e.dev_optional,
                peer: e.peer,
            })
        };
        packages.insert(e.path.clone(), Value::Object(meta));
    }
    let mut out = Map::new();
    for (key, value) in &lock.raw {
        if key != "packages" && key != "dependencies" {
            out.insert(key.clone(), value.clone());
        }
    }
    out.insert("lockfileVersion".into(), Value::from(3));
    out.insert("requires".into(), Value::Bool(true));
    out.insert("packages".into(), Value::Object(packages));
    Ok(lockmeta::lockfile_text(&Value::Object(out), style))
}

/// npm-normalize-package-bin mutates the manifest it links bins from, so
/// the normalised form is what lands in the hidden lockfile.
fn normalize_bin(pkg: &mut Map<String, Value>, folder_name: &str) {
    if !pkg.contains_key("bin") {
        return;
    }
    let name = pkg
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or(folder_name)
        .to_string();
    let bins = bins::normalize(Some(&name), pkg.get("bin"));
    if bins.is_empty() {
        pkg.remove("bin");
    } else {
        let map: Map<String, Value> = bins.into_iter().map(|(k, v)| (k, Value::String(v))).collect();
        pkg.insert("bin".into(), Value::Object(map));
    }
}

#[cfg(test)]
mod incremental_tests {
    use super::{in_node_modules, load_actual, retry_not_empty};
    use std::io;

    #[test]
    fn every_entry_npm_loads_from_node_modules_is_in_the_tree() {
        let dir = std::env::temp_dir().join(format!("kite-strays-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let pkg = |path: &str, json: &str| {
            let at = dir.join(path);
            std::fs::create_dir_all(&at).unwrap();
            std::fs::write(at.join("package.json"), json).unwrap();
        };
        let folder = |path: &str| std::fs::create_dir_all(dir.join(path)).unwrap();
        let file = |path: &str| std::fs::write(dir.join(path), "x").unwrap();
        pkg("node_modules/a", r#"{"name":"a","version":"1.0.0"}"#);
        folder("node_modules/a/node_modules/empty");
        folder("node_modules/empty");
        folder("node_modules/no-manifest");
        file("node_modules/no-manifest/index.js");
        pkg("node_modules/bad", "not json");
        pkg(
            "node_modules/only-nested/node_modules/x",
            r#"{"name":"x","version":"1.0.0"}"#,
        );
        file("node_modules/a-file");
        folder("node_modules/@empty-scope");
        folder("node_modules/@s/empty");
        file("node_modules/@s/a-file");
        folder("node_modules/.cache/x");
        file("node_modules/.package-lock.json");
        let (actual, _) = load_actual(&dir, &[], None);
        std::fs::remove_dir_all(&dir).unwrap();
        let mut locs: Vec<&str> = actual.keys().map(String::as_str).collect();
        locs.sort();
        // arborist loadActual makes a node of every entry but dot entries
        // and scope folders, package.json or not, so npm install removes
        // the ones the lockfile does not have.
        assert_eq!(
            locs,
            [
                "node_modules/@s/a-file",
                "node_modules/@s/empty",
                "node_modules/a",
                "node_modules/a-file",
                "node_modules/a/node_modules/empty",
                "node_modules/bad",
                "node_modules/empty",
                "node_modules/no-manifest",
                "node_modules/only-nested",
                "node_modules/only-nested/node_modules/x",
            ]
        );
        assert_eq!(actual["node_modules/a"].version.as_deref(), Some("1.0.0"));
        assert_eq!(actual["node_modules/empty"].version, None);
    }

    #[test]
    fn a_folder_refilled_during_removal_is_removed_again() {
        let not_empty = || io::Error::from(io::ErrorKind::DirectoryNotEmpty);

        let mut calls = 0;
        let twice = retry_not_empty(|| {
            calls += 1;
            if calls < 3 { Err(not_empty()) } else { Ok(()) }
        });
        assert!(twice.is_ok());
        assert_eq!(calls, 3);

        let mut calls = 0;
        let always = retry_not_empty(|| {
            calls += 1;
            Err(not_empty())
        });
        assert_eq!(always.unwrap_err().kind(), io::ErrorKind::DirectoryNotEmpty);
        assert_eq!(calls, 5);

        let mut calls = 0;
        let denied = retry_not_empty(|| {
            calls += 1;
            Err(io::Error::from(io::ErrorKind::PermissionDenied))
        });
        assert_eq!(denied.unwrap_err().kind(), io::ErrorKind::PermissionDenied);
        assert_eq!(calls, 1);
    }

    #[test]
    fn removal_never_targets_project_folders() {
        for loc in [
            "node_modules/a",
            "node_modules/@s/a",
            "pkg/node_modules/x",
            "node_modules/a/node_modules/@s/b",
        ] {
            assert!(in_node_modules(loc), "{loc}");
        }
        for loc in [
            "",
            "coding_runtime_pi",
            "packages/foo",
            "node_modules",
            "node_modules/../src",
            "a/node_modules/../../x",
        ] {
            assert!(!in_node_modules(loc), "{loc}");
        }
    }
}

#[cfg(test)]
mod fetch_tests {
    use super::{Omit, fetch};
    use std::fs;
    use std::path::{Path, PathBuf};

    fn project(name: &str, lock: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("kite-fetch-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("package-lock.json"), lock).unwrap();
        dir
    }

    fn listing(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn needs_only_the_lockfile_and_writes_nothing_in_the_project() {
        let dir = project(
            "empty",
            r#"{"name":"t","version":"1.0.0","lockfileVersion":3,"requires":true,"packages":{"":{"name":"t","version":"1.0.0"}}}"#,
        );
        let store = std::env::temp_dir().join(format!("kite-fetch-store-{}", std::process::id()));
        fetch(&dir, &store, &Omit::default(), true).unwrap();
        assert_eq!(listing(&dir), ["package-lock.json"]);
        let _ = fs::remove_dir_all(&store);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn refuses_what_kite_ci_refuses() {
        let store = std::env::temp_dir().join(format!("kite-fetch-store-r-{}", std::process::id()));
        let v2 = project(
            "v2",
            r#"{"name":"t","lockfileVersion":2,"requires":true,"packages":{"":{"name":"t"}}}"#,
        );
        let e = fetch(&v2, &store, &Omit::default(), true).unwrap_err();
        assert!(e.contains("lockfileVersion 2 is not supported"), "{e}");
        let no_integrity = project(
            "nointegrity",
            r#"{"name":"t","lockfileVersion":3,"requires":true,"packages":{
                "":{"name":"t","dependencies":{"a":"1.0.0"}},
                "node_modules/a":{"version":"1.0.0","resolved":"https://registry.npmjs.org/a/-/a-1.0.0.tgz"}}}"#,
        );
        let e = fetch(&no_integrity, &store, &Omit::default(), true).unwrap_err();
        assert!(e.contains("node_modules/a: no integrity in the lockfile"), "{e}");
        for d in [v2, no_integrity] {
            assert_eq!(listing(&d), ["package-lock.json"]);
            fs::remove_dir_all(&d).unwrap();
        }
        let _ = fs::remove_dir_all(&store);
    }
}

/// A project that `kite install` handles end to end without the registry:
/// a `file:` link to the folder `a`, and the registry package `b` (with a
/// bin) whose store entry is written by hand.
#[cfg(test)]
pub mod test_project {
    use std::fs;
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    use std::path::{Path, PathBuf};
    use std::time::{Duration, SystemTime};

    pub struct Project {
        pub dir: PathBuf,
        pub store: PathBuf,
        root: PathBuf,
    }

    /// Writes a store entry for `name@1.0.0` holding `files`, as a download
    /// would leave it, and returns its integrity.
    fn store_entry(store: &Path, name: &str, files: &[(&str, &str, u32)]) -> String {
        use base64::Engine;
        use sha2::Digest;
        let digest = sha2::Sha512::digest(format!("{name}@1.0.0").as_bytes());
        let sri = format!("sha512-{}", base64::engine::general_purpose::STANDARD.encode(digest));
        let key = crate::integrity::Integrity::parse(&sri).unwrap().store_key();
        let umask = super::current_umask();
        let entry = store.join("v2").join(format!("u{umask:03o}")).join(key);
        fs::create_dir_all(entry.join("package")).unwrap();
        let mut index = String::new();
        for (file, text, mode) in files {
            let path = entry.join("package").join(file);
            fs::write(&path, text).unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(mode & !umask)).unwrap();
            let m = fs::metadata(&path).unwrap();
            index.push_str(&format!(
                "{:o} {} {}.{} {file}\n",
                m.mode() & 0o7777,
                m.len(),
                m.mtime(),
                m.mtime_nsec()
            ));
        }
        fs::write(entry.join("index"), index).unwrap();
        sri
    }

    impl Project {
        /// Dependencies: `a` (a `file:` link with a bin), `b` (with a bin) and
        /// the dev dependency `@s/d`.
        pub fn new(tag: &str) -> Project {
            static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
            let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let root = std::env::temp_dir().join(format!("kite-{tag}-{}-{n}", std::process::id()));
            let _ = fs::remove_dir_all(&root);
            let dir = root.join("project");
            let store = root.join("store");
            fs::create_dir_all(dir.join("a")).unwrap();
            fs::write(
                dir.join("package.json"),
                "{\n  \"name\": \"t\",\n  \"version\": \"1.0.0\",\n  \"dependencies\": {\n    \"a\": \"file:a\",\n    \"b\": \"^1.0.0\"\n  },\n  \"devDependencies\": {\n    \"@s/d\": \"^1.0.0\"\n  }\n}\n",
            )
            .unwrap();
            fs::write(
                dir.join("a/package.json"),
                "{\"name\":\"a\",\"version\":\"1.0.0\",\"bin\":{\"a-cli\":\"cli.js\"}}\n",
            )
            .unwrap();
            fs::write(dir.join("a/cli.js"), "#!/usr/bin/env node\n").unwrap();
            let b = store_entry(
                &store,
                "b",
                &[
                    (
                        "package.json",
                        "{\"name\":\"b\",\"version\":\"1.0.0\",\"bin\":\"cli.js\"}\n",
                        0o666,
                    ),
                    ("cli.js", "#!/usr/bin/env node\n", 0o777),
                ],
            );
            let d = store_entry(
                &store,
                "@s/d",
                &[("package.json", "{\"name\":\"@s/d\",\"version\":\"1.0.0\"}\n", 0o666)],
            );
            fs::write(
                dir.join("package-lock.json"),
                format!(
                    r#"{{
  "name": "t",
  "version": "1.0.0",
  "lockfileVersion": 3,
  "requires": true,
  "packages": {{
    "": {{
      "name": "t",
      "version": "1.0.0",
      "dependencies": {{ "a": "file:a", "b": "^1.0.0" }},
      "devDependencies": {{ "@s/d": "^1.0.0" }}
    }},
    "a": {{ "version": "1.0.0", "bin": {{ "a-cli": "cli.js" }} }},
    "node_modules/@s/d": {{
      "version": "1.0.0",
      "resolved": "https://registry.npmjs.org/@s/d/-/d-1.0.0.tgz",
      "integrity": "{d}",
      "dev": true
    }},
    "node_modules/a": {{ "resolved": "a", "link": true }},
    "node_modules/b": {{
      "version": "1.0.0",
      "resolved": "https://registry.npmjs.org/b/-/b-1.0.0.tgz",
      "integrity": "{b}",
      "bin": {{ "b": "cli.js" }}
    }}
  }}
}}
"#
                ),
            )
            .unwrap();
            Project { store, dir, root }
        }

        pub fn options(&self) -> super::CiOptions {
            super::CiOptions {
                dir: self.dir.clone(),
                omit: super::Omit::default(),
                ignore_scripts: true,
                store: self.store.clone(),
                jobs: 2,
                quiet: true,
            }
        }

        /// A plain `kite install`.
        pub fn install(&self) {
            self.install_with(self.options());
        }

        pub fn install_with(&self, ci: super::CiOptions) {
            crate::resolve::run(crate::resolve::ResolveOptions {
                ci,
                add: Vec::new(),
                save_type: None,
                save_exact: false,
                rm: Vec::new(),
                update: None,
                lockfile_only: false,
                before: None,
                settings: String::new(),
            })
            .unwrap();
        }

        pub fn path(&self, rel: &str) -> PathBuf {
            self.dir.join(rel)
        }

        pub fn hidden(&self) -> PathBuf {
            self.path("node_modules/.package-lock.json")
        }

        pub fn mtime(&self, rel: &str) -> SystemTime {
            fs::metadata(self.path(rel)).unwrap().modified().unwrap()
        }

        /// Gives `rel` a modification time a minute from now, so the test does
        /// not depend on the filesystem's timestamp granularity.
        pub fn date_ahead(&self, rel: &str) -> SystemTime {
            let later = SystemTime::now() + Duration::from_secs(60);
            set_mtime(&self.path(rel), later);
            self.mtime(rel)
        }
    }

    pub fn set_mtime(path: &Path, time: SystemTime) {
        fs::File::options()
            .write(true)
            .open(path)
            .or_else(|_| fs::File::open(path))
            .unwrap()
            .set_modified(time)
            .unwrap();
    }

    impl Drop for Project {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.root);
        }
    }
}

#[cfg(test)]
mod hidden_lockfile_tests {
    use super::keep_hidden_lockfile;
    use super::test_project::{Project, set_mtime};
    use std::fs;

    #[test]
    fn the_rule() {
        assert!(keep_hidden_lockfile(Some("x"), true, "x"));
        // Not trusted at the start: its mtime vouches for nothing.
        assert!(!keep_hidden_lockfile(None, true, "x"));
        // Something in node_modules changed: it must become the newest file.
        assert!(!keep_hidden_lockfile(Some("x"), false, "x"));
        assert!(!keep_hidden_lockfile(Some("x"), true, "y"));
    }

    #[test]
    fn a_no_op_keeps_it_only_when_it_was_current_untouched_and_equal() {
        let p = Project::new("hidden-keep");
        p.install();
        let text = fs::read_to_string(p.hidden()).unwrap();
        assert!(text.contains("\"node_modules/a\""), "{text}");

        // Current, nothing to do, same bytes: kept as it is, mtime included.
        let ahead = p.date_ahead("node_modules/.package-lock.json");
        p.install();
        assert_eq!(p.mtime("node_modules/.package-lock.json"), ahead);
        assert_eq!(fs::read_to_string(p.hidden()).unwrap(), text);

        // Current and nothing to do, but other bytes (same data): rewritten.
        fs::write(p.hidden(), text.replace("  ", "\t")).unwrap();
        p.date_ahead("node_modules/.package-lock.json");
        p.install();
        assert_eq!(fs::read_to_string(p.hidden()).unwrap(), text);
        assert_ne!(p.mtime("node_modules/.package-lock.json"), ahead);

        // Stale (a package folder newer than it), nothing placed or removed,
        // same bytes: rewritten, so it is newest again as npm leaves it.
        let ahead = p.date_ahead("node_modules/.package-lock.json");
        set_mtime(&p.path("node_modules/b"), ahead + std::time::Duration::from_secs(60));
        p.install();
        assert_eq!(fs::read_to_string(p.hidden()).unwrap(), text);
        assert_ne!(p.mtime("node_modules/.package-lock.json"), ahead);

        // Still current, but a package is placed again (its bin was missing),
        // and the bytes come out the same: rewritten, so it is newer than
        // the replaced folder.
        fs::remove_file(p.path("node_modules/.bin/b")).unwrap();
        let ahead = p.date_ahead("node_modules/.package-lock.json");
        p.install();
        assert!(
            fs::symlink_metadata(p.path("node_modules/.bin/b"))
                .unwrap()
                .is_symlink()
        );
        assert_eq!(fs::read_to_string(p.hidden()).unwrap(), text);
        assert_ne!(p.mtime("node_modules/.package-lock.json"), ahead);
        assert!(p.mtime("node_modules/.package-lock.json") >= p.mtime("node_modules/b"));
    }
}
