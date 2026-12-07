# 14 - utoo (Ant Group), vlt, orogene: deep analysis for Kite

Clones read: `repos/utoo` at `f1a29634` (2026-12-07, branch `next`), `repos/vltpkg` at `13a2b254` (2026-12-05),
`repos/orogene` at tag `v0.3.34` (read with `git show`). Licences: utoo MIT; vlt BSD-2-Clause-Patent (most
`src/*`); orogene Apache-2.0 at v0.3.34. No licence blocks reuse of any idea below.
The baseline report `00-kite-baseline.md` did not exist when this was written. Every Kite claim below was checked
against `/home/user/kite/src`.

Labels: **[src]** verified in source, **[notes]** from release notes, commit messages or docs, **[inf]** inferred.

---

## 1. utoo (`crates/pm` + `crates/ruborist`)

### 1.1 What it is, and the answer to "is ruborist an arborist port?"

`ruborist` calls itself "Rust arborist - dependency resolution core" (`crates/ruborist/Cargo.toml:5`). It is **not a
port of arborist's algorithm**. It borrows arborist's vocabulary (ideal tree, hoisting, edges, node flags) and
tests against arborist's fixtures. The placement rules are its own and much simpler. Kite's `src/resolve/place.rs`
is far more faithful to npm.

| Concern | utoo / ruborist | Kite `src/resolve/` |
|---|---|---|
| Traversal | Level-by-level BFS. Each level has a fetch phase, then a placement phase (`resolver/demand/driver.rs:424-520`) **[src]** | arborist's depth-sorted queue, run sequentially on the main thread (`build.rs:696-775`, `push`/`pop` `build.rs:359-380`) **[src]** |
| Order within a level | Edges sorted by `(name, parent path, spec)` with byte comparison (`driver.rs:301-307`). Added in `610861a7` (2026-06-30) because placing in network-arrival order gave about 35 version diffs and 400 placement diffs between two cold runs on ant-design **[src+notes]** | arborist order with ICU collation (`collate.rs`) **[src]** |
| Placement | Walk up the physical ancestors with a per-parent name index (`model/graph.rs:641-658`, `find_physical_child` `graph.rs:316`). If the nearest same-name node satisfies the spec, reuse it. If no node has that name, place at the top of the chain (root). If it conflicts, nest under the requester (`resolver/reuse.rs:124-157`, `placement.rs:110-128`) **[src]** | `can_place_dep` with OK / REPLACE / KEEP / CONFLICT, peer-set checks, `deepest_nesting_target`, replacement and pruning of old deps (`place.rs:10-16, 26, 136-380, 585-692`) **[src]** |
| Replacing an existing node with a newer version all dependents accept | Not present. Nothing in `reuse.rs` or `placement.rs` replaces a node **[src]** | Yes, `Placement::Replace`, `replace_old_dep` (`place.rs:585`) **[src]** |
| Peer dependencies | Ordinary edges from the dependent, resolved by the same walk-up rule (`resolver/edges.rs:85-130`). Optional peers resolve only when a provider already exists (`edges.rs:41-60`). No peer sets, no ERESOLVE: the fixture `testing-peer-deps-unresolvable` is skipped because "utoo does not emit ERESOLVE" (`e2e/pm-arborist.sh` SKIP_PEER_STRICT; `e2e/pm/arborist/README.md`) **[src]**. A conflicting peer therefore probably nests under its dependent **[inf]** | Peer sets (`place.rs:43 peer_entry_sets`, `build.rs:628 load_peer_set`), identical ERESOLVE refusals (`place.rs:720`) **[src]** |
| Dev/optional flags | One pass over the finished tree (`resolver/node_types.rs`) **[src]** | arborist's order-dependent `calc-dep-flags` (`resolve/flags.rs`) **[src]** |
| Lockfile output | lockfileVersion 3 (`model/package_lock.rs:245-263`). Every dependency map is re-sorted by byte order (`package_lock.rs:16-30`), where npm keeps manifest order. The struct also carries `scripts`, `overrides` and `resolutions` fields (`package_lock.rs:120-153`) **[src]** | Byte-identical to npm 10.9 (`resolve/save.rs`, `harness/resolve-parity.sh`) |

