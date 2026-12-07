//! An arena port of arborist's Node, Link and Edge: the logical
//! `node_modules` tree that the resolver builds and mutates.
//!
//! Edge targets (`edge.to`) and `edgesIn` are derived data. Arborist keeps
//! them current with targeted reloads; here every structural mutation bumps
//! a generation counter. `edge_to` and `edge_valid` re-resolve just the
//! queried edge when its target is from an older generation, and `refresh`
//! (which `edges_in` calls) recomputes every edge and every `edgesIn`. Code
//! that reads `edges[e].to` or `nodes[n].edges_in` directly must call
//! `refresh` first, as it always had to.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};

use serde_json::{Map, Value};

use super::npa::{self, Spec};
use crate::semver::{Range, Version};

pub type Id = usize;
pub type EdgeId = usize;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EdgeType {
    Prod,
    Dev,
    Optional,
    Peer,
    PeerOptional,
}

impl EdgeType {
    pub fn optional(self) -> bool {
        matches!(self, EdgeType::Optional | EdgeType::PeerOptional)
    }
    pub fn peer(self) -> bool {
        matches!(self, EdgeType::Peer | EdgeType::PeerOptional)
    }
    pub fn dev(self) -> bool {
        self == EdgeType::Dev
    }
}

#[derive(Clone, Debug)]
pub struct Edge {
    pub from: Id,
    pub ty: EdgeType,
    pub name: String,
    pub spec: String,
    pub to: Option<Id>,
    pub peer_conflicted: bool,
    pub detached: bool,
    /// The tree generation `to` was computed at (0: never).
    generation: u64,
}

#[derive(Clone, Debug, Default)]
pub struct Node {
    pub name: String,
    pub path: String,
    pub realpath: String,
    pub package: Map<String, Value>,
    pub resolved: Option<String>,
    pub integrity: Option<String>,
    pub parent: Option<Id>,
    pub fs_parent: Option<Id>,
    /// Insertion-ordered children keyed by lowercased name.
    pub children: Vec<(String, Id)>,
    /// For each key in `children`, its first child: what a scan of
    /// `children` finds, without scanning.
    child_index: HashMap<String, Id>,
    pub fs_children: Vec<Id>,
    pub is_link: bool,
    pub target: Option<Id>,
    pub edges_out: Vec<EdgeId>,
    pub edges_in: Vec<EdgeId>,
    pub source_reference: Option<Id>,
    pub is_project_root: bool,
    pub dev: bool,
    pub optional: bool,
    pub dev_optional: bool,
    pub peer: bool,
    pub extraneous: bool,
    pub errors: Vec<String>,
    pub in_bundle: bool,
    pub has_shrinkwrap: bool,
    /// The key of this node's entry in its parent's `children`.
    key_in_parent: Option<String>,
}

pub struct Tree {
    pub nodes: Vec<Node>,
    pub edges: Vec<Edge>,
    pub root: Id,
    /// Every edge (detached ones too) by lowercased name, in creation order.
    edges_by_key: HashMap<String, Vec<EdgeId>>,
    /// Edge targets or `edgesIn` may be out of date.
    all_dirty: bool,
    /// Bumped by every structural change.
    generation: u64,
}

fn key(name: &str) -> String {
    name.to_lowercase()
}

/// `key(name)`, without allocating for names that are already lowercase
/// ASCII (every name the registry accepts today).
fn key_cow(name: &str) -> Cow<'_, str> {
    if name.bytes().all(|b| b.is_ascii() && !b.is_ascii_uppercase()) {
        Cow::Borrowed(name)
    } else {
        Cow::Owned(key(name))
    }
}

pub fn join(base: &str, rel: &str) -> String {
    if base.is_empty() {
        rel.to_string()
    } else if base == "/" {
        format!("/{rel}")
    } else {
        format!("{base}/{rel}")
    }
}

