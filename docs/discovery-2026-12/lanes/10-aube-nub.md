# 10 - aube and nub

Repos: `repos/aube` (HEAD `b0bb741`, 2026-12-04, latest tag v2.11.3 2026-12-03, MIT, Rust) and
`repos/nub` (HEAD `044ce8fe`, 2026-12-05, v0.11.4, MIT, Rust). Neither was built or run. Paths are
relative to each clone root unless prefixed `kite:` (= `/home/user/kite`). The baseline report
`00-kite-baseline.md` did not exist when this was written, so Kite claims are cited from Kite source directly.

Labels: **[src]** verified in source, **[docs]** from release notes/docs, **[inf]** inferred.

---

## 0. Headline: how faithful is aube's npm compatibility?

**Short answer: aube is lockfile-compatible with npm, not result-compatible. Kite's "exactly npm"
claim is still a real differentiator. The lockfile half of the gap is narrowing.**

### The `node_modules` tree is not npm's
- **Default layout is isolated/symlinked.** `docs/npm-users.md` says so: "aube's default
  `node_modules` layout is isolated, not flat", and packages are installed "into `node_modules/.aube/`"
  **[docs]**. `docs/package-manager/node-modules.md:7-22` shows the
  `node_modules/react -> .aube/react@18.2.0/node_modules/react` layout. Outside CI the default also
  turns on a *global* virtual store, which symlinks project entries to per-user shared package
  directories **[docs]**.
- **Hoisted mode is opt-in (`--node-linker=hoisted`) and does not follow npm's placement.**
  The hoisted planner (`crates/aube-linker/src/hoisted.rs:11-31`) is aube's own BFS. It ranks
  competing versions by "an explicit root dependency wins; otherwise the version used by the most
  distinct dependents", then puts each package at the shallowest free ancestor **[src]**. It does
  **not** read the `node_modules/...` install paths recorded in `package-lock.json`; there are no
  references to the lockfile in `crates/aube-linker/src/*.rs`. Arborist's placement and peer-set rules
  are not modelled, so for non-trivial trees the placement can differ from what `npm ci` builds from the
  same lockfile **[inf]**.
- **Extra files land in the tree.** aube writes `node_modules/.aube-lock.yaml`
  (`crates/aube/src/commands/install/hidden_lockfile.rs:1-3,23-25`), a `node_modules/.aube-state/`
  directory (`crates/aube/src/state.rs:15-17,28-40`) and `.modules.yaml`. It does not write npm's
  `node_modules/.package-lock.json`. nub's npm-ci action uses the presence of `node_modules/.modules.yaml`
  as proof that the install ran on its engine (`npm-ci/action.yml`, last line of the run step) **[src]**.
- **Dependency lifecycle scripts are blocked by default.** Only packages on the allow policy or the
  built-in trusted list run (`README.md` "Dependency builds and security"; setting
  `useDefaultTrustedDependencies` default true, `crates/aube-settings/settings.toml`) **[src]**. Any
  package with a postinstall therefore leaves a different tree than npm would.