**Does utoo claim or test identical output to npm? No.** The "arborist" e2e suite (`e2e/pm-arborist.sh`, 163
fixtures ported from npm/cli) passes a fixture when `utoo install` exits 0 and the lockfile is valid JSON
(`test_install_success`, `validate_lockfile`). It never diffs against npm's lockfile or tree **[src]**. Its known-skip
list confirms gaps: no ERESOLVE, no EBADPLATFORM for non-optional deps, and optional subtrees with missing transitive
deps fail the whole install. `pathological-dep-nesting-cycle` exhausts memory and gets the CI job killed (`e2e/pm/arborist/README.md`)
**[src]**. The determinism test it does have is utoo against utoo: two cold resolves must match byte for byte
(`610861a7` message, "e2e Case 2c") **[notes]**.

This is the main finding for Kite's positioning. The only other Rust package manager aiming at npm's lockfile is
deliberately approximate, so Kite's parity harness is still a differentiator.

### 1.2 Pipeline

1. **Metadata.** Uses `tokio` + `reqwest` (`ruborist/Cargo.toml`). It forces HTTP/1.1 because "a single HTTP/2
   connection ... makes head-of-line blocking on one slow response stall the whole manifest fetch phase"
   (`service/http.rs:160-166`) **[src]**. There are **4 independent client pools**, picked round-robin
   (`http.rs:93-123`). A packet capture on GitHub Actions showed bun spreading traffic across several Cloudflare
   edge IPs while one reqwest pool stayed on one IP **[src comment]**. The **caching DNS resolver** wraps
   getaddrinfo, coalesces concurrent lookups for the same host into one, keeps results 300 s, and **rotates the
   returned address list on every call** so new connections spread over all A records (`service/dns.rs:26-109`)
   **[src]**. Connect timeout is 5 s (`http.rs:91`). Retries: 5 attempts with 100 ms, 200 ms, 500 ms, 1 s and 2 s
   delays. Timeouts, connect errors, body errors, 429 and 5xx are retried; 404 and parse errors are not
   (`http.rs:24-64`, `service/fetch.rs`) **[src]**. Default manifest concurrency is 64 (`pm/src/util/user_config.rs:248`).
   - On registry.npmjs.org it fetches the **abbreviated (corgi) packument** (`Accept: application/vnd.npm.install-v1+json`)
     with `If-None-Match` (`service/manifest.rs:128-199`) **[src]**.
   - On registries that resolve semver on the server (npmmirror/cnpm), it sends `GET /{name}/{range}` and gets back
     one version document. Support is detected by probing `GET $REGISTRY/utoo/%5E1` and caching the answer in user
     config (`user_config.rs:464-490`, `http.rs:6-22`) **[src]**.
   - JSON is parsed with **simd-json on a rayon pool**, off the tokio runtime (`service/manifest.rs:16-31`). When a
     packument arrives for a known spec, the worker picks the version with a **lazy shallow `RawValue` pass** that
     skips every other version object (`model/manifest.rs:193-198`). The sorted version list is built once per
     package and cached in a `OnceLock` (commit `606a59b9`) **[src+notes]**.
2. **Resolve.** Uses the BFS above with two queues: "demand" (an edge is waiting) ahead of "prefetch", with
   single-flight dedup (`resolver/demand/queue.rs:1-80`). The fetch pipeline is refilled up to the concurrency
   limit after every edge (`driver.rs:401-418`). Completed fetches are drained without yielding (`now_or_never`,
   `driver.rs:490-503`). **Transitive prefetch:** when a manifest arrives, its version is picked speculatively for
   the spec that requested it, and that version's own dependencies are queued right away
   (`driver.rs:669-698`, `schedule.rs:143-160`). The crawl therefore runs ahead of the BFS frontier at network
   speed **[src]**. With an existing `package-lock.json`, every lock entry is seeded as a pinned, already-resolved
   node and only the changed edges are resolved, about 0.1 s and byte-stable (`42bccdef`, 2026-06-18) **[notes]**.
