# 18 - Yarn 6 (zpm), Yarn 4 (berry), Deno npm install path

Scope: zpm at `96ffdf9` (2026-12-05, tag `v6.0.0-rc.24` is 2026-12-03); berry at `8a5fc402` (2026-12-03, latest `@yarnpkg/cli/4.19.0`); deno at `235384119` (2026-12-04, latest tag `v2.9.8`).
Labels: **[src]** verified in source, **[notes]** from release notes, docs or commit messages, **[web]** web search (secondary coverage), **[inf]** inferred.
**Licence warning: zpm is GPL-3.0.** Every zpm technique below is described in my own words as an idea. Do not copy code from it. Berry is BSD-2 and Deno is MIT.

The baseline report `00-kite-baseline.md` did not exist when I wrote this, so every Kite claim below cites Kite source directly.

---

## 1. zpm (Yarn 6, Rust, GPL-3.0)

### 1.1 Why Yarn moved to Rust, and what changes for users
- The reason given is performance: Yarn "was hitting a ceiling on performance - especially within massive monorepos hosting thousands of workspaces". The rewrite started about a year before the January 2026 preview. The team says it focused on strict compatibility first and uses "the exact same test suite" as Berry. The preview was already running in production at Datadog. **[notes]** `website/src/blog/2026-01-28-yarn-6-preview.md:15-21,110`
- Versioning plan **[notes]** (`website/src/docs/getting-started/basics/yarn-6.md`):
  - Yarn 5.x is a JavaScript stepping stone that carries the deprecations.
  - Yarn 6.x is the Rust release.
  - 5.x gets about 30 months of LTS once 6.x is stable.
  - Stable 6.x was promised "not ... until at least Q3 2026". It is still at release candidate 24 in December.
- **Breaking changes** **[notes]** `website/src/docs/getting-started/migrating/breaking-changes.md`:
  - **Plugins are not implemented.** The team is waiting for native plugin patterns (Biome, Oxc) to mature.
  - The Prolog constraints engine is gone; constraints are JavaScript only.
  - `yarnPath` is replaced by **Yarn Switch**, a Rust version manager that reads `packageManager`. It replaces Corepack, which Node is dropping.
  - **`yarn.lock` is now JSON** "to take advantage of fast JSON parsers". Records sit under `entries`, and workspaces are no longer stored in it.
  - The lockfile records checksums for platform-restricted packages, controlled by the new `systemSet` and `systemFetch` settings.
  - About 25 Berry settings were removed.
- **Stricter defaults: Yarn 4 vs Yarn 6** **[notes][src]**:

  | Setting | Yarn 4 | Yarn 6 |
  |---|---|---|
  | `enableScripts` | `true` | `false` |
  | `npmMinimalAgeGate` | `0` | `1d` |
  | `approvedSources` (git and tarball URL dependencies) | open | `[]`, so they are blocked |

  - Migration: the first install that reads an old lockfile writes the old values into `.yarnrc.yml` and prints them, so existing projects keep working.
  - The defaults landed in commit `58cc502` "Port Berry security defaults (#301)" (2026-05-21), first in `v6.0.0-rc.19`.
  - Schema defaults: `packages/zpm-config/schema.json` (`enableScripts` default `false`, `npmMinimalAgeGate` default `"1d"`).
