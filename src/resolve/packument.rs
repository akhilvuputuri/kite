//! A packument held as bytes plus an index, instead of a `serde_json::Value`
//! tree. Building a DOM for every document dominated resolution: a large
//! project's metadata is about 700 MB of JSON, nearly all of it `readme`s,
//! maintainers and versions that are never chosen.
//!
//! One typed pass reads the top-level fields the resolver uses (`name`,
//! `dist-tags`, `time` and the `versions` keys) and skips everything else
//! without allocating. Each version's manifest stays an unparsed byte span
//! until the resolver considers that version.
//!
//! The results match what the old `Value` code read, including its quirks:
//! a duplicated key keeps its first position and its last value (serde_json's
//! `preserve_order` map), a field of the wrong type reads as missing, and only
//! string values count in `dist-tags` and `time`.

use std::collections::HashMap;
use std::fmt;
use std::ops::Range;
use std::sync::OnceLock;

use indexmap::IndexMap;
use serde::de::{DeserializeSeed, Deserializer, IgnoredAny, MapAccess, Visitor};
use serde_json::value::RawValue;
use serde_json::{Map, Value};

pub struct Packument {
    body: Vec<u8>,
    pub name: Option<String>,
    pub dist_tags: HashMap<String, String>,
    /// Version -> byte span of its manifest in `body`, in document order.
    versions: IndexMap<String, Range<usize>>,
    time: Option<Range<usize>>,
    times: OnceLock<HashMap<String, String>>,
}

/// The two per-version fields npm-pick-manifest ranks candidates by.
#[derive(Default)]
pub struct PickMeta {
    pub engines: Option<Value>,
    pub deprecated: Option<Value>,
}

/// Deserializes a JSON object into the raw values of the `wanted` keys (the
/// last occurrence of each), skipping every other member unparsed.
struct Fields<'w> {
    wanted: &'w [&'w str],
}

impl<'de> DeserializeSeed<'de> for Fields<'_> {
    type Value = Vec<Option<&'de RawValue>>;

    fn deserialize<D: Deserializer<'de>>(self, d: D) -> Result<Self::Value, D::Error> {
        d.deserialize_map(self)
    }
}

impl<'de> Visitor<'de> for Fields<'_> {
    type Value = Vec<Option<&'de RawValue>>;

    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("a JSON object")
    }

    fn visit_map<M: MapAccess<'de>>(self, mut m: M) -> Result<Self::Value, M::Error> {
        let mut out = vec![None; self.wanted.len()];
        while let Some(key) = m.next_key::<std::borrow::Cow<'de, str>>()? {
            match self.wanted.iter().position(|w| *w == key) {
                Some(i) => out[i] = Some(m.next_value::<&'de RawValue>()?),
                None => {
                    m.next_value::<IgnoredAny>()?;
                }
            }
        }
        Ok(out)
    }
}

/// The members of a JSON object as `(key, raw value)` pairs in document
/// order, duplicates included.
struct Entries;

impl<'de> Visitor<'de> for Entries {
    type Value = Vec<(String, &'de RawValue)>;

    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("a JSON object")
    }

    fn visit_map<M: MapAccess<'de>>(self, mut m: M) -> Result<Self::Value, M::Error> {
        let mut out = Vec::with_capacity(m.size_hint().unwrap_or(0));
        while let Some((k, v)) = m.next_entry::<String, &'de RawValue>()? {
            out.push((k, v));
        }
        Ok(out)
    }
}

/// The raw values of `wanted` in the JSON object `text`; all `None` when
/// `text` is not an object.
pub(super) fn fields<'a>(text: &'a str, wanted: &[&str]) -> Vec<Option<&'a RawValue>> {
    if !text.starts_with('{') {
        return vec![None; wanted.len()];
    }
    let mut de = serde_json::Deserializer::from_str(text);
    Fields { wanted }
        .deserialize(&mut de)
        .unwrap_or_else(|_| vec![None; wanted.len()])
}