3. **Fetch tarballs, overlapping resolve.** The install scheduler listens for `BuildEvent::PackageResolved` and
   **starts downloading the tarball as soon as a package is resolved**, before resolution finishes
   (`pm/src/service/install_scheduler.rs:19-45, 191-201`). It only warms the cache; the decision about what goes
   into `node_modules` comes from the lockfile later, so `--omit=dev` stays correct **[src]**.
4. **Verify.** **No integrity check on package tarballs** is visible. `verify_integrity` is called only for
   utoo's own self-pin binary (`pm/src/helper/self_pin.rs:300-340`). No other code under `crates/pm/src`
   references it, and the install path sets `integrity: None` in one place (`service/install.rs:418`) **[src, by
   absence]**. This is a real safety gap compared with Kite, which hashes while streaming.
5. **Extract to the store.** The whole gzip body is held in memory. **libdeflate** decompresses it in one shot into
   a buffer **pre-sized from the gzip ISIZE trailer** (`ruborist/src/resolver/tar.rs:171-183, 260-276`). Entries
   are zero-copy `Bytes` slices (`pm/src/util/extractor.rs:111-128`). Directories are created shallowest first,
   with one `mkdir` each. Files are written **in parallel with rayon `par_chunks(64)`**. The comment records that
   plain `par_iter` caused write-latency spikes and TCP retransmits on a 2-core GHA runner, and chunking fixed
   that at no wall-time cost (`extractor.rs:130-190`). `chmod` is skipped for 0644 on the assumption that umask is
   022 (`extractor.rs:176-180`); that assumption breaks under other umasks **[src]**. Each slot is staged in a
   sibling temp dir with a `_resolved` marker and published by atomic rename (`extractor.rs:1-15`) **[src]**.
   Cross-process writers are serialized with a file lock (`36a1ad29`) **[notes]**.
6. **Link.** Store layout is `~/.cache/nm/<name>/<version>/`. Linux and Windows hard-link each file, macOS uses
   `clonefile`, and copying is the fallback (`pm/src/util/cloner.rs:58-140`). **Packages with install scripts, or
   patched by the binary-mirror pass, get private copies** (`service/install.rs:215-222`) **[src]**. If the
   default cache is on a different device from the project, utoo **relocates the cache to
   `node_modules/.cache/nm`** so hard links still work (`a7b60d77`, 2026-06-05) **[notes]**. The reify loop runs
   one depth level at a time, with concurrency only inside a level (`service/install.rs:133-265`) **[src]**.
7. **Scripts and bins.** Lifecycle scripts run by default, `ignore-scripts` is respected (`fff979ba`), node-gyp is
   bootstrapped, and a China binary mirror rewrites prebuilt-binary downloads (`service/binary.rs`) **[src+notes]**.

### 1.3 What utoo supports that Kite does not

Verified in source unless marked:
- workspaces (`resolver/workspace.rs`, `pm/src/service/workspace.rs`, `--filter`)
- `overrides` and yarn-style `resolutions` (`model/override_rule.rs`, `override_match.rs`)
- private registries with `.npmrc` and auth (`pm/src/util/npmrc.rs`; commits `2a659263`, `#3103`)
- git deps via the system `git` (`resolver/git.rs`), http tarball deps (`resolver/http.rs`), and `file:`, `link:`,
  `portal:` deps (`4d3614b7`)
- `workspace:` and `catalog:` protocols (`#3102`)
- publish with OIDC trusted publishing and Sigstore provenance (`pm/src/service/oidc.rs`, `provenance/`)
- `packageManager` self-pinning: it downloads, verifies and re-executes the pinned utoo (`helper/self_pin.rs`, README)
- `engines.install-node`, which injects a Node binary as an optional dependency (`resolver/runtime.rs:1-23`)
- a JSON "agent-friendly CLI contract" (`docs/pm-cli-json.md`, `1bcddd77`)
- Windows
- a WASM build that resolves in the browser (`lib.rs:1-23`)

