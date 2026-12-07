//! Registry metadata: full packuments (npm's resolver uses full documents,
//! not the abbreviated install format), cached on disk with ETag
//! revalidation, fetched in parallel ahead of need, and npm-pick-manifest.
//!
//! Only the compact form of each document is kept in memory, and a copy of
//! it is cached next to the body (`extract.rs`) so that a warm resolve
//! reads about a fifth of the bytes and never re-indexes a body.

use std::collections::{HashMap, HashSet, VecDeque};
use std::fs;
use std::io::{Read, Write};
use std::path::PathBuf;
use std::sync::{Arc, Condvar, Mutex};
use std::thread;

use serde_json::{Map, Value};

use super::extract;
use super::npa::{self, Spec};
use super::packument::{Packument, PickMeta};
use crate::fetch;
use crate::semver::{Range, Version};

/// npm's resolution also checks `engines.npm`; kite mirrors npm 10.9.9.
pub const NPM_VERSION: &str = "10.9.9";

type Slot = Result<Arc<Packument>, String>;

enum Job {
    /// Fetch a packument; `true` when only speculation wants it.
    Fetch(String, bool),
    /// Guess the version of `.0` that `.2` will pick in this packument and
    /// prefetch its dependencies.
    Speculate(String, Arc<Packument>, String),
}

struct Shared {
    done: Mutex<HashMap<String, Slot>>,
    /// Names queued or being fetched, each with whether the resolver (not
    /// just speculation) wants it.
    pending: Mutex<HashMap<String, bool>>,
    queue: Mutex<VecDeque<Job>>,
    /// Signals new queue items (paired with `queue`).
    queued: Condvar,
    /// Signals finished fetches (paired with `done`).
    finished: Condvar,
    cache_dir: PathBuf,
    before: Option<String>,
    /// Specs to speculate on once the named packument, being fetched,
    /// arrives (paired with `done`: always locked after it).
    hints: Mutex<HashMap<String, Vec<String>>>,
    /// `(name, spec)` pairs already hinted, so the crawl ends.
    hinted: Mutex<HashSet<(String, String)>>,
}

pub struct Registry {
    shared: Arc<Shared>,
    started: Mutex<bool>,
    before: Option<String>,
    /// Whether any packument was asked for (fetched, from the cache, or
    /// queued ahead of the resolver).
    asked: std::sync::atomic::AtomicBool,
}

const WORKERS: usize = 24;
/// The registry serves packuments with `cache-control: max-age=300`; like
/// npm's HTTP cache, a copy younger than that is used without a request.
const FRESH_SECS: u64 = 300;

pub fn packument_url(name: &str) -> String {
    format!("{}{}", fetch::REGISTRY, name.replace('/', "%2f"))
}

fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

impl Registry {
    pub fn new(cache_dir: PathBuf, before: Option<String>) -> Registry {
        Registry {
            shared: Arc::new(Shared {
                done: Mutex::new(HashMap::new()),
                pending: Mutex::new(HashMap::new()),
                queue: Mutex::new(VecDeque::new()),
                queued: Condvar::new(),
                finished: Condvar::new(),
                cache_dir,
                before: before.clone(),
                hints: Mutex::new(HashMap::new()),
                hinted: Mutex::new(HashSet::new()),
            }),
            started: Mutex::new(false),
            asked: std::sync::atomic::AtomicBool::new(false),
            before,
        }
    }

    /// Whether this resolution depended on registry metadata, which can
    /// change between runs (and is cached for only five minutes).
    pub fn consulted(&self) -> bool {
        self.asked.load(std::sync::atomic::Ordering::Relaxed)
    }

