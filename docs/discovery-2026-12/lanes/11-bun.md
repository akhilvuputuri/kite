# 11 - Bun: package manager, `bun run`, transpiler (speed-relevant parts)

Repo: `repos/bun` (HEAD `3996a5a39`, 2026-12-07). Paths below are relative to that clone unless prefixed `kite:`
(meaning `/home/user/kite/`). Tags: **[src]** verified in source, **[notes]** from commit messages or in-repo
docs (bun.com is blocked from this session, so I could not read the blog posts; GitHub release pages only
link to the blog), **[inf]** inferred.

## 0. Two facts to settle first

1. **The benchmark ran Zig Bun, not Rust Bun.** `kite:.github/workflows/bench.yml:28` installs `bun@1.2.23`
   (Zig, Sept 2025). The Rust rewrite (`23427dbc1`, 2026-05-14, "Rewrite Bun in Rust (#30412)") first shipped
   in `bun-v1.4.0` (2026-08-19). So the cold-install analysis below covers **both**: the 1.2.23 code (read
   with `git show bun-v1.2.23:...`) and current main.
2. **Release tags are not on main.** `bun-v1.4.5` branches from main at `38afee6c8` (2026-10-22), plus 24
   commits [src: `git merge-base`]. Main commits after 2026-10-22 are therefore **unreleased**. That includes
   the libarchive replacement (`c643ea8c2`), the zlib-ng replacement (`0dc17eae4`) and "Faster zlib"
   (`9952656fd`).
3. **How the benchmark drives Bun.** `kite:harness/bench.sh:31` runs
   `bun install --ignore-scripts --silent` in a copy of the fixture that has only `package-lock.json`. Bun
   **migrates package-lock.json on every cold run**: it parses it, re-hoists with its own algorithm
   (`src/install/migration.rs:412-551`, which ends in `this.resolve(log)`) and writes `bun.lock`. So Bun pays
   for a parse and a re-hoist that Kite does not, and it may install a slightly different tree (possibly
   fewer nested copies, so fewer files) **[inf]**.

## 1. Why Bun's cold install is faster: the answer

Neither tool fetches manifests on a lockfile install. Both open **64** concurrent HTTP/1.1 connections to
registry.npmjs.org. Both verify SHA-512 and extract into a cache or store, then hard-link into `node_modules`.
The protocol is not the difference:

- **Not HTTP/2.** Bun offers `h2` in ALPN only with `--experimental-http2-fetch`,
  `BUN_FEATURE_FLAG_EXPERIMENTAL_HTTP2_CLIENT` or `protocol:"http2"` (`src/http/lib.rs:262-264`, `1911-1943`)
  **[src]**.
- **Same connection count.** `DEFAULT_MAX_SIMULTANEOUS_REQUESTS_FOR_BUN_INSTALL = 64`, the same with proxies
  (`src/install/PackageManager.rs:443-444`, applied at `2430-2468`; identical in 1.2.23:
  `PackageManager.zig:1119-1120`) **[src]**. Kite's default is also 64 (`kite:src/install.rs:209-215`).
- **No pipelining or range requests** in either tool **[src: none found]**.

The difference is in **how the work is scheduled and how many syscalls and CPU cycles each file costs**. Most
likely contributors first; each is [inf] unless marked:

### 1.1 Network I/O is decoupled from CPU and disk work (biggest structural difference)

**Bun.** One dedicated HTTP thread runs a non-blocking uSockets event loop with BoringSSL. It multiplexes all
64 sockets and never touches the filesystem **[src]**. Body bytes go to a callback on that thread:
`NetworkTask::notify` (`src/install/NetworkTask.rs:136-296`).

- **In 1.2.23 (the version benchmarked)** the whole tarball was buffered in memory. Only then was a task
  queued on the CPU pool to verify, gunzip and extract it. Downloads ran at line rate, and the CPU work ran
  on about `nproc` workers with no oversubscription.
- **Since 1.3.13** (`64951540d5`, "stream tarball extraction from HTTP into libarchive"), main streams
  tarballs of ≥2 MiB (`BUN_INSTALL_STREAMING_MIN_SIZE`, `src/bun_core/env_var.rs:147`;
  `src/install/NetworkTask.rs:187-200`). The stream pushes chunks into a resumable decoder that is drained on
  the pool, and it only wakes a worker every 256 KiB (`env_var.rs:151`, `TarballStream.rs:139-142`; commit
  `04708f7df9`, which measured ~270 ms of futex wakes before the change). Small tarballs (most npm packages)
  are still buffered whole (`NetworkTask.rs:257-266`, `extract_tarball.rs:48-66`) **[src]**.
- **The CPU pool** is kprotty's work-stealing pool (`src/threading/ThreadPool.rs:1-5`, stealing at `305-312`),
  sized to the CPU count (`src/install/PackageManager.rs:489-494`, `src/bun_core/util.rs:2356`) **[src]**.