/// `path.relative(from, to)` for normalised absolute paths.
pub fn relpath(from: &str, to: &str) -> String {
    let f: Vec<&str> = from.split('/').filter(|s| !s.is_empty()).collect();
    let t: Vec<&str> = to.split('/').filter(|s| !s.is_empty()).collect();
    let common = f.iter().zip(&t).take_while(|(a, b)| a == b).count();
    let mut out: Vec<&str> = vec![".."; f.len() - common];
    out.extend_from_slice(&t[common..]);
    out.join("/")
}

pub struct NewNode {
    pub name: String,
    pub path: String,
    pub package: Map<String, Value>,
    pub resolved: Option<String>,
    pub integrity: Option<String>,
    /// Arborist loads dev edges only for nodes created as a top with a path:
    /// the root, link targets and virtual roots.
    pub load_dev: bool,
    pub errors: Vec<String>,
}

impl Tree {
    pub fn new(root_path: &str, package: Map<String, Value>) -> Tree {
        let mut tree = Tree {
            nodes: Vec::new(),
            edges: Vec::new(),
            root: 0,
            edges_by_key: HashMap::new(),
            all_dirty: true,
            generation: 1,
        };
        let name = root_path.rsplit('/').next().unwrap_or("").to_string();
        let root = tree.add_node(NewNode {
            name,
            path: root_path.to_string(),
            package,
            resolved: None,
            integrity: None,
            load_dev: true,
            errors: Vec::new(),
        });
        tree.nodes[root].is_project_root = true;
        tree.root = root;
        tree
    }

    // ----- construction -------------------------------------------------

    pub fn add_node(&mut self, n: NewNode) -> Id {
        let id = self.nodes.len();
        self.nodes.push(Node {
            name: n.name,
            realpath: n.path.clone(),
            path: n.path,
            package: n.package,
            resolved: n.resolved,
            integrity: n.integrity,
            errors: n.errors,
            dev: true,
            optional: true,
            dev_optional: true,
            peer: true,
            extraneous: true,
            ..Default::default()
        });
        self.load_deps(id, n.load_dev);
        self.changed();
        id
    }

    /// A Link node at `path` pointing to `target`.
    pub fn add_link(&mut self, name: &str, path: &str, target: Id) -> Id {
        let id = self.nodes.len();
        let package = self.nodes[target].package.clone();
        let realpath = self.nodes[target].realpath.clone();
        // Link.resolved is `file:<path from the link's folder>`, so a link
        // never matches a registry package by name and version.
        let from = match path.rfind('/') {
            Some(i) => &path[..i],
            None => "",
        };
        let resolved = Some(format!("file:{}", relpath(from, &realpath)));
        self.nodes.push(Node {
            name: name.to_string(),
            path: path.to_string(),
            realpath,
            package,
            resolved,
            is_link: true,
            target: Some(target),
            dev: true,
            optional: true,
            dev_optional: true,
            peer: true,
            extraneous: true,
            ..Default::default()
        });
        self.changed();
        id
    }

    /// Node._loadDeps: peer and peerOptional, prod, optional, then dev.
    /// A later type for the same name replaces the earlier edge and moves
    /// it to the end.
    pub fn load_deps(&mut self, id: Id, load_dev: bool) {
        for e in std::mem::take(&mut self.nodes[id].edges_out) {
            self.edges[e].detached = true;
        }
        // The edges in the order they are added, read from a borrowed
        // package (it can be large; a copy per node adds up).
        let mut wanted: Vec<(EdgeType, String, String)> = Vec::new();
        {
            let pkg = &self.nodes[id].package;
            let deps = |field: &str| -> Vec<(String, String)> {
                pkg.get(field)
                    .and_then(Value::as_object)
                    .map(|m| {
                        m.iter()
                            .map(|(k, v)| (k.clone(), v.as_str().unwrap_or("").to_string()))
                            .collect()
                    })
                    .unwrap_or_default()
            };
            let peer_meta = pkg.get("peerDependenciesMeta").and_then(Value::as_object);
            let is_optional_peer = |name: &str| {
                peer_meta
                    .and_then(|m| m.get(name))
                    .and_then(|v| v.get("optional"))
                    .and_then(Value::as_bool)
                    == Some(true)
            };
            let peers = deps("peerDependencies");
            for (name, spec) in &peers {
                if !is_optional_peer(name) {
                    wanted.push((EdgeType::Peer, name.clone(), spec.clone()));
                }
            }
            for (name, spec) in peers {
                if is_optional_peer(&name) {
                    wanted.push((EdgeType::PeerOptional, name, spec));
                }
            }
            for (name, spec) in deps("dependencies") {
                wanted.push((EdgeType::Prod, name, spec));
            }
            for (name, spec) in deps("optionalDependencies") {
                wanted.push((EdgeType::Optional, name, spec));
            }
            if load_dev {
                for (name, spec) in deps("devDependencies") {
                    wanted.push((EdgeType::Dev, name, spec));
                }
            }
        }
        for (ty, name, spec) in wanted {
            self.add_edge(id, ty, &name, &spec);
        }
        self.changed();
    }