    fn load(cache_dir: &PathBuf, name: &str, attempts: u32) -> Result<Packument, String> {
        let safe: String = name.replace('/', "%2f");
        let body_path = cache_dir.join(format!("{safe}.json"));
        let meta_path = cache_dir.join(format!("{safe}.etag"));
        let meta = fs::read_to_string(&meta_path).ok();
        let (etag, fetched_at) = match meta.as_deref().and_then(|m| m.split_once('\n')) {
            Some((tag, at)) => (
                Some(tag.to_string()).filter(|t| !t.is_empty()),
                at.trim().parse::<u64>().unwrap_or(0),
            ),
            None => (meta.clone().filter(|t| !t.is_empty()), 0),
        };
        let cached = body_path.exists();
        let extract_path = extract::path(cache_dir, &safe);
        // The extract when it matches the body and ETag, else the body,
        // indexed, compacted and saved as the new extract.
        let read_cached = |etag: Option<&str>| -> Result<Packument, String> {
            let err = |e: &dyn std::fmt::Display| format!("{name}: cached packument: {e}");
            // Metadata and bytes come from one open file, so a body replaced
            // meanwhile can only make the key stale, never wrong.
            let mut file = fs::File::open(&body_path).map_err(|e| err(&e))?;
            let key = file.metadata().ok().and_then(|m| extract::Key::new(etag, &m));
            if let Some(key) = &key
                && let Some(payload) = extract::read(&extract_path, key)
                && let Ok(p) = Packument::parse(payload)
            {
                return Ok(p);
            }
            let mut text = Vec::new();
            file.read_to_end(&mut text).map_err(|e| err(&e))?;
            let p = Packument::parse(text).map_err(|e| err(&e))?.compact();
            if let Some(key) = &key {
                extract::write(&extract_path, key, p.body());
            }
            Ok(p)
        };
        if cached
            && now_secs().saturating_sub(fetched_at) < FRESH_SECS
            && let Ok(v) = read_cached(etag.as_deref())
        {
            return Ok(v);
        }
        let url = packument_url(name);
        let write_meta = |tag: Option<&str>| {
            let _ = fs::write(&meta_path, format!("{}\n{}", tag.unwrap_or(""), now_secs()));
        };
        match fetch::get_revalidate(
            &url,
            "application/json",
            if cached { etag.as_deref() } else { None },
            attempts,
        ) {
            Ok(fetch::Revalidated::NotModified) => {
                write_meta(etag.as_deref());
                read_cached(etag.as_deref())
            }
            Ok(fetch::Revalidated::Fresh { body, etag }) => {
                let full = Packument::parse(body).map_err(|e| format!("{name}: packument: {e}"))?;
                let _ = fs::create_dir_all(cache_dir);
                let tmp = cache_dir.join(format!(
                    "{safe}.json.{}.{:?}",
                    std::process::id(),
                    thread::current().id()
                ));
                // The key is taken from the file as written, before the
                // rename, so it describes exactly these bytes.
                let written = fs::File::create(&tmp)
                    .and_then(|mut f| f.write_all(full.body()).and_then(|()| f.metadata()))
                    .and_then(|m| fs::rename(&tmp, &body_path).map(|()| m));
                let value = full.compact();
                match written {
                    Ok(m) => {
                        if let Some(key) = extract::Key::new(etag.as_deref(), &m) {
                            extract::write(&extract_path, &key, value.body());
                        }
                        write_meta(etag.as_deref());
                    }
                    Err(_) => {
                        let _ = fs::remove_file(&tmp);
                    }
                }
                Ok(value)
            }
            Err(e) if e.status == Some(404) => Err(format!("E404: {name} is not in the npm registry")),
            Err(e) => Err(e.message),
        }
    }

    fn start_workers(&self) {
        let mut started = self.started.lock().unwrap();
        if *started {
            return;
        }
        *started = true;
        for _ in 0..WORKERS {
            let shared = Arc::clone(&self.shared);
            thread::spawn(move || {
                loop {
                    let job = {
                        let mut q = shared.queue.lock().unwrap();
                        loop {
                            if let Some(j) = q.pop_front() {
                                break j;
                            }
                            q = shared.queued.wait(q).unwrap();
                        }
                    };
                    match job {
                        Job::Fetch(name, speculative) => shared.fetch(name, speculative),
                        Job::Speculate(name, doc, spec) => shared.speculate(&name, &doc, &spec),
                    }
                }
            });
        }
    }

    /// Queues dependencies, as `(name, spec)` from a manifest, for fetching
    /// in the background. Each spec also seeds speculation: when its
    /// packument is here, the version it will probably resolve to is picked
    /// and that version's dependencies are queued in turn, so metadata
    /// fetching runs ahead of the resolver instead of one level at a time.
    /// A wrong guess costs at most some requests; what the resolver later
    /// asks for and gets is unchanged.
    pub fn prefetch(&self, deps: impl IntoIterator<Item = (String, String)>) {
        let mut deps = deps.into_iter().peekable();
        if deps.peek().is_none() {
            return;
        }
        self.asked.store(true, std::sync::atomic::Ordering::Relaxed);
        self.start_workers();
        for (name, spec) in deps {
            self.shared.want(&name, &spec, true);
        }
    }