**Kite.** 64 OS threads each do blocking ureq I/O, rustls decryption, zlib-rs inflation, SHA-512, tar parsing
and file creation in one synchronous chain:

- the threads: `kite:src/install.rs:712-724`, `kite:src/pool.rs:9-48`;
- the chain: `kite:src/store.rs:139-200` and `kite:src/extract.rs:65-76`.

On a 4-CPU runner this has two costs:
- **(a)** A socket is not read while its thread is inflating or creating files, so per-connection
  throughput is tied to extraction speed.
- **(b)** 64 runnable threads compete for 4 cores during the CPU-heavy middle of the install.

Bun 1.2.23 avoided both. Kite's own bench sweeps concurrency from 16 to 96 (`bench.yml:34-37`), which
suggests the owner has seen this sensitivity.

### 1.2 Fewer syscalls per file, all relative to a directory fd

**Bun's extractor** (`src/archive/lib.rs:470-720` on main; same shape in 1.2.23
`src/libarchive/libarchive.zig:420-560`) **[src]**:
- Opens each file **optimistically** with `openat(dir_fd, rel_path, O_WRONLY|O_CREAT|O_TRUNC)`. Only on
  `ENOENT`/`EACCES` does it create the parent directories and retry (`lib.rs:660-678`). Directories get one
  `mkdirat`, and `EEXIST` is ignored (`lib.rs:586-601`).
- Does **no** `stat` before an open, and keeps no per-directory existence set.
- Writes with `pwrite` from the decoder's buffer (`lib.rs:87-95`, `135-180`).
- In 1.2.23 it `fallocate`d files over 1 MB (`libarchive.zig:540-549`), and libarchive wrote in chunks of up to
  1 MB (`readDataIntoFd`).

**Bun's hardlink backend** walks the cache folder with a directory walker and calls
`linkat(entry.dir, basename, dest_fd, rel)` per file, plus `mkdir` per directory
(`src/install/PackageInstall.rs:1529-1615`) **[src]**. Bun measured about **216 syscalls per package of 31
files, about 7 per file**, for a whole hoisted cold install, everything included (consolidation commit
`9510e74152`, "Performance" table) **[notes]**.

**Kite, per file on the cold path** **[src]**:

