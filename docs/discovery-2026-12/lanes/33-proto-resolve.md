# 33 - Prototypes, lane `resolve` (`kite install`/`update`/`uninstall` when the lockfile is recomputed)

Work dir: `/tmp/claude-0/s/745826722896/scratchpad/work/resolve/` (git repo `src-proto/`, branches `master`=P1, `p2`, `p3`,
`p4`, `p9` (= the combined result), `tree-only`, `master-tree`, `p3-tree`, `base-reg`; P6 in worktree `wt/`, branch `p6`).
Patches: `work/resolve/patches/` (`stack/0001..0006`, `p6/0001..0002`, `combined-P1-P4-P9.diff`, `tree-only.diff`,
`combined-plus-P6.diff`). Raw results: `work/resolve/results/*.jsonl`, parity logs `results/parity-*.txt`.
Scripts: `resab.py` (interleaved offline resolve bench), `parity-suite.sh`, `replay.py` (local registry replay with latency),
`p4first.py`, `trimsize.py`, `fetchsizes.sh`.

All timings: repo release profile (`lto=true`, `codegen-units=1`) for every binary, interleaved round-robin, 9 runs unless
stated, median (min), private tmpfs store, **no network** (`unshare -n`; packument cache marked fresh), inside the CPU lock.
Noise: the baseline against an identical copy of itself differed by 2% (large: 7,108 vs 7,254 ms medians) to 7%
(medium), and single-run spread was up to +/-10% (large base 6.3-8.0 s across sessions). Every lockfile produced in every
timed run was hashed: all variants produced byte-identical lockfiles to the baseline (and to `npm --offline`).

## Summary table

| # | Idea | Large offline resolve wall (base 7.17 s) | CPU user+sys | Peak RSS | Parity | Verdict |
|---|---|---:|---:|---:|---|---|
| 0 | baseline | 7,174 (6,806) | 7.6+5.2 s | 4,885 MB | - | - |
| 1 | typed borrowed parse, versions as raw spans | 4,118 (3,777) | 4.2+0.7 s | 849 MB | 34/34 + ERESOLVE | **adopt** |
| 2 | hand-written shallow scanner (on top of 1) | 4,155 (3,841) | same | 847 MB | (unit-tested equal on 1,228 docs) | not worth it |
| 3 | keep only trimmed manifests, drop documents (on 2) | 3,665 (3,573) | 4.3+0.5 s | 444 MB | via P4/P9 suites | adopt (with 4) |
| 4 | on-disk trimmed extract `<name>.kx` (on 3) | 3,607 (3,271) | 3.6+0.3 s | 246 MB | 31/31 + ERESOLVE | **adopt** |
| 9a | tree constant factors (child index, no alloc) (on 4) | 2,745 (2,564) | 2.7+0.4 s | 248 MB | - | adopt |
| 9b | lazy per-edge target resolution (on 9a) = **combined** | **1,823 (1,482)** | 1.7+0.3 s | **248 MB** | 34/34 + ERESOLVE | **adopt** |
| 5 | abbreviated (corgi) packuments | not built: blocked by `license`, `libc`, `_hasShrinkwrap`, `scripts` | | | would break | not worth it |
| 6 | speculative transitive prefetch (on combined) | cold metadata, 50 ms replay: 8,104 -> **5,418** | same | +12 MB | 31/31 + ERESOLVE | **adopt** |
| 7 | start tarball downloads during resolution | estimated only: 1-3 s of a cold no-lockfile install; ~0.1-0.3 s for an add | | | n/a | adopt with caveat (later) |
| 8 | no-change `kite install` loads packuments? | No (strace: 0 opens of `packuments/`, runs with empty cache and no network) | | | | nothing to do |

Other measured rows (large, offline): tree fixes alone on the baseline (`tree-only`) 5,754 / 5,472 ms (parse still
dominates); P1 + tree fixes 2,448 ms / 849 MB; P1+P3 + tree 2,218 ms / 445 MB; combined 1,782-1,921 ms / 249 MB.

**Combined result vs rivals, same `package.json`, warm caches, no network:**

| fixture | kite base | kite combined | npm 10.9.9 `--offline` | bun 1.4.4 `--lockfile-only --offline` |
|---|---:|---:|---:|---:|
| large (914 pkgs) | 7,822 (6,705), 4.9 GB | **1,921 (1,713), 249 MB** | 11,419 (10,492), 643 MB | **110 (95)**, 109 MB |
| medium (306 pkgs) | 1,509 (1,192), 1.06 GB | **245 (199), 54 MB** | 3,168 (2,840), 308 MB | **28 (22)**, 32 MB |