/// The members of the JSON object `text`, or nothing when it is not one.
pub(super) fn entries(text: &str) -> Vec<(String, &RawValue)> {
    if !text.starts_with('{') {
        return Vec::new();
    }
    let mut de = serde_json::Deserializer::from_str(text);
    de.deserialize_map(Entries).unwrap_or_default()
}

/// The byte range of `raw` inside `body`, which it borrows from.
fn span(body: &[u8], raw: &RawValue) -> Range<usize> {
    let start = raw.get().as_ptr() as usize - body.as_ptr() as usize;
    debug_assert!(start + raw.get().len() <= body.len());
    start..start + raw.get().len()
}

/// The string members of an object (`as_str` in the old code). A duplicate
/// key's last value decides, even when it is not a string.
fn string_map(raw: Option<&RawValue>) -> HashMap<String, String> {
    let mut out: HashMap<String, Option<String>> = HashMap::new();
    for (k, v) in raw.map(|r| entries(r.get())).unwrap_or_default() {
        let s = match serde_json::from_str::<Value>(v.get()) {
            Ok(Value::String(s)) => Some(s),
            _ => None,
        };
        out.insert(k, s);
    }
    out.into_iter().filter_map(|(k, v)| Some((k, v?))).collect()
}

/// The manifest fields kept for each version: everything the resolver, the
/// manifest normalisation, the platform check and the lockfile writer read
/// from a registry manifest (`PKG_META_KEYS` in `lockmeta.rs` among them;
/// a test checks that). `scripts` and `dist` are cut further below.
///
/// Changing any of these lists changes what an extract holds: bump
/// `extract::FORMAT` with it, or an older extract would be read as if it
/// had the new fields.
pub const KEEP: [&str; 22] = [
    "name",
    "version",
    "dependencies",
    "optionalDependencies",
    "peerDependencies",
    "peerDependenciesMeta",
    "bundleDependencies",
    "bundledDependencies",
    "acceptDependencies",
    "funding",
    "engines",
    "os",
    "cpu",
    "libc",
    "license",
    "_hasShrinkwrap",
    "hasInstallScript",
    "bin",
    "deprecated",
    "workspaces",
    // Normally replaced from `dist`, but kept as published when `dist`
    // lacks the field.
    "_resolved",
    "_integrity",
];
/// Only the install hooks decide `hasInstallScript`.
pub const KEEP_SCRIPTS: [&str; 3] = ["install", "preinstall", "postinstall"];
pub const KEEP_DIST: [&str; 3] = ["tarball", "integrity", "shasum"];

fn push_json<T: serde::Serialize + ?Sized>(out: &mut Vec<u8>, v: &T) {
    serde_json::to_writer(&mut *out, v).expect("strings and maps of strings serialise");
}

/// Writes the members of the object `text` whose keys `keep` accepts, in
/// order and duplicates included, so that parsing the result gives exactly
/// the kept part of what parsing `text` gives. `nested` cuts the value of a
/// member further when it is an object.
fn write_filtered(
    text: &str,
    out: &mut Vec<u8>,
    keep: &dyn Fn(&str) -> bool,
    nested: &dyn Fn(&str) -> Option<&'static [&'static str]>,
) {
    if !text.starts_with('{') {
        out.extend_from_slice(text.as_bytes());
        return;
    }
    out.push(b'{');
    let mut first = true;
    for (k, v) in entries(text) {
        if !keep(&k) {
            continue;
        }
        if !first {
            out.push(b',');
        }
        first = false;
        push_json(out, &k);
        out.push(b':');
        match nested(&k) {
            Some(list) => write_filtered(v.get(), out, &|x| list.contains(&x), &|_| None),
            None => out.extend_from_slice(v.get().as_bytes()),
        }
    }
    out.push(b'}');
}

/// One version's manifest cut down to `KEEP`.
fn trim_manifest(text: &str, out: &mut Vec<u8>) {
    write_filtered(
        text,
        out,
        &|k| KEEP.contains(&k) || k == "scripts" || k == "dist",
        &|k| match k {
            "scripts" => Some(&KEEP_SCRIPTS),
            "dist" => Some(&KEEP_DIST),
            _ => None,
        },
    );
}