| Step | Syscalls | Where |
| --- | --- | --- |
| Extract | `lstat(target)`, then `open(absolute path)`, then `write` in **8 KiB** pieces (`io::copy` with std's 8 KiB stack buffer, because neither side is a `BufReader`/`BufWriter`), then `close` | `kite:src/extract.rs:171-190` |
| New directories | `lstat` + `mkdir` (+`chmod` when the umask differs), path-joined, with a `HashSet<PathBuf>` of seen directories | `kite:src/extract.rs:136-169` |
| Store index | a second full `lstat` pass over every file | `kite:src/store.rs:179-194` |
| Link | `link(abs_src, abs_dst)`, so the kernel walks both long absolute paths, plus `mkdir` per directory | `kite:src/link.rs:41-71` |
| Per package | `create_dir_all(tmp_root)` and `create_dir_all(entries_dir)` | `kite:src/store.rs:143-144` |
| Per package | the `linked` marker file write | `kite:src/store.rs:221-227`, `kite:src/link.rs:51-56` |

That is roughly 2 to 3 more syscalls per file than Bun, plus the 8 KiB write splitting (a 1 MB file costs 128
`write` calls instead of 1) and longer path walks. Over tens of thousands of files on 4 cores this is likely
**tens to ~150 ms** of CPU **[inf; measure with `strace -c -f`]**.

### 1.3 Faster gunzip in the benchmarked Bun

Bun 1.2.23 (`git show bun-v1.2.23:src/install/extract_tarball.zig`, lines 165-205) **[src]**:
1. Read the gzip **ISIZE trailer** (last 4 bytes).
2. Pre-sized the output buffer to that size (when 16 B < size < 64 MiB), reusing a pooled buffer.
3. Decompressed the **whole buffer in one call with libdeflate** (zlib was the fallback).
4. Handed the tar to libarchive from memory.

libdeflate's one-shot inflate is typically ~1.5-2× faster than streaming zlib **[inf, general knowledge]**.
Kite streams through flate2 + zlib-rs in small reads (`kite:src/extract.rs:65-76`; `kite:Cargo.toml:17`).

Recent direction: main removed both libdeflate (the "second inflater, ported from libdeflate" is gone) and
the whole-buffer pre-inflate (`b4aa3a0b34`, v1.4.0: "let libarchive gunzip buffered tarballs instead of
inflating into memory", motivated by RSS). It now uses its own safe-Rust DEFLATE derived from zlib-ng, with
Highway SIMD CRC kernels (`src/zlib/lib.rs:1`; commits `0dc17eae4`, `9952656fd`; unreleased). The new
decoder claims gunzip at ~2.2 GB/s at 1 MB **[notes]**. So the maintainers concluded that a fast
*streaming* inflater is enough. zlib-rs is in the same class as zlib-ng, so this is probably a minor factor
for Kite **[inf]**.

### 1.4 No barrier before nested packages and bins

**Kite** places only top-level (`depth == 1`) packages during the download pool (`kite:src/install.rs:714-723`).
Every nested package is placed **after the last download finishes**, level by level, with a pool barrier per
depth (`kite:src/install.rs:768-796`). Bins, scripts and `.package-lock.json` follow after that.

**Bun's hoisted installer** iterates trees and links a package as soon as its download finishes, provided
its tree's parents are done (`src/install/hoisted_install.rs:404-445`; dependency tracking through
`tree_ids_to_trees_the_id_depends_on`, `completed_trees`). Bins are linked per tree as trees complete.

So Kite has a serialized tail that Bun overlaps with downloads. Its size is "link all nested packages'
files + bins", which `KITE_TIMING=1` reports as the `place` mark (`kite:src/install.rs:447`, `797`)
**[src for both designs; size inf]**.

Note that Bun 1.2.23 linked **all** packages on the **single main thread**. Parallel linking (`LinkBatch`,
max 8 threads, `PackageInstall.rs:862-948`) only arrived in v1.4.4, and its commit says "a cold install is
no faster" (`9510e74152`) **[notes]**. So raw link throughput is not what makes Bun fast; overlapping the
link with the network is.

### 1.5 Smaller items

- **DNS prefetch at startup.** Bun starts resolving the registry host before it even loads the lockfile, into
  a process-wide DNS cache (`src/install/PackageManager/install_with_manager.rs:52-83`; the same in 1.2.23)
  **[src]**. ureq 3.5 resolves on **every new connection**. Because Kite sets a connect timeout, it also
  **spawns a thread per lookup** (`~/.cargo/registry/src/*/ureq-3.5.0/src/unversioned/resolver.rs:118`,
  `147`) **[src]**, so there are 64 `getaddrinfo` calls in the first wave. Worth a few to tens of ms.
- **No checks on a fresh `node_modules`.** When Bun has just created `node_modules`, it skips per-package
  delete and verify (`hoisted_install.rs:246-247`) **[src]**. Kite `lstat`s each destination and its nested
  `node_modules` in `place` even on a clean `ci` (`kite:src/install.rs:641-645`). Small.
- **Allocator.** Bun uses mimalloc. Kite uses glibc malloc with 64 threads **[inf, small]**.
- **TLS.** BoringSSL with assembly versus rustls+ring. Handshakes are comparable. Session resumption cannot
  help a cold run's first 64 parallel handshakes (Bun added a client session cache in `6b6fb1a33a`, Aug 2026;
  rustls has one by default) **[inf]**.
- **Integrity.** Both use SHA-512, verified over compressed bytes. Bun uses BoringSSL
  (`src/sha_hmac/sha.rs:5-10`, `src/install/integrity.rs:168-211`, streaming at `333-420`). Kite uses
  `sha2` 0.10. Not a meaningful difference **[inf]**.
- **Things working against Bun in this benchmark:** the package-lock migration and re-hoist (§0.3), and
  writing `bun.lock`.

### 1.6 How Kite can confirm the ranking cheaply (no code changes)

1. **CPU-bound or not?** Compare `/usr/bin/time -v` user+sys for `kite ci` against wall time × 4. If
   CPU ≈ 4 × wall during fetch+store, §1.1(b), §1.2 and §1.3 dominate. If CPU is well below that, scheduling
   or latency dominates, which points to §1.1(a) and §1.4.
2. **Syscall shape:** `strace -c -f kite ci` against `strace -c -f bun install`. Look at counts of `lstat`,
   `write`, `openat`, `link`/`linkat`.
3. **Tail:** `KITE_TIMING=1` to get `fetch+store` against `place`.

## 2. Pipeline (Bun main) compared with Kite