- **Fresh resolution is not npm's resolution.** aube's resolver is pnpm-modelled
  (`crates/aube-resolver/src/trust.rs:3` "Mirrors pnpm's failIfTrustDowngraded"; CHANGELOG items
  "match pnpm importer peer semantics", #1399). `minimumReleaseAge` defaults to **1440 minutes**
  (`crates/aube-settings/settings.toml:280-289`, "matching pnpm v11") **[src]**. The docs themselves say
  that keeping the format "does not ... guarantee identical version selection"
  (`docs/package-manager/lockfiles.md`, "Write behavior") **[docs]**.

### The `package-lock.json` writer: close to npm's bytes, but checked only for self-consistency
- The writer rebuilds a hoist/nest tree from a flat `name@version` graph
  (`crates/aube-lockfile/src/npm/write.rs:100-131`). Its doc comment lists the "lossy areas":
  peer-contextualized variants collapse to one entry, and `link:` deps are not emitted **[src]**.
- It goes out of its way to match npm's serialization:
  - `sort_keys_like_npm` reproduces `json-stringify-nice` ordering, including JS array-index key order
    and an ICU `localeCompare(_, 'en')` approximation (`write.rs:850-951`).
  - `preferred_placements` keeps npm's existing install paths when their identities still exist
    (`write.rs:953-990`).
  - `PriorLibc` emits `libc` only when the project's npm version would (`write.rs:988-1000`).
  - A trailing newline is added (`write.rs:844`).
  All **[src]**.
- **What the tests actually check:**
  - `test/package_lock_write.bats` (762 lines): format preservation (no `aube-lock.yaml` created),
    `grep -c '"lockfileVersion": 3'`, `grep` for a package key, and that aube can re-install from its own
    output (e.g. lines 12-42, 223-262) **[src]**.
  - `crates/aube-lockfile/src/npm/tests.rs` (4.5k lines): read→write round-trips. One proptest asserts that
    a synthetic npm-ordered lockfile is written back **byte-identical** (`npm_ordered_entries_roundtrip_byte_identical`,
    `tests.rs:3047-3082`). Others compare `written["packages"] == original["packages"]` (`tests.rs:3360-3817`)
    **[src]**.
  - **No aube test runs real npm and diffs its lockfile or its `node_modules` against aube's.** A grep of
    `test/*.bats` for `npm ci` / `npm install` finds only comments and unrelated uses **[src]**.
  - `test/hoisted.bats` checks shape only: flat tree, nested conflict, no `.aube` directory, and
    `require()` resolves (lines 12-90) **[src]**.
- **nub adds the only real-npm gate in either repo.** `tests/aube-conformance/README.md` ("The gates"):
  nub writes `package-lock.json`, pinned real `npm ci` must accept it, and a follow-up `npm install`
  must leave it **byte-identical** (a fixpoint test). It covers 8 fixtures (simple, workspace,
  peer-heavy, overrides, platform-optional, scoped, git-dep, patched). `workspace × npm` is skipped by
  design. `expected-failures.txt` currently has no entries **[src]**. This proves npm considers the file
  canonical. It does not prove the resolution equals what npm would pick from scratch, and it says
  nothing about `node_modules`.

### Verdict for Kite
| Kite claim | aube | nub (npm-ci action) |
|---|---|---|
| Same `node_modules` file for file | No. Isolated by default; hoisted uses its own planner; adds `.aube-*` files | Hoisted (`npm_config_node_linker: hoisted`), same planner, adds `.modules.yaml` |
| Same `package-lock.json` byte for byte | Approximated (npm key order, keeps prior placements); round-trip tested only | Real-npm fixpoint test on 8 fixtures |
| Same resolution as npm | No (24 h age gate, pnpm-style peers) | Same engine |
| Lifecycle scripts as npm runs them | No (deny by default) | Yes in the npm-ci action ("every lifecycle script runs as it does under npm", `npm-ci/README.md`) |
| Refuse what it cannot reproduce | No such contract | Refuses unknown npm flags (`npm-ci/README.md` inputs table) |

**Implication:** Kite's differentiator holds, but its marketing should be specific. "Same
`package-lock.json`" alone is no longer unique: aube claims it and nub tests a version of it. What is
still unique is the tree, the hidden lockfile, script semantics, `ERESOLVE` parity, and a harness that
diffs against real npm. Kite should publish `harness/parity.sh` results prominently and name the
difference: "npm's `node_modules`, not just npm's lockfile". nub's `nubjs/nub/npm-ci@v0` GitHub Action
(`npm-ci/README.md`) is the most direct competitor to `kite ci` in CI. It is a drop-in `npm ci` step
that never writes the lockfile and runs all scripts, and Kite has no equivalent action **[src]**.

---

## 1. Pipeline (aube)

| Stage | aube | Kite |
|---|---|---|
| Runtime | tokio multi-thread + rayon (`Cargo.toml` workspace deps); a lazy install runtime is built only when the freshness check misses (`crates/aube/src/commands/auto_install.rs:20-50`) [src] | Blocking threads, hand-written pool (`kite:src/pool.rs`), `ureq` 3 |
| Lockfile read | pnpm v9 / experimental v13, npm v2/v3 + shrinkwrap, yarn v1 + berry, bun.lock v1-v3, plus its own `aube-lock.yaml` (`docs/package-manager/lockfiles.md`); all parsed into one `LockfileGraph`. Package subsets are parsed in parallel (#1996) [src/docs] | npm lockfile only, kept as npm's own structure |
| Metadata | Corgi (`application/vnd.npm.install-v1+json`) first (`crates/aube-registry/src/client.rs:42`), full packument when `time` is needed; disk cache with ETag/Last-Modified (`client/packument.rs:594-618`); **embedded "primer"** snapshot (below) [src] | Full packuments (npm's resolver uses them), ETag revalidation (`kite:src/resolve/registry.rs:1-3,74-112`) |
| Resolve | Own pnpm-style resolver with peer-context suffixes (`crates/aube-resolver/src/peer_context.rs`), trust-policy and release-age checks inline (`trust.rs`, `resolve/fetch.rs:110-135`) [src] | Arborist port (placement, peer sets, `ERESOLVE`) |
| Fetch | reqwest. Metadata over **HTTP/2**; tarballs on a separate **HTTP/1.1-only** pool capped at **128** (`client/http.rs:160-200`). Adaptive concurrency limiter (§2) [src] | ureq HTTP/1.1, fixed 64 download threads (`kite:src/install.rs:209-216,712-713`) |
| Verify | SHA-512 SRI over the tarball (`aube-store/src/integrity.rs`); per-file **BLAKE3** for the CAS (`aube-store/src/lib.rs:160-170`, `cas.rs:541-548`) [src] | SHA-1/512 while streaming; the store entry is committed only after a match (README) |
| Extract | flate2 (zlib-ng in the binary, `Cargo.toml` "Archive extraction" comment) → 256 KiB BufReader → tar. Pipelined in **64-entry chunks** with rayon-parallel CAS writes inside one tarball (`aube-store/src/tarball.rs:254-330`). Large entries stream to tempfiles (#1318, v2.0.1) [src] | flate2 zlib-rs, streaming extraction into a temp dir + rename (`kite:src/store.rs:196`) |
| Store | pnpm-style **per-file CAS** (`v1/files/<2-hex>/<blake3>`) plus per-package index files (`aube-store/src/lib.rs:160-170`). Separately, a **global virtual store** of *materialized package directories* reused across projects (`docs/package-manager/global-virtual-store.md`) [src/docs] | Per-package extracted directory keyed by integrity (`kite:src/store.rs:61-72`) |
| Link | Isolated: package dirs materialized under `.aube/<dep_path>` (or symlinked to the GVS), symlink graph. Hoisted: own BFS planner. Files are linked with hardlink on Linux, clonefile on macOS; a per-(src,dst) probe catches EXDEV up front and is memoized (`aube-linker/src/materialize.rs:180-240`) [src] | Hard link (Linux) / clonefile (macOS) into npm's exact tree |
| Bins / scripts | Bins linked per importer; dependency scripts gated by `allowBuilds` + trusted list; optional jail (Landlock + seccomp on Linux: `landlock`, `seccompiler` in `Cargo.toml`; `aube-scripts/src/linux_jail.rs`) [src] | npm's bin-links order, all scripts in npm's phases |
| Bookkeeping | `.aube-state` freshness sidecar plus a per-package BLAKE3 "delta" map and an **LtHash** multiset digest over the graph (`crates/aube/src/state.rs:55-139`, `commands/install/delta.rs`) [src] | `node_modules/.package-lock.json` exactly as arborist writes it (`kite:src/install.rs:1019-1023`) |

Main design difference: aube's speed comes mostly from **not building npm's tree**. On warm local
installs the GVS symlinks whole package directories instead of linking every file. aube's own "no GVS"
row is 2.7x slower on warm installs (§2.3). Kite cannot take that path by default.

---

## 2. Speed techniques (with citations)

### 2.1 Networking
- **Split HTTP stacks** [src]: metadata over h2 with a 16 MiB stream/connection window, adaptive window and
  keep-alive (`crates/aube-registry/src/client/http.rs:290-302`). Tarballs use `http1_only()`
  (`http.rs:282-288`). The rationale (`http.rs:168-190`): npm's CDN advertises about 100-128 concurrent
  h2 streams, and a diag trace showed `tarball_stream_open` with a 565 ms mean from h2 stream queueing.
  Kite's ureq is already HTTP/1.1 for everything, so the tarball half matches. The metadata half (h2,
  brotli/zstd) does not.
- **Tarball concurrency 128 with a matching idle pool** (`http.rs:160-166,238-244`, #2037, v2.11.3) [src].
  Kite uses 64 downloads and 128 idle connections per host (`kite:src/fetch.rs:24-25`, `kite:src/install.rs:216`).
- **Adaptive concurrency limiter** [src] (`crates/aube-util/src/adaptive.rs:180-330`): it shrinks
  multiplicatively on throttles (HTTP 429/503, IO errors). A CUSUM detector on RTT shrinks the limit when
  RTT stays around 2x baseline. The learned limit is persisted between runs (`PersistentState`,
  `adaptive.rs:879-1034`). The `networkConcurrency` default is "auto (workers x3 clamped to 16-128)"
  (`settings.toml`).
- **Stalled-download resend** [src]: if a tarball body is silent for `DEFAULT_STALL_MS = 10_000`
  (`crates/aube-registry/src/config/fetch.rs:58-62`), the connection is dropped and the request is resent
  on a new one, skipping backoff (`client/tarball.rs:135-248`; #2031, v2.11.3; #1974, v2.10.1). Kite waits
  up to `timeout_recv_body(300 s)` (`kite:src/fetch.rs:20`).
- **In-process DNS cache** via hickory with fallback to the OS resolver (`http.rs:303-310`,
  `client/dns.rs`). Also **TLS session-ticket caching** (`aube-util` `http::ticket_cache`, referenced in
  nub's `.claude/skills/aube-bump/SKILL.md`) [src/inf].
- **CDN-friendly User-Agent** with the real version and OS/arch, because "hardcoded 0.1.0 lands in cold
  buckets on Cloudflare/Fastly" (`http.rs:245-256`) [src]. Kite sends `kite/<version>` (`kite:src/fetch.rs:21`);
  check whether this matters for npm's CDN [inf].

### 2.2 Metadata
- **Embedded metadata primer** [src]: at build time the top 2000 packages (release profile) × 100
  versions are serialized with rkyv and zstd-19 into the binary, about 9 MB
  (`crates/aube-resolver/build.rs:12-30,139-150`). At runtime a packument is served from the primer only
  when the registry is the default npm registry *and* the `minimumReleaseAge` cutoff is older than the
  primer snapshot (`resolve/fetch.rs:120-130,537-580`). The primer then seeds the disk cache with its
  ETag. Because the default release age is 24 h, a fresh resolve of popular packages needs **no network
  for metadata**. Shipped v1.6.0 (#397, 2026-05-01). "skip revalidating primer packages on the second
  install" is #2023 (2026-12-02).
- **Mapped packument cache, skip re-hashing unchanged ones** (#2016, v2.11.2) [docs].
- **Read only the manifest fields install needs** (#2002, v2.11.1) [docs].

### 2.3 Filesystem and store
- **One syscall per CAS write**: `open(O_CREAT|O_EXCL)` replaces stat+create, about 15k fewer stats per
  cold install (`aube-store/src/cas.rs:556-575`) [src].
- **Direct-write fast path** that skips tempfile+rename while holding the exclusive store lock, about
  80 µs/file on APFS (`aube-store/src/lib.rs:267-282`) [src].
- **Shards created once before a batch** (`cas.rs:536-540`). Per-package directories are created
  parents-first in one pass (`aube-linker/src/materialize.rs:30-55`, comments at 778-819) [src].
- **Skip per-file chmod in the CAS** and an executable-marker file instead; blocking threads capped on
  Linux (#1598, v2.4.0) [docs].
- **Buffer small tarballs before import, stream large ones** (#1604, #1318) [docs].
- **Link strategy**: hardlink on Linux ("btrfs/xfs hardlink ~2.4-2.6x faster than FICLONE"),
  clonefile on macOS ("~1.91x faster than hardlink"), probe memoized
  (`aube-linker/src/materialize.rs:186-240`) [src]. Same choice as Kite.
- **Global virtual store** (on outside CI, off under CI). Benchmarks: warm 180 ms with GVS vs 484 ms
  without (`benchmarks/results.json`, row `gvs-warm`) [src]. Not adoptable by Kite as a default.
- **Transparent filesystem compression** for opt-in native-addon storage on APFS/btrfs/NTFS
  (`aube-store/src/compression/mod.rs:1-10`, adapted from SocketDev/decmpfs, MIT) [src]. Not relevant to
  overlayfs.

### 2.4 CPU, startup, build
- **mimalloc** global allocator by default (`crates/aube/Cargo.toml:102,106-121`) [src]. Kite uses the
  system allocator (no `global_allocator` in `kite:src`).
- **PGO + BOLT release binaries**: `[profile.release-pgo]` with fat LTO (`Cargo.toml:15-18`) and
  `benchmarks/pgo.bash` driven from `.github/workflows/release.yml:309-475` [src]. Kite: `lto = true`,
  `codegen-units = 1`, no PGO (`kite:Cargo.toml` `[profile.release]`).
- **Non-PIE Linux link** for about 0.6 ms faster startup (#1625, v2.5.1) [docs].
- FxHash/foldhash maps and smallvec for lockfile fields (`Cargo.toml` comments) [src].

### 2.5 No-op / "install before run" fast path (`aubr`)
`ensure_installed` (`crates/aube/src/commands/auto_install.rs:60-140`) calls `check_needs_install`
(`crates/aube/src/state.rs:337-575`). The check, in order:
1. Read a small freshness sidecar JSON (`FreshnessState`, `state.rs:143-216`) in `node_modules/.aube-state/`.
2. Check that the modules dir exists.
3. **Stat the lockfile** and compare `(size, mtime_ns)`; BLAKE3 the lockfile only if that changed
   (`state.rs:430-470`). The accepted limitation, a same-size rewrite with the mtime restored, is
   documented at `state.rs:180-210`.
4. Stat each `package.json`; on a mismatch, hash it, and if the hash differs compare an "install-shape
   digest" so that edits to `scripts` or other irrelevant fields do not trigger an install
   (`state.rs:575-630`).
5. `lstat` each importer's direct-dependency entry and hash the `package.json` of **root direct deps
   only** (`state.rs:1490-1527`, `verify_install_layout` at 1549-1620).
6. Check local `file:` directory fingerprints.

Cost is about O(direct deps) stats plus one small JSON read. The settings hash is deliberately skipped
for `run`/`exec` (`state.rs:520-532`). Benchmark "install && run test (already installed)": aube 26 ms
(14 ms without GVS) vs bun 49, pnpm 130, npm 1177 (`benchmarks/results.json`, row `install-test`) [src].

**Kite today:** `kite run` never installs (`kite:src/run.rs:223`). The `kite install` no-op path follows
arborist `loadActual`. `hidden_lockfile_current` walks every `node_modules` folder and compares mtimes
with `.package-lock.json` (`kite:src/resolve/mod.rs:82-140`). The hidden lockfile is then read
(`kite:src/install.rs:272-300`) and each entry is diffed (`unchanged`, `kite:src/install.rs:416-440`).
This is O(all packages) readdir+stat. It is correct for npm parity, because npm also notices edits under
`node_modules`, and it measures about 40 ms (README). aube's check is cheaper but does not notice
a deleted or edited transitive package. That is a semantic difference Kite should not copy for
`install`.

### 2.6 Docker/CI-specific
- GVS is off under CI (`docs/package-manager/ci.md` "Cache choices"); CI installs materialize into the project.
- Recommended CI cache is `node_modules` itself + `aube install --frozen-lockfile`, which reports
  "Already up to date" via the state sidecar (`ci.md`). There is nothing overlayfs-specific in aube.
  The `NetworkOrOverlay` "unsupported" outcome in the compression module is the only overlay mention
  (`aube-store/src/compression/mod.rs:36-40`) [src].

### 2.7 Benchmark methodology and numbers
`docs/benchmarks.md`, `benchmarks/bench.sh`, `benchmarks/results.json` (updated 2026-12-04) [src]:
- Fixture: about 1400 packages (`benchmarks/fixture.package.json`). Timed with jdx's `tak`, 3 warmups,
  **interleaved shuffled rounds**, median. Samples are spread so drift hits every tool.
- **Hermetic Verdaccio registry** behind a token-bucket throttle, **500 Mbit/s, 50 ms latency**
  (`bench.sh:38-50`). Cold numbers are therefore not npmjs/CDN numbers.
- Machine: Intel Core Ultra 5 325, 8 CPUs, Ubuntu 24.04, kernel 6.8.
- Versions: aube 2.11.3, bun 1.4.5, deno 2.9.8, npm 11.9.0, pnpm 12.26.0, yarn 4.19.0, node 24.14.0.
  vlt is "temporarily disabled" (`bench.sh:24-28`). **Kite is not compared.**
- **Each tool uses its own lockfile; aube uses `aube-lock.yaml`** (`bench.sh:236-246`). aube's
  npm-lockfile path is not benchmarked.

| Scenario (ms, median) | aube | aube no-GVS | bun | deno | pnpm | npm | yarn |
|---|---:|---:|---:|---:|---:|---:|---:|
| Fresh install, warm cache | **180** | 484 | 222 | 537 | 749 | 5757 | 5376 |
| Fresh install, cold cache | 1726 | **1678** | 1715 | 1778 | 17843 | 8386 | 9682 |
| Update after git pull (10 bumps + 2 adds) | 160 | 232 | **146** | 260 | 470 | 2321 | 3164 |
| install && run test, already installed | 26 | **14** | 49 | 81 | 130 | 1177 | 2452 |

Cold is at parity with Bun. That is Kite's known deficit, and aube shows a Rust tool can reach Bun's
cold time. The numbers are not comparable with Kite's 367-package GitHub-runner figures (different
fixture, network model and machine) [inf].

nub's published numbers [docs, `README.md`, `benchmarks/results.md`]:
- Warm frozen install, TanStack Start, 313 deps, macOS: nub 171 ms, bun 686 ms, pnpm 3193 ms, npm 5316 ms.
- `nub run` no-op: 9-15 ms vs npm 104-330 ms.
- `nubx esbuild --version`: 11 ms vs npx 226 ms.
- `nub hello.ts`: 44 ms vs tsx 128 ms.

---

## 3. Recent direction (aube; `crates/aube/CHANGELOG.md`, tags verified by `git tag --sort=creatordate`)

The project started on 2026-04-18 (v1.0.0-beta.1), so the whole history is under 8 months: 116 tags,
v2.0.1 on 2026-08-23, latest v2.11.3 on 2026-12-03.

**Performance (the dominant theme Oct-Dec 2026, almost every release):**
- Peer-dependency pass on deep trees (#2038).
- Tarball cap of 128 with connection reuse (#2037), stalled-download resend (#2031) (v2.11.3).
- OSV checks overlapped with tarball fetches (#2032, #2033).
- Mapped packument cache (#2016); parallel streamed store-index verification (#2009); avoid double-linking
  on warm installs (#2010) (v2.11.2).
- Reuse the lockfile graph and virtual-store hashes (#1999); overlap bookkeeping (#1997); parallel lockfile
  parsing (#1996) (v2.11.1).
- Buffer small tarballs (#1604); cap blocking threads, skip CAS chmod (#1598) (v2.4.0); non-PIE (v2.5.1).
- Earlier: overlap the lockfile write with the link tail (#961, v1.25.2); delta installs; a large
  "split install pipeline" refactor (v1.14-v1.15).

**Features:**
- pnpm experimental v13 lockfile read/write (#1977, #1979, v2.11.0).
- npm-shim mapping of `--workspace(s)` / `--legacy-peer-deps` (v2.10.0, v2.7.1).
- Select which lockfile to read/write (#1649, v2.6.0); Bun 1.4 lockfile + scoped overrides (v2.6.0).
- Reuse the hidden lockfile when the project lockfile is missing (#1594, v2.4.0).
- Bundled curated package extensions (#1369, v2.2.0).
- Embeddability (Rust/N-API/C ABI; v1.28-v1.30) for mise and nub.

**Security / supply chain:**
- Package provenance verification hook for embedders (#1900, v2.9.0).
- npm staged-publish approver from `_npmUser` (#1899).
- `useDefaultTrustedDependencies` opt-out (#1767, v2.8.0).
- Trust-policy checks (#1144, v1.35.0); staged-publish trust (#810, v1.17.0).
- OSV malware checks with a bloom prefilter (`crates/aube-registry/src/osv_bloom_client.rs:1-8`), and the
  content sniffer for lifecycle scripts (`crates/aube-scripts/src/content_sniff.rs`).
- Only standard git transports (#2027, unreleased at HEAD).

**`V3.md`** (planned breaking changes, `V3.md:1-21`) [src]:
1. Drop Intel-macOS FFI artifacts.
2. **Make `jailBuilds` default true**, i.e. sandbox every approved dependency build.

That is the visible direction: tighter security defaults.

**Root `CHANGELOG.md`** only covers v1.0.0-beta.2 (rustls switch, npm distribution). Current notes
live in `crates/*/CHANGELOG.md` and GitHub Releases (`CHANGELOG.md:1-5`) [src].

**What they are iterating on right now** (commits 2026-11-20..12-04): resolver peer performance,
OSV/advisory overlap, network robustness (stalls, connection reuse), Windows linker fixes, and PGO CI.

### nub direction (brief)
- nub vendors aube at **v2.2.9** (`vendor/aube/UPSTREAM`: commit `79906840d9`), about 3 months behind
  upstream. It is merged with a documented 3-way "venue" process (`.claude/skills/aube-bump/SKILL.md`).
- The fork is large: **313 files, +95,460 / -12,404 lines** vs upstream v2.2.9 in `crates/` (measured
  with `git diff --no-index --stat` against `git archive v2.2.9`) [src]. Notable additions:
  - **`aube-semver`**, a new crate that "reads and matches ranges exactly as npm's semver 7.x"
    because the `node-semver` crate misreads `<=11`, `>=2 <1`, commas and leading zeros
    (`vendor/aube/crates/aube-semver/src/lib.rs:1-12`). This is a correctness bug class in upstream aube,
    and Kite should check that its own engine is not affected (Kite fuzzes against node-semver,
    `kite:README.md` "Semantics").
  - Branding/identity layer (`aube-util/src/identity.rs`); agent-sandbox detection (`agent_sandbox.rs`);
    age-gate sinks (`age_gate.rs`).
  - Extract-time phantom-dependency scanner hook (`aube-store/src/phantom_hook.rs`), backed by nub's
    oxc-based `crates/nub-phantom*`.
  - `defaultTrust` build floor (`aube/src/commands/install/default_trust.rs`).
  - yarnrc support (`aube-registry/src/config/yarnrc.rs`).
  - Large rewrites of `hoisted.rs` (+2056 lines; adds a "must not step between a resolved consumer
    and its provider" rule, `hoisted.rs:29-37` in the vendor tree), npm/yarn/pnpm lockfile writers and
    tests, and `state.rs`.
- nub's own CI runs aube's full test suite on the vendored tree plus the real-PM conformance harness
  (`.github/workflows/aube-parity.yml`) [src].

---

## 4. nub: what it adds and its TypeScript path

**What nub adds on top of aube** (`README.md`) [docs]:
- A file runner on **stock Node** (`nub file.ts`). It uses `--import`/`--require` preloads,
  `module.registerHooks()` for transpile and resolution, and an N-API addon embedding oxc.
- Polyfills/unflagging of modern APIs; Node version provisioning from `devEngines` / `.node-version` /
  `.nvmrc` / `engines`.
- `nub run` with the pnpm filter grammar, `nubx`/`dlx`, `nubr` unified runner, watch mode,
  Corepack-style `nub pm` shims, `nub compile` (single executable via Rolldown + embedded Node,
  `crates/nub-core/src/compile.rs:1-12`).
- An "incumbent" compat mode that reads only the detected PM's config (README table).
- The `npm-ci` GitHub Action.
- The **default layout is isolated for every project**, with the virtual store in `node_modules/.store`
  (`crates/nub-cli/src/pm_engine/mod.rs:3039-3042,3190-3215`) [src].
- Security defaults: block postinstall, OSV during resolution, refuse provenance downgrades, 24 h release age (README).

**TypeScript via oxc** [src]:
- `crates/nub-native/src/transform.rs:1-23` is a "faithful, trimmed mirror" of oxc's napi
  `transformer.rs` at `crates_v0.140.0`. The goal is output **byte-identical to the `oxc-transform` npm
  package** at the same version, gated by a "transpile-parity corpus". It drops async transform, Vite
  module-runner transforms and isolated declarations. Its parity target is oxc-transform, **not `tsc`**.
- Per-file **on-demand** transpilation at module load, with a blake3 disk cache. The key folds in nub
  version, schema, build id, source, extension, tsconfig hash, package `type`, filename and URL band.
  Atomic tmp+rename writes. The cached body is final (source map + `//# sourceURL` appended)
  (`crates/nub-native/src/cache.rs:1-22`).
- Module-format and decorator detection with the same oxc parser, mirroring Node's
  `--experimental-detect-module` (`crates/nub-native/src/detect.rs:1-18`).
- A tsconfig reader mirroring `get-tsconfig@4.14.0`: `extends` chains, `${configDir}`, `paths` matcher;
  Yarn PnP `extends` is an intentional gap (`crates/nub-tsconfig/src/lib.rs:1-25`).
- Supports enums, namespaces, decorators + `emitDecoratorMetadata`, JSX/TSX, and `using` downlevel (README).

**Compared with Kite** (`kite:src/transpile.rs`, `kite:src/build.rs`):
- Kite hand-wires `Parser → SemanticBuilder → Transformer::build_with_scoping → Codegen`
  (`kite:src/transpile.rs:376-450`, oxc 0.158 per `kite:Cargo.toml:19`). A visitor refuses constructs whose
  output would differ from tsc (`transpile.rs:129-240`: enums, namespaces, decorators, `import =`,
  `export =`). Kite targets **tsc's emitted syntax tree**, whole-project, written to `outDir`. It skips
  unchanged outputs (`kite:src/build.rs:201`).
- nub targets **runtime execution**, so it accepts everything oxc can transform and makes no tsc-parity
  claim. Different products. The one transferable idea is a **content-keyed transpile cache**
  (blake3 over source + options + tool version). For `kite build` this would skip parse/transform for
  unchanged files on large projects. Kite currently re-transpiles every file and only avoids rewriting
  identical outputs [inf from `build.rs:201`].
- nub supports enums, namespaces and decorators through oxc. Whether oxc's output for these matches tsc
  is exactly what Kite refuses to assume; nub does not claim it either.

---

## 5. Applicability to Kite (ranked)

| # | Idea | Where in rival | Kite today | Benefit (path, size, reasoning) | Effort | Parity risk |
|---|---|---|---|---|---|---|
| 1 | **Stalled-download resend**: drop and resend a tarball whose body is silent for 10 s, skipping backoff | `aube-registry/src/config/fetch.rs:58-62`, `client/tarball.rs:135-248` | `timeout_recv_body(300 s)`, 3 attempts with backoff (`kite:src/fetch.rs:12,20,50-60`) | **Cold**, tail latency. A stuck CDN flow currently costs up to 5 minutes; usually 0, occasionally huge in CI/Docker | S | none |
| 2 | **PGO (+ optional BOLT) release builds and mimalloc** | `Cargo.toml:15-18`, `benchmarks/pgo.bash`, `release.yml:309-475`; `crates/aube/Cargo.toml:102-121` | fat LTO only, system malloc (`kite:Cargo.toml` profile) | **Cold + warm CPU**: tar/gzip parse, JSON, hashing. Typically 5-15% CPU for PGO and a few % for mimalloc on alloc-heavy JSON [inf]. Must keep Kite's "built twice, byte-identical" release check: use a committed `.profdata`; BOLT may hurt reproducibility | S-M | none |
| 3 | **Within-tarball parallel writes for big packages**: chunk tar entries (64) and write chunks in parallel; buffer small tarballs in memory before extracting | `aube-store/src/tarball.rs:254-330`; #1604 | One download thread extracts its own tarball serially (`kite:src/install.rs:712-716`, `kite:src/store.rs:139`) | **Cold** critical path. The few huge packages (typescript, next, @swc/*, esbuild binaries) finish last, so parallelizing them shortens the tail [inf]. Kite's measured cold deficit to Bun is about 0.4 s | M | none (file contents and modes unchanged) |
| 4 | **Adaptive network concurrency** (AIMD on 429/503/IO errors, RTT-regime shrink, persisted seed) | `aube-util/src/adaptive.rs:180-330,879-1034` | Fixed 64 (`kite:src/install.rs:209-216`) | **Cold**. Avoids over-subscribing slow links and under-using fast ones; persisting the seed helps repeated CI runs. Moderate; mainly robustness | M | none |
| 5 | **Syscall diet on store writes**: `O_CREAT\|O_EXCL` open instead of stat+create, create shard/parent dirs once parents-first, avoid per-file chmod where the mode is already right | `aube-store/src/cas.rs:536-575`; `aube-linker/src/materialize.rs:30-55`; #1598 | Kite extracts into a temp dir and renames (`kite:src/store.rs:196`); per-file dir/mode handling not audited here | **Cold** (extract) and **warm** (link). Small per file, multiplied by about 30k files. Profile first | S | none if final modes are identical (Kite's parity harness checks modes) |
| 6 | **Overlap tail bookkeeping**: write `package-lock.json` / hidden lockfile and other state while the link/bin tail runs | #961 (v1.25.2), #1997 (v2.11.1) | Hidden lockfile written after linking (`kite:src/install.rs:922-924`) | **Cold/warm**, a few ms to tens of ms | S | none (same bytes, same final state; must not be visible to scripts that read it, since npm writes it after reify) |
| 7 | **`kite run` auto-install (opt-in) with an O(direct deps) freshness sidecar *stored outside `node_modules`*** (e.g. in the store dir keyed by project path) | `crates/aube/src/state.rs:337-575`, `commands/auto_install.rs:60-140` | `run` never installs (`kite:src/run.rs:223`); `install` no-op walks all of `node_modules` (`kite:src/resolve/mod.rs:82-140`) | **No-op** DX: about 26 ms vs npm's 1.2 s in aube's bench. Keep arborist semantics for `install`; only `run --install` uses the cheap check | M | **opt-in only**: npm does not auto-install. A sidecar *inside* `node_modules` would break tree parity |
| 8 | HTTP/2 + brotli/zstd for **metadata only** | `client/http.rs:262-302` | ureq HTTP/1.1, gzip (`kite:Cargo.toml:25`) | **Resolve** (`install`/`update` with cache misses). Helps many small requests; ureq has no h2, so this means a second HTTP stack | L | none |
| 9 | **Embedded metadata primer** | `aube-resolver/build.rs`, `src/primer.rs`, `resolve/fetch.rs:120-130,537-580` | none | **Resolve** for fresh `install` only | M | **opt-in only.** npm picks against today's registry. A snapshot is only valid when `--before DATE` is older than the snapshot (Kite has `--before`, README) |
| 10 | Content-keyed transpile cache for `kite build` | `nub-native/src/cache.rs:1-22` | Re-transpiles all files; skips identical writes (`kite:src/build.rs:201`) | **Build**: large repos, repeated builds; already only 27 ms on 124k lines, so the gain is small | S-M | none (same output) |
| 11 | Global virtual store / isolated layout | `docs/package-manager/global-virtual-store.md`; `aube-linker` | N/A | Large **warm** win in aube's bench (180 vs 484 ms) | L | **breaks parity**. Report only as the bet rivals make |

Not recommended: aube's delta/LtHash machinery. Kite already diffs the desired tree against the hidden
lockfile like arborist (`kite:src/install.rs:416-440,567`). The critical-path fetch reorder for native
builds (`commands/install/critical_path.rs:1-12`) only pays off if builds start before the tree is
complete, which npm does not do.

### Feature gaps this rival exposes (ranked by likely user impact)
1. **`.npmrc`, private/scoped registries and auth.** aube does per-registry auth, scoped tokens,
   client certificates and `npmrcAuthFile` (`crates/aube-registry/src/config/{npmrc,token,load}.rs`;
   #899). This blocks most company use of Kite.
2. **Workspaces.** aube reads npm `workspaces` in `package-lock.json` and writes member entries back
   (`test/package_lock_write.bats:378-492`), and supports filters and catalogs.
3. **`overrides`.** aube: `crates/aube-resolver/src/override_rule.rs`, `aube-lockfile/src/override_match.rs`.
4. **Git, remote-tarball and `file:` tarball deps.** aube: `aube-store/src/git.rs`,
   `test/git_deps.bats`, `test/remote_tarball_deps.bats`. Recent hardening limits git to standard
   transports (#2027).
5. **Opt-in supply-chain policy:** release-age cooldown, script allowlist, provenance/trust downgrade
   checks, OSV malware check. npm itself is heading here (`repos/npm-cli/workspaces/arborist/lib/`
   has `release-age-exclude.js`, `script-allowed.js`, `unreviewed-scripts.js` per the inventory), so
   Kite can add these **as npm defines them** without breaking parity. aube's defaults (24 h, deny
   scripts) would break parity if copied as defaults.
6. **A GitHub Action** (`jdx/aube-action`, `nubjs/nub/npm-ci@v0`). Low effort, and it is where nub
   directly targets Kite's `ci` use case.
7. **`run` auto-install / `exec` dlx-style fallback and Node version pinning.** DX conveniences both rivals use as headline features.
8. Windows (aube and nub both ship it).

---

## Could not verify / caveats
- Did not run either tool, so there is no measured comparison of aube's hoisted tree or lockfile against
  npm's on real projects. The differences above come from reading the algorithms. A quick empirical
  check with Kite's `harness/parity.sh` against `aube ci --node-linker=hoisted` would settle it.
- `linux_jail.rs` has no module doc. The Landlock/seccomp claim rests on `Cargo.toml` deps and the docs.
- The TLS session-ticket cache was seen only by reference (nub skill doc, aube http module comment),
  not read in full.
- aube's benchmark machine, fixture and network model differ from Kite's; the numbers are not directly comparable.
- Whether npm's CDN edge cache really keys on User-Agent (aube's claim) is unverified.
