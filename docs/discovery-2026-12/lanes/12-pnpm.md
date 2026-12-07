# 12 - pnpm (v12 Rust rewrite, v11 TypeScript line)

Repo: `repos/pnpm` (HEAD `d141b0e24`, 2026-12-07). Rust code is under `pnpm/crates/` (the crates are still called "pacquet" internally). The v11 TypeScript source is under `pnpm11/` in the `v11.*` tags. `pnpr/` (registry server, PolyForm Shield) exists and was **not read**. Licence of everything cited here is MIT, except `real-hoist`, which is a BSD-2 port of Yarn's `@yarnpkg/nm` hoister (`pnpm/crates/real-hoist/src/lib.rs:1-28`).

Extra sources used, all fetched as data:
- `pnpm/pnpm.io` (blobless clone at `scratchpad/dl-pnpmio/repo`): the 12.0 release post `blog/releases/12.0.md` and `blog/2026-08-10-whats-different-in-pnpm-12.md`.
- `pnpm/benchmarks` `benchmarks.json`, measured 2026-12-06 (`scratchpad/dl-pnpmio/benchmarks.json`), and its README.
- Per-release notes, pulled out of each tag's `.changeset/changelogs/(pnpm|pacquet)@X.md` into `scratchpad/pnpmnotes/` (v11.13.1 to v12.27.0), plus `pnpm11/pnpm/CHANGELOG.md` at v11.13.0 for v11.0 to 11.13.

pnpm.io, socket.dev and theregister.com were unreachable from this session. Claims taken from search-result snippets are marked as such.

Labels: **[src]** verified in source, **[docs]** from release notes or docs, **[inf]** inferred.

---

## 0. Why the Rust rewrite, and what got faster

**History [src: git].**
- pacquet was started on 2023-07-12 by Yagiz Nizipli (`repos/pacquet`, first commit `095f13a`).
- It moved into pnpm/pnpm in May 2026. v12.0.0 was tagged 2026-08-26.
- The frozen pacquet README (`repos/pacquet` `HEAD~1:README.md`) gives the plan. It is "a port of the pnpm CLI ... not a reimagining", with "behavior, flags, defaults, error codes, file formats, and directory layout" matching pnpm exactly.
  - Phase 1 moves fetching and linking to Rust: "We expect this alone to make pnpm at least twice as fast in most scenarios".
  - Phase 2 moves resolution.
- The parity-by-construction stance is the same one Kite takes toward npm. pnpm 12 reads the same lockfile, workspace file and store as pnpm 11 (`pnpm/docs/migration-v11.md:6`).

**Stated reasons [docs/inf].**
- No primary document explains "why Rust". `PHILOSOPHY.md` lists "Security, performance, efficient disk usage, and predictability" as joint core requirements (`PHILOSOPHY.md:8-11`). It also says "npm compatibility is useful evidence, not a requirement" (`PHILOSOPHY.md:48`).
- The visible practical wins:
  - It is a native binary that needs no Node.js (`migration-v11.md:16`).
  - Startup is cheap. Examples: about 13 ms saved by exec'ing a pinned version directly (12.10.0); about 3x faster no-op frozen install by not waiting for `node --version` (12.23.0).
  - Real parallelism (tokio plus rayon) instead of a JS event loop.
- The Register's headline (search snippet only) calls it "recast in Rust because ECMAScript can't keep up".
- `UNSAFE_POLICY.md` is a strict tiering rule. `unsafe` may appear only in `-sys` crates or single-purpose `pnpm-ffi-*` abstraction crates, enforced by `pnpm/tasks/unsafe-audit` (`UNSAFE_POLICY.md:8-60`). There is also a `creusot-models` crate (formal verification) and `VERIFICATION.md`.

**Published numbers [docs: `pnpm/benchmarks` benchmarks.json, 2026-12-06].**
- Conditions: every client goes through a pnpr registry over an emulated link (50 ms RTT, 200 Mbit/s cap for the whole link). Node 24.23. The number reported is the minimum of the samples. The machine is not stated in the README.
- Times are in ms. "withLockfile" is the scenario closest to a cold `kite ci` (lockfile, no cache, no node_modules). "withWarmCacheAndLockfile" is closest to a warm `kite ci`.

| fixture / scenario | npm 12.2.3 | pnpm 11.29.0 | pnpm 12.27.0 | pnpm 12 hoisted | pnpm 12 GVS | pnpm 12 + pnpr | bun 1.4.5 | yarn 6 rc.24 |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| alotta-files, firstInstall | 43131 | 6593 | 4098 | 4233 | 4062 | 2499 | 4026 | 5268 |
| alotta-files, withLockfile (cold ci) | 10178 | 4354 | 3139 | 3300 | 3139 | 2284 | **2942** | 3818 |
| alotta-files, withWarmCacheAndLockfile (warm ci) | 4448 | 1703 | 392 | 408 | **160** | 435 | 165 | 732 |
| alotta-files, repeatInstall (no-op) | 588 | 469 | 17 | 16 | 58 | 18 | 26 | 31 |
| alotta-packages, withLockfile | 27094 | 11046 | 8548 | 9318 | 8591 | 6179 | **8421** | 13858 |
| alotta-packages, withWarmCacheAndLockfile | 12636 | 3168 | 1547 | 1034 | **427** | 987 | 442 | 2781 |
| bit-cli, withLockfile | 33989 | n/a | 8383 | 8723 | 8089 | 5910 | 10171 | n/a |