| Stage | Bun | Kite |
| --- | --- | --- |
| Lockfile | Loads `bun.lock` (JSONC) or `bun.lockb` (binary) into a struct-of-arrays `Lockfile` with one string pool (`src/install/lockfile.rs:1-160`). If neither exists, detects `npm-shrinkwrap.json`, `package-lock.json`, `yarn.lock`, `pnpm-lock.yaml` and **migrates in memory** (`migration.rs:141-160`) | Reads `package-lock.json` directly (serde_json, preserve_order) |
| Diff | Parses `package.json` and diffs it against the lockfile's root (`install_with_manager.rs:160-260`) | npm-style validation |
| Resolve | Only for diffs. In a fresh resolve, **tarball downloads start as soon as a version resolves** (`PackageManagerEnqueue.rs:3295-3325`, `Do::PREFETCH_RESOLVED_TARBALLS`). Since v1.4.3 it skips packages that will never be placed (`8eaad800c7`: `npm@10.9.2` went from 196 downloads to 1) | Separate resolve, then reify |
| Fetch | HTTP/1.1, 64 sockets, one event-loop thread, keep-alive pool of 64 per context (`src/http/HTTPContext.rs:25-27`). Retries with 250 ms doubling to 10 s with jitter, honouring `Retry-After` (v1.4.4, `9510e74152` "Network, retries") **[notes]**. After a repeated failure it lowers concurrency by 25% (`runTasks.rs:1480-1500`) | ureq blocking, 64 threads, 3 attempts with 0.5 s/2 s backoff (`kite:src/fetch.rs:106-135`) |
| Verify | SHA-512 over the whole buffer (small tarballs) or streaming (large) | Streaming |
| Extract | Into a random temp dir in a tmpdir on the cache's filesystem, then `rename` into `~/.bun/install/cache/<name>@<ver>` (`extract_tarball.rs:236-420`, `move_to_cache_directory` at `437+`) | Into `store/tmp/...`, write index, `rename` (`kite:src/store.rs:139-200`) |
| Link | Hoisted: walks the cache dir and calls `linkat` per file into a **staging dir** `.bun-tmp-<hash>`, then renames it onto the destination (`PackageInstall.rs:2038-2074`, `306-312`; staging added in v1.4.4). Up to 8 link threads (`PackageInstall.rs:911`): "the kernel only lets one thread at a time modify a node_modules directory, so more threads make it slower" | Per-file `hard_link` from the index list, top-level packages inside the 64 download threads (`kite:src/link.rs:23-72`) |
| Bins and scripts | Per tree as it completes. Dependency scripts run only for `trustedDependencies` plus a 366-entry default list (`src/install/default-trusted-dependencies.txt`) | npm semantics |
| No-op | Reads each installed `package.json` with a name/version-only checker (`PackageInstall.rs:1125-1215`) | ~40 ms using `.package-lock.json` (README) |

## 3. Speed techniques catalogue (with citations)

**Networking**
- Single-thread event-loop HTTP client (uSockets + BoringSSL), per-chunk callbacks (`NetworkTask.rs:136-296`)
  **[src]**.
- Per-host keep-alive pool of 64 (`src/http/HTTPContext.rs:25-27`) **[src]**.
- DNS prefetch and DNS cache (`install_with_manager.rs:70-83`) **[src]**.
- Abbreviated packuments via
  `Accept: application/vnd.npm.install-v1+json; q=1.0, application/json; q=0.8, */*`
  (`NetworkTask.rs:302-311`), falling back to the full document when needed
  (`retry_with_abbreviated_manifest`, `NetworkTask.rs:430`) **[src]**.
- `minimumReleaseAge` needs full documents for the publish `time` field, so `0` is cleared to avoid that cost
  (`PackageManagerOptions.rs:1296-1299`) **[src]**.

**Metadata cache**
- Binary manifest cache. The parsed `PackageManifest` is serialized as length-prefixed, aligned POD arrays
  (versions, strings, package versions) behind a 49-byte header and a registry hash. Loading reads the file
  and casts the arrays (`src/install/npm.rs:1130-1180`, `1453-1520`) **[src]**.
- Freshness: `max-age` from `Cache-Control`, capped at 300 s and honoring `no-cache`/`no-store`
  (`npm.rs:733-763`). Inside that window, no request is sent at all. ETag and Last-Modified are used for 304
  revalidation (`npm.rs:787-803`) **[src]**.
- Kite already honours max-age=300 and ETag (`kite:src/resolve/registry.rs:40-100`), but stores raw JSON and
  re-parses it with serde_json on every hit (`registry.rs:85-86`).

**Decompression and tar**
- 1.2.23: ISIZE-presized whole-buffer libdeflate (§1.3).
- Main: streaming push-parser tar reader (`src/tar`, safe Rust, replaced libarchive in `c643ea8c2`,
  unreleased) and its own DEFLATE (`src/zlib`) **[src/notes]**.
- npm-mode tar dialect matching node-tar (`d4596e94b`) **[notes]**. This makes Bun's reader a second reference
  for Kite's pacote/node-tar parity.

**Filesystem**
- dirfd-relative `openat`/`mkdirat`/`linkat`, optimistic create with retry, no pre-`stat`, `pwrite`
  (§1.2) **[src]**.
- Symlinks inside tarballs are deferred to the end and target-checked (`lib.rs:607-630`) **[src]**.
- Backends: `Method::{Clonefile, ClonefileEachDir, Hardlink, Copyfile, Symlink}` (`PackageInstall.rs:101-123`).
  The default is hardlink on Linux and clonefile on macOS (`PackageInstall.rs:314`). It falls back to copy on
  `EXDEV`/`EACCES`/`EPERM`/`ENOTSUP` from `linkat` only (`PackageInstall.rs:1554-1562`; `da9179d93a`).