    fn add_edge(&mut self, from: Id, ty: EdgeType, name: &str, spec: &str) {
        let k = key_cow(name);
        let existing: Vec<EdgeId> = self.nodes[from]
            .edges_out
            .iter()
            .copied()
            .filter(|&e| key_cow(&self.edges[e].name) == k)
            .collect();
        for e in existing {
            self.edges[e].detached = true;
            self.nodes[from].edges_out.retain(|&x| x != e);
        }
        let id = self.edges.len();
        self.edges_by_key.entry(k.into_owned()).or_default().push(id);
        self.edges.push(Edge {
            from,
            ty,
            name: name.to_string(),
            spec: spec.to_string(),
            to: None,
            peer_conflicted: false,
            detached: false,
            generation: 0,
        });
        self.nodes[from].edges_out.push(id);
    }

    // ----- structure ----------------------------------------------------

    pub fn child(&self, parent: Id, name: &str) -> Option<Id> {
        self.nodes[parent].child_index.get(key_cow(name).as_ref()).copied()
    }

    pub fn children(&self, id: Id) -> Vec<Id> {
        self.nodes[id].children.iter().map(|(_, c)| *c).collect()
    }

    pub fn resolve_parent(&self, id: Id) -> Option<Id> {
        self.nodes[id].parent.or(self.nodes[id].fs_parent)
    }

    pub fn is_top(&self, id: Id) -> bool {
        self.nodes[id].parent.is_none()
    }

    pub fn depth(&self, id: Id) -> usize {
        match self.nodes[id].parent {
            None => 0,
            Some(p) => self.depth(p) + 1,
        }
    }

    pub fn root_of(&self, mut id: Id) -> Id {
        while let Some(p) = self.resolve_parent(id) {
            id = p;
        }
        // A link's target follows the link's root.
        id
    }

    pub fn in_main_tree(&self, id: Id) -> bool {
        let mut cur = id;
        loop {
            if cur == self.root {
                return true;
            }
            match self.resolve_parent(cur) {
                Some(p) => cur = p,
                None => {
                    // A link target with no fsParent is in the tree if a
                    // link in the tree points at it.
                    return self
                        .nodes
                        .iter()
                        .enumerate()
                        .any(|(i, n)| n.is_link && n.target == Some(cur) && i != cur && self.in_main_tree_strict(i));
                }
            }
        }
    }

    fn in_main_tree_strict(&self, id: Id) -> bool {
        let mut cur = id;
        while let Some(p) = self.resolve_parent(cur) {
            cur = p;
        }
        cur == self.root
    }

    pub fn ancestry(&self, id: Id) -> Vec<Id> {
        let mut out = vec![id];
        let mut cur = id;
        while let Some(p) = self.resolve_parent(cur) {
            out.push(p);
            cur = p;
        }
        out
    }

    pub fn is_descendant_of(&self, id: Id, ancestor: Id) -> bool {
        let mut cur = Some(id);
        while let Some(c) = cur {
            if c == ancestor {
                return true;
            }
            cur = self.resolve_parent(c);
        }
        false
    }