- **Lazy installs are the new default model.** `yarn run`, `yarn exec`, `yarn why` and similar commands check whether manifests, the lockfile or the config changed since the last install, and install silently first if needed. **[notes]** `yarn-6.md` "Lazy installs".
  - Implementation **[src]**: `Project::lazy_install` (`packages/zpm/src/project.rs:2074-2135`) calls `check_install`, which returns `Satisfied` when nothing changed. Change detection uses an mtime-keyed state serialized with rkyv (`packages/zpm/src/diff_finder.rs:15-75`).
  - Separate feature, **lazy dependencies** (#491, 2026-11-30): packages marked `"lazy": true` in `dependenciesMeta` are resolved and locked but downloaded only when one of their binaries first runs. **[src]** `packages/zpm/src/lazy.rs:1-26`
- **Scope creep worth knowing** **[src]**:
  - PyPI and Python support: `resolvers/pypi.rs`, `linker/venv.rs`, the `pythonVersion` setting.
  - Node/Python runtime management through `.node-version` and `.python-version`.
  - A task runner and daemon: `daemon/`, `tasks.rs`.
  - SBOM output (#506), `yarn npm audit` (`commands/npm/audit.rs`), OpenTelemetry.

### 1.2 Install pipeline (with differences from Kite)
1. **Threading model** **[src]**:
   - Async metadata, resolution and fetch run on tokio (`tokio` "full", `packages/zpm/Cargo.toml:48`). Heavy CPU and filesystem work goes to `spawn_blocking` and **rayon** (`Cargo.toml:35`).
   - Kite: a hand-written thread pool and no async runtime (`/home/user/kite/src/pool.rs:1-30`).
2. **Resolve and fetch overlap** **[src]**:
   - `resolve_all` keeps two `FuturesUnordered` worklists, one for resolution and one for fetch, driven by a single `select!`. Each resolution emits an event that queues the fetch and enqueues the children. The comment states the goal: "downloading and packing a parent archive never delays discovery of its child dependencies" (`packages/zpm/src/install.rs:335-420`).
   - Deduplication uses a DashMap of `OnceCell`s (`packages/zpm/src/graph.rs:12-30`).
   - From a lockfile, resolutions are cache hits (`check_resolution_cache`, `install.rs:913`).
3. **Metadata** **[src]** (`packages/zpm/src/http_npm.rs`):
   - It fetches **full packuments** (no abbreviated Accept header found) because the age gate and trust policy need `time` and `_npmUser`.
   - In-process deduplication: `METADATA_CACHE` (`:691`).
   - Disk cache: one rkyv file per URL hash holding body, ETag, Last-Modified and the registry-side fetch time (`:699-707, 887-896`).
   - Revalidation sends `If-None-Match` and `If-Modified-Since` (`:1144-1151`). A 304 response rewrites the date only (`:1184-1199`).
   - Cache writes run in the background and are drained before exit (`:734-762`).
   - Fresh responses are merged with stale cached versions so removed versions still resolve (`:1204-1210`).
4. **Age-gate-aware freshness (no network)** **[src]**:
   - If the cached packument was fetched less than `npmMinimalAgeGate` ago, versions published since then are too young to be picked anyway. The cached copy therefore resolves the same as a fresh one, and the registry is never asked (`resolvers/npm.rs:448-465`, `http_npm.rs:788-818`).
   - "Fetch time" is the registry's `Date` header minus `Age`, so CDN caching cannot fool it (`http_npm.rs:861-877`).
   - Effect: with the default 1-day gate, most warm re-resolves make zero metadata requests.
5. **Packument trimming without a DOM** **[src][notes]**:
   - Before caching, only `dist-tags`, `time` and about 14 per-version fields are kept. The fields are borrowed as raw JSON slices and written back verbatim; dropped fields are skipped without being allocated (`http_npm.rs:934-1043`).
   - Commit `c594b9c` (#508, 2026-12-05) says the old `serde_json::Value` approach cost **about 7.4 s of CPU, over 40% of a cold Gatsby install**. The new code is about 9x faster (for example, the 31.7 MB `next` packument went from 314 ms to 33 ms).
6. **Fetch** **[src]** (`packages/zpm/src/fetchers/npm.rs:90-114`):
   - The whole tarball is buffered in memory.
   - In a blocking task, gunzip runs into a buffer pre-sized from the gzip ISIZE trailer (capped at 64 MB) using flate2 with the zlib-rs backend (`packages/zpm-formats/src/tar.rs:214-245`).
   - The tar is parsed in memory, then **repacked as a zip** and written atomically to the cache.
   - The **lockfile checksum is a blake2b hash of zpm's own zip** (`zpm-utils/src/hash.rs:42-58`, `cache.rs:365-376`), not the registry's sha512 `integrity`. I found no use of `dist.integrity` in the fetch path (searched `packages/zpm/src`; the only hits were in `publish`). This is the same design as Berry.
   - Kite instead streams the body through a sha512 hasher straight into extraction (`/home/user/kite/src/store.rs:162-180`, `extract.rs:65-67`).
7. **Cache format: zip archives, like Berry, not extracted files** **[src]**:
   - One file per package: `<slug>-<CACHE_VERSION><suffix>.zip` in a global or local cache (`packages/zpm/src/cache.rs:14-20, 286-298`).
   - Since `CACHE_VERSION` 3, the data of large uncompressed entries (4 KiB and up) is **padded to 4096-byte alignment** using the zipalign extra field (`packages/zpm-formats/src/zip.rs:330-356`).
   - Archives are stored **uncompressed by default**. Commit `907500b` (#512, 2026-12-05) removed `compressionLevel` because lazy installs replace zero-installs. Compression, when used, goes through libdeflate so output is identical across architectures (`zpm-formats/src/lib.rs:17-36`).
8. **Linkers** **[src]** (`packages/zpm/src/linker/`): `pnp.rs` (the default, `nodeLinker: "pnp"` in `schema.json`), `pnpm.rs` (symlinked store), `nm/` (hoisted `node_modules`), and `venv.rs`.
9. **`node-modules` linker** **[src]**:
   - Hoisting uses Yarn's own `Hoister` over a `WorkTree` (`linker/nm/hoist.rs:400-465`). This is not npm's arborist placement, so the tree differs from npm's.
   - File writing depends on `nmMode`:
     - **`classic` (default), Linux:** each package's files are copied straight from the zip with **`copy_file_range`**, issued as a raw syscall (`linker/helpers.rs:251-340`). Because the data is block-aligned and uncompressed, Btrfs and XFS can share blocks (a reflink) instead of copying. On `EXDEV`/`ENOSYS`/`EOPNOTSUPP`/`EINVAL` it falls back to a 1 MiB buffered copy (`:342-360`). A `.ready` marker skips re-extraction (`:182-192`).
     - **`classic`, macOS:** packages are first unpacked into a global "unpacked" store (temp dir then rename, `helpers.rs:758-813`), then **the whole package directory is cloned with one `clonefile`** (`:815-826`). A one-time probe checks clone support (`:715-752`). Only fresh leaf folders are cloned, because updating an existing folder in place keeps inodes stable for file watchers (`linker/nm/mod.rs:564-573`).
     - **`hardlinks-local` / `hardlinks-global`:** a sha1 content-addressed index of individual files, with sharded locks and copy fallbacks (`helpers.rs:114-180, 834-900`).
   - **Incremental relink:** a package map from the previous install records locator and checksum per folder. Folders that match are left alone (`linker/nm/mod.rs:280-313, 540-562`). The pnpm linker got the same treatment in `b81c495` (#357): adding a dependency to a 6k-package tree went from about 75 s to about 2.5 s **[notes]**.
   - **Parallelism:** `SyncTree::run` walks the target tree **level by level, with every node in a level processed in parallel on rayon**, so parent directories always exist before their children (`packages/zpm-sync/src/lib.rs:281-313`). Workspace trees, clone extractions, content-addressed extractions and bin shims all run on rayon (`linker/nm/mod.rs:711-778`).
10. **Build scripts** **[src]**:
    - Allowed only when `dependenciesMeta[pkg].built` or `enableScripts` permits; workspaces always run (`linker/helpers.rs:1005-1040`).
    - Build results are cached in a build state keyed by a tree hash, so unchanged packages do not rebuild (`build.rs:274-298, 390-402`).
11. **Lockfile** **[src]**:
    - JSON, `LOCKFILE_VERSION` 12 (`lockfile.rs:13`).
    - Parsed with **sonic-rs** (SIMD JSON) on 64-bit targets, `LazyValue` for raw fields, and serde_json as the fallback (`packages/zpm-parsers/build.rs:1-11`, `src/json_doc.rs:8-24`).
    - Install state and diff caches use **rkyv** (`project.rs:764,804`).
    - I found no published lockfile-parse timing.
12. **HTTP** **[src]** (`packages/zpm/src/http.rs`):
    - reqwest 0.13 with rustls and features `http2`, `gzip`, `hickory-dns` (`packages/zpm/Cargo.toml:40`). HTTP/2 is negotiated by ALPN, with keep-alive pings (`http.rs:497-500`).
    - Idle pool per host equals `networkConcurrency` (default **100**), enforced by a tokio `Semaphore` whose permit is held until the body is read (`:181-210, 489`).
    - DNS through **hickory**, memoized once per host per process (`:90-134`).
    - The client is **built lazily**: loading the TLS root store was "500 of the 617 file syscalls of a `yarn run`" (commit `9481e9b`, #447) **[notes]**; code at `http.rs:150-173`.
    - Retries: 3, exponential backoff, GET only (`:302-390`).
    - Kite: ureq, HTTP/1.1 only, 64 downloads in flight (`/home/user/kite/src/fetch.rs:14-29`, `install.rs:209-219`).
13. **Allocator and build profile** **[src]**:
    - **jemalloc** (`tikv-jemallocator`) on Linux and macOS x64/arm64; mimalloc on Windows (`packages/zpm-allocator/src/lib.rs`).
    - Releases build with `release-lto-nodebug`: fat LTO, `codegen-units=1`, debuginfo stripped (`Cargo.toml` profile section; `.github/workflows/releases.yml:118`).
    - The Linux benchmark binary targets musl (`.github/workflows/benchmarks.yml:28`).
    - Kite: fat LTO, `codegen-units=1`, `panic=abort`, **no global allocator** (`/home/user/kite/Cargo.toml` `[profile.release]`; no `global_allocator` in `src/`).

### 1.3 Published benchmarks and claims **[notes]**
- Numbers from the preview post and `yarn-6.md`:

  | Fixture | Yarn 4 | Yarn 6 | pnpm |
  |---|---|---|---|
  | Next.js, cold | 4.1 s | 2.5 s | 3.0 s |
  | Next.js, warm | 577 ms | **184 ms** | 686 ms |
  | Gatsby, cold | 19.8 s | 11.7 s | 13.1 s |
  | Gatsby, warm | 1.7 s | **0.3 s** | 1.9 s |

  The docs claim "up to 5x faster on warm caches than Yarn 4".
- The live dashboard (`/benchmarks/`) is fed by `.github/workflows/benchmarks.yml`, which runs every 4 hours:
  - Package managers compared: Yarn 6, Yarn 4, npm, pnpm, Yarn Classic. **Bun is not benchmarked.**
  - Scenarios: full cold, cache only, cache plus lockfile, and "install-ready" (no-op).
  - Fixtures: Next.js, Gatsby, a monorepo.
  - Platforms: Linux and macOS.
  - I could not read the dashboard's numbers offline.
- Their comparison page concedes Bun's "raw cold-install speed on `node_modules`" (`website/src/docs/getting-started/basics/comparisons.md:54-56`).
- A `perfcheck` workflow runs cold and cache-only Gatsby on each PR against a mock registry proxy (`.github/workflows/perfcheck.yml:58-85`).

### 1.4 Recent direction (Jun to Dec 2026, 181 commits)
- **Security:**
  - Berry's security defaults ported (rc.19).
  - `npmTrustPolicy: no-downgrade` rejects versions with weaker provenance or trusted-publisher evidence than earlier ones (#502, 2026-12-04; default `off`).
  - Age gate per scope (#407), package rules (#307).
  - `approvedSources` now also gates tarball URLs (#501).
  - Hardened mode turns on automatically in public-PR CI and implies immutable installs (`packages/zpm-config/src/lib.rs:1878-1898`).
- **Performance:**
  - DOM-free metadata trimming (#508).
  - Uncompressed, block-aligned cache with `copy_file_range` unplugging (#510, #512).
  - Lazy HTTP clients, no re-hashing of known archives, and reading content flags from the zip index instead of the whole archive (#447).
  - No backtrace capture for expected I/O errors (#429).
  - Incremental pnpm relink (#357).
- **Features:**
  - Import of npm, pnpm and Yarn Classic lockfiles (#503, #418): reads `package-lock.json` v1-v4 by replaying Node's resolution over the `packages` keys, then writes `yarn.lock`.
  - Lazy dependencies (#491), `.node-version` and `.python-version` support (#490).
  - Windows support (#352), `upgrade-interactive`, SBOM output, npm tag/deprecate/unpublish commands, uv projects.
- **What they are iterating on now:** compatibility gaps toward a stable release, plus cold-path CPU, judging by the three perf commits on 2026-12-05. **[inf]**

---

## 2. berry (Yarn 4, maintenance)

- Tags in the last 12 months: 4.12.0 (2025-11-23) through **4.19.0 (2026-11-21)**. Root `CHANGELOG.md` is stale (it stops at 4.1); read the git log instead.
- PR templates now point contributors to zpm (commit `b11eb6d0` body).
- **Security work landed in 4.x minor releases, not a major** **[src]** (`packages/yarnpkg-core/sources/Configuration.ts` at each tag):
  - **4.12** added `npmMinimalAgeGate` (`docs/features/security.mdx`).
  - **4.14** (2026-04-16): `enableScripts` default **flipped to `false`** (`487d1e62`, #7089). The author wrote he "was planning to wait until the next major ... considering the regularity of package compromissions" he did it sooner. The same release added `approvedGitRepositories` (#7091) and made the `exec:` protocol respect `enableScripts` (#7090). At tag 4.13.0 the default is still `true`.
  - **4.15** (2026-05-19): `npmMinimalAgeGate` default **`1d`** (`b11eb6d0`, #7135), with `--no-time-gate` on `add` and `up`. Its tests show older lockfiles are migrated by turning the gate off when unset. **[src]**
  - 4.17: age gate per `npmScope` (#7156). 4.19/master: the gate applies to every dist-tag (#7367); unsafe package and bin names are rejected (#7370); credentials are scoped to the registry origin (#7368).
- **Hardened mode** (default on public-repo PRs) forces `--check-resolutions --refresh-lockfile` against lockfile poisoning (`security.mdx`).
- **Other features that are gaps for Kite** (long-standing in Berry):
  - Catalogs (schema fix #7179).
  - `yarn npm audit`, which also covers patched packages (#7042).
  - `patch:` protocol, constraints, PnP and zero-installs (offline mirror).
  - Package map generation (#7184, 4.17).
  - Staged publishing (#7164).
- **Recent performance in Berry is small:**
  - `nm` linker caches install state across workspaces (#7126).
  - Avoids redundant package-map sorting (#7223).
  - Store robustness fixes: NTFS hard-link overflow (#7307), concurrent store creation race (#7293), no silent skip when store links fail (#7292).

---

## 3. deno (npm install path only; MIT)

- **Layouts** **[src]**:
  - Default **isolated**: `node_modules/.deno/<pkg@ver>/node_modules/<name>` plus symlinks (`libs/npm_installer/local.rs:210-270, 653-800`).
  - Since **2.8.0** (`d7e021086`, #32788, 2026-05-05) an opt-in **hoisted** linker (`"isolated" | "hoisted"`, `libs/config/deno_json/mod.rs:1428-1457`). It hoists "the most commonly depended-upon version", which is not npm's algorithm (`libs/npm_installer/hoisted.rs:1-8`). Direct dependencies win since #34470.
  - A `.setup-cache.bin` skips re-creating unchanged symlinks (`local.rs:242-263`).
- **Global cache is extracted files**, like Kite's. Materialization: whole-directory `clonefile` on Apple platforms, recursive hard links elsewhere, copy as the fallback (`libs/npm_installer/fs.rs:26-62`). This is the same strategy as Kite (`/home/user/kite/src/link.rs:3,131-142`).
- **Tarballs** **[src]** (`libs/npm_cache/tarball_extract.rs`, `tarball.rs`):
  - Integrity is checked first (sha512 or sha1, `:251-290`).
  - **libdeflate one-shot gunzip into a buffer pre-sized from the gzip ISIZE trailer**, with flate2 as the fallback (`:93-150`). Shipped in `7fee0367f` (#32511), Deno 2.7.x.
  - Extraction goes to a temp dir and is then renamed (`:156-220`).
  - **Decompression (CPU) is split from writes (I/O).** Writes are capped by a semaphore: 4 on macOS because of APFS lock contention, 128 elsewhere (`tarball.rs:40-47, 263-280`; `f6d5b957c`, #32408).
- **Packument parsing** **[src]**:
  - A simdjson-style "stage 1" scanner (`libs/npm/fast_registry_json.rs`) builds an index: name, dist-tags, time, trust evidence, and **byte ranges per version**. Each version's JSON is parsed only when needed (`libs/npm/registry.rs:128-205`).
- **Abbreviated packuments under the age gate** **[src]** (`3d44d1d82`, #36907, 2026-10-05):
  - Request the abbreviated document and read its top-level `modified`. Fetch the full packument only when `modified` is newer than the cutoff.
  - Packages untouched since before the cutoff cannot have too-new versions (`libs/npm/registry.rs` `NpmPackumentFormat::AbbreviatedUnlessModifiedSince`).
  - The full packument is always used when a trust policy is active.
- **`package-lock.json`**: read once to **seed `deno.lock`** when none exists (lockfileVersion 2 and 3, npm packages only). Deno never writes it. **[src]** `libs/resolver/npm_lockfile_import.rs:1-62`; shipped in 2.9.0 (`150d784e9`, #35330).
  - 2.9.8 also keeps a copy of the lockfile at `node_modules/.deno/deno.lock` to avoid re-resolving (`4c3579c4b`, #36909; `libs/resolver/lockfile.rs:154-170`).
- **Install scripts: off unless allowed** **[src][notes]**:
  - Allowed through `--allow-scripts[=pkg]` or `allowScripts` in `deno.json`; `PackagesAllowedScripts::None` blocks all (`libs/npm_installer/lifecycle_scripts.rs:247-265`).
  - `deno approve-scripts` (an "approve-builds" style command) arrived in 2.6 (#31472).
  - Scripts run in parallel since 2.7 (#32666).
  - Skipped scripts trigger a warning.
- **Minimum dependency age** **[src][notes]**:
  - `minimumDependencyAge` in `deno.json` or `--minimum-dependency-age`. If unset, Deno falls back to `.npmrc` `min-release-age` (days), else **1440 minutes by default** (`libs/resolver/factory.rs:98, 1013-1043, 1374-1395`).
  - The default arrived in **v2.9.0** (`90d901d29`, #35458, 2026-06-25).
  - Wildcard excludes since 2.9.2 (#35746).
- **Recent install releases (2.7 to 2.9.8):**
  - Features: hoisted linker, `package-lock` seeding, default age gate, approve-scripts, `.npmrc` `min-release-age` and trust policy.
  - Performance: libdeflate, split extraction, parallel scripts, abbreviated packuments, lockfile copy in `node_modules`.
- **Commit-rate drop: probably explained, from secondary sources** **[web]**:
  - Secondary press says Deno Land Inc. cut about half its staff around March 2026. On **2026-10-09** Ryan Dahl announced the whole team is joining **Cloudflare**, with one more year of runtime bug-fix and security releases, then an end to runtime development. Deno Deploy shuts down in six months.
  - Sources: [The New Stack](https://thenewstack.io/cloudflare-acquires-deno-ryan-dahl/), [The Register](https://theregister.com/devops/2026/10/16/nodejs-creator-ditches-deno-to-work-on-open-source-cloudflare-workers/5303662), [AlternativeTo](https://alternativeto.net/news/2026/10/deno-team-joins-cloudflare-as-runtime-development-winds-down/), [Socket](https://www.socket.dev/blog/deno-acquisition), [Human Who Codes](https://newsletter.humanwhocodes.com/posts/human-who-codes-newsletter-deno-what-happened).
  - I could not open the primary deno.com post, so treat the dates as secondary.
  - The repo matches this story **[src]**:
    - Since September almost all commits are by one maintainer: 424 of the commits since June are his.
    - Late commits are mostly dependency bumps and security fixes.
    - `2abe98c76` (2026-10-20) "disable recurring package manager and NodeCompat Slack reports".
    - The native-tsc migration is being rolled back (`c79d6dd7d`, `e7b39ebd5`).
    - The last install performance work is David Sherret's #36907 and #36909 (October).
  - Conclusion: use Deno as a **source of finished techniques (MIT), not as a moving target**.

---

## 4. Consensus default for install scripts and release-age cooldowns

| Tool | Dependency install scripts by default | Release-age cooldown default |
|---|---|---|
| Yarn 4.14+ (berry) | **off** (`enableScripts: false`, allow per package with `dependenciesMeta.built`) | **1 day** since 4.15 |
| Yarn 6 (zpm) | **off** | **1 day**; optional `npmTrustPolicy: no-downgrade` |
| Deno 2.x | **off** (`--allow-scripts` / `allowScripts`, `deno approve-scripts`) | **1440 min** since 2.9.0; reads `.npmrc` `min-release-age` |
| pnpm 11+ (from 12-pnpm.md) | builds only for `allowBuilds` packages, `strictDepBuilds` true | `minimumReleaseAge` **1440 min** |
| aube (from 10-aube-nub.md) | blocked unless allowlisted plus a default trusted list | **1440 min** |
| npm 12 (from 13-npm-target.md) | **blocked unless approved** in `allowScripts` (12.0.0) | `min-release-age` exists (11.10) but defaults to **null** |
| npm 10.9 / Kite today | **all run** (`/home/user/kite/src/install.rs:857-899`) | none (Kite has `--before` only, `src/resolve/mod.rs:34,222`) |

**Consensus as of December 2026:**
- Scripts are **default-deny with a per-package allowlist**, and workspaces and the root still run. Every major tool except npm 10/11 and Bun's trusted-list variant now does this. npm itself switched in 12.0.
- A **24-hour release-age cooldown** is the default in Yarn, pnpm, Deno and aube. npm ships the knob but leaves it off.
- Escape hatches look alike everywhere:
  - an exclude or preapproved list (`npmPreapprovedPackages`, `minimumDependencyAge.exclude`, `min-release-age-exclude`);
  - a per-command bypass (`--no-time-gate`);
  - a migration that pins the old behaviour for existing lockfiles. Berry, zpm and Deno all avoid breaking existing projects this way.

**For Kite:** "scripts run exactly as npm 10" stays correct for the npm-10.9 parity profile. It is now the outlier position, and npm 12 parity will *require* the allowScripts gate.

A cooldown changes resolution only (`kite install`/`update`), never `kite ci` from an existing lockfile, so it **does not touch on-disk parity for `ci`**. Kite could offer it opt-in and read npm's own `.npmrc` key `min-release-age`, as Deno does. That requires `.npmrc` support, which is on Kite's roadmap.

---

## 5. Applicability to Kite (ranked)

| # | Idea | Where in rival | Kite today | Benefit (path, size, reasoning) | Effort | Parity risk |
|---|---|---|---|---|---|---|
| 1 | **libdeflate one-shot gunzip into an ISIZE-presized buffer** (download the tarball to memory, sha512 it, inflate in one call, then write) | deno `libs/npm_cache/tarball_extract.rs:93-150` (MIT); zpm does the presizing with flate2 (`zpm-formats/src/tar.rs:214-245`, GPL, idea only) | Streaming flate2/zlib-rs inside the download loop (`src/extract.rs:65-67`, `src/store.rs:162-171`) | **Cold.** libdeflate inflates whole buffers faster than streaming zlib, and the split lets CPU work run off the I/O threads. Kite's known deficit is cold. Estimate: modest, about 5-15% of cold CPU **[inf]**. Must keep the hash-before-trust order. | S-M | none |
| 2 | **Split decompress (CPU pool) from file writes (I/O pool with its own cap)**; low write cap on macOS (Deno uses 4 on APFS) | deno `libs/npm_cache/tarball.rs:40-47, 263-280` | One worker does download, inflate and write per package (`src/store.rs:139-216`), 64 jobs (`install.rs:209-219`) | **Cold.** Better CPU and I/O overlap on 4 CPUs; avoids APFS lock contention on macOS arm64 **[inf]**. | M | none |
| 3 | **DOM-free packument handling**: borrow only the needed fields as raw slices, cache the trimmed body; or index version byte ranges with a fast scanner | zpm `http_npm.rs:934-1043` (GPL: idea only); deno `libs/npm/fast_registry_json.rs`, `registry.rs:128-205` (MIT) | Full `serde_json::Value` (preserve_order) of the whole packument, raw body cached (`src/resolve/registry.rs:71-119`) | **Resolve** (`install`/`update`, not `ci`). zpm measured 40% of cold-install CPU and a 9x speedup. Kite still needs the full version objects it copies into the lockfile, but parsing only the chosen version(s) is the same win. | M | none if lockfile bytes are unchanged (needs the parity harness) |
| 4 | **Age-gate-aware metadata freshness**: under a cooldown, a cached packument younger than the cooldown needs no revalidation; with abbreviated docs, fetch the full one only if `modified` > cutoff | zpm `resolvers/npm.rs:448-465`, `http_npm.rs:861-877` (GPL idea); deno #36907 (MIT) | `FRESH_SECS = 300` then ETag revalidation (`src/resolve/registry.rs:42, 88-101`) | **Resolve, warm.** Most re-resolves would make zero requests. Only applies once a cooldown exists. | S (after #6) | opt-in only (the cooldown changes resolution) |
| 5 | **jemalloc or mimalloc global allocator** | zpm `packages/zpm-allocator/src/lib.rs` | System malloc (no `global_allocator` in `src/`) | **Cold and resolve.** Many small allocations in JSON and tar work; usually a few percent in multithreaded Rust **[inf]**; measure first. | S | none |
| 6 | **Opt-in release-age cooldown** read from `.npmrc` `min-release-age` (npm's key), with excludes | deno `factory.rs:1374-1395`; zpm and berry `npmMinimalAgeGate` | `--before` only (`src/resolve/mod.rs:34, 48-60, 222`) | Security feature for resolve; npm 11.10+ has the same key. | M (needs `.npmrc`) | opt-in only (matches npm 11/12 when set) |
| 7 | **Per-package script allowlist** (npm 12 `allowScripts` semantics) | zpm `linker/helpers.rs:1005-1040`; deno `lifecycle_scripts.rs:247-265`; see 13-npm-target.md | All dependency scripts run (`src/install.rs:857-899`) | Security; also needed for npm-12 parity. Default-off would break npm-10 parity, so tie it to the npm-12 profile. | L | opt-in for the npm-10 profile; required for the npm-12 profile |
| 8 | **Lazy client and TLS setup**: build the TLS config only when the network is first used | zpm `http.rs:150-173` (#447) | `agent()` is a `OnceLock`, already lazy (`src/fetch.rs:14-29`); worth checking that `kite run` never touches it | **No-op / `run` startup**: zpm cut 500 of 617 syscalls. Probably already fine in Kite **[inf]**. | S (verify) | none |
| 9 | **Level-by-level parallel tree materialization** (parents before children, each level in parallel) | zpm `packages/zpm-sync/src/lib.rs:281-313` (GPL idea) | Per-package jobs on the pool; directories created per package (`src/link.rs:90-105`) | **Warm.** Removes directory-existence races and redundant mkdir; small win **[inf]**. | M | none |
| 10 | **HTTP/2 multiplexing** to registry.npmjs.org | zpm reqwest `http2` (`packages/zpm/Cargo.toml:40`, `http.rs:497-500`) | ureq 3, HTTP/1.1, up to 128 idle per host (`src/fetch.rs:23-25`) | **Cold**, mostly TLS handshakes on a fresh container. ureq has no HTTP/2, so this means switching crates and possibly an async runtime. Uncertain gain; Bun and Kite are fast on HTTP/1.1. | L | none |
| 11 | **Block-aligned uncompressed archive cache plus `copy_file_range`** (reflinks on XFS/Btrfs) | zpm `zip.rs:330-356`, `helpers.rs:251-340` (GPL idea) | Extracted store plus hard links (`src/link.rs:23-72`) | Low for Kite. Hard links already beat copying on ext4 and overlayfs, and the extracted store avoids unzip work. Only worth noting for filesystems where Kite falls back to copying (`link.rs:74`): there, a `copy_file_range`/FICLONE attempt before a read/write copy would help. | S (for the fallback) | none |
| 12 | **Lockfile import or keeping a lockfile copy in `node_modules`** | deno #36909; zpm `zpm-import` | Kite writes `node_modules/.package-lock.json` already (`src/install.rs:922, 1019`) | Already covered. | - | - |

**Docker and overlayfs notes:**
- Deno's and zpm's directory-level `clonefile` is macOS-only; Kite already does it (`link.rs:131-142`).
- Nothing here changes the hard-link-from-lower-layer story.
- zpm's `copy_file_range` also works on overlayfs, but only as an in-kernel copy, not a reflink. **[inf]**

### Feature gaps these rivals expose (ranked by likely user interest)
1. **Script allowlist / default-deny mode** (Yarn 4.14+, Yarn 6, Deno, pnpm, npm 12). This is the industry default now, and npm-12 parity needs it.
2. **Release-age cooldown via `.npmrc` `min-release-age`** (all of them; Deno reads npm's key).
3. **`audit`** (`yarn npm audit`, zpm `commands/npm/audit.rs`). Already on Kite's roadmap.
4. **Workspaces and catalogs** (Yarn, Deno catalogs in overrides).
5. **Git/tarball source approval list** (`approvedSources`, `approvedGitRepositories`). Relevant once Kite supports git and URL dependencies.
6. **Hardened / lockfile-poisoning check** (re-verify `resolved` and `integrity` against the registry in CI). Kite could offer `kite ci --verify-lockfile` opt-in.
7. Patch protocol (`patch:`) and lazy "install before run" (zpm). Kite's `run` could check lockfile freshness cheaply, but auto-installing before running is not npm behaviour, so it would be opt-in only.

### Could not verify
- The zpm benchmark dashboard numbers. The preview-post table is the only zpm-vs-pnpm data I could read, and there is no zpm-vs-Bun data anywhere in the repo.
- Lockfile parse timings for any of the three tools.
- The primary deno.com announcement; the Cloudflare and layoff facts are secondary-press only.
- Whether registry.npmjs.org multiplexing actually helps zpm (no measurement in the repo).
- What it actually costs that zpm does not verify npm `integrity` on fetch. That conclusion comes from code search only.