npm's and kite's lockfiles have the same sha256. Bun writes `bun.lock` from its binary manifest cache; it is still
17x (large) / 9x (medium) faster than the combined Kite. **Cached add** (`kite install express --lockfile-only` in an
existing project, offline): large 186 (167) -> 81 (76) ms, RSS 59 -> 25 MB; medium 48 (44) -> 31 (25) ms (baseline self-noise
on medium-add is 46-50 ms, so medium is a small but real gain; large add is 2.3x).

**Two changes that carry most of the gain:** P1 (stop building `serde_json::Value` DOMs for whole packuments: 7.2 -> 4.1 s,
4.9 GB -> 0.85 GB) and P9b (lazy edge resolution in `Tree`: on top of the metadata work 2.75 -> 1.82 s; P1 + tree fixes alone
reach 2.45 s). P4 (compact on-disk extract) is third: it is what takes memory from 850 to 250 MB and saves 0.4 s once the
tree is fast.

**Biggest surprise:** after P1 the resolver is no longer metadata-bound at all. The main thread's arborist tree emulation
(`Tree::refresh` recomputing every edge on every query, with a lowercase `String` allocation per child lookup) was hiding
behind the parse; it was 70-75% of remaining CPU. That is why P2 (faster scanning) buys nothing in wall time.

---

## Step 0: baseline reproduction and the fields Kite reads

Reproduced (`resab.py`, release baseline binary, offline, warm cache; `results/step0.jsonl`):

| scenario | wall med (min) | user | sys | peak RSS |
|---|---:|---:|---:|---:|
| large fresh lockfile | 7,108 (6,826) ms | 7.6 s | 4.9 s | 4,887 MB |
| medium fresh lockfile | 1,216 (1,144) ms | 1.2 s | 1.2 s | 1,064 MB |
| large add `express` | 186 (179) ms | 0.17 s | 0.05 s | 60 MB |
| medium add `express` | 50 (49) ms | 0.04 s | 0.04 s | 36 MB |

`/usr/bin/time -v` on one large run: 7.48 s wall, 7.68 user, 5.61 sys, max RSS 4,998,288 kB, **1.30 M minor page faults**
(sys time is page-faulting in 5 GB). Slightly slower than the baseline report's 6.4 s (load from other agents).

**Packument fields read per document** (`src/resolve/registry.rs`, baseline line numbers):
- `name` (error messages only) :220; `versions` keys :222/229/269-273; `dist-tags` :223/232/257; `time` only when
  `--before` is set :224-228, 207-215.

**Per version, for every candidate** (not only the chosen one): `engines.node`, `engines.npm` (`engine_ok` :193-205,
used :262/:280), `deprecated` (:293-299, used :263/:281).

**Per chosen version** (the whole object is cloned :229/:265/:288, then consumers read):
- `normalize_manifest` (registry.rs:311-385): `bundledDependencies`, `bundleDependencies`, `dependencies`,
  `optionalDependencies`, `scripts`, `funding`, `bin`, `name`, `dist.tarball`, `dist.integrity`, `dist.shasum`.
- `build.rs:483` `_hasShrinkwrap`; :490 `bundleDependencies`; :500-511 `dependencies`/`optionalDependencies`/
  `peerDependencies` (prefetch); :553-554 `_resolved`/`_integrity`; :901 `os`/`cpu`/`libc` (EBADPLATFORM).
- `tree.rs:205-250` `load_deps`: `peerDependencies`, `peerDependenciesMeta`, `dependencies`, `optionalDependencies`
  (`devDependencies` only for tops); `tree.rs:383,387` `name`, `version`.
- Lockfile writer: `lockmeta.rs:23-41` `PKG_META_KEYS` (`version`, `dependencies`, `peerDependencies`,
  `peerDependenciesMeta`, `optionalDependencies`, `bundleDependencies`, `acceptDependencies`, `funding`, `engines`, `os`,
  `cpu`, `_integrity`, `license`, `_hasShrinkwrap`, `hasInstallScript`, `bin`, `deprecated`, `workspaces`), :100 `name`,
  :107 `devDependencies` (top only); `save.rs:18-29` `hasInstallScript`, `scripts.{install,preinstall,postinstall}`.