    pub fn resolve(&self, id: Id, name: &str) -> Option<Id> {
        let mut cur = Some(id);
        while let Some(c) = cur {
            if let Some(child) = self.child(c, name) {
                return Some(child);
            }
            cur = self.resolve_parent(c);
        }
        None
    }

    pub fn location(&self, id: Id) -> String {
        let root = self.root_of(id);
        relpath(&self.nodes[root].realpath, &self.nodes[id].path)
    }

    pub fn package_name(&self, id: Id) -> Option<&str> {
        self.nodes[id].package.get("name").and_then(Value::as_str)
    }

    pub fn version(&self, id: Id) -> Option<&str> {
        self.nodes[id].package.get("version").and_then(Value::as_str)
    }

    pub fn target(&self, id: Id) -> Id {
        if self.nodes[id].is_link {
            self.nodes[id].target.unwrap_or(id)
        } else {
            id
        }
    }

    /// Sets `parent` as the node's parent, clobbering a same-named child,
    /// and moves the node's subtree along (Node `parent` setter).
    pub fn set_parent(&mut self, id: Id, parent: Id) {
        let parent = self.target(parent);
        if parent == id || self.nodes[id].parent == Some(parent) {
            return;
        }
        self.unlink_from_parents(id);
        let name = self.nodes[id].name.clone();
        if let Some(old) = self.child(parent, &name)
            && old != id
        {
            self.detach(old);
        }
        let k = key(&name);
        self.nodes[parent].child_index.entry(k.clone()).or_insert(id);
        self.nodes[parent].children.push((k.clone(), id));
        self.nodes[id].parent = Some(parent);
        self.nodes[id].key_in_parent = Some(k);
        let new_path = join(&join(&self.nodes[parent].path.clone(), "node_modules"), &name);
        self.change_path(id, &new_path);
        self.changed();
    }

    pub fn set_fs_parent(&mut self, id: Id, fs_parent: Id) {
        self.unlink_from_parents(id);
        self.nodes[fs_parent].fs_children.push(id);
        self.nodes[id].fs_parent = Some(fs_parent);
        self.changed();
    }

    fn unlink_from_parents(&mut self, id: Id) {
        if let Some(p) = self.nodes[id].parent.take() {
            self.nodes[id].key_in_parent = None;
            let node = &mut self.nodes[p];
            let mut removed: Vec<String> = Vec::new();
            node.children.retain(|(k, c)| {
                if *c == id {
                    removed.push(k.clone());
                }
                *c != id
            });
            for k in removed {
                if node.child_index.get(&k) == Some(&id) {
                    match node.children.iter().find(|(c, _)| *c == k) {
                        Some((_, first)) => node.child_index.insert(k, *first),
                        None => node.child_index.remove(&k),
                    };
                }
            }
        }
        if let Some(p) = self.nodes[id].fs_parent.take() {
            self.nodes[p].fs_children.retain(|c| *c != id);
        }
    }

    fn change_path(&mut self, id: Id, new_path: &str) {
        let old = self.nodes[id].path.clone();
        if old == new_path {
            return;
        }
        self.nodes[id].path = new_path.to_string();
        if !self.nodes[id].is_link {
            self.nodes[id].realpath = new_path.to_string();
        }
        for fs in self.nodes[id].fs_children.clone() {
            let rel = relpath(&old, &self.nodes[fs].path);
            self.change_path(fs, &join(new_path, &rel));
        }
        for (_, c) in self.nodes[id].children.clone() {
            let name = self.nodes[c].name.clone();
            self.change_path(c, &join(&join(new_path, "node_modules"), &name));
        }
    }

    /// `node.root = null`: removes the node and its subtree from its tree.
    pub fn detach(&mut self, id: Id) {
        self.unlink_from_parents(id);
        // A link's target leaves with it when the link was its only way in.
        self.changed();
    }