It lacks things Kite has: npm-identical trees and lockfiles, ERESOLVE, EBADPLATFORM, and tarball integrity checks.

### 1.4 Recent direction (utoo-v1.0.32, 2026-05-14 to utoo-v1.1.14, 2026-11-23)

There are 46 PM releases since Dec 2025 (tags `utoo-v1.0.1`..`utoo-v1.1.14`).
- **Performance** was concentrated in May and June 2026:
  - split manifest fetch from parse (`#2943`)
  - the "demand resolver" rewrite in 3 parts plus cutover (`#3077`, `#3083`, `#3085`, `#3086`, `#3087`)
  - the event-driven tarball prefetch scheduler (`#3093`)
  - resolver CPU cuts (`#3153`)
  - lockfile reuse as the resolve baseline (`#3160`)
  - HTTP/1.1 for tarballs (`#3148`)
  - binary size cuts (`#3183`)
  - streaming downloads via `Response::chunk` (`#3188`)

  Since July it has been almost all features and fixes **[notes]**.
- **Correctness** fixes: deterministic cold resolution (`#3199`), centralized reuse and override matching
  (`#3392`), optional peers kept during lock revalidation (`#3461`), and copies for packages mutated after install
  (`#3253`).
- **Features**:
  - publish: OIDC, provenance, `--access`, `--filter`, pnpm-style `publishConfig`
  - `.npmrc` registries and private registry auth
  - `link:`/`portal:` deps
  - self-pinning
  - immutable npm launcher instead of a postinstall (`#3248`)
  - agent CLI contract
  - `update --force`
- **Security**: provenance and OIDC on publish only. There is still nothing on the install side: no tarball
  integrity checks and no script gating.
- Many commits carry `Co-Authored-By: Claude ...` trailers (for example `610861a7`, `42bccdef`), so the team is
  developing with agents at a high rate **[notes]**.

---

## 2. vlt (`repos/vltpkg`, TypeScript; no `.rs` files)

### 2.1 Model and ideas
- **Graph, not tree.** Nodes are keyed by **DepID**, a terse string built from the spec type, registry and
  name@version, for example `registry~~x@1.2.3` or `git~github:a/b~branch` (`src/dep-id/README.md`). Different
  specs that resolve to the same artifact share one id and one store entry **[src]**. Peer dependencies get
  **peer contexts** that are forked when a conflicting peer appears, so several copies of a package can exist with
  different peers (`src/graph/src/ideal/peers.ts`, `canonicalize-peer-ids.ts`; docs
  `client/peer-dependencies.mdx`) **[src+notes]**.
- **Layout is isolated, not hoisted.** Packages are extracted into `node_modules/.vlt/<DepID>`, edges are symlinks,
  and preferred versions are "internally hoisted" to `node_modules/.vlt/node_modules/`
  (`src/graph/src/reify/README.md:36-49`) **[src]**. This breaks npm parity for Kite; at most it is opt-in.
- **Lockfile** `vlt-lock.json`: `{lockfileVersion, options, nodes: {DepID: tuple}, edges: {"<from> <name>": "<type>
  <spec> <to|MISSING>"}}`. The node tuple is `[flags, name, integrity, resolved, location, manifest?, rawManifest?,
  platform?, bins?, buildState?]` (`src/graph/src/lockfile/README.md:76-93`). A **hidden lockfile**
  `node_modules/.vlt-lock.json` also stores the manifests and build state as a performance cache **[src]**.
  `lockfile-diff/` can compare lockfiles of two revisions (`loadStandalone`, `side: 'HEAD~1'`) **[src]**.
- **Dependency Selector Syntax (DSS)**: CSS-like queries over the graph, for example `:root > :malware`,
  `:prod :vuln(">=high")`, `[license=MPL-2.0]`. It drives `vlt query`, `--allow-scripts=<selector>` (install
  scripts are **opt-in by query**, saved to `vlt.json`; `client/commands/install.mdx:273-287`), and graph modifiers
  (`modifiers.ts`; a `-` modifier removes a dependency, `5456504a`) **[src+notes]**.