/// The top-level fields of a document, read in one pass over `body`.
fn top_fields(body: &[u8]) -> Result<Vec<Option<&RawValue>>, serde_json::Error> {
    const TOP: [&str; 4] = ["name", "dist-tags", "versions", "time"];
    let mut de = serde_json::Deserializer::from_slice(body);
    let top = Fields { wanted: &TOP }.deserialize(&mut de);
    match top.and_then(|top| de.end().map(|()| top)) {
        Ok(top) => Ok(top),
        // Valid JSON that is not an object has none of the fields.
        Err(e) if e.is_data() => serde_json::from_slice::<IgnoredAny>(body).map(|_| vec![None; TOP.len()]),
        Err(e) => Err(e),
    }
}

impl Packument {
    /// Indexes a packument document. Malformed JSON is an error; a document
    /// that is valid JSON but not the expected shape reads as empty fields,
    /// as it did when the resolver looked fields up in a `Value`.
    pub fn parse(body: Vec<u8>) -> Result<Packument, serde_json::Error> {
        let (name, dist_tags, versions, time) = {
            let top = top_fields(&body)?;
            let name = top[0].and_then(|n| match serde_json::from_str::<Value>(n.get()) {
                Ok(Value::String(s)) => Some(s),
                _ => None,
            });
            let mut versions = IndexMap::new();
            for (k, v) in top[2].map(|v| entries(v.get())).unwrap_or_default() {
                // IndexMap::insert keeps a duplicate's first position.
                versions.insert(k, span(&body, v));
            }
            (name, string_map(top[1]), versions, top[3].map(|t| span(&body, t)))
        };
        Ok(Packument {
            body,
            name,
            dist_tags,
            versions,
            time,
            times: OnceLock::new(),
        })
    }

    /// The document as parsed (after `compact`, the compact document).
    pub fn body(&self) -> &[u8] {
        &self.body
    }

    /// Keeps only what the resolver can read: `name`, string `dist-tags`,
    /// `time`, and each version's manifest trimmed to `KEEP` with its values
    /// copied byte for byte. The result is itself a packument document
    /// (`body()`), which `parse` reads back to the same index; that is the
    /// on-disk extract.
    pub fn compact(self) -> Packument {
        let mut out = Vec::with_capacity(self.body.len() / 4);
        out.extend_from_slice(b"{\"name\":");
        push_json(&mut out, &self.name);
        out.extend_from_slice(b",\"dist-tags\":");
        let tags: std::collections::BTreeMap<&String, &String> = self.dist_tags.iter().collect();
        push_json(&mut out, &tags);
        let time = self.time.clone().map(|r| {
            out.extend_from_slice(b",\"time\":");
            let start = out.len();
            out.extend_from_slice(&self.body[r]);
            start..out.len()
        });
        out.extend_from_slice(b",\"versions\":{");
        let mut versions = IndexMap::with_capacity(self.versions.len());
        for (i, (k, r)) in self.versions.iter().enumerate() {
            if i > 0 {
                out.push(b',');
            }
            push_json(&mut out, k);
            out.push(b':');
            let start = out.len();
            match std::str::from_utf8(&self.body[r.clone()]) {
                Ok(text) => trim_manifest(text, &mut out),
                Err(_) => out.extend_from_slice(&self.body[r.clone()]),
            }
            versions.insert(k.clone(), start..out.len());
        }
        out.extend_from_slice(b"}}");
        out.shrink_to_fit();
        Packument {
            body: out,
            name: self.name,
            dist_tags: self.dist_tags,
            versions,
            time,
            times: self.times,
        }
    }

    pub fn versions(&self) -> impl Iterator<Item = &str> {
        self.versions.keys().map(String::as_str)
    }

    pub fn is_empty(&self) -> bool {
        self.versions.is_empty()
    }