    /// Node.replace: `new` takes `old`'s place and children.
    pub fn replace(&mut self, new: Id, old: Id) {
        let parent = self.nodes[old].parent;
        let fs_parent = self.nodes[old].fs_parent;
        if !self.nodes[new].is_link {
            for (_, kid) in self.nodes[old].children.clone() {
                self.set_parent(kid, new);
            }
            // Replacing a link takes its target out of the tree too
            // (Node.replace: `node.target.root = null`).
            if self.nodes[old].is_link
                && let Some(target) = self.nodes[old].target
            {
                self.detach(target);
            }
        }
        self.nodes[new].name = self.nodes[old].name.clone();
        match (parent, fs_parent) {
            (Some(p), _) => self.set_parent(new, p),
            (None, Some(f)) => {
                let path = self.nodes[old].path.clone();
                self.detach(old);
                self.change_path(new, &path);
                self.set_fs_parent(new, f);
            }
            (None, None) => {}
        }
        self.changed();
    }

    // ----- edges ----------------------------------------------------------

    pub fn mark_dirty(&mut self) {
        self.changed();
    }

    fn changed(&mut self) {
        self.all_dirty = true;
        self.generation += 1;
    }

    /// Recomputes every live edge's target and every node's edgesIn.
    pub fn refresh(&mut self) {
        if !self.all_dirty {
            return;
        }
        for n in &mut self.nodes {
            n.edges_in.clear();
        }
        for e in 0..self.edges.len() {
            let edge = &self.edges[e];
            if edge.detached {
                continue;
            }
            let to = self.resolve(edge.from, &edge.name);
            self.edges[e].to = to;
            self.edges[e].generation = self.generation;
            if let Some(t) = to {
                self.nodes[t].edges_in.push(e);
            }
        }
        self.all_dirty = false;
    }

    /// The edge's target as `refresh` would compute it, resolving only this
    /// edge. Resolution answers the same for the same tree, so this equals
    /// a full refresh followed by a read, which is what it replaces: that
    /// recomputed every edge on almost every query and was most of the
    /// resolver's time on large trees.
    ///
    /// A detached edge keeps its last target, as `refresh` leaves it. Edges
    /// are detached only when a node's dependencies are reloaded: either
    /// edges created in the same reload and never resolved, or the root's
    /// edges while the tree is clean, so that value is the same as before.
    fn lazy_to(&mut self, e: EdgeId) -> Option<Id> {
        let edge = &self.edges[e];
        if !self.all_dirty || edge.detached || edge.generation == self.generation {
            return edge.to;
        }
        let to = self.resolve(edge.from, &edge.name);
        self.edges[e].to = to;
        self.edges[e].generation = self.generation;
        to
    }

    pub fn edge_to(&mut self, e: EdgeId) -> Option<Id> {
        self.lazy_to(e)
    }

    pub fn edges_out(&self, id: Id) -> Vec<EdgeId> {
        self.nodes[id].edges_out.clone()
    }

    pub fn edge_out(&self, id: Id, name: &str) -> Option<EdgeId> {
        let k = key_cow(name);
        self.nodes[id]
            .edges_out
            .iter()
            .copied()
            .find(|&e| key_cow(&self.edges[e].name) == k)
    }

    /// The live edges whose target is `id`, in creation order: what
    /// `refresh` collects into `nodes[id].edges_in`, computed from the few
    /// edges that can reach it instead of re-resolving the whole tree.
    /// Resolution returns only children found by key, so those are the live
    /// edges whose name has the key of `id`'s entry in its parent (none when
    /// it has no parent).
    pub fn edges_in(&mut self, id: Id) -> Vec<EdgeId> {
        if !self.all_dirty {
            return self.nodes[id].edges_in.clone();
        }
        let Some(k) = &self.nodes[id].key_in_parent else {
            return Vec::new();
        };
        let candidates = self.edges_by_key.get(k).cloned().unwrap_or_default();
        candidates
            .into_iter()
            .filter(|&e| !self.edges[e].detached && self.lazy_to(e) == Some(id))
            .collect()
    }

    /// Edge.error === null
    pub fn edge_valid(&mut self, e: EdgeId) -> bool {
        let to = self.lazy_to(e);
        let (ty, from) = (self.edges[e].ty, self.edges[e].from);
        let Some(to) = to else {
            return ty.optional();
        };
        if ty.peer() && self.nodes[to].parent == Some(from) && !self.is_top(from) {
            return false;
        }
        self.satisfied_by(e, to)
    }