How to read the table [inf]:
- pnpm 12 against pnpm 11 is about 1.4x on the cold lockfile path and about 2-4x on the warm path.
- The no-op path is about 25x faster (469 ms to 17 ms).
- On a cold lockfile install, bun is still slightly ahead of pnpm 12 on two of three fixtures.
- On a warm install with npm's flat layout (`pnpm12_hoisted`), pnpm 12 is slower than bun (408 vs 165 ms). Only the global virtual store (symlinks into a shared tree) matches bun. That mode is not adoptable for Kite.
- The fastest column (`pnpm_pnpr`) does not come from a client technique. It comes from pnpm owning the registry: server-side resolution plus a "tar registry" serving uncompressed tars with zstd content coding (benchmarks README lines 28-34).
- Third-party figures, all from search snippets and unverified: Socket says "up to 90%". OpenReplay reports warm repeat 563 ms (11.27.1) against 18 ms (12.7.0), and clean 8.43 s against 4.42 s. A note says pnpm dropped Bun and Yarn from its public page after an early harness bug.

Other numbers from release notes [docs]:
- 12.0.0: peer resolution 2-3x faster with about 25% less memory on cycle-heavy workspaces (`blog/releases/12.0.md`).
- 12.0.0: hardlink before reflink on btrfs, 0.48 s against 0.85 s on a 39k-file warm install (`pnpm/crates/deps-restorer/src/link_file.rs:98-105`).
- 12.19.0: extracting `typescript` went from 67.5 to 47.4 ms by hashing the tar while the pool writes files (commit `6ac0f8b78`).
- 12.19.0: cold install 29% faster on a Mac with endpoint-security software (clone path).

---

## 1. Pipeline (Rust, frozen lockfile / `ci`-like path)

1. **No-op check.** `optimistic_repeat_install` compares content digests of the manifests and the lockfile against `node_modules/.pnpm-workspace-state-v1.json`. If nothing changed it prints "Already up to date" without parsing the lockfile (`pnpm/crates/package-manager/src/optimistic_repeat_install.rs:1-12`) [src].
2. **Store planning starts early.** A `CasPrefetch` opens the store index and derives per-snapshot cache keys while unrelated async work runs, such as the `node --version` probe (`pnpm/crates/deps-restorer/src/create_virtual_store.rs:185-196`) [src].
3. **Snapshots are split into a warm batch and a cold batch.**
   - Warm means the store index already has a row for the snapshot (`create_virtual_store/partition.rs:180`).
   - The cold batch downloads as one cooperative fan-out on a tokio task. A separate scoped thread links each batch of completed downloads, so slow link passes never stall in-flight downloads (`create_virtual_store/cold.rs:173-180, 238-249`; shipped for macOS in 12.16.0) [src][docs].
4. **Fetch.**
   - HTTP/1.1 only, via reqwest 0.13 with rustls (`pnpm/crates/network/src/client_builder.rs:342-353`).
   - Concurrency defaults to `clamp(3*(cpus-1), 64, 96)`. It uses `available_parallelism` so cgroup limits are respected (`client_builder.rs:389-407`).
   - A class-aware semaphore serves metadata FIFO and orders tarballs largest-job-first. Tarballs get a reserved half of the slots so resolution doesn't starve downloads (`network/src/priority_semaphore.rs:1-33`).
   - Tarball priority is `unpackedSize + fileCount*3000` byte-equivalents, from the packument's `dist` stats (`tarball/src/download/progress.rs:66-89`) [src].
5. **Verify and extract.**
   - Small tarballs (<16 MiB compressed, <64 MiB unpacked) are buffered whole. The buffer is pre-sized from Content-Length (`tarball/src/extract.rs:102-108`).
   - They are inflated in one shot with `zune-inflate`, using the gzip ISIZE or `dist.unpackedSize` as a size hint, with gzip CRC checking off. The integrity hash covers the bytes (`tarball/src/extract/gzip.rs:51-66, 118-143`; `tarball/src/lib.rs:151`).
   - Large ones stream (entries over 4 MiB, batches of 32 MiB) (`extract/streaming.rs:320-328`).
   - `flate2` with the zlib-rs backend is also a dependency.
   - Each file is SHA-512-hashed and written into the CAS. A package with 32 or more files writes them in parallel on rayon (`tarball/src/extract.rs:387-400`) [src].
6. **Store layout** (details in section 2a). There is one file per unique content, plus a SQLite `index.db` row per package.
7. **Link.**
   - The isolated layout imports into `node_modules/.pnpm/<id>/node_modules/<name>` and then creates symlinks.
   - The hoisted layout imports directly into the tree computed by `real-hoist`.
   - Import is per file with hardlink, clone or copy (section 2c). On macOS there is a whole-directory `clonefile` cache (`deps-restorer/src/dir_clone_cache.rs:1-44`) [src].
   - During a fresh resolution, `early_materializer` populates packages whose subtree is already final while resolution is still running (`package-manager/src/early_materializer.rs:1-13`). `PrefetchingResolver` starts each tarball download as soon as its version is picked (`package-manager/src/prefetching_resolver.rs:1-23`) [src].