    pub fn has(&self, version: &str) -> bool {
        self.versions.contains_key(version)
    }

    fn raw(&self, version: &str) -> Option<&str> {
        let span = self.versions.get(version)?.clone();
        std::str::from_utf8(&self.body[span]).ok()
    }

    /// One version's whole manifest, if it is an object.
    pub fn manifest(&self, version: &str) -> Option<Map<String, Value>> {
        serde_json::from_str(self.raw(version)?).ok()
    }

    pub fn pick_meta(&self, version: &str) -> PickMeta {
        let Some(raw) = self.raw(version) else {
            return PickMeta::default();
        };
        let f = fields(raw, &["engines", "deprecated"]);
        let parse = |r: Option<&RawValue>| r.and_then(|r| serde_json::from_str(r.get()).ok());
        PickMeta {
            engines: parse(f[0]),
            deprecated: parse(f[1]),
        }
    }

    /// `time` as version -> timestamp, parsed on first use (only `--before`
    /// reads it).
    pub fn times(&self) -> Option<&HashMap<String, String>> {
        let span = self.time.clone()?;
        Some(self.times.get_or_init(|| {
            let raw = std::str::from_utf8(&self.body[span])
                .ok()
                .and_then(|t| serde_json::from_str::<&RawValue>(t).ok());
            string_map(raw)
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    type Read = (Option<String>, HashMap<String, String>, Vec<(String, Value)>);

    /// What the resolver read from a `Value` before this module existed.
    fn via_value(body: &[u8]) -> Read {
        let v: Value = serde_json::from_slice(body).unwrap();
        let name = v.get("name").and_then(Value::as_str).map(str::to_string);
        let tags = v
            .get("dist-tags")
            .and_then(Value::as_object)
            .map(|t| {
                t.iter()
                    .filter_map(|(k, v)| v.as_str().map(|s| (k.clone(), s.to_string())))
                    .collect()
            })
            .unwrap_or_default();
        let versions = v
            .get("versions")
            .and_then(Value::as_object)
            .map(|m| m.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
            .unwrap_or_default();
        (name, tags, versions)
    }

    pub(super) fn check_same(p: &Packument, body: &str) {
        let (name, tags, versions) = via_value(body.as_bytes());
        assert_eq!(p.name, name);
        assert_eq!(p.dist_tags, tags);
        let keys: Vec<&str> = p.versions().collect();
        let want: Vec<&str> = versions.iter().map(|(k, _)| k.as_str()).collect();
        assert_eq!(keys, want);
        for (k, v) in &versions {
            assert_eq!(p.manifest(k), v.as_object().cloned(), "{k}");
            let meta = p.pick_meta(k);
            assert_eq!(meta.engines.as_ref(), v.get("engines"));
            assert_eq!(meta.deprecated.as_ref(), v.get("deprecated"));
        }
    }

    fn same(body: &str) {
        check_same(&Packument::parse(body.as_bytes().to_vec()).unwrap(), body);
    }

    #[test]
    fn matches_value_lookups() {
        same(
            r#"{"_id":"a","name":"a","readme":"x\"}{","dist-tags":{"latest":"1.0.0","n":3},
            "versions":{"1.0.0":{"name":"a","version":"1.0.0","engines":{"node":">=8"},"deprecated":"no"},
            "0.9.0":{"name":"a","version":"0.9.0","dependencies":{"b":"^1"}}},
            "time":{"1.0.0":"2020-01-01T00:00:00.000Z"}}"#,
        );
    }

    #[test]
    fn duplicate_keys_keep_first_position_and_last_value() {
        same(
            r#"{"name":"x","name":"a","versions":{"1.0.0":{"v":1},"2.0.0":{},"1.0.0":{"v":2,"engines":1,"engines":{"node":"*"}}},
            "dist-tags":{"latest":"1.0.0"}}"#,
        );
        let p = Packument::parse(br#"{"versions":{"1.0.0":{"v":1},"2.0.0":{},"1.0.0":{"v":2}}}"#.to_vec()).unwrap();
        assert_eq!(p.versions().collect::<Vec<_>>(), ["1.0.0", "2.0.0"]);
        assert_eq!(p.manifest("1.0.0").unwrap()["v"], 2);
    }

    #[test]
    fn wrong_types_read_as_missing() {
        same(r#"{"name":5,"dist-tags":[],"versions":"nope","time":null}"#);
        same(r#"{"versions":{"1.0.0":"text","2.0.0":[1],"3.0.0":null}}"#);
        same(r#"{"dist-tags":{"latest":"1.0.0","latest":7,"next":"2.0.0"},"versions":{}}"#);
        same(r#"[1,2]"#);
        same(r#""str""#);
        let p = Packument::parse(br#"{"time":[],"versions":{}}"#.to_vec()).unwrap();
        assert_eq!(p.times(), Some(&HashMap::new()));
    }

    #[test]
    fn escaped_keys_and_strings() {
        same(r#"{"name":"ab","versions":{"1.0.0-b":{"name":"a\"b","bin":{"x":"y"}}}}"#);
        same(" \n{ \"versions\" : { \"1.0.0\" : { \"engines\" : { } } } } \n");
    }

    #[test]
    fn malformed_json_is_rejected() {
        assert!(Packument::parse(br#"{"name":"a","versions":{"1.0.0":{}}"#.to_vec()).is_err());
        assert!(Packument::parse(br#"{"name":"a"} x"#.to_vec()).is_err());
        assert!(Packument::parse(br#"{"readme":"a,"versions":{}}"#.to_vec()).is_err());
        assert!(Packument::parse(br#"[1,2"#.to_vec()).is_err());
        assert!(Packument::parse(b"".to_vec()).is_err());
    }

    /// `full` cut down to what `KEEP` promises, from a parsed `Value`.
    fn kept(full: &Map<String, Value>) -> Map<String, Value> {
        let cut = |v: &Value, list: &[&str]| match v {
            Value::Object(m) => Value::Object(
                m.iter()
                    .filter(|(k, _)| list.contains(&k.as_str()))
                    .map(|(k, v)| (k.clone(), v.clone()))
                    .collect(),
            ),
            other => other.clone(),
        };
        full.iter()
            .filter_map(|(k, v)| match k.as_str() {
                "scripts" => Some((k.clone(), cut(v, &KEEP_SCRIPTS))),
                "dist" => Some((k.clone(), cut(v, &KEEP_DIST))),
                _ if KEEP.contains(&k.as_str()) => Some((k.clone(), v.clone())),
                _ => None,
            })
            .collect()
    }

    /// The compact form reads like the full one restricted to `KEEP`, and
    /// parsing its bytes (the extract) gives the compact form again.
    fn check_compact(body: &str) {
        let full = Packument::parse(body.as_bytes().to_vec()).unwrap();
        let versions: Vec<String> = full.versions().map(str::to_string).collect();
        let manifests: Vec<_> = versions.iter().map(|v| full.manifest(v)).collect();
        let metas: Vec<_> = versions.iter().map(|v| full.pick_meta(v)).collect();
        let (name, tags, times) = (full.name.clone(), full.dist_tags.clone(), full.times().cloned());
        let compact = full.compact();
        let reread = Packument::parse(compact.body().to_vec()).unwrap();
        for p in [&compact, &reread] {
            assert_eq!(p.name, name);
            assert_eq!(p.dist_tags, tags);
            assert_eq!(p.times().cloned(), times);
            assert_eq!(p.versions().collect::<Vec<_>>(), versions);
            for (i, v) in versions.iter().enumerate() {
                assert_eq!(p.manifest(v), manifests[i].as_ref().map(kept), "{v}");
                assert_eq!(p.pick_meta(v).engines, metas[i].engines);
                assert_eq!(p.pick_meta(v).deprecated, metas[i].deprecated);
            }
        }
        assert_eq!(reread.body(), compact.body());
    }

    #[test]
    fn compact_keeps_what_the_resolver_reads() {
        check_compact(
            r#"{"_id":"a","name":"a","readme":"long","maintainers":[{"name":"m"}],
            "dist-tags":{"latest":"1.0.0","beta":"2.0.0-b","bad":1},
            "time":{"created":"2019","1.0.0":"2020","2.0.0-b":"2021"},
            "versions":{
              "1.0.0":{"name":"a","version":"1.0.0","description":"d","license":{"type":"MIT"},
                "dependencies":{"b":"^1","c":"2"},"optionalDependencies":{"c":"2"},
                "scripts":{"test":"x","postinstall":"node i.js","install":5},
                "dist":{"tarball":"https://r/a-1.0.0.tgz","shasum":"00","signatures":[{}],"fileCount":3},
                "_resolved":"old","_integrity":"old","_npmUser":{"name":"u"},"engines":{"node":">=8"},
                "libc":["musl"],"os":["linux"],"cpu":["x64"],"bin":"cli.js","funding":"https://f",
                "deprecated":"use b","peerDependenciesMeta":{"p":{"optional":true}},"gitHead":"abc"},
              "2.0.0-b":{"name":"a","version":"2.0.0-b","scripts":"weird","dist":null,"dependencies":{"x":"1"},"dependencies":{"y":"2"}},
              "3.0.0":"not an object",
              "0.1.0":{}
            }}"#,
        );
        check_compact(r#"{"versions":{}}"#);
        check_compact(r#"[1]"#);
        check_compact(r#"{"name":"é\"","versions":{"1.0.0-b":{"name":"😀"}},"time":null}"#);
    }

    #[test]
    fn keep_covers_the_lockfile_fields() {
        for key in crate::lockmeta::PKG_META_KEYS {
            assert!(KEEP.contains(&key), "{key} is written to lockfiles but not kept");
        }
    }

    /// Pins `extract::FORMAT` to the kept fields: changing what an extract
    /// holds without bumping the format would let a store shared with
    /// another Kite version be misread.
    #[test]
    fn extract_format_matches_the_kept_fields() {
        let fields = format!("{}|{}|{}", KEEP.join(","), KEEP_SCRIPTS.join(","), KEEP_DIST.join(","));
        assert_eq!(
            (super::super::extract::FORMAT, fields.as_str()),
            (
                1,
                "name,version,dependencies,optionalDependencies,peerDependencies,peerDependenciesMeta,\
                 bundleDependencies,bundledDependencies,acceptDependencies,funding,engines,os,cpu,libc,\
                 license,_hasShrinkwrap,hasInstallScript,bin,deprecated,workspaces,_resolved,_integrity|\
                 install,preinstall,postinstall|tarball,integrity,shasum"
            ),
            "bump extract::FORMAT whenever the kept fields change, then update this test"
        );
    }

    /// Every `*.json` packument in `$KITE_TEST_PACKUMENTS` (a store's
    /// `packuments` folder) reads the same as through a `Value`, and its
    /// compact form keeps every field the resolver reads.
    #[test]
    #[ignore = "needs a folder of real packuments"]
    fn real_documents() {
        let dir = std::env::var("KITE_TEST_PACKUMENTS").expect("KITE_TEST_PACKUMENTS");
        let mut n = 0;
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().is_some_and(|e| e == "json") {
                let body = std::fs::read_to_string(&path).unwrap();
                check_same(&Packument::parse(body.clone().into_bytes()).unwrap(), &body);
                check_compact(&body);
                n += 1;
            }
        }
        assert!(n > 0);
    }

    #[test]
    fn times_keep_only_strings() {
        let p = Packument::parse(br#"{"time":{"1.0.0":"2020","created":"2019","x":1}}"#.to_vec()).unwrap();
        let t = p.times().unwrap();
        assert_eq!(t.len(), 2);
        assert_eq!(t["1.0.0"], "2020");
        assert!(Packument::parse(b"{}".to_vec()).unwrap().times().is_none());
    }
}