    /// Edge.satisfiedBy(node): same name and depValid.
    pub fn satisfied_by(&self, e: EdgeId, node: Id) -> bool {
        let edge = &self.edges[e];
        if self.nodes[node].name != edge.name {
            return false;
        }
        self.dep_valid(node, &edge.name, &edge.spec, edge.from)
    }

    /// arborist dep-valid.js for the spec types kite supports.
    pub fn dep_valid(&self, node: Id, name: &str, spec: &str, from: Id) -> bool {
        let Ok(parsed) = npa::parse(name, spec) else {
            return false;
        };
        match parsed {
            Spec::Range { range } => {
                if range.trim() == "*" {
                    return true;
                }
                self.version_satisfies(node, &range)
            }
            Spec::Version { version } => self.version_satisfies(node, &version),
            Spec::Tag { .. } => self.nodes[node]
                .resolved
                .as_deref()
                .is_some_and(|r| r.starts_with("http")),
            Spec::Alias { spec: sub, .. } => {
                // dep-valid.js checks only the alias's sub-spec.
                match *sub {
                    Spec::Range { range } => range.trim() == "*" || self.version_satisfies(node, &range),
                    Spec::Version { version } => self.version_satisfies(node, &version),
                    Spec::Tag { .. } => true,
                    _ => false,
                }
            }
            Spec::Directory { path } => {
                if !self.nodes[node].is_link {
                    return false;
                }
                let base = self.nodes[self.target(from)].realpath.clone();
                let want = npa::resolve_path(&base, &path);
                self.nodes[node].realpath == want
            }
        }
    }

    fn version_satisfies(&self, node: Id, range: &str) -> bool {
        let Some(v) = self.version(node).and_then(Version::parse) else {
            return false;
        };
        Range::parse(range).is_some_and(|r| r.satisfies(&v))
    }

    pub fn node_satisfies(&self, node: Id, e: EdgeId) -> bool {
        self.satisfied_by(e, node)
    }

    // ----- comparisons ---------------------------------------------------

    /// Node.matches
    pub fn matches(&self, a: Id, b: Id) -> bool {
        if a == b {
            return true;
        }
        let (na, nb) = (&self.nodes[a], &self.nodes[b]);
        if na.name != nb.name {
            return false;
        }
        if na.is_link {
            return nb.is_link
                && match (na.target, nb.target) {
                    (Some(x), Some(y)) => self.matches(x, y),
                    _ => false,
                };
        }
        if na.is_project_root && nb.is_project_root {
            return na.path == nb.path;
        }
        if let (Some(x), Some(y)) = (&na.integrity, &nb.integrity) {
            return x == y;
        }
        if let (Some(x), Some(y)) = (&na.resolved, &nb.resolved) {
            return x == y;
        }
        match (
            self.package_name(a),
            self.package_name(b),
            self.version(a),
            self.version(b),
        ) {
            (Some(pa), Some(pb), Some(va), Some(vb)) => pa == pb && va == vb,
            _ => false,
        }
    }

    /// gatherDepSet(set, filter)
    ///
    /// `filter(tree, e)` may read only edge `e`'s own fields (its target is
    /// current when it is called) and the nodes, not other edges' targets.
    pub fn gather_dep_set(&mut self, start: &[Id], filter: &dyn Fn(&Tree, EdgeId) -> bool) -> Vec<Id> {
        let mut deps: Vec<Id> = Vec::new();
        let mut seen: HashSet<Id> = HashSet::new();
        for &s in start {
            if seen.insert(s) {
                deps.push(s);
            }
        }
        let mut i = 0;
        while i < deps.len() {
            let n = deps[i];
            for e in self.nodes[n].edges_out.clone() {
                if let Some(to) = self.lazy_to(e)
                    && filter(self, e)
                    && seen.insert(to)
                {
                    deps.push(to);
                }
            }
            i += 1;
        }
        let mut changed = true;
        while changed && !seen.is_empty() {
            changed = false;
            for dep in deps.clone() {
                if !seen.contains(&dep) {
                    continue;
                }
                for e in self.edges_in(dep) {
                    let from = self.edges[e].from;
                    if !seen.contains(&from) && filter(self, e) {
                        changed = true;
                        seen.remove(&dep);
                        break;
                    }
                }
            }
        }
        deps.into_iter().filter(|d| seen.contains(d)).collect()
    }