That is about 22 top-level fields per version; everything else (`readme`, `maintainers`, `_npmUser`, `description`,
`repository`, `directories`, other scripts, `dist.signatures`/`fileCount`/`unpackedSize`, ...) is never read. Trimming
each version to those fields shrinks the 701 MB of full documents to **135 MB** (144 MB with `time`), 218,085 versions.

## P1: typed, borrowed deserialisation (`patches/stack/0001`, +204/-52, new `src/resolve/packument.rs`)

`Packument` = raw body bytes + `IndexMap<version, byte range>` + `dist-tags` + `time` span. A `#[derive(Deserialize)]`
struct borrows `name`, takes `dist-tags`, `versions` (custom visitor collecting `(Cow<str>, &RawValue)` in document order,
duplicate keys keep first position/last value like `preserve_order`) and `time` as `&RawValue`; unknown fields are skipped
by serde without allocating. `pick` parses only `{engines, deprecated}` of candidates (`PickMeta`) and the chosen
version's full `Map` from its slice. `time` is parsed lazily (`OnceLock`) only under `--before`. Features added:
`serde/derive`, `serde_json/raw_value`, `indexmap` (all already in `Cargo.lock`).

Single-thread parse micro-benchmark over the 992 large-fixture documents (701 MB, release profile, three rounds):
`serde_json::Value` 5.9-7.4 s; typed + RawValue **0.41-0.55 s (about 14x)**; P2 scanner 0.42-0.48 s.

Result: large 7,174 -> 4,118 ms, RSS 4.9 GB -> 849 MB (now body bytes), sys 5.2 -> 0.7 s; medium 1,263 -> 539 ms,
1,063 -> 201 MB. Parity: full suite 34/34 identical (the CI matrix: noop/fresh chief and pi, 7 add variants, uninstall,
update-one, update-all, every `tests/fixtures/resolve/*` fresh, minified/tabs adds, `--before=2025-01-01` express,
`--before=2025-06-01` react-stack, plus noop/fresh/add on `large`) and both npm and kite refuse the ERESOLVE case
(react 17 + react-dom 18). `cargo test` 57/57. **Adopt.** Effort to productise: S-M (done here bar polish). Risk: low;
the chosen manifest is parsed from the same bytes, so values are identical; invalid JSON is still rejected.

## P2: shallow scan (`patches/stack/0002`, +269)

A hand-written scanner (memchr2 for string ends, bracket depth for skipping) indexes top-level keys and `versions`
without serde, falling back to serde on anything unexpected. Unit test `scan_matches_serde_dir` checked it equals the
serde index on all 1,228 cached documents. Measured: 4,155 ms vs P1's 4,118 (not distinguishable), parse micro-bench
0.42-0.48 s vs 0.41-0.55 s. serde's `ignore_value` already runs at ~1.5 GB/s, and after P1 parsing is ~0.45 s of CPU spread
over 24 workers, off the critical path. simd-json/sonic-rs were therefore not tried (no headroom to win; they would add a
dependency and binary size). **Not worth it.**

## P3: drop documents, keep trimmed manifests (`patches/stack/0003`, +114)

After indexing, each version object is rewritten keeping only the fields listed in Step 0 (`scripts` filtered to the
three install hooks, `dist` to `tarball`/`integrity`/`shasum`), each value copied byte for byte; the `time` map is
kept; the full body is dropped. Large: 4,155 -> 3,665 ms (sys 0.73 -> 0.52 s), RSS 847 -> 444 MB; medium 539 -> 465 ms,
201 -> 90 MB. (Remaining RSS above the 135 MB of extracts is transient 24 x body buffers and glibc arena retention.)
Parity covered by the P4/P9 suites, which include it. **Adopt together with P4.** Risk: a future reader of a field
not in the keep-list silently sees nothing; the keep-list must live next to `PKG_META_KEYS` with a test.

## P4: compact on-disk extract (`patches/stack/0004`, +54/-4)

Format chosen for simplicity: trimmed JSON (`{"name","dist-tags","time","versions":{v:{trimmed}}}`) in
`<store>/packuments/<name>.kx`, first line `kx1\t<etag>\t<body length>`. The loader accepts it only if the ETag equals
the `.etag` file's and the length equals the current `.json` body; otherwise it rebuilds from the body. It is written
(tmp + rename) whenever a body is parsed (200 response or first use of an old cache). A binary format was not needed:
loading the trimmed JSON with the P1 parser costs about 0.1 s of CPU for the whole large set.

- Size: 168 MB of extracts vs 801 MB of bodies for 1,228 documents (4.8x). The full bodies are still written (for
  compatibility); dropping them would save 80% of the cache, since revalidation needs only the ETag.