    pub fn packument(&self, name: &str) -> Result<Arc<Packument>, String> {
        self.asked.store(true, std::sync::atomic::Ordering::Relaxed);
        self.start_workers();
        self.shared.enqueue(name, true, false);
        let mut done = self.shared.done.lock().unwrap();
        loop {
            if let Some(r) = done.get(name) {
                return r.clone();
            }
            done = self.shared.finished.wait(done).unwrap();
        }
    }

    /// npm-pick-manifest for a registry spec: a tag, an exact version or a
    /// range. Returns the chosen version's manifest.
    pub fn pick(&self, packument: &Packument, wanted: &PickSpec) -> Result<Map<String, Value>, String> {
        pick(self.before.as_deref(), packument, wanted)
    }
}

impl Shared {
    /// Queues a fetch of `name` unless it is loaded or pending. A
    /// speculative request does not mark a pending fetch as wanted.
    fn enqueue(&self, name: &str, front: bool, speculative: bool) {
        if self.done.lock().unwrap().contains_key(name) {
            return;
        }
        let mut pending = self.pending.lock().unwrap();
        if let Some(wanted) = pending.get_mut(name) {
            *wanted |= !speculative;
            drop(pending);
            if front {
                // Move an already-queued name to the front.
                let mut q = self.queue.lock().unwrap();
                if let Some(i) = q.iter().position(|j| matches!(j, Job::Fetch(n, _) if n == name)) {
                    let j = q.remove(i).unwrap();
                    q.push_front(j);
                }
            }
            return;
        }
        pending.insert(name.to_string(), !speculative);
        drop(pending);
        self.push(Job::Fetch(name.to_string(), speculative), front);
    }

    fn push(&self, job: Job, front: bool) {
        let mut q = self.queue.lock().unwrap();
        if front {
            q.push_front(job);
        } else {
            q.push_back(job);
        }
        drop(q);
        self.queued.notify_all();
    }

    fn fetch(&self, name: String, speculative: bool) {
        // A guess gets one attempt and leaves no trace when it fails: a
        // failing or unreachable name must not hold a worker through the
        // retry delays, and a transient error must not be cached for a
        // packument the resolver later needs.
        let attempts = if speculative { 1 } else { fetch::ATTEMPTS };
        let result = Registry::load(&self.cache_dir, &name, attempts).map(Arc::new);
        if speculative && result.is_err() {
            let mut pending = self.pending.lock().unwrap();
            if pending.get(&name) == Some(&true) {
                // The resolver asked for it meanwhile: fetch it properly.
                drop(pending);
                self.push(Job::Fetch(name, false), true);
            } else {
                pending.remove(&name);
                drop(pending);
                self.hints.lock().unwrap().remove(&name);
            }
            return;
        }
        let specs = {
            let mut done = self.done.lock().unwrap();
            // Taken under `done`, so a hint added concurrently is either
            // here or sees the packument in `done`.
            let specs = self.hints.lock().unwrap().remove(&name).unwrap_or_default();
            done.insert(name.clone(), result.clone());
            specs
        };
        self.pending.lock().unwrap().remove(&name);
        self.finished.notify_all();
        if let Ok(doc) = result {
            for spec in specs {
                self.speculate(&name, &doc, &spec);
            }
        }
    }

    /// `name` is wanted with `spec` (as written in a manifest), by the
    /// resolver itself or (`direct` false) only by speculation.
    fn want(&self, name: &str, spec: &str, direct: bool) {
        match npa::parse(name, spec) {
            // The real name is fetched; guessing through an alias is not
            // worth the bookkeeping.
            Ok(Spec::Alias { name: real, .. }) => self.enqueue(&real, false, !direct),
            Ok(Spec::Directory { .. }) | Err(_) => {}
            Ok(_) => {
                if direct {
                    self.enqueue(name, false, false);
                }
                self.hint(name, spec);
            }
        }
    }

    fn hint(&self, name: &str, spec: &str) {
        if !self.hinted.lock().unwrap().insert((name.to_string(), spec.to_string())) {
            return;
        }
        let done = self.done.lock().unwrap();
        match done.get(name) {
            Some(Ok(doc)) => {
                let job = Job::Speculate(name.to_string(), Arc::clone(doc), spec.to_string());
                drop(done);
                self.push(job, false);
            }
            Some(Err(_)) => {}
            None => {
                self.hints
                    .lock()
                    .unwrap()
                    .entry(name.to_string())
                    .or_default()
                    .push(spec.to_string());
                drop(done);
                self.enqueue(name, false, true);
            }
        }
    }