- The copy backend tries `FICLONE` → `copy_file_range` → `sendfile` (`src/sys/copy_file.rs:34-49`). io_uring is
  only a TODO (`PackageInstall.rs:2128`) **[src]**.
- Old package folders are moved aside right before relinking, so a package is missing only briefly
  (`PackageInstall.rs:862-890`, `move_aside` at `1687-1711`) **[src]**.

**Docker and overlayfs**
- `move_aside`: when `renameat` returns `EXDEV` ("overlayfs can't rename a directory from a lower layer"), Bun
  deletes the tree in place instead (`PackageInstall.rs:1700-1706`) **[src]**.
- Isolated store: the same handling (`isolated_install.rs:1590-1592`) **[src]**.
- `patchPackage.rs:1393` handles the same case.
- This is exactly the fix Kite shipped in 0.1.3, so the two tools converged.

**Threading**
- Work-stealing pool sized to the CPUs. HTTP thread separate. Main thread orchestrates (`run_tasks`) and
  spawns lifecycle scripts **[src]**.
- `--concurrent-scripts` defaults to 2× CPUs (`docs/pm/cli/install.mdx:70`) **[notes]**.

**Lockfile**
- `bun.lock` is text JSONC (default since 1.2). `bun.lockb` is a binary column dump that is still loadable
  (`lockfile.rs:55-86`, `395`) **[src]**.
- Recent perf work: writing lockfile strings in one pass (`84bca40686`); removing quadratic scans
  (`bun pm hash` over 32k workspaces went from 6.9 s to 0.24 s; peak RSS fell 61% at 2,100 workspaces;
  `9510e74152`) **[notes]**.

**No-op and startup**
- Hoisted no-op reads each installed `package.json` with a minimal name/version checker and short-read retry
  (`PackageInstall.rs:1092-1215`) **[src]**.
- Cold branches are marked `#[cold] #[inline(never)]` so a no-op install faults in fewer `.text` pages
  (`install_with_manager.rs:1555-1563`) **[src]**.
- Measured: a warm (nothing to do) hoisted install costs about 4 syscalls per package (`9510e74152`)
  **[notes]**.

**Global virtual store** (isolated linker only, opt-in, since 1.3.14, `7c73f0556c`)
- One shared folder per package, with symlinks from each project.
- Claimed 6.7× faster warm installs (125 ms against 841 ms on 1,400 packages) and node_modules of about 5 MB
  of links (`docs/pm/global-store.mdx`) **[notes]**.
- It changes the tree, so it breaks parity for Kite.

**Postinstall optimizer** (`src/install/postinstall_optimizer.rs:15-45`, v1.3.2 `528620e9ae`)
- For `esbuild` and `@anthropic-ai/claude-code`, it skips the postinstall and links the platform binary
  directly ("native binlink").
- It ignores `sharp` ≥0.33's postinstall **[src]**.
- Changes the on-disk result, so it breaks parity.

## 4. Did the Zig-to-Rust rewrite change install design?

**It was a port.** **[src/notes]**
- The commit message is two lines ("Still some optimization work to do").
- Files map 1:1 by name (`.zig` → `.rs`, compare `git ls-tree bun-v1.2.23 src/install`).
- The follow-ups are cleanup: "Clean up Zig-port phase comments" (`880ee8929`), mass `unsafe` and visibility
  reduction, dead-code removal.
- Streaming extraction predates the rewrite (Zig, `64951540d5`, v1.3.13).