- **Security insights**: selectors backed by Socket's API: `:malware`, `:squat`, `:suspicious`, `:confused`
  (manifest confusion), `:vuln(level)` and others (`client/selectors/security-insights.mdx`). `vlt audit` gates CI
  on them (`client/security.mdx`) **[notes]**.
- **Command split**: `vlt` is the package manager, `vlx` = `exec`, `vlxl` = `exec-local`, `vlr` = `run`, `vlrx` =
  `run-exec` (`infra/build/src/bins/*.ts`) **[src]**. These are short binaries for the npx and run paths, which
  matches Kite's `run`/`exec` split.
- **The serverless registry (vsr) was removed from this repo** on 2026-03-10 (`5a05caac`, "removed src/vsr", along
  with the GUI and `vlt serve`) **[src]**. The registry is now the hosted product vlt.io. The client depends on
  registry extensions, discovered via `GET /-/vlt/capabilities` (`src/package-info/src/capabilities.ts:1-60`):
  - `/-/vlt/resolve`: **server-side closure resolution**. One request with `{roots, have, platform}` streams back
    the chosen manifests in BFS order as NDJSON, so the client can place level N while the server walks level
    N+1. If it fails, the client falls back to per-name fetches. A hedge timer covers a slow endpoint
    (`src/package-info/src/resolve-batch.ts:5-50`, `src/graph/src/ideal/prefetch-resolve.ts`, commits `454b368b`,
    `730e5765`, `1dd07906`) **[src+notes]**.
  - `/-/vlt/manifests`: a batch manifest endpoint; `?stable` packument filter **[src]**.
  - vlt's own slim packument types `application/vnd.vlt.packument-v1/v2+json`: corgi plus `license`, `time` and
    `hasInstallScript`, minus `dist.integrity`, which moves into a `Repr-Digest` response header
    (`package-info/src/index.ts:94-121`) **[src]**.
  - Brotli tarballs (`.tar.br`) advertised in `dist.alternates` (`index.ts:170-176, 580-780`) **[src]**.