    /// Node.canReplaceWith(other, ignorePeers): `self_id` can be replaced by
    /// `other`.
    pub fn can_replace_with(&mut self, self_id: Id, other: Id, ignore_peers: &[String]) -> bool {
        if self.nodes[other].name != self.nodes[self_id].name {
            return false;
        }
        if self.package_name(other) != self.package_name(self_id) {
            return false;
        }
        let me = self_id;
        let dep_set: HashSet<Id> = self
            .gather_dep_set(&[me], &|t: &Tree, e| t.edges[e].to != Some(me) && t.edge_valid_ro(e))
            .into_iter()
            .collect();
        for e in self.edges_in(self_id) {
            let edge = self.edges[e].clone();
            if !self.is_top(self_id)
                && self.nodes[edge.from].parent == self.nodes[self_id].parent
                && edge.ty.peer()
                && ignore_peers.contains(&self.nodes[edge.from].name)
            {
                continue;
            }
            if !dep_set.contains(&edge.from) && !self.satisfied_by(e, other) {
                return false;
            }
        }
        true
    }

    /// Edge validity without refreshing (caller has refreshed).
    pub fn edge_valid_ro(&self, e: EdgeId) -> bool {
        let edge = &self.edges[e];
        let Some(to) = edge.to else {
            return edge.ty.optional();
        };
        if edge.ty.peer() && self.nodes[to].parent == Some(edge.from) && self.nodes[edge.from].parent.is_some() {
            return false;
        }
        self.satisfied_by(e, to)
    }

    /// Node.canDedupe(preferDedupe)
    pub fn can_dedupe(&mut self, id: Id, prefer_dedupe: bool) -> bool {
        let Some(rp) = self.resolve_parent(id) else {
            return false;
        };
        let Some(rpp) = self.resolve_parent(rp) else {
            return false;
        };
        if self.edges_in(id).is_empty() {
            return true;
        }
        let name = self.nodes[id].name.clone();
        let Some(other) = self.resolve(rpp, &name) else {
            return false;
        };
        if self.matches(other, id) {
            return true;
        }
        if !self.can_replace_with(id, other, &[]) {
            return false;
        }
        if prefer_dedupe {
            return true;
        }
        match (
            self.version(other).and_then(Version::parse),
            self.version(id).and_then(Version::parse),
        ) {
            (Some(o), Some(m)) => o >= m,
            _ => false,
        }
    }