- Load: large 3,665 -> 3,607 ms (not distinguishable while the tree dominated), CPU 4.8 -> 3.9 s, RSS 444 -> 246 MB;
  medium 465 -> 335 ms, 90 -> 54 MB. With the tree fixed (P3+tree 2,218 ms vs combined 1,782 ms) P4 saves ~0.44 s wall.
- First run (no extracts yet, 5 runs): 4,075 ms vs P3's 4,027; writing extracts costs ~0.15 s sys, invisible in wall.
- Revalidation verified: with all `.etag` times zeroed, a run made 304 requests and opened 211 `.kx` files and **zero**
  `packuments/*.json` (strace). A changed upstream document (bogus ETag -> 200) rewrote body, extract and meta together.
  A body rewritten by another program (length changed, same ETag) was detected and the extract rebuilt. Lockfiles equal.
- `--before`: the extract keeps the whole `time` map, so `--before` resolves from it unchanged (both `--before` parity
  scenarios passed). A cooldown feature would work the same way.
- Parity: 31/31 + ERESOLVE (`results/parity-p4.txt`). **Adopt.** Effort S-M. Risks: two kite versions sharing a store
  (mitigated by the header check; bump `kx1` when the keep-list changes).

## P9 (not in the brief's list, same lane): the tree hot path (`patches/stack/0005-0006`, tree.rs +~110)

Perf of P1 showed the main thread in `Tree::refresh` (17% self), `str::to_lowercase` via `Tree::child` (10.5%),
memcmp (10%), malloc/free (~20%). `refresh` recomputes **every** edge target whenever anything in the tree changed, and
every query (`edge_valid`, `edge_to`, `edges_in`) triggers it.
- **P9a** (constant factors): a `HashMap` child index next to the ordered `children` Vec, an allocation-free lowercase
  key for ASCII names, no `Edge`/name clones in `refresh`/`edge_valid`. 3,607 -> 2,745 ms.
- **P9b**: a generation counter bumped on every structural change; `edge_to`/`edge_valid` resolve just the queried edge
  when its cached target is from an older generation; `edges_in` and explicit `refresh()` still do the full pass.
  2,745 -> **1,823 ms**. Semantics are unchanged by construction (the same `resolve(from, name)` on the same tree).
- Alone on the baseline (`tree-only`): 7,174 -> 5,754 ms, because the parse still dominates.
- Remaining profile of the combined binary: `refresh` reached through `edges_in` (`visit_placed`) is still ~34% and
  `place_dep` ~24%; an incremental `edges_in` (index edges by name, update on change) is the next lever.
- Parity: 34/34 + ERESOLVE (`results/parity-p9.txt`), `cargo test` 58/58. **Adopt.** Effort S (9a) / M (9b, with a
  differential test against the full refresh). Note: the 0006 patch also carries a `cargo fmt` reflow of
  `packument.rs`/`fetch.rs` (cosmetic).

## P5: abbreviated packuments, settled with evidence

- **npm 10.9 fetches full documents during install.** `buildIdealTree#fetchManifest` passes `fullMetadata: true`
  (`repos/npm-cli`, tag v10.9.9, `workspaces/arborist/lib/arborist/build-ideal-tree.js:1188-1193`), added by commit
  `8382fb3f6` "fix: fetch full packument so that libc can be assessed" (Jan 2024, first in v10.4.0). pacote 19.0.2's
  default is corgi (`node_modules/pacote/lib/registry.js:15`, accept header chosen at :74 from `fullMetadata`), and
  `fetcher.js:79` forces full when `before` is set. Only the lockfile-inflate path (`build-ideal-tree.js:715-719`) uses
  `fullMetadata: false`. So report 13's "pacote asks for corgi" is true of pacote, but arborist overrides it.
- **Fields Kite needs that corgi lacks** (fetched corgi and full for react, next, esbuild, @swc/core, fsevents,
  typescript, @swc/core-linux-x64-musl): corgi version keys are only `bin, bundleDependencies, cpu, dependencies,
  deprecated, devDependencies, dist, engines, funding, hasInstallScript, name, optionalDependencies, os,
  peerDependencies, peerDependenciesMeta, version`. Missing: **`license`** (0 of 12,503 versions in corgi vs 12,424 in
  full; written into almost every lockfile entry), **`libc`** (`@swc/core-linux-x64-musl`: full `["musl"]`, corgi none;
  needed for EBADPLATFORM), `_hasShrinkwrap` (kite refuses shrinkwrapped packages), `scripts` (corgi has
  `hasInstallScript` instead, a different source), top-level `time` (for `--before`). `deprecated`/`bundleDependencies`
  are dropped only when falsy (no output difference).