- **Corroboration of Kite's choice of full packuments**: vlt tried npm's corgi in 1.0.0-rc.33 (#1692) and reverted
  it (#1707) because corgi drops `license` and `time` (`package-info/src/index.ts:2084-2095`) **[src]**. npm 10.9
  itself fetches with `fullMetadata: true` in `buildIdealTree#fetchManifest`
  (`npm-cli@v10.9.11:workspaces/arborist/lib/arborist/build-ideal-tree.js:1188-1193`) **[src]**. utoo's corgi
  fetch would cost Kite its lockfile parity: the `license` field would be missing.

### 2.2 Speed techniques that carry over
- **No-op stamp file**: `node_modules/.vlt/state.json` records stamps and hashes of every input that shapes the tree.
  On a match, install returns the cached report without building any graph: 133-489 ms down to 54-117 ms
  (`a51d4c10`, 2026-11-18). Adds, `ci`, frozen and `-w`/`-g` modes never take the shortcut **[notes]**.
- **Tarball unpack on a worker-thread pool**, with a 64 MB cap on bytes waiting for a worker. Warm installs start no
  workers. Store linking stays on the main thread because on 2 cores, linking on workers was 48% slower. Cold
  extract went from 1.58 s to 1.05 s on the vue fixture (`c2f30544`) **[notes]**. A worker pool for hard links
  was tried and reverted (`47de659c`, then `01ed6cb2`, 2026-10-16) **[src]**.
- **Inflate buffer sized from the gzip trailer**: native zlib writes fell from 22,275 to 168 over 168 tarballs,
  with identical output (`f769e13e`) **[notes]**. utoo does the same (§1.2.5).
- Parallel entry writes within a tarball, and no `rimraf` pre-clean (`946ecfbd`). Registry-client cache: zero-copy
  decode, lazy JSON parse, memoized decoded entries, a 256 MB LRU cap, and refetch on a corrupt cache hit
  (`e989cc11`) **[notes]**.
- Deferring `ci`'s `node_modules` delete until after reify (`78f8cbd4`). Skipping no-op renames and scoped symlink
  retries (`808bc8ab`). `clonefile` on macOS through `node:ffi` (`9975bc68`) **[notes]**.
- "Early extraction": tarballs are extracted during the ideal build (`ideal/README.md:41`) **[src]**. This is the
  same overlap idea as utoo's event prefetch.
- Tracing via `VLT_TRACE`/`VLT_PHASES` (`c36480ac`) **[notes]**.

### 2.3 Recent direction (v1.0.0-rc.32, 2026-06-03 to v1.9.0, 2026-11-27; 1.0 GA on 2026-08-04)

About 400 commits.
- **Registry business**: the default registry was removed (`d3cc0dbd`, then `vlt setup`). The client switched to a
  "public npm mirror" by default (`96edf6b1`, v1.8.0). Further work: trusted publishing and OIDC, **staged
  publishing** with `vlt stage publish/approve/reject` (`4a58f2e1`, `706e9c84`), `vlt trust` (`059b5be0`), and
  `vlt deploy` (`65e254e1`).
- **Agent features**: agent skills linked from dependencies (`vlt skills`, `--allow-skills`, `:skill` selector),
  llms.txt, markdown content negotiation, and an MCP server for vlt.io (`3e055ba7`, `8c4960a3`, `f67ef388`).
- **Install correctness and features**: lock git deps to commits and fetch hosted git deps as archives
  (`f98594cc`..`0eaeadc2`), `vlt update <pkg>`, global installs `-g`, `pnpm-workspace.yaml` support, `link:`
  specs, dev/optional flags recomputed after the ideal build (`0aa0697d`), `vlt outdated`, fail when a dependency
  is missing from the lockfile (`f16b1a71`).
- **Performance** (Oct-Nov 2026): the items in §2.2, plus memoized spec options (`a908c81a`) and version-parse
  caching (`bc6becce`).
- **Security**: Socket-backed `security-archive` with timeouts and fixes for mirrors (`599d50f1`, `7ef2692b`), and
  `npm_config_cafile` trust only (`d7880898`).

The visible bet is a **registry with server-side resolution and supply-chain controls**, with the CLI as its
client.

---

## 3. orogene (tag v0.3.34, Apache-2.0; dead upstream)

- **Resolver** (`crates/node-maintainer/src/resolver.rs`) is a concurrent, arborist-flavoured BFS.
  `buffer_unordered(concurrency)` with `ready_chunks` fetches manifests, and in-flight `name@spec` requests are
  coalesced (`resolver.rs:66-103`). Each level is sorted by depth and then by name (`resolver.rs:248-249`).
  Placement uses the same simple rule as utoo: walk up until something conflicts, then nest
  (`resolver.rs:278-300, 346-430`). Lockfile reuse checks that a locked node still satisfies the request
  (`resolver.rs:303-335`). There are no peer sets. The lockfile format is KDL (`into_kdl.rs`) **[src]**. Like utoo,
  it is not a model for npm parity.
- **Linking** (`linkers/hoisted.rs:242-266`, `linkers/mod.rs:364-390`; `nassun/src/tarball.rs:425-470`): it
  **probes once per install whether the cache and `node_modules` support reflink**, by writing a temp file and
  trying `reflink_copy::reflink`. It **prefers reflink over hard link** (copy-on-write, so edits in
  `node_modules` cannot corrupt the store), then hard link, then copy. Hard links are retried to work around odd
  ENOENT errors on WSL2. Content is cacache keyed by integrity (`tarball.rs:428-430, 511-519`) **[src]**.
- **Still instructive for Kite**: on Linux, reflink (FICLONE) on btrfs/XFS gives the same copy-on-write safety as
  macOS `clonefile`. Kite's Linux path is hard links only (`/home/user/kite/src/link.rs:3-7, 57-69`). Kite's
  fallback `fs::copy` (`link.rs:74-78`) may already reflink, because Rust's `fs::copy` uses `copy_file_range`,
  which can share extents on those filesystems **[inf]**. Docker's overlayfs does not support reflink, so this
  only matters on bare-metal or CI hosts with btrfs/XFS.

---

## 4. Applicability to Kite

### 4.1 Ranked ideas

| # | Idea | Where in the rival | Kite today | Benefit (path, size, reasoning) | Effort | Parity risk |
|---|---|---|---|---|---|---|
| 1 | **Start tarball downloads during resolution** (on each resolved `name@version`, warm the store; the final lockfile still decides what is linked) | utoo `pm/src/service/install_scheduler.rs:19-45,191-201`; vlt "early extraction" `graph/src/ideal/README.md:41` | Resolve, write the lockfile, then reify, strictly in sequence (`src/resolve/mod.rs:252-293`) | **install without a lockfile, or adds**: overlaps the tarball phase with metadata. That can hide most of the download time behind resolution (both are network-bound with 64 and 24 workers). Probably 20-40% of a cold `kite install` with no lockfile. Zero effect on `kite ci` **[inf]** | M (needs a background store writer usable from the resolver; must skip optional or platform-incompatible packages; the integrity comes from the packument's `dist.integrity`) | none: store only, and contents are still integrity-checked |
| 2 | **Transitive speculative prefetch**: when a prefetched packument arrives, pick a version for the spec that triggered it and enqueue that version's deps, so the crawl runs ahead of the builder | utoo `resolver/demand/driver.rs:669-698`, `schedule.rs:143-160` | Prefetches only the deps of a manifest after the builder has picked it, one level ahead (`src/resolve/build.rs:499-513, 712`); workers only fetch by name (`registry.rs:121-191`) | **resolve, cold metadata**: turns a depth-bounded chain of round trips into a near-flat crawl. In deep trees the builder currently waits on every level **[inf]** | S-M (carry a hint spec with each prefetch name; pick on the worker thread; mispredictions only cost extra fetches) | none: speculation only feeds the cache, and the builder still picks with arborist rules |
| 3 | **Spread connections over all registry IPs, plus a process-wide DNS cache** | utoo `service/dns.rs:26-109` (rotating cache), `service/http.rs:93-123` (4 pools; comment cites a pcap of bun spreading across Cloudflare edges) | One `ureq` agent with the default resolver (`src/fetch.rs:14-25`) **[src]**; all connections probably land on the first A record **[inf]** | **cold path** (the known deficit vs Bun): can lift throughput if a single Cloudflare edge IP is the bottleneck. Unmeasured; needs an A/B on the GHA bench | S (a custom `ureq` `Resolver` that caches and rotates) | none |
| 4 | **Whole-buffer libdeflate decode, pre-sized from the gzip ISIZE trailer, plus chunked parallel file writes inside large tarballs** | utoo `ruborist/src/resolver/tar.rs:171-183,260-276`, `pm/src/util/extractor.rs:130-190`; vlt `f769e13e`, `946ecfbd` | Streaming `flate2` (zlib-rs) + `tar` with hashing while streaming; files written one by one per package (`src/extract.rs:1-30`) | **cold path CPU**: libdeflate one-shot is usually faster than streaming inflate, and parallel writes help a few huge packages (typescript, next, @swc) that dominate the cold tail. Likely a single-digit % of the 1.35 s, larger on 2-CPU runners **[inf]** | M (buffer the download, hash the buffer, then decode; keep pacote's mode and `.gitignore` rules; memory cap like vlt's 64 MB) | none, if modes are still computed explicitly. Do NOT copy utoo's "skip chmod if 0644, assume umask 022" shortcut (`extractor.rs:176-180`) |
| 5 | **Lazy packument parse**: keep raw bytes and pick the version through a shallow `RawValue` scan; build and cache the sorted version list once per package | utoo `model/manifest.rs:193-198`, commit `606a59b9` | Full `serde_json::Value` (preserve_order) parse of every full packument on the worker (`src/resolve/registry.rs:84-104`); `pick` walks `versions` per call (`registry.rs:219-260`) | **resolve CPU and memory**: full packuments of big packages are MBs, and Kite must fetch full documents for parity. Helps large `kite install` runs **[inf]** | M (the normalizer needs the picked version plus `time`, `dist-tags`, and for `--before` the whole `time` map) | none if the picked JSON stays byte-identical; verify with `harness/resolve-parity.sh` |
| 6 | **Relocate or warn when the store is on another filesystem** (hard links impossible, so silent copies) | utoo `a7b60d77` (moves the default cache to `node_modules/.cache/nm` across devices) | Global latch falls back to copy after the first failed hard link (`src/link.rs:18, 57-66`) | **warm path in Docker**: with `RUN --mount=type=cache` the store is on a different mount from the image layer, so every warm install copies. At least report it; probably do not auto-relocate inside node_modules, because it would show up in the tree npm diffs **[inf]** | S (warn) / M (relocate outside the project) | relocating into `node_modules` breaks parity; a warning is none |
| 7 | **No-op stamp file** of the inputs that shape the tree | vlt `a51d4c10` (`node_modules/.vlt/state.json`) | Kite's no-op is already about 40 ms via the hidden-lockfile check (README; `resolve/mod.rs:197-207`) | **no-op**: little left to gain | S | opt-in only, because an extra file under node_modules differs from npm. Could live in the store instead |
| 8 | **Reflink probe on Linux** (FICLONE) before hard linking, for copy-on-write safety on btrfs/XFS | orogene `linkers/mod.rs:364-390`, `hoisted.rs:255-266` | Hard links on Linux plus mtime/size checks before reuse (`src/link.rs`, README "Strict integrity") | **safety on warm installs**, not speed; irrelevant on overlayfs | S | none |
| 9 | **Server-side resolution / semver-on-server endpoints** | utoo npmmirror `GET /name/range` (`http.rs:6-22`, `user_config.rs:464-490`); vlt `/-/vlt/resolve` (`resolve-batch.ts`) | registry.npmjs.org only | Not applicable to npmjs.org. Also unsafe for parity: arborist's pick (avoid ranges, engines, deprecated, `--before`) has to run on the client. Worth knowing as the direction registries are taking | L | breaks parity unless only used as a prefetch hint |

Explicitly **not** adoptable: utoo's corgi packuments (they drop `license`, which breaks the lockfile; see §2.1),
its byte-order-sorted lock maps, its placement model, and vlt's isolated `.vlt` layout and `vlt-lock.json`. These
are other products' choices, not speedups for Kite.

### 4.2 Feature gaps these rivals expose (ranked by likely user demand)

1. **Workspaces**: utoo and vlt both have them (vlt also reads `pnpm-workspace.yaml`). This is the most common
   blocker for monorepos.
2. **Private registries, `.npmrc`, auth and scoped registries**: utoo added them in mid-2026 (`2a659263`,
   `#3103`), and vlt's whole business is registries. Corporate CI and Docker builds need them.
3. **`overrides`**: utoo supports them (`model/override_rule.rs`). They are common in security-patch workflows.
4. **git / http-tarball / `link:` deps**: both rivals support them. vlt pins git deps to commits and fetches hosted
   archives.
5. **Install-script gating and supply-chain checks**: vlt's `--allow-scripts=<selector>`, `vlt audit`, and malware
   and typosquat selectors. Kite could offer an opt-in allow-list without breaking parity, because the default
   still runs scripts like npm.
6. Smaller items: utoo-style `packageManager` self-pinning for reproducible CI; a JSON CLI contract for agents
   (both rivals invest in agent features); `outdated` and `query`-style introspection.

---

## 5. Could not verify / caveats
- No benchmark numbers for utoo against Kite or Bun on the same fixture. `bench/pm-bench*.sh` exists but results
  live only in CI.
- That utoo never checks tarball integrity is concluded from the absence of any caller of `verify_integrity` or
  any `sha512` reference in `crates/pm/src` outside self-pin and publish. A check could be hiding in a dependency
  crate, but none was found in `ruborist` either.
- The gains from ideas 1-5 are estimates from reasoning, not measurements. Idea 3 is the most speculative.
- vlt's registry-side endpoints are closed source since vsr was removed (2026-03-10); only the client contract
  was read.