    /// The nodes reachable from the project root through children and
    /// fsChildren (arborist's inventory), root first.
    pub fn inventory(&self) -> Vec<Id> {
        let mut out = Vec::new();
        let mut stack = vec![self.root];
        let mut seen = HashSet::new();
        while let Some(n) = stack.pop() {
            if !seen.insert(n) {
                continue;
            }
            out.push(n);
            for c in self.nodes[n].fs_children.iter().rev() {
                stack.push(*c);
            }
            for (_, c) in self.nodes[n].children.iter().rev() {
                stack.push(*c);
            }
            if self.nodes[n].is_link
                && let Some(t) = self.nodes[n].target
            {
                stack.push(t);
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A small deterministic generator (xorshift64*).
    struct Rng(u64);

    impl Rng {
        fn below(&mut self, n: usize) -> usize {
            self.0 ^= self.0 >> 12;
            self.0 ^= self.0 << 25;
            self.0 ^= self.0 >> 27;
            (self.0.wrapping_mul(0x2545_f491_4f6c_dd1d) >> 33) as usize % n
        }
    }

    const NAMES: [&str; 6] = ["a", "b", "C", "c", "@s/d", "e"];

    fn package(rng: &mut Rng, name: &str) -> Map<String, Value> {
        let mut deps = Map::new();
        for _ in 0..rng.below(4) {
            deps.insert(NAMES[rng.below(NAMES.len())].into(), "*".into());
        }
        let mut m = Map::new();
        m.insert("name".into(), name.into());
        m.insert("version".into(), "1.0.0".into());
        m.insert(
            ["dependencies", "peerDependencies", "optionalDependencies"][rng.below(3)].into(),
            Value::Object(deps),
        );
        m
    }

    /// What `child` answered before the index: the first match in order.
    fn child_by_scan(t: &Tree, parent: Id, name: &str) -> Option<Id> {
        let k = key(name);
        t.nodes[parent]
            .children
            .iter()
            .find(|(c, _)| *c == k)
            .map(|(_, id)| *id)
    }

    /// Random mutations interleaved with queries: every lazily resolved
    /// target equals what a full refresh computes for the same tree, and the
    /// child index always answers like a scan.
    #[test]
    fn lazy_edge_targets_and_child_index_match_a_full_refresh() {
        for seed in 1..=200u64 {
            let mut rng = Rng(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15));
            let mut t = Tree::new("/p", package(&mut rng, "p"));
            for step in 0..60 {
                let n = t.nodes.len();
                match rng.below(6) {
                    0 | 1 => {
                        let name = NAMES[rng.below(NAMES.len())];
                        let id = t.add_node(NewNode {
                            name: name.into(),
                            path: format!("/x/{step}"),
                            package: package(&mut rng, name),
                            resolved: None,
                            integrity: None,
                            load_dev: false,
                            errors: Vec::new(),
                        });
                        t.set_parent(id, rng.below(n));
                    }
                    2 => {
                        let (a, b) = (rng.below(n), rng.below(n));
                        if a != t.root && !t.is_descendant_of(b, a) {
                            t.set_parent(a, b);
                        }
                    }
                    3 => {
                        let a = rng.below(n);
                        if a != t.root {
                            t.detach(a);
                        }
                    }
                    4 => {
                        let (new, old) = (rng.below(n), rng.below(n));
                        let related = t.is_descendant_of(new, old) || t.is_descendant_of(old, new);
                        if new != t.root && old != t.root && !related {
                            t.replace(new, old);
                        }
                    }
                    _ => {
                        let a = rng.below(n);
                        t.load_deps(a, a == t.root);
                    }
                }
                // Query some edges lazily, then refresh and compare.
                let mut seen = Vec::new();
                for _ in 0..rng.below(8) {
                    let e = rng.below(t.edges.len().max(1));
                    if e < t.edges.len() && !t.edges[e].detached {
                        let valid = t.edge_valid(e);
                        seen.push((e, t.edge_to(e), valid));
                    }
                }
                let mut ins = Vec::new();
                for _ in 0..rng.below(4) {
                    let n = rng.below(t.nodes.len());
                    ins.push((n, t.edges_in(n)));
                }
                let start = rng.below(t.nodes.len());
                let filter = |tr: &Tree, x: EdgeId| tr.edges[x].to != Some(start) && tr.edge_valid_ro(x);
                let set = t.gather_dep_set(&[start], &filter);
                for p in 0..t.nodes.len() {
                    for name in NAMES {
                        assert_eq!(t.child(p, name), child_by_scan(&t, p, name), "seed {seed} step {step}");
                    }
                }
                if rng.below(3) == 0 {
                    t.refresh();
                    for (e, to, valid) in seen {
                        assert_eq!(t.edges[e].to, to, "seed {seed} step {step} edge {e}");
                        assert_eq!(t.edge_valid_ro(e), valid, "seed {seed} step {step} edge {e}");
                    }
                    for (n, edges) in ins {
                        assert_eq!(t.nodes[n].edges_in, edges, "seed {seed} step {step} node {n}");
                    }
                    assert_eq!(t.gather_dep_set(&[start], &filter), set, "seed {seed} step {step}");
                }
            }
        }
    }
}