8. **Bins and scripts.** Bins are linked from manifests cached in the index row, with no `package.json` read (`create_virtual_store.rs:91-103`). Builds run only for `allowBuilds` packages. Before running one, pnpm looks up the side-effects cache (section 5).

**Differences from Kite** [src for Kite]:
- **Store granularity.** Kite stores each package extracted under its integrity (`src/store.rs:61-67`). pnpm stores each file under its own SHA-512. Kite pays no per-file hashing on the cold path; pnpm does (one SHA-512 per file).
- **Download/link overlap.** Kite places depth-1 packages as soon as their store entry exists (`src/install.rs:711-722`). Nested packages wait for the whole fetch to finish and are then placed level by level (`src/install.rs:767-786`). pnpm links every completed download on a separate thread while the rest keep downloading.
- **Extraction.** Kite extracts each package on its download thread: single-member `GzDecoder` into `tar` into files, serially within a package (`src/extract.rs:65-76`). pnpm buffers small tarballs and parallelizes the file writes of large ones.
- **Download order.** Kite has no priority. The fetch order is the lockfile order (`src/install.rs:714`).

---

## 2. Speed techniques, with Kite comparison

### 2a. Store layout and index [src]
- **CAS files.** Path is `files/<2 hex>/<126 hex>` with an `-exec` suffix for executables. The path is rendered from a stack buffer with no allocation (`pnpm/crates/store-dir/src/cas_file.rs:44-63`).
- **No temp file and rename.** Files are written straight to their final path with `O_CREAT|O_EXCL` under a per-path in-process lock (`pnpm/crates/fs/src/ensure_file.rs:150, 195, 279`). v11 notes say this "eliminates ~30k rename syscalls per cold install" (v11.0.0, #11087) [docs].
- **One SQLite database** at `<store>/v11/index.db`, introduced in v11.0.0.
  - It has a `package_index(key TEXT PRIMARY KEY, data BLOB) WITHOUT ROWID` table.
  - PRAGMAs: WAL, `synchronous=NORMAL`, `mmap_size=512MiB`, `cache_size=-32000`, `temp_store=MEMORY` (`store_index/schema.rs:17-26`).
  - Each value is a MessagePack `PackageFilesIndex` (`store_index.rs:352-389`). It holds the bundled manifest (so no `package.json` read), `requires_build`, the hash algorithm, `files: {path -> {digest(hex), mode, size, checked_at}}` (`store_index.rs:408-428`), and the side-effects diffs.
  - Writes are batched through a single writer task (`store_index/writer.rs:25`).
  - `storeIndexFormat: files` (12.13.0) switches back to one file per row for stores on network filesystems.
- **Kite** keeps a text `index` per entry (mode, size, mtime, path) and a `linked` marker file (`src/store.rs:324-345, 221-229`). That is one file open per package, which is fine at Kite's scale. A single database matters more when every package's metadata is needed before linking. pnpm uses it to avoid reading `package.json` for bins and build detection. **[inf]**: Kite's per-package index file is already the cheap version of this.

### 2b. Integrity of store files on reuse [src]
- `verifyStoreIntegrity` defaults to true. For each file the index row names, pnpm runs `stat`. If the mtime is within 100 ms of the recorded `checked_at`, the file is trusted (`check_pkg_files_integrity.rs:620-636`).
- Otherwise, under a per-path lock, it compares the size. If the size matches, it **re-hashes the file with SHA-512** and accepts it when the digest matches. A mismatch rejects the whole row and the package is re-fetched (`check_pkg_files_integrity.rs:462-530`).
- A failed check never unlinks a blob, because other processes may be importing it. Only a directory sitting at a blob path is renamed aside (`check_pkg_files_integrity.rs:534-560`).
- A process-wide counter reports how much re-hashing happened, to surface mtime-rewriting tools (`check_pkg_files_integrity.rs:55-80`).
- `defer_pkg_files_integrity` builds the file maps for every row but verifies only the rows that will actually be imported (`check_pkg_files_integrity.rs:230-280`).
- With `verifyStoreIntegrity: false` there are no stat calls at all (`check_pkg_files_integrity.rs:201-206`).
- **Comparison with Kite** (`src/store.rs:72-89, 303-322`):
  - Both are mtime-based. Kite checks mode, size and exact mtime, and accepts whole seconds for Docker layers (`src/store.rs:317-322`). It checks only entries ever hard-linked (the `linked` marker).
  - pnpm uses a 100 ms tolerance window and **salvages** an entry whose mtime moved by re-hashing it.
  - Kite discards and re-downloads the whole package when any file's metadata changed (`src/store.rs:90-108`).
  - pnpm's docs state the same trust boundary Kite states: corruption detection, not tamper-proofing (`check_pkg_files_integrity.rs:440-447`).

### 2c. Import method selection [src][docs]
- **The ladder per platform** (`deps-restorer/src/link_file.rs:77-137`):
  - Linux and Windows: hardlink, then clone (FICLONE / ReFS block clone), then copy.
  - macOS: clone, then hardlink, then copy.
  - The current tier is a process-wide `AtomicU8`. A tier that fails for a capability reason is retired with a CAS-exchange (`link_file.rs:139-145, 517-545`).
- **Errors are classified** (`pnpm/crates/fs/src/link_failure.rs:13-35`): `Path`, `CrossDevice`, `Denied` (EPERM on FUSE or restricted containers), `TooManyLinks` (EMLINK, 65000 on ext4), `Unsupported`. `TooManyLinks` copies only that file and keeps the tier (`link_file.rs:547-560`).
- **Mode mismatch.** If a store file's mode doesn't match the current umask's expected mode, that one file is copied (pnpm/pnpm#3807) (`link_file.rs:585-600`).
- **Packages that a script or patch will write** are imported with clone-or-copy, never hardlinked (`docs/settings/node-modules.md:211`). Kite does the same with its `private` flag (`src/link.rs:6-7, 48-58`).
- **Kite** (`src/link.rs:31-72`):
  - On macOS it clones the whole package directory with one `clonefile` call. pnpm reached the same design: its `dir_clone_cache` cites APFS volume-wide metadata serialization, about 6k files/s per-file clone ceiling, and "~20x cheaper" for one directory clone (`dir_clone_cache.rs:1-20`). Kite is already ahead here.
  - On Linux, Kite treats any hardlink error as permanent: `HARDLINK_FAILED` switches to copy for the rest of the process (`src/link.rs:18, 66`). That includes EMLINK, which should only affect one file.
  - Kite never tries FICLONE on Linux, which helps on btrfs and XFS.
- **Cross-device and overlayfs** (`pnpm/crates/fs/src/rename_even_across_devices.rs:13-34`): overlayfs answers EXDEV to renaming a directory that lives on a lower layer, and pnpm falls back to copy-then-rename. Kite ran into this in 0.1.3.
- **The key Docker finding** (`pnpm/docs/settings/node-modules.md:253-290`, `docs/docker.md:101`). A hardlink to a store file in a **lower image layer succeeds**, but overlayfs first copies the file up into the writable layer.
  - Measured on 2074 packages with the store pre-populated, `auto` (hardlink) took 2.1 s to link with 36.7k files copied up. `copy` took 1.5 s.
  - On ext4-backed overlay "the gap widens". One project's CI went from 38 s to 16 s by switching to copy.
  - pnpm does **not** auto-detect this. It is documented guidance only.
  - **This is Kite's owner's exact Docker shape** (store in a lower layer, `kite ci --omit=dev` in the next layer). See ideas 1 and 2.

### 2d. Networking, metadata, threads, allocator [src]
- **HTTP.**
  - HTTP/1.1 only (`client_builder.rs:343`).
  - Connection pool idle timeout 4 s; `pool_max_idle_per_host` 50; TCP keepalive 15 s (`client_builder.rs:351-353`).
  - Native system DNS resolver option (`client_builder.rs:324-332`).
  - The `maxsockets` per-origin cap was dropped as a default in v12 (`migration-v11.md:79`).
  - zstd and gzip content coding are accepted for metadata (12.15.0).
- **Concurrency.** The default is 64 to 96. Kite is already at 64 (CHANGELOG 0.1.1). The code's own justification matches Kite's: "a CPU-derived floor left 4-core CI runners draining 600-tarball installs 16 at a time" (`client_builder.rs:389-394`).
- **Metadata cache.**
  - Format is `pnpm-meta-v1`: a headers record (etag, modified), then an index record (dist-tags, time, versions as `[version, offset, len]`), then the raw per-version JSON fragments concatenated.
  - A warm pick reads two records plus one span per version it actually needs, "never the whole body" (`resolving-npm-resolver/src/mirror.rs:1-31`).
  - Packument decoding runs on a small dedicated pool to avoid glibc per-thread arena bloat (`decode_pool.rs:1-8`).
  - `If-None-Match` revalidation is used (`pick_package.rs:11`).
  - Kite stores the full packument JSON and parses the whole thing into a `serde_json::Value` on every load (`src/resolve/registry.rs:71-96`).
- **Threads.**
  - tokio multi-thread runtime on a big-stack thread (`cli/src/lib.rs:355-370`).
  - Global rayon pool sized `clamp(2*cpus, 4, 16)` (1x on Windows), from sweeps documented inline (`package-manager/src/rayon_pool.rs:28-90`). The 2x oversubscription is there because linking blocks on the kernel metadata journal, not on CPU.
  - Kite links with `jobs*2` threads (`src/install.rs:784`), which is the same choice.
- **Allocator.** mimalloc as the global allocator on Linux, macOS and Windows x64/arm64: "The resolver makes millions of small, short-lived allocations" (`cli/src/bin/main.rs:1-9`). Kite uses the system allocator.
- **Hashing.** `sha2` 0.10 (`Cargo.toml:292`). The tar is hashed on the calling thread while the pool writes files (commit `6ac0f8b78`).

### 2e. `node-linker=hoisted` [src]
- `real-hoist` is a **port of Yarn's `@yarnpkg/nm` hoister, not npm's arborist**. It is "kept close to its structure so the two can be compared function by function". Deep traversals use explicit stacks to avoid stack overflow (`real-hoist/src/lib.rs:30-38`, `real-hoist/src/engine.rs:1-18`).
- So pnpm's flat tree is not npm's tree, and pnpm has no claim of npm layout parity. `plans/MULTI_LEVEL_HOISTING.md` documents remaining gaps even against Yarn's algorithm.
- The hoisted linker (`deps-restorer/src/link_hoisted_modules.rs:1-16`):
  - removes orphan directories first;
  - imports each node with rayon parallelism per tree level, and `import_indexed_dir` is itself parallel over files;
  - links bins per parent `node_modules/.bin`;
  - clones whole directories through `dir_clone_cache` on macOS.
- **For Kite**: nothing to take for placement, because Kite reads placement from `package-lock.json` and reproduces arborist. The per-level parallel walk is what Kite already does (`src/install.rs:767-786`).
- The benchmark puts pnpm-hoisted warm at 408 ms against bun's 165 ms on alotta-files. pnpm's flat layout is not its fast path.

### 2f. Docker/CI specifics [docs]
- `pnpm fetch` and `pnpm deploy` are covered in section 4.
- The official image is `ghcr.io/pnpm/pnpm:12`.
- BuildKit cache mounts are recommended over baking the store into a layer (`docs/docker.md:9, 95-108`).
- If no directory above the project accepts a hardlink (sandbox, or only the project mounted writable), the default store moves to `<project>/node_modules/.pnpm-store` (12.0.0). That would break npm parity for Kite, so it is noted only.

---

## 3. Recent direction (roughly Dec 2025 to Dec 2026)

There were about 75 v12.x releases from 12.0.0 (2026-08-26) to 12.27.0 (2026-12-04), roughly two a week, and v11.0 to v11.29 in parallel.

**Performance work** [docs]:
- **v11.0 (TS).**
  - SQLite store index.
  - Bundled manifests in the index.
  - Hex digests.
  - Direct-to-CAS writes.
  - No staging directory per package (#11088).
  - undici with Happy Eyeballs.
  - Pre-allocated tarball buffers.
  - NDJSON metadata cache.
  - Abbreviated metadata for `minimumReleaseAge` checks.
- **v12.**
  - Hardlink-first on Linux (12.0) and Windows (12.19).
  - Concurrent per-project linking (12.1).
  - Link on a separate thread during downloads (12.16).
  - At most 16 link threads; fewer on Windows (12.8.1, 12.8.2).
  - Faster cached-metadata reads (12.10).
  - Metadata no longer queued behind tarballs (12.10).
  - Tar hashed while writing (12.19).
  - Clone path tuned for endpoint-security Macs (12.19).
  - Many "large workspace" fixes.
- The maintainers gate PRs on an integrated benchmark: 5% or 2 ms tolerance against main on the same runner (`pnpm/CONTRIBUTING.md:254-256`). `tasks/integrated-benchmark` includes a latency proxy.

**Supply-chain security** [docs]:
- Secure defaults since v11.0: `minimumReleaseAge` 1440 min, `blockExoticSubdeps` true, `strictDepBuilds` true.
- `allowBuilds` replaced `onlyBuiltDependencies` and friends (v11.0; `allowBuilds` introduced in 10.26).
- `trustPolicy: no-downgrade` came in 10.21, with `trustPolicyExclude`, `trustPolicyIgnoreAfter`, `trustPolicyExcludePrune` (12.4).
- **Frozen installs re-verify every lockfile entry** against `minimumReleaseAge`, `trustPolicy` and `blockExoticSubdeps` unless `trustLockfile` is set (`docs/settings/dependency-resolution.md:607-616`). This covers lockfiles poisoned under a weaker policy.
- 12.23: `referenceTime`, `--minimum-release-age`, and progress output for verification.
- 12.0: unknown workspace settings are a hard error, because a misspelled `minimumReleaseAge` silently disabled the policy.
- 12.24: "pnpm now reads every package tarball the way npm does, or refuses it". This covers malformed PAX headers, duplicated PAX keys, directory entries with nonzero size, and contiguous-file entries. It is notable because it is a parity-hardening change aimed at npm.
- 12.11 and 12.18: a `permissions` setting and `pnpm approve`, also covering agent skills.
- 12.0: staged publishing (`pnpm stage approve`).
- Provenance in `pnpm publish`.

**Lockfile** [docs]:
- 12.0: canonical cycle breaking, so the lockfile is a pure function of the graph.
- Two-document lockfile: a boot document for config dependencies and the pinned pnpm (`docs/lockfile.md`).
- 12.10: `lockfile.includeResolutionSettings`.
- 12.15: `lockfile.integrityTarget: tar`, which pins the hash of the uncompressed tar.
- 12.19: experimental `lockfile.format: v13`, a JSON-syntax YAML file with one entry per package and no `snapshots` (`docs/settings/store.md:255-292`).

**Build caching** [docs/src]:
- The local side-effects cache has defaulted on for years. Changes this period: `sideEffectsCache.exclude` (12.14) and `sideEffectsCache.key` (12.26).
- A **remote, signed side-effects cache** proof of concept through pnpr (12.0, 11.25).

**Store and layout experiments** [docs]:
- Global virtual store (10.12; the default for global installs since 11.0).
- Experimental `nodeLinker: loaded` (12.10): Node loads JS straight from the CAS through a loader, with no `node_modules` packages (`docs/store-loader.md`).
- Registry revisions (12.0).
- Platform variants were added in 12.18 and **removed again** in 12.23.

**Breadth** [docs]:
- pnpm installs other package managers (12.0), Python (12.4-12.5), Rust toolchains and crates (12.11, 12.25), and `gh-release:`/`aqua:` tools (12.26-12.27).
- Workspace task orchestration and `pnpm pipeline` with remote task caching (12.1, 12.4, 12.12).
- Catalogs gained `workspace:`, `file:` and `link:` (12.2, 12.6) and `pnpm catalog migrate` (12.23).
- Config dependencies and `include` (12.15).
- Patching: `patch-commit` handles binary files (12.25).
- **What they are iterating on now**: tool and runtime provisioning, pnpr integration (server-side resolution, tar registry), the v13 lockfile, and large-workspace performance. The core link and fetch pipeline now changes mostly by small tuning steps.

---

## 4. `pnpm fetch`, `pnpm deploy`, and prune

**`pnpm fetch`** [docs: `pnpm/docs/cli/fetch.md`, `docs/docker.md:227-240`]:
- It reads only `pnpm-lock.yaml` (and the workspace YAML). No `package.json` is required.
- It downloads every locked package into the store or virtual store. `--prod` / `--dev` select subsets. `file:` deps are skipped.
- The Docker pattern:
  1. `COPY pnpm-lock.yaml` then `RUN pnpm fetch --prod`. This layer stays cached until the lockfile changes, even when `package.json` changes for unrelated reasons (version bump, scripts).
  2. `COPY . .` then `RUN pnpm install --offline --prod`, which only links.
- **For Kite.** A `kite fetch [--omit=dev]` that fills Kite's store from `package-lock.json` alone, plus an offline `kite ci`, fits the owner's Docker usage exactly.
  - It writes nothing into the project, so the **parity risk is none**. `npm ci`'s lockfile/package.json validation still runs in the later `kite ci`.
  - Effort is small. Kite already has `store.ensure(integrity, url)` per lockfile entry (`src/store.rs:72`), and `plan()` already knows the omit flags (`src/install.rs:117`). The new command is a lockfile walk plus `pool::map` over `ensure`, without placing anything.
  - Caveat [inf]: the fetch layer puts the store in a lower layer. The later `kite ci` hard-links from it and triggers overlayfs copy-up (2c). So `kite fetch` should come with idea 2 (copy, or detect lower-layer stores), or the gain is partly lost.

**`pnpm deploy`** [docs: `pnpm/docs/cli/deploy.md`]:
- It copies one workspace project's files into a target directory and installs its (prod) dependencies there into a self-contained `node_modules`, with a dedicated deploy lockfile.
- Workspace dependencies are rewritten to `file:` (since 12.2, no `injectWorkspacePackages` needed). The global virtual store is always ignored so the output is portable.
- Supports `--offline` after `pnpm fetch`, and `SOURCE_DATE_EPOCH` timestamps (12.15).
- **For Kite.** Its value is almost entirely for **workspaces**, which Kite doesn't support. For a single project, `COPY` plus `kite ci --omit=dev` already gives what deploy gives.
  - A future `kite deploy <dir>` after workspaces land could copy the project's publish file set (npm-packlist semantics) and run `kite ci --omit=dev` there with **copy** import, so the output doesn't share inodes with the store.
  - npm has no such command, so it is a new opt-in command with **no parity risk to `ci`/`install`**. Low priority until workspaces exist.

**Prune [docs: `pnpm/docs/cli/prune.md`] and a Kite-specific angle.**
- pnpm's `prune --prod` removes dev packages in place.
- Kite's owner runs `kite ci --omit=dev` in the second layer. That deletes the whole tree and re-links every prod file from the lower-layer store, which means copy-ups.
- npm itself has `npm prune --omit=dev`. Kite lacks it, and `kite install` doesn't accept `--omit` (`src/main.rs:31-32`).
- A parity-preserving `kite prune --omit=dev` (matching npm's result) would remove only the dev-only folders and their bins. It would leave prod files untouched, with no copy-up and no re-linking. [inf] This is likely the biggest single win for the second Docker layer.
- Caveat: unlike `npm ci --omit=dev`, prune does not re-run prod install scripts. The tree matches npm's `prune` result, not necessarily byte for byte what a fresh `npm ci --omit=dev` writes when build scripts are not deterministic.

---

## 5. Side-effects cache (caching install-script output)

How it works [src]:
- **Key.** `calc_dep_state` produces `<platform>;<arch>;node<major>;format=2[;deps=<hash>][;patch=<hash>][;env=<hash>]` (`pnpm/crates/graph-hasher/src/dep_state.rs:73-77`; `engine_name.rs`, `<platform>;<arch>;node<major>` using Node's names).
  - `deps=` is a memoized recursive hash over the package's dependency subgraph. Each node's id is `<pkgIdWithPatchHash>:<integrity>` (`dep_state.rs:21-48`).
  - `env=` hashes the variables listed in `sideEffectsCache.key.env` (12.26). Names that pnpm itself sets for scripts are rejected (`deps-restorer/src/side_effects_cache_key.rs:12-85`).
  - `excludeNodeVersion` drops the node major from the key.
- **Write.** After a build, the package directory is re-hashed into the CAS and diffed against the pristine `files` map (added or changed files with digest and mode, deleted paths, and symlinks in format 2). The diff is stored in the same `index.db` row under `side_effects[cache_key]` through the batched writer (`store-dir/src/upload.rs:1-63, 140-150`).
  - Build output containing symlinks that cannot be recorded removes the entry.
  - **Only changes inside the package directory are captured.** `SideEffectsDiff::is_empty` notes that a build whose effect lands elsewhere (git hooks, shared caches) records an empty diff (`store_index.rs:462-470`).
- **Read.** When the row is loaded, each cache key's overlay (base files plus `added` minus `deleted`) is built (`check_pkg_files_integrity.rs:283-300`). `BuildModules` skips the build when the snapshot's key has an entry and imports the overlaid file map instead (`create_virtual_store.rs:127-143`).
- **Escape hatches.** `sideEffectsCache.exclude` (12.14) is for builds that depend on things outside the key, such as system libraries for native addons. A remote signed tier exists (12.0).

**Could Kite skip lifecycle scripts on warm installs without changing the result?**
- **Not by default** [inf]. npm always runs scripts, and Kite's promise covers "lifecycle script phases" exactly (README). A cached restore would differ from npm in four ways:
  - Effects outside the package directory are not reproduced. Examples: a `postinstall` writing `node_modules/.prisma`, git hooks, `~/.cache`.
  - Scripts that read the environment, the network, or sibling packages that are not declared dependencies (npm's flat tree makes undeclared requires work) are not keyed.
  - Script stdout is lost.
  - Non-deterministic builds would always differ anyway, but the user expects the script to have run.
- **As an opt-in** (`KITE_SCRIPT_CACHE=1` or `--cache-scripts`) it is attractive for the owner's Docker flow: the second layer re-runs prod `postinstall`s such as esbuild, sharp and prisma.
  - The key should include: integrity, platform/arch/libc, node major, the lockfile-subgraph hash of the package's deps (Kite has the graph in `src/graph.rs`), the script text, and the env Kite sets (`src/scripts.rs:93-117`, including `NODE_ENV=production` under omit dev).
  - Store the diff next to Kite's store entry.
  - Refuse to cache packages whose scripts touch paths outside their directory. This can be detected by snapshotting the parent `node_modules` mtimes, or simply allow-listed.
  - **Parity risk: opt-in only.** Effort: M to L.

---

## 6. Applicability to Kite (ranked)

Kite code was read directly. There is no baseline report (`00-kite-baseline.md` was absent when this was written), so "expected benefit" is reasoned, not measured.

| # | Idea | Where in pnpm | Kite today | Benefit (path, size, reasoning) | Effort | Parity risk |
|---|---|---|---|---|---|---|
| 1 | **`kite prune --omit=dev`** (npm's `prune`) for the second Docker layer instead of `ci --omit=dev` | `docs/cli/prune.md`; idea framed by `docs/settings/node-modules.md:253-290` | No prune; `install` has no `--omit` (`src/main.rs:31-32`); `ci` wipes and re-links everything | Docker second layer: from re-linking about N prod files with overlay copy-up of each, to deleting only the dev folders. Likely seconds down to well under a second on big trees [inf] | S-M | none (npm command; result is npm's `prune` result) |
| 2 | **Copy instead of hardlink when the store is in a lower overlay layer** (env `KITE_LINK=copy`, then auto-detect: store on overlayfs, statfs magic `0x794c7630`, entry not created in this layer) | Guidance and measurements `docs/settings/node-modules.md:253-290` (2.1 s to 1.5 s; 38 s to 16 s in one CI) | Always hard-links on Linux (`src/link.rs:56-66`); `mark_linked` also writes a marker into the lower-layer entry (`src/store.rs:221-229`), another copy-up | Warm layered Docker: 30-60% of link phase per pnpm's data. Also stops the store being copied up into the upper layer (image size) | S (flag), M (detection) | none (same bytes and modes; `copy_file` already sets mode, `src/link.rs:74`) |
| 3 | **`kite fetch [--omit=dev]`**: fill the store from `package-lock.json` only, and an offline `ci` | `docs/cli/fetch.md` | Not present; `ci` needs package.json | Docker: the fetch layer survives `package.json` edits, so cold download disappears from most rebuilds. Pair with #2 | S | none |
| 4 | **Link while downloading for nested packages too** (stream completed store entries to a link thread; only parents-first ordering needs care) | `create_virtual_store/cold.rs:173-249` (12.16.0) | Depth-1 inline, nested wait for all downloads (`src/install.rs:711-722, 767-786`) | Cold: hides most of the link phase behind the download tail. Hundreds of ms on a 367-package cold install where Kite trails bun by about 0.4 s [inf] | M | none (same files; ordering only) |
| 5 | **Parallel file writes inside large packages** (decompress/parse on one thread, writes on the pool, above about 32 files) and **largest-first download ordering** where sizes are known | `tarball/src/extract.rs:387-400`; `download/progress.rs:66-89`; commit `6ac0f8b78` | Serial per-package extract on the download thread (`src/extract.rs:79-130`); lockfile-order downloads (`src/install.rs:714`) | Cold tail: typescript/next-sized packages finish later than the rest. pnpm measured 30% off typescript extraction. For ordering, Kite's lockfile has no sizes, but Kite could remember per-integrity file counts/sizes in its metadata cache, or use packument `dist.unpackedSize` when it has it | M | none |
| 6 | **Salvage instead of discard** on store mismatch: re-hash only changed-mtime files against a recorded per-file digest before re-downloading | `check_pkg_files_integrity.rs:462-530` | Any metadata mismatch triggers discard and re-download (`src/store.rs:90-108`); no per-file digest stored | Warm after timestamp-rewriting tools (backup, AV, coarse FS): avoids re-downloads. Rare otherwise. Costs cold-path hashing unless digests are computed lazily | M | none |
| 7 | **Per-file fallback for hardlink errors** (EMLINK/EPERM copy that file only; EXDEV retires the tier) and **FICLONE before copy** on Linux | `fs/src/link_failure.rs:13-35`; `link_file.rs:547-600` | Any hardlink error copies every remaining file in the process (`src/link.rs:18, 66`); no Linux reflink | Robustness on odd filesystems; btrfs/XFS copy fallback becomes CoW-cheap | S | none |
| 8 | **mimalloc** global allocator | `cli/src/bin/main.rs:1-9` | System allocator | Resolve (`kite install`) and JSON-heavy paths; pnpm cites "millions of small allocations". Likely small for `ci` [inf]; measure | S | none |
| 9 | **Indexed packument cache with lazy per-version hydration** | `resolving-npm-resolver/src/mirror.rs:1-31` | Full JSON parsed into a `Value` per package (`src/resolve/registry.rs:71-96`) | Resolve path of `kite install/update` with warm cache: big packuments (typescript, @types/node) cost tens of ms each to parse [inf] | M | none (must still feed npm-pick-manifest the same data) |
| 10 | **Opt-in install-script output cache** (side-effects cache) | `graph-hasher/src/dep_state.rs:73-77`, `store-dir/src/upload.rs` | Scripts always run (`src/scripts.rs:52-117`) | Warm and Docker second layer: skip esbuild/sharp/prisma-style postinstalls (seconds) | M-L | opt-in only |
| 11 | No-op digest stamp **outside** `node_modules` (in Kite's cache, keyed by project path) to skip reading `.package-lock.json` | `optimistic_repeat_install.rs:1-12` | About 40 ms no-op via `.package-lock.json` (`src/install.rs:277`) | No-op: 40 ms to about 15 ms. Must not write into `node_modules` (parity) | S | none if stored outside the project |

Not adoptable (layout-changing): the isolated symlinked layout, the global virtual store (the fastest warm column, 160 ms), the `loaded` linker, an in-project store fallback, server-side resolution and tar registries (these need the registry to cooperate).

### Feature gaps pnpm exposes in Kite (ranked by likely user demand)
1. **Supply-chain policy**: there is no `min-release-age`, `allow-scripts`/`ignore-scripts` per package, or trust checks. npm 11/12 has its own versions; see the npm report (the arborist file names include `release-age-exclude.js` and `script-allowed.js`). Kite has `--before` (`src/resolve/registry.rs:207-236`) but no `.npmrc` to configure anything. pnpm's "re-verify the lockfile on frozen installs" is a model worth noting.
2. **Docker-oriented commands**: `prune --omit=dev` and `fetch`/offline (ideas 1 and 3). These are cheap and directly match the owner's usage.
3. **Workspaces**, then catalogs and `deploy`. pnpm's whole 2026 feature stream assumes monorepos.
4. **Tarball parsing hardening to node-tar semantics** (pnpm 12.24.0): duplicate PAX keys, malformed PAX, multi-member gzip.
   - Kite uses a single-member `GzDecoder` (`src/extract.rs:67`). node-tar continues into later gzip members, as pnpm's `gzip_members.rs` notes. A multi-member tarball would fail or differ in Kite [inf].
   - Kite already handles contiguous entries (`src/extract.rs:90`).
5. Patching (`patch-package`-style is npm-external; npm 12 has `patch.js` per the inventory), `overrides`, and registries other than npmjs. These are already on Kite's roadmap.

---

## What could not be verified
- No primary-source statement explains "why Rust". The pnpm.io blog posts and release notes are silent. The Register and Socket articles were unreachable, and only their search snippets were seen.
- The benchmark machine spec is not stated in `pnpm/benchmarks` README. pnpm's own page reportedly drew only npm and pnpm columns. The bun/yarn numbers above come from the raw JSON, which is measured "for comparisons of our own".
- Whether pnpm 12's "hoisted" warm number (408 ms) includes the lockfile supply-chain verification round trips over the 50 ms emulated link was not checked. If it does, the comparison with bun is unfavourable to pnpm for reasons Kite doesn't share.
- I did not read pnpm's tar parser to confirm exactly how the 12.24.0 node-tar parity items are implemented (no `pax` hits in the `tarball` crate's non-test code outside `publication.rs`/`manifest.rs`).
- The side-effects cache's behaviour when a build writes outside the package directory is inferred from the doc comments (`store_index.rs:462-470`), not traced end to end.