    /// Picks what `spec` will probably resolve to in `doc` and wants that
    /// version's dependencies. The resolver may still choose otherwise (an
    /// existing node can satisfy the edge, a peer can conflict); then the
    /// guess only fetched extra metadata.
    fn speculate(&self, name: &str, doc: &Packument, spec: &str) {
        let wanted = match npa::parse(name, spec) {
            Ok(Spec::Range { range }) => PickSpec::Range(range),
            Ok(Spec::Version { version }) => PickSpec::Version(version),
            Ok(Spec::Tag { tag }) => PickSpec::Tag(tag),
            _ => return,
        };
        let Ok(m) = pick(self.before.as_deref(), doc, &wanted) else {
            return;
        };
        let optional_peer = |dep: &str| {
            m.get("peerDependenciesMeta")
                .and_then(|x| x.get(dep))
                .and_then(|x| x.get("optional"))
                .and_then(Value::as_bool)
                == Some(true)
        };
        for field in ["dependencies", "optionalDependencies", "peerDependencies"] {
            let Some(deps) = m.get(field).and_then(Value::as_object) else {
                continue;
            };
            for (dep, s) in deps {
                if field == "peerDependencies" && optional_peer(dep) {
                    continue;
                }
                self.want(dep, s.as_str().unwrap_or(""), false);
            }
        }
    }
}

fn engine_ok(meta: &PickMeta) -> bool {
    let Some(engines) = meta.engines.as_ref().and_then(Value::as_object) else {
        return true;
    };
    let check = |want: Option<&Value>, have: Option<Version>| -> bool {
        let Some(want) = want.and_then(Value::as_str) else {
            return true;
        };
        let Some(have) = have else { return true };
        Range::parse(want).is_some_and(|r| r.satisfies_including_prerelease(&have))
    };
    check(engines.get("node"), super::node_version()) && check(engines.get("npm"), Version::parse(NPM_VERSION))
}

fn is_before(before: Option<&str>, times: Option<&HashMap<String, String>>, version: &str) -> bool {
    let (Some(before), Some(times)) = (before, times) else {
        return true;
    };
    match times.get(version) {
        Some(t) => t.as_str() <= before,
        None => true,
    }
}

/// npm-pick-manifest. Only the chosen version's manifest is parsed whole;
/// candidates are ranked on their `engines` and `deprecated` alone.
pub fn pick(before: Option<&str>, packument: &Packument, wanted: &PickSpec) -> Result<Map<String, Value>, String> {
    let name = packument.name.as_deref().unwrap_or("?");
    let tags = &packument.dist_tags;
    let times = if before.is_some() { packument.times() } else { None };
    let get = |v: &str| packument.manifest(v);
    let range_text = match wanted {
        PickSpec::Tag(tag) => {
            let ver = tags
                .get(tag)
                .ok_or_else(|| format!("ETARGET: no dist-tag {tag:?} for {name}"))?;
            if is_before(before, times, ver) {
                return get(ver).ok_or_else(|| format!("ETARGET: {name}@{ver} is missing"));
            }
            format!("<={ver}")
        }
        PickSpec::Version(v) => {
            let clean = Version::parse(v).map(|v| v.to_string()).unwrap_or_else(|| v.clone());
            if !is_before(before, times, &clean) {
                return Err(format!("ETARGET: {name}@{v} is newer than --before"));
            }
            return get(&clean).ok_or_else(|| format!("ETARGET: no version {v} of {name}"));
        }
        PickSpec::Range(r) => r.clone(),
    };
    let range_text = if range_text.trim().is_empty() {
        "*".to_string()
    } else {
        range_text
    };
    let range = Range::parse(&range_text).ok_or_else(|| format!("invalid range {range_text:?} for {name}"))?;
    // 1. dist-tags.latest when it qualifies.
    if let Some(latest) = tags.get("latest") {
        let satisfies = range_text.trim() == "*" || Version::parse(latest).is_some_and(|v| range.satisfies(&v));
        if satisfies && packument.has(latest) && is_before(before, times, latest) {
            let meta = packument.pick_meta(latest);
            if engine_ok(&meta) && !deprecated(&meta) {
                return Ok(get(latest).unwrap_or_default());
            }
        }
    }
    // 2. Otherwise the best candidate.
    if packument.is_empty() {
        return Err(format!("ENOVERSIONS: no versions of {name} are available"));
    }
    let mut candidates: Vec<((bool, bool, bool), Version, &str)> = packument
        .versions()
        .filter(|v| is_before(before, times, v))
        .filter_map(|v| Version::parse(v).map(|parsed| (parsed, v)))
        .filter(|(parsed, _)| range.satisfies(parsed))
        .map(|(parsed, v)| {
            let meta = packument.pick_meta(v);
            let engine = engine_ok(&meta);
            let dep = deprecated(&meta);
            ((!dep && engine, engine, !dep), parsed, v)
        })
        .collect();
    // Stable, like the old sort, so equal versions keep document order.
    candidates.sort_by(|(ka, va, _), (kb, vb, _)| kb.cmp(ka).then_with(|| vb.cmp(va)));
    candidates
        .first()
        .and_then(|(_, _, v)| get(v))
        .ok_or_else(|| format!("ETARGET: no matching version of {name} for {range_text:?}"))
}