**Design changes came after the port, from three efforts:**
1. **"Package manager consolidation"** (`9510e74152`, 2026-10-14, first in v1.4.4; the message says "for Bun
   1.5"). It folded 597 open package-manager PRs into one change (+150k/−85k lines). It added staging-dir
   linking, 8-thread hoisted linking, the retry and backoff rework, cache publish via "first writer wins",
   gzip trailer verification, libc-aware optional dependencies, `bun pm cache pack/unpack`,
   `bun pm cache prune`, `bun pm fetch`, and stricter `--frozen-lockfile` **[notes]**.
2. **Replacing C dependencies with safe Rust** (main, unreleased): libarchive → `src/tar` (`c643ea8c2`,
   2026-10-26), zlib-ng → `src/zlib` (`0dc17eae4`, 2026-11-18), then new encoders and decoders that removed the
   libdeflate port (`9952656fd`, 2026-12-02) **[notes]**.
3. **pnpm parity** (`302d15da2e`, v1.4.0): dedupe, prune, `pm licenses`, `audit fix`, `add --filter/--catalog`,
   nested overrides, transitive update **[notes]**.

## 5. Reading npm's lockfile (reference parser) and installing without converting

- **Detection order** (`src/install/migration.rs:141-160`): `npm-shrinkwrap.json` (preferred, "npm itself
  prefers" it), `package-lock.json`, `yarn.lock`, `pnpm-lock.yaml` **[src]**.
- **Accepted versions:** `lockfileVersion` 2 to 4 only. Anything else is refused with a hint to run
  `npm install --package-lock-only --lockfile-version=3` (`migration.rs:436-450`) **[src]**.
- **Algorithm** (`src/install/migration/npm_lock.rs:187-260`) **[src]**:
  1. Build an index of `packages` keys.
  2. Build the root package.
  3. BFS a queue that links each entry's dependencies to the entry npm's node-resolution would find
     ("shadow" handling for entries hidden by nearer ones).
  4. Handle `link: true` entries, `bundleDependencies`, platform lists (`os`/`cpu`/`libc`), `--install-links`
     `file:` copies (`npm_lock.rs:1056-1066`), and workspaces from the root's `workspaces` (array or
     `{packages}`).
  5. For entries without `integrity` whose `resolved` is not under the registry, fetch manifests to fill it,
     or refuse (`npm_lock.rs:246-270`).
  6. Apply root `overrides` (`npm_lock.rs:1144`). **Re-hoist with Bun's own tree builder** (`resolve`), so the
     resulting tree is Bun's, not npm's.
- **Installing without converting.** Bun has no npm-lockfile install mode. Each run migrates in memory, and
  with `--frozen-lockfile` (or `bun ci`) the migration is **not written**. It prints (verbose only)
  "lockfile is frozen, migration from package-lock.json not written to bun.lock"
  (`install_with_manager.rs:2575-2590`; `8ba82c36d6`) **[src]**. So Bun *can* install from a
  `package-lock.json` repeatedly without leaving `bun.lock`, but it still lays out its own hoisting, not
  npm's tree.
- **Usefulness for Kite.** A good cross-check for edge cases: shrinkwrap preference, v4, `--install-links`,
  missing integrity, workspace object form. It is not a parity oracle, because the tree is re-hoisted.

## 6. Recent direction (roughly Dec 2025 to Dec 2026)

Context only: the runtime, bundler, test runner and Node compatibility dominate the commit volume, and Bun
added `bun lint`/`bun fmt` (`bfa1209e35`). Everything here is **[notes]** with tag or commit.

**Features**
- Global virtual store for isolated installs (1.3.14).
- Isolated linker is the default for new workspace projects (`configVersion = 1`, from 1.3.2;
  `docs/pm/isolated-installs.mdx`).
- `--offline` and `--prefer-offline` (`bbf3f4af32`, 1.4.3).
- Self-contained workspaces for the hoisted linker (`57b61eb8f3`, 1.4.3).
- Migration: Yarn Berry (`d1cb7db55a`, 1.4.4); `npm-shrinkwrap.json` (1.4.4).
- `bun pm diff` (`258517aa19`, 1.4.0).
- `bun pm cache pack|unpack` ("the cache entries a lockfile needs as one file (CI)"), `bun pm cache prune`,
  `bun pm fetch` (all 1.4.4).
- `packageExtensions`, `link:` paths, `libc` filtering, `bun update --depth 0`, `bun prune --check`,
  `bun publish --recursive` (1.4.4).
- `minimumReleaseAge` (1.3.0, `f7da0ac6fd`) gained units (`3d`) and `name@version` excludes (1.4.4).
- Supporting CLI that now exists: `bun pm` subcommands pack, bin, ls, licenses, diff, whoami, hash, cache,
  fetch, migrate, untrusted, trust, default-trusted, version, pkg (`docs/pm/cli/pm.mdx`). Plus `bun audit`
  (with `fix`), `bun why`, `bun outdated`, `bun patch`, `--filter` and catalogs.

**Performance**
- Streaming extraction (1.3.13) and drain coalescing (1.4.0).
- Skip tarballs that will never be placed (1.4.3).
- 8-thread linking (1.4.4). Warm and relink got faster (1,000 packages × 30 files, 4 cores: 383 ms → 174 ms);
  cold stayed about the same (418 → 401 ms).
- Manifest `time` indexed once instead of O(V²) (`511caaa5a6`).
- Safe-Rust DEFLATE with gunzip ~2× faster than before (main).

**Security**
- Security Scanner API (since 1.2.21, `efdbe3b54f`). It now runs for patch, link and dedupe too
  (`docs/pm/security-scanner-api.mdx`).
- Credential redaction, scoped tarball credentials (`e0953f4f75`).
- Gzip trailer verification, refusal of names over 255 bytes, bounded store entry names.
- Default-trusted list updates (`fee33bce9c`).
- `trustedDependencies: []` now always disables the default list (1.4.4).

**Visibly iterating on now:** removing `unsafe` and C dependencies (tar, zlib); lifetime and ownership
refactors in install (`26f8a967f0`, `9564c16e45`); error-message rewrites (`3eeb4bc705`); bug-fix waves after
the consolidation ("fix regressions since 1.4.3").

## 7. `bun run` startup compared with `kite:src/run.rs`

**Bun** **[src]**:
- **Rewrites nested package-manager calls.** `yarn run x`, `npm run x`, `pnpm run x` become `bun run x`, and
  `npx`/`pnpx` become `bun x`, inside script bodies before spawning
  (`src/install/lifecycle_script_runner.rs:133+`, used by `run_command.rs:188-201`). This avoids starting a
  Node-based npm (~100-300 ms) for scripts that chain other scripts.
- **Finds the shell once and caches it** (bash, then sh, then zsh on `PATH`, then hard-coded paths;
  `run_command.rs:140-187`).
- **Faults in less code.** The `bun run <script>` path deliberately skips linker and tsconfig setup, and keeps
  that code in `#[cold]` functions so it stays on separate `.text` pages (`run_command.rs:537-575`).
- **`--bun` runs `node` as Bun** through a per-user `bun-node` shim directory prepended to `PATH`
  (`run_command.rs:1781-1945`).
- **Uses `execve`** when silent on macOS (`run_command.rs:2055`).

**Kite** is already lean. It parses `package.json` with serde_json, builds npm's environment, looks up `sh` in
`PATH` per step, and uses `Command::new(sh).arg("-c")` (`kite:src/run.rs:223-313`). It has a ~5.7 MB binary
and no VM, so the page-fault work Bun does is irrelevant.

The one transferable idea is the **nested `npm run` / `npx` rewrite**. It changes which program runs, so it
is **opt-in only** for Kite (npm-specific flags, `npm_execpath`, config semantics).

Transpiler (context for `kite build`). Bun's TypeScript path is the `js_parser` crate. A parse pass builds
the scope tree and a visit pass "opens them again" to transform, then `js_printer` prints
(`src/js_parser/p.rs:257`; directories `parse/`, `visit/`, `lower/`, `scan/`). Allocation is arena-based.
Kite uses oxc for the same parse → transform → print shape. I found nothing in Bun's transpiler that Kite
would gain from adopting over oxc **[inf]**.

## 8. Applicability to Kite (ranked)

| # | Idea | Bun location | Kite today | Benefit (path, size, reasoning) | Effort | Parity risk |
| - | ---- | ------------ | ---------- | ------------------------------- | ------ | ----------- |
| 1 | **Split network from CPU work.** A few download threads (or one event loop) fill whole-body buffers for small tarballs and stream large ones; verify, inflate and extract run on an `nproc` pool. | `NetworkTask.rs:136-296`, `TarballStream.rs:1-15`, 2 MiB cutoff `env_var.rs:147`; 1.2.23 buffered everything | 64 threads each do HTTP + inflate + SHA + tar + write (`install.rs:712-724`, `store.rs:139-200`) | Cold: likely the largest single gain (§1.1). Removes 64-way CPU oversubscription on 4 cores and stops tying socket reads to disk work. Could be 100-300 ms of the 390 ms gap **[inf]**. Can be done with no async runtime: N blocking fetchers + `Vec<u8>` buffers + a CPU pool. | M | none |
| 2 | **Cut syscalls per file.** Open with `O_CREAT\|O_EXCL` (or `O_TRUNC`) without a pre-`lstat` in the private temp dir, handling only the duplicate-entry case on `EEXIST`. Create directories optimistically (`ENOENT` → mkdirp → retry). Take index metadata from `fstat` of the open fd (or `statx` once) instead of a second `lstat` pass. Write each entry with one large buffer or a 128-256 KiB copy buffer instead of 8 KiB `io::copy`. Use dirfd-relative `openat`/`linkat`, or at least cache the parent `Dir`. | `src/archive/lib.rs:586-678`, `PackageInstall.rs:1539-1600` | `extract.rs:136-190`, `store.rs:179-194`, `link.rs:41-71` | Cold (extract + link); warm (link part). About 2-3 fewer syscalls per file, 10-100× fewer `write`s for large files. Tens to ~150 ms **[inf]**. Keep node-tar semantics: duplicate entries keep the first mode, `.gitignore` renaming. | S-M | none |
| 3 | **Place nested packages as soon as their entry and parent exist**, not after all downloads. Run bins incrementally too. | `hoisted_install.rs:404-445` (tree completion tracking) | Barrier after `fetch+store`, then per-depth barriers (`install.rs:768-796`) | Cold: removes a serialized tail ("place" mark). Size depends on nested share; check with `KITE_TIMING`. | M | none (final tree unchanged; keep npm's bin-conflict order) |
| 4 | **DNS once.** Resolve `registry.npmjs.org` at startup (in parallel with lockfile parse) and give ureq a caching `Resolver`. This also avoids ureq's thread-per-lookup when `timeout_connect` is set. | `install_with_manager.rs:70-83` | ureq default resolver per connection (`ureq-3.5.0 .../resolver.rs:118,147`) | Cold: about 5-50 ms in the first connection wave **[inf]** | S | none |
| 5 | **Skip destination checks on a fresh tree.** On `ci` after emptying `node_modules`, skip the per-package `lstat`s of `dest` and `dest/node_modules`. | `hoisted_install.rs:246-247` | `install.rs:641-645` | Cold `ci`: 2 syscalls × packages. Small. | S | none |
| 6 | **Whole-buffer, pre-sized gunzip for buffered small tarballs** (from the ISIZE trailer; zlib-rs one-shot or libdeflate). | `bun-v1.2.23 extract_tarball.zig:175-205` | Streaming `GzDecoder` (`extract.rs:65-76`) | Cold CPU: maybe 10-30% less inflate time. Bun later dropped libdeflate for its own zlib-ng-class streaming inflater, so measure first. Pairs with #1. | S | none |
| 7 | **Cap filesystem link parallelism at ~8.** | `PackageInstall.rs:907-913` ("the kernel only lets one thread at a time modify a node_modules directory") | Top-level placement runs inside 64 download threads; nested at `jobs*2` (`install.rs:784`) | Warm, and cold with #1: less lock contention on the root `node_modules` | S | none |
| 8 | **mimalloc as global allocator.** | Bun uses mimalloc (`src/mimalloc_sys`) | glibc | Cold: small allocator gains with many threads | S | none |
| 9 | **Store pack/unpack for Docker and CI** (one file holding the store entries a lockfile needs; "unpack adds what is missing, refuses a damaged pack whole"). | `bun pm cache pack/unpack` (`9510e74152`, 1.4.4) | none | Docker: lets a store be carried as one layer or CI cache artifact without unpacking many files into the cache key. Fits the owner's two-layer `kite ci` usage. | M | none (store only) |
| 10 | **Pre-digested binary packument cache**, so a cache hit within max-age avoids serde_json parsing of full packuments. | `npm.rs:1130-1180`, `1453-1520`, `733-763` | Raw JSON cache + max-age/ETag (`resolve/registry.rs:40-100`) | `install` resolve path (not `ci`): tens of ms on large graphs | M | none (if it stores the same data npm's resolver needs) |
| 11 | **Opt-in rewrite of `npm run`/`npx` inside scripts to `kite run`/`kite exec`.** | `lifecycle_script_runner.rs:133+` | Runs the script verbatim via `sh -c` (`run.rs:307-313`) | `run`: saves a Node + npm start (~100-300 ms) per nested call | S | opt-in only |
| 12 | **Global virtual store / symlinked layout.** | `docs/pm/global-store.mdx` | Hard-link tree | Warm: about 7× in Bun's numbers | L | breaks parity (opt-in mode at best) |
| 13 | **Native-binlink postinstall skip** (esbuild etc.). | `postinstall_optimizer.rs` | Runs scripts like npm | Scripts-on installs | S | breaks parity |

**Already equivalent, no action:** 64 connections, HTTP/1.1, streamed SHA-512, extract into temp then rename,
the overlayfs `EXDEV` fallback, max-age=300 plus ETag.

### Feature gaps this rival exposes (ranked by likely user demand)

1. **Workspaces** with `--filter`, plus catalogs. Bun's most-used monorepo feature. Kite refuses
   workspaces.
2. **`.npmrc`, private registries and auth.** Bun reads `.npmrc` scopes and credentials, including
   `NPM_CONFIG_USERCONFIG` as set by `actions/setup-node`. This is a blocker in most companies.
3. **`overrides`.**
4. **Supply-chain controls:** `audit` (and `audit fix`), a security-scanner hook, `minimumReleaseAge` with
   excludes. Kite has `--before`.
5. **Offline modes** (`--offline`, `--prefer-offline`) and store pack/unpack for Docker and CI.
6. **Inspection commands:** `why`, `outdated`, `ls`.
7. **`patch`.**
8. **Lifecycle-script policy** (`trustedDependencies`): an opt-in deviation from npm. Kite markets running
   scripts exactly like npm.

## 9. Not verified

- **Actual time split.** I did not run either tool (CPU-light rule, and a benchmark was running). The ranking
  in §1 is reasoned from source, not measured. §1.6 lists the three measurements that would settle it.
- **Release-note text.** bun.com is blocked, and the GitHub release pages only link to the blog. "Shipped in"
  claims rest on `git merge-base --is-ancestor` against release tags, and feature descriptions rest on commit
  messages and in-repo docs.
- **Tree size.** Whether Bun's re-hoisted tree for the 367-package fixture has fewer files than npm's is
  unknown.
- **Kite baseline report** (`00-kite-baseline.md`) did not exist when I wrote this. Kite claims above are
  cited from source directly.