- **Sizes for the large set** (992 real-registry requests each): corgi 84 MB gzip / 304 MB raw vs full 108 MB gzip / 701 MB
  raw. Only 22% less transfer; the P4 extract (135 MB raw, from full documents) is already smaller than corgi raw.
- **Hybrid:** "corgi first, full for packages that reach the lockfile" fetches corgi plus full for nearly every package
  (almost all fetched packages are picked), so it is worse than full alone. A Deno-style "corgi unless modified after the
  cutoff" applies only to cooldown/`--before` and still lacks `license`. **Not worth it**; blocked by `license` (and
  `libc`) for byte parity. Not prototyped.

## P6: speculative transitive prefetch (`patches/p6/0002`, registry.rs/build.rs +229/-115)

When a packument arrives on a worker, each spec hinted for it is picked (same npm-pick-manifest code, moved to a free
function) and the picked version's `dependencies`/`optionalDependencies`/non-optional `peerDependencies` are hinted in
turn (dedup by `(name, spec)`; hints for an in-flight name are attached under the `done` lock so none is lost). The
builder's one-level prefetch now passes specs. `KITE_NO_SPECULATE=1` restores the old behaviour in the same binary.
A benchmark-only hook (`patches/p6/0001`, `KITE_BENCH_REGISTRY`) points packument requests at `replay.py`, a local
server replaying the cached documents with a 50 ms time-to-first-byte (tc netem was not used; sleep-based latency is
reproducible). Empty metadata cache per run, 7 runs interleaved:

| | combined, speculation off | combined + P6 | baseline (3 runs) |
|---|---:|---:|---:|
| large | 8,104 (7,807) | **5,418 (4,813)** | 10,870 (10,395), 4.9 GB |
| medium | 3,400 (3,200) | **2,222 (2,117)** | - |

Extra traffic: large 997 vs 992 documents (+2.6% bytes) and 34 requests for names outside the replay set (packages never
needed; on the real registry these would be extra 200s); medium 337 vs 335. Lockfiles identical; parity 31/31 + ERESOLVE
on the real registry (`results/parity-p6.txt`). The Python replay server limits throughput, so absolute numbers are
pessimistic; the relative gain (-33/-35%) is the result. **Adopt.** Effort S-M. Risk: mispredictions only cost requests.

## P7: start tarball downloads during resolution (estimate, not built)

From measured phases: a no-lockfile `kite install` of large = resolve with cold metadata (baseline 8.9-9.4 s real
registry; combined+P6 ~5 s on the replay) + reify (`fetch+store` 1.1-4.2 s cold, KITE_TIMING in report 00). Metadata
fetching is latency-bound with idle CPU, so overlapping the 839 tarball downloads could hide most of the fetch phase:
**about 1-3 s of a 6-13 s cold install (10-25%)**, less on a bandwidth-bound link (same 108 MB + 175 MB total either way).
For `kite install <pkg>` in an existing project only the new packages download (express: ~30 small tarballs), so the
gain is about 0.1-0.3 s. Zero effect on `kite ci`. Needs a store writer callable from registry workers and must skip
platform-incompatible optionals. **Adopt with caveat**, after P1/P4/P6.

## P8: the no-change `kite install`

Confirmed: it never loads packuments. `kite install --lockfile-only` on large with its lockfile, an empty packument
cache and no network (`unshare -n`) succeeded with zero `packuments/` opens; the full `kite install` (reify, chief with
node_modules present) likewise made zero `packuments/` opens. Reason: `build_deps` prefetches only the root's problem
edges (`build.rs:697-712`) and `fetch_manifest` runs only for nodes that need resolving. Nothing to do.

## What I could not measure, and caveats
- Bun cannot be compared on output (it writes `bun.lock`); it was timed on the same `package.json` with its own warm
  cache. npm was timed with `--offline` on a warm cache.
- Cold real-registry comparisons were avoided (rate-limited DNS); P6 uses the replay server instead.
- Memory pressure from other agents OOM-killed some baseline runs (5 GB each); those runs were retried, and one P6
  baseline set was cut to 3 runs.
- One truncated binary copy (concurrent build) segfaulted once; it was rebuilt and checked with `cmp` before timing.