fn deprecated(m: &PickMeta) -> bool {
    match &m.deprecated {
        Some(Value::String(s)) => !s.is_empty(),
        Some(Value::Bool(b)) => *b,
        _ => false,
    }
}

#[derive(Clone, Debug)]
pub enum PickSpec {
    Tag(String),
    Version(String),
    Range(String),
}

/// The manifest pacote returns and arborist normalises before building a
/// Node: bundled/optional/scripts/funding/bin fixes, plus `_resolved` and
/// `_integrity` from `dist`.
pub fn normalize_manifest(mut m: Map<String, Value>) -> Map<String, Value> {
    if let Some(b) = m.remove("bundledDependencies") {
        m.entry("bundleDependencies").or_insert(b);
    }
    match m.get("bundleDependencies").cloned() {
        Some(Value::Bool(true)) => {
            let names: Vec<Value> = m
                .get("dependencies")
                .and_then(Value::as_object)
                .map(|d| d.keys().map(|k| Value::String(k.clone())).collect())
                .unwrap_or_default();
            m.insert("bundleDependencies".into(), Value::Array(names));
        }
        Some(Value::Bool(false)) => {
            m.insert("bundleDependencies".into(), Value::Array(Vec::new()));
        }
        Some(Value::Object(o)) => {
            let names = o.keys().map(|k| Value::String(k.clone())).collect();
            m.insert("bundleDependencies".into(), Value::Array(names));
        }
        _ => {}
    }
    let optional: Vec<String> = m
        .get("optionalDependencies")
        .and_then(Value::as_object)
        .map(|o| o.keys().cloned().collect())
        .unwrap_or_default();
    if !optional.is_empty()
        && let Some(Value::Object(deps)) = m.get_mut("dependencies")
    {
        for name in &optional {
            deps.remove(name);
        }
        if deps.is_empty() {
            m.remove("dependencies");
        }
    }
    if let Some(Value::Object(scripts)) = m.get_mut("scripts") {
        scripts.retain(|_, v| v.is_string());
    }
    if let Some(Value::String(url)) = m.get("funding").cloned() {
        let mut f = Map::new();
        f.insert("url".into(), Value::String(url));
        m.insert("funding".into(), Value::Object(f));
    }
    if m.contains_key("bin") {
        let name = m.get("name").and_then(Value::as_str).map(str::to_string);
        let bins = crate::bins::normalize(name.as_deref(), m.get("bin"));
        if bins.is_empty() {
            m.remove("bin");
        } else {
            let map: Map<String, Value> = bins.into_iter().map(|(k, v)| (k, Value::String(v))).collect();
            m.insert("bin".into(), Value::Object(map));
        }
    }
    let dist = m.get("dist").cloned();
    if let Some(tarball) = dist.as_ref().and_then(|d| d.get("tarball")).and_then(Value::as_str) {
        m.insert("_resolved".into(), Value::String(tarball.to_string()));
    }
    let integrity = dist
        .as_ref()
        .and_then(|d| d.get("integrity"))
        .and_then(Value::as_str)
        .map(str::to_string)
        .or_else(|| {
            dist.as_ref()
                .and_then(|d| d.get("shasum"))
                .and_then(Value::as_str)
                .and_then(sha1_sri)
        });
    if let Some(i) = integrity {
        m.insert("_integrity".into(), Value::String(i));
    }
    m
}

fn sha1_sri(hex: &str) -> Option<String> {
    use base64::Engine;
    if hex.len() != 40 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let bytes: Option<Vec<u8>> = (0..20)
        .map(|i| u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16).ok())
        .collect();
    Some(format!(
        "sha1-{}",
        base64::engine::general_purpose::STANDARD.encode(bytes?)
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    const DOC: &str = r#"{"name":"pkg","readme":"a long readme","dist-tags":{"latest":"2.0.0"},
        "time":{"1.0.0":"2020-01-01T00:00:00.000Z","2.0.0":"2024-01-01T00:00:00.000Z"},
        "versions":{"1.0.0":{"name":"pkg","version":"1.0.0","description":"one","dist":{"tarball":"t1"}},
        "2.0.0":{"name":"pkg","version":"2.0.0","description":"two","dist":{"tarball":"t2"}}}}"#;

    struct Cache {
        dir: PathBuf,
    }

    impl Cache {
        fn new(tag: &str) -> Cache {
            let dir = std::env::temp_dir().join(format!("kite-registry-{tag}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            let cache = Cache { dir };
            cache.put(DOC, "\"e1\"");
            cache
        }

        /// A cached body with an ETag fetched "now", so no request is made.
        fn put(&self, body: &str, etag: &str) {
            fs::write(self.dir.join("pkg.json"), body).unwrap();
            fs::write(self.dir.join("pkg.etag"), format!("{etag}\n{}", now_secs())).unwrap();
        }

        fn load(&self) -> Result<Packument, String> {
            Registry::load(&self.dir, "pkg", fetch::ATTEMPTS)
        }

        fn extract(&self) -> PathBuf {
            extract::path(&self.dir, "pkg")
        }

        /// Replaces the body with bytes of the same length and restores its
        /// modification time, as if nothing had changed.
        fn swap_body_keeping_metadata(&self, body: &str) {
            let path = self.dir.join("pkg.json");
            let mtime = fs::metadata(&path).unwrap().modified().unwrap();
            assert_eq!(fs::metadata(&path).unwrap().len(), body.len() as u64);
            fs::write(&path, body).unwrap();
            fs::File::options()
                .write(true)
                .open(&path)
                .unwrap()
                .set_modified(mtime)
                .unwrap();
        }
    }

    impl Drop for Cache {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.dir);
        }
    }

    fn version_of(p: &Packument, spec: &str, before: Option<&str>) -> String {
        let m = pick(before, p, &PickSpec::Range(spec.into())).unwrap();
        m["version"].as_str().unwrap().to_string()
    }

    #[test]
    fn first_load_writes_a_compact_extract_that_later_loads_use() {
        let c = Cache::new("use");
        let p = c.load().unwrap();
        assert_eq!(version_of(&p, "*", None), "2.0.0");
        assert!(!String::from_utf8_lossy(p.body()).contains("readme"));
        assert!(c.extract().exists());
        // A same-length body with the same mtime is taken as unchanged: the
        // extract is used and the (now invalid) body is never read.
        c.swap_body_keeping_metadata(&"x".repeat(DOC.len()));
        let again = c.load().unwrap();
        assert_eq!(again.body(), p.body());
    }

    #[test]
    fn a_rewritten_body_or_new_etag_rebuilds_the_extract() {
        let c = Cache::new("rebuild");
        c.load().unwrap();
        let newer = DOC.replace("\"latest\":\"2.0.0\"", "\"latest\":\"1.0.0\"");
        std::thread::sleep(std::time::Duration::from_millis(20));
        c.put(&newer, "\"e1\"");
        assert_eq!(version_of(&c.load().unwrap(), "*", None), "1.0.0");
        // Same body, same metadata, different ETag: rebuilt from the body.
        let before = fs::read(c.extract()).unwrap();
        fs::write(c.dir.join("pkg.etag"), format!("\"e2\"\n{}", now_secs())).unwrap();
        c.load().unwrap();
        let after = fs::read(c.extract()).unwrap();
        assert_ne!(before, after);
        assert!(String::from_utf8_lossy(&after).contains("\t\"e2\"\n"));
    }

    #[test]
    fn a_damaged_extract_is_rebuilt_not_trusted() {
        let c = Cache::new("damaged");
        let good = c.load().unwrap();
        let whole = fs::read(c.extract()).unwrap();
        let header_end = whole.iter().position(|&b| b == b'\n').unwrap();
        let mut flipped = whole.clone();
        flipped[header_end + 40] ^= 0x04;
        for bad in [
            whole[..whole.len() - 1].to_vec(),
            whole[..whole.len() / 2].to_vec(),
            Vec::new(),
            flipped,
        ] {
            fs::write(c.extract(), &bad).unwrap();
            let p = c.load().unwrap();
            assert_eq!(p.body(), good.body());
            assert_eq!(fs::read(c.extract()).unwrap(), whole);
        }
    }

    #[test]
    fn before_resolves_from_the_extract() {
        let c = Cache::new("before");
        c.load().unwrap();
        let p = c.load().unwrap();
        assert_eq!(version_of(&p, "*", Some("2022-01-01T00:00:00.000Z")), "1.0.0");
        assert_eq!(version_of(&p, "*", None), "2.0.0");
    }

    #[test]
    fn an_unwritable_extract_still_resolves() {
        let c = Cache::new("readonly");
        // A folder in the extract's place: every write of it fails.
        fs::create_dir_all(c.extract()).unwrap();
        assert_eq!(version_of(&c.load().unwrap(), "*", None), "2.0.0");
        assert_eq!(version_of(&c.load().unwrap(), "*", None), "2.0.0");
    }

    fn loaded(reg: &Registry) -> Vec<String> {
        let mut names: Vec<String> = reg.shared.done.lock().unwrap().keys().cloned().collect();
        names.sort();
        names
    }

    /// Waits until the background workers have loaded `want` (or a few
    /// seconds have passed) and returns what they loaded.
    fn wait_for(reg: &Registry, want: &[&str]) -> Vec<String> {
        for _ in 0..500 {
            let names = loaded(reg);
            if want.iter().all(|w| names.iter().any(|n| n == w)) {
                return names;
            }
            thread::sleep(std::time::Duration::from_millis(10));
        }
        loaded(reg)
    }

    #[test]
    fn prefetch_follows_the_likely_versions_transitively() {
        let c = Cache::new("speculate");
        let put = |name: &str, versions: &str| {
            let doc = format!(r#"{{"name":"{name}","dist-tags":{{"latest":"1.0.0"}},"versions":{versions}}}"#);
            fs::write(c.dir.join(format!("{name}.json")), doc).unwrap();
            fs::write(c.dir.join(format!("{name}.etag")), format!("\n{}", now_secs())).unwrap();
        };
        put(
            "a",
            r#"{"1.0.0":{"version":"1.0.0","dependencies":{"b":"^1","alias":"npm:d@1"}}}"#,
        );
        put(
            "b",
            r#"{"1.0.0":{"version":"1.0.0","dependencies":{"c":"1.0.0"},
                "peerDependencies":{"e":"1","f":"1"},"peerDependenciesMeta":{"f":{"optional":true}}},
               "2.0.0":{"version":"2.0.0","dependencies":{"x":"1"}}}"#,
        );
        put(
            "c",
            r#"{"1.0.0":{"version":"1.0.0","dependencies":{"local":"file:../local"}}}"#,
        );
        put("d", r#"{"1.0.0":{"version":"1.0.0"}}"#);
        put("e", r#"{"1.0.0":{"version":"1.0.0"}}"#);
        let reg = Registry::new(c.dir.clone(), None);
        reg.prefetch([("a".to_string(), "^1".to_string())]);
        // a -> b@^1 (1.0.0) -> c and the required peer e; the alias fetches
        // d. Not x (only b@2 needs it), not the optional peer f, not the
        // directory dependency.
        assert_eq!(wait_for(&reg, &["a", "b", "c", "d", "e"]), ["a", "b", "c", "d", "e"]);
        thread::sleep(std::time::Duration::from_millis(50));
        assert_eq!(loaded(&reg), ["a", "b", "c", "d", "e"]);
        // A packument already loaded is speculated on for a new spec too.
        put("x", r#"{"1.0.0":{"version":"1.0.0"}}"#);
        reg.prefetch([("b".to_string(), "2".to_string())]);
        assert!(wait_for(&reg, &["x"]).contains(&"x".to_string()));
        // What the resolver gets is what it would have loaded itself.
        let b = reg.packument("b").unwrap();
        assert_eq!(version_of(&b, "^1", None), "1.0.0");
    }
}
