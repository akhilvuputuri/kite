# 00 - Kite baseline: architecture and measurements

Kite 0.2.0 (`/home/user/kite`, commit as checked out on 2026-12-07, 11,720 lines of Rust).
Machine: 4 vCPU Intel Xeon @ 2.30 GHz (AVX2, AVX-512, SHA-NI but **no SHA-512 instructions**), 15 GB RAM,
ext4 root (`discard`), Linux 6.18 (Firecracker VM). Rust 1.99.1. Tools: npm 10.9.9 (Node 22.23.5),
bun 1.4.4, pnpm 10.28.0, yarn 1.22.22 (not benchmarked), tsc 6.0.2, esbuild 0.28.2, @swc/cli 0.8.2 / @swc/core 1.16.30.
All scratch work is in `/tmp/claude-0/s/745826722896/scratchpad/work/baseline/` (scripts in `scripts/`, raw JSONL in `results/`).
The Kite repo was not modified (`git status` clean).

## Read this first: four measurement caveats

1. **The stock Kite binary cannot download on this machine.** Outbound TLS is re-signed by a proxy CA.
   ureq 3 with the `rustls` feature trusts only its bundled webpki roots and ignores `SSL_CERT_FILE`, so
   `kite ci` fails with `invalid peer certificate: UnknownIssuer`. For benchmarks I built a copy
   (`work/baseline/kite-src`, binary `bin/kite-tls`) that adds one function giving the ureq agent a root store
   read from `SSL_CERT_FILE`. Nothing else changed: same Cargo.lock, same release profile. Parsing the PEM bundle
   takes about 0.3% of a cold run's CPU. This is a real product gap too: Kite has no way to trust a corporate or
   custom CA, and `.npmrc` `cafile` is not read.
2. **Network.** registry.npmjs.org is in `NO_PROXY`, and ureq honours that, so Kite connects directly
   (packets are still intercepted). The resolver at 8.8.8.8 rate-limits: 303 concurrent `getaddrinfo` calls take
   12 s (measured in Python). Kite resolves DNS on every request (see A.1), so I ran cold installs two ways:
   default DNS, and "pinned" DNS (`/etc/hosts` entry bind-mounted in a private mount namespace, applied to
   every tool). Cold numbers only mean something relative to each other.
3. **ext4 makes timings noisy right after mass deletion.** Profiles show the ext4 inode allocator
   (`find_inode_bit` -> `recently_deleted` -> `find_get_block_common`) using most kernel time after the
   benchmark has just `rm -rf`ed tens of thousands of inodes. Sys time then climbs from run to run (kite and bun
   cold sys went from 3 s to 14 s over five back-to-back runs). I rewrote the harness so nothing is deleted
   inside the timed phase, added 40 s settle pauses, and repeated the warm, no-op and build comparisons on a
   private **tmpfs**, interleaving tools round-robin. Treat the tmpfs, interleaved numbers as the most reliable
   tool-against-tool comparison. Other agents were running git clones at the same time (load average up to 12).
4. **Bun was measured on its own `bun.lock`** (migrated once from package-lock.json; `--frozen-lockfile`), and
   pnpm on a `pnpm import`ed lockfile. The repo's `harness/bench.sh` instead lets Bun migrate package-lock.json
   on every run. My method favours Bun slightly compared with Kite's published table.

Fixtures:
- **medium** = `tests/fixtures/chief`: 368 lockfile entries, 306 installed (303 tarballs), 25,314 files and
  2,499 directories in node_modules. It includes a `file:` link with its own node_modules.
- **large** = a new Next 14 + MUI + Storybook 8 + Jest/Babel + webpack 5 + ESLint 8 app (`work/baseline/large`,
  lockfile written by npm 10.9.9): 1,013 entries, 914 installed (839 tarballs, 175 MB gzipped), 40,020 files and
  4,987 directories.
- Kite's and npm's trees are identical in file and directory counts. Bun's and pnpm's are within 0.3% (pnpm uses
  its isolated layout).

---

# Part A: architecture map

## Cross-cutting facts

| Topic | What Kite does | Where |
| --- | --- | --- |
| HTTP client | `ureq` 3.5 (blocking, **HTTP/1.1 only**, no HTTP/2), rustls 0.23 with the **ring** provider and **webpki-roots only**. One global `Agent`: pool of 256 idle connections, 128 per host, keep-alive, 30 s connect timeout, 300 s body timeout. `Proxy::try_from_env()` honours `NO_PROXY`. gzip transfer decoding is on (tarballs are served raw). | `src/fetch.rs:14-30` |
| Concurrency model | **One OS thread per in-flight request.** Each worker makes a blocking request and reads the body to completion. Tarballs: `pool::map(&unique, 64, ..)` gives 64 threads (`KITE_NETWORK_CONCURRENCY`, `install.rs:210-218,713-714`). Packuments: 24 fixed threads with a mutex/condvar queue (`resolve/registry.rs:39,121-147`). No async runtime. | |
| Connection reuse | Works. A cold large install opened **90 sockets for 839 downloads** (strace), roughly one keep-alive connection per worker. | strace, cold large |
| DNS | **`getaddrinfo` runs on every request, even when a pooled connection is then reused**: ureq resolves first (`ureq-3.5.0/src/run.rs:387-390`) and checks the pool after (`:412`). The medium cold run made 303 lookups (each with 12 glibc RFC 6724 probe `connect`s) for 45 TCP connections. Kite has no DNS cache. | measured |
| Retries | 3 attempts, 500 ms then 2 s backoff for connect errors, 408, 429 and 5xx (`fetch.rs:49-103,105-138`). The store retries a download up to 3 times (`store.rs:116-133`). | |
| Thread pool | `pool::map` (`src/pool.rs:9-55`) uses scoped threads spawned per call: `min(jobs, items)` workers pull indexes from an `AtomicUsize`, write results into a `Mutex<Vec<Option<R>>>`, and stop at the first error. No persistent pool and no work stealing; threads are created for every `map` call. `default_jobs()` = `available_parallelism()` (4 here). | |
| Tarball pipeline | Fully streamed, no temp `.tgz`: ureq body -> `BufReader` (256 KiB) -> `HashingReader` (SRI hash over the **compressed** bytes) -> `flate2::GzDecoder` with the **zlib-rs** backend (AVX2 inflate) -> `tar` 0.4 `Archive` -> one file at a time with `io::copy` (**8 KiB writes**, about 2.9 `write` calls per file). The remaining input is drained so the hash sees every byte. | `store.rs:139-216`, `extract.rs:464-533,570-588` |
| Hashing | `sha2` 0.10 (RustCrypto). SHA-512 uses the AVX2 software backend chosen at runtime by `cpufeatures`; this CPU has no SHA-512 instructions. 9.3% of cold-install CPU. Only the strongest hash in the SRI string is checked (`integrity.rs:46-67`). | perf |
| JSON | `serde_json` with `preserve_order` (every object is an `IndexMap<String, Value>` with **SipHash**). The lockfile, package.json, hidden lockfile and packuments are all parsed into full `Value` DOMs; nothing is borrowed or lazy, and there is no SIMD parser. Output goes through a custom formatter that mimics `JSON.stringify` (`json.rs:84-100`, `lockmeta.rs:204`). | `lockfile.rs:69-95` |
| Allocator | **glibc malloc** (no `#[global_allocator]`). malloc/free is 35% of no-op-install CPU and 11% of warm-install CPU. | perf |
| Release profile | `codegen-units = 1`, `lto = true`, `opt-level = 3`, `panic = "abort"`, `strip = true`. No `target-cpu`, so x86-64-v1 code plus runtime dispatch in zlib-rs and sha2. No PGO. No frame pointers, so perf call graphs need DWARF. Binary is 5.7 MB. | `Cargo.toml` |
| fsync | None anywhere (0 `fsync`/`fdatasync` calls in a cold install). | strace |

## A.1 `kite ci`, cold (empty store)

`main` -> `install::ci` -> `reify(opts, Mode::Clean)` (`install.rs:231,443`):

1. **Parse**: read package.json and package-lock.json into `Value` (`install.rs:456-457`; `Lockfile::parse`
   builds `Vec<Entry>`, keeping each entry's raw `Map` cloned, `lockfile.rs:69-95`).
2. **Validate as `npm ci` does**: `resolve::ci_ideal_flags` (`resolve/mod.rs:306-368`) builds arborist's
   full ideal tree from the lockfile (`Builder::new` -> `load_virtual`, `build_deps`, `finish`), compares it with
   the lockfile and recomputes dev/optional/peer flags. An in-sync lockfile needs **no registry metadata**
   (`resolve/build.rs:697-712`). This takes 20-35 ms on large ("validate" in `KITE_TIMING`). Then unsupported
   cases are refused (bundled deps, shrinkwrap, non-registry URLs, missing integrity; `install.rs:472-498`).
3. **Plan**: omit flags and platform/engines checks, the latter spawning `node --version` once if an
   `engines.node` must be checked (`install.rs:117-172`, about 3 ms). Packages are deduplicated by integrity
   into `unique: Vec<(Integrity, url)>` (`install.rs:576-590`).
4. **Clear**: empty `node_modules` serially with `remove_dir_all` (`install.rs:595-597`).
5. **Fetch, verify, extract, store and place depth-1 packages in one pass**: `pool::map(&unique, 64, ...)`
   (`install.rs:714-723`). Each worker calls `Store::ensure` (`store.rs:72`), which on a miss runs `download`
   (`store.rs:139`):
   - `mkdir` a private tmp dir `<store>/tmp/<key>.<pid>.<n>/package`, then a `chmod`.
   - Stream the tarball (pipeline above). Per tar entry `extract_archive` (`extract.rs:477-533`) does
     `ensure_dirs` (one `lstat` per not-yet-seen directory, then `mkdir`, plus a `chmod` only if the umask
     differs, `extract.rs:535-568`) and `write_file` (an `lstat` to check for a directory, then
     `open(O_CREAT|O_TRUNC, mode)` and 8 KiB writes).
   - Once the hash matches, **`lstat` every file again** to write `index` (`<mode> <size> <mtime.ns> <path>` per
     line, `store.rs:181-195`), then `rename(tmp, final)`.
   - Still on the same worker, every lockfile location of that integrity at depth 1 is placed straight away
     (`place`, `install.rs:631-702,717-721`). See A.2 for what placing costs.
6. **Nested packages**, level by level, each level a `pool::map` with `jobs*2` threads (`install.rs:768-788`).
7. **Bins**: serial `BinLinker` on the main thread, using `symlink_metadata`, `read_link` and `symlink`
   (`bins.rs:127-160`, `install.rs:856-900`).
8. **Lifecycle scripts** (off in every benchmark here): `scripts::run_phase` runs each phase across packages
   on `pool::map` with `cpus - 1` threads, one `sh -c` per script with captured output (`scripts.rs:52-81`).
   Phases are sequential: preinstall, bins, install, postinstall, then links with prepare (`install.rs:857-900`).
9. **Hidden lockfile**: `write_hidden_lockfile` rebuilds every entry with `metaFromNode`, sorts it and writes
   it in one `fs::write` (`install.rs:1023-1105`).

Store layout (`store.rs:1-9,61-67`):
```
<store>/v2/u<umask>/sha512-<128 hex>/package/...   extracted files with final modes
                                     /index        one line per file: octal mode, size, mtime.ns, path
                                     /linked       marker: some project hard-links this entry
<store>/tmp/...                                    staging and discarded entries
<store>/packuments/<name>.json + <name>.etag       resolver metadata cache (A.4)
```
Default `~/.cache/kite`, or `$KITE_STORE` / `--store`. Entries are keyed by tarball integrity, not by file
content, so there is **no per-file dedupe** across packages or versions (pnpm and bun's cache differ here).

Syscalls for a **cold large install on tmpfs** (strace -c -f; 40,020 files, 839 tarballs):
`write` 116,210 · `statx` 90,048 (48,461 of them ENOENT probes) · `openat` 41,235 · `close` 41,264 ·
`linkat` 39,943 · `mkdir` 12,110 (store plus node_modules) · `chmod` 5,960 · `recvfrom` 3,967 ·
`socket`/`connect` 90 · `rename` 898 · `fsync` 0.

## A.2 `kite ci`, warm (store populated)

The same `reify` path. `Store::ensure` finds the entry and, per package:

- `metadata(index)` for the inode, `dir.exists()`, `read_index` (open, read and parse the whole index), and
  `dir.join("linked").exists()` (`store.rs:76-88,324-343`).
- **Store validation** (only if the entry was ever hard-linked, i.e. the `linked` marker exists): `verify`
  runs **one `symlink_metadata` (statx) per file**, checking type, `mode & 0o7777`, size and mtime (with an
  allowance for whole-second times) (`store.rs:303-322`). Serial within a package, parallel across packages.
- `place` -> `link::materialize` (`link.rs:23-72`):
  - Linux: per directory `mkdir` + **unconditional `chmod`** (`link.rs:82-88`, unlike `extract.rs:561-568`,
    which skips the chmod when the umask already gives the right mode). Per file, **one `linkat` with two
    absolute paths from `AT_FDCWD`** (`fs::hard_link`). The paths look like
    `<store>/v2/u022/sha512-<128 hex>/package/...` -> `<project>/node_modules/...`, so the kernel walks both
    paths component by component for every file. There are no dirfd-relative `*at` calls.
  - Before the first link, `mark_linked` does `exists()` + `write` of the marker (`store.rs:221-230`).
  - The fallback is `fs::copy` (copy_file_range) + `chmod` for packages with install scripts (`private`) or
    after the first link fails (cross-device).
  - macOS: one `clonefile()` of the whole package directory (`link.rs:31-36,130-148`).
  - Every `place` also calls `link::mkdirp(parent)`, an `is_dir` stat (`link.rs:105-113`).
- **Serial and parallel parts**: parse, validate (ideal tree), plan, clear, bins and the hidden lockfile are
  serial on the main thread. Depth-1 placement runs on the **64 download threads, even when nothing is
  downloaded** (64 threads on 4 cores). Nested levels use `jobs*2` threads. `--jobs` changes only the nested
  levels and script phases.

Syscalls for a **warm large install** (strace -c -f, same counts on ext4 and tmpfs): `statx` 46,141 ·
`linkat` 39,943 · `mkdir` 5,009 · `chmod` 5,121 · `read` 1,819 · `openat` 1,075 · `getdents64` 2.
**Bun 1.4.4 on the same tree**: `linkat` 39,903 · `mkdirat` 5,042 · `getdents64` 9,734 · `openat` 6,096 ·
`renameat` 906 · **0 statx · 0 chmod**, with every path relative to a directory fd.

## A.3 `kite install`: no-op and incremental

`resolve::run` (`resolve/mod.rs:171-292`) -> `install::reify(Mode::Incremental)`:

1. Read package.json and package-lock.json. `Builder::new` loads the lockfile into an arena `Tree`
   (`Vec<Node>`, `Vec<Edge>`, `resolve/tree.rs:40-123`); **each node holds a cloned `serde_json::Map` of its
   package**. Then `apply_requests`, `build_deps` (no registry access when in sync) and `finish`.
2. `save::lockfile_text` serialises the whole lockfile and compares it with the file on disk; it is written
   only if different (`resolve/mod.rs:262-266`).
3. `reify`: **parses package-lock.json again** and **builds the whole ideal tree a second time** through
   `ci_ideal_flags` (`install.rs:457-460`).
4. `sweep_aside_leftovers`: a `read_dir` walk of every node_modules (`install.rs:239-259`).
5. `load_actual` (`install.rs:275-337`): if `hidden_lockfile_current` holds (`resolve/mod.rs:82-169`: a
   `read_dir` + `metadata` walk of every package directory and nested node_modules, every directory's mtime
   must be older than `.package-lock.json`, every listed location present), it **parses the hidden lockfile
   (a second time; the freshness check parsed it once)**. Otherwise it reads each installed `package.json`
   (`scan_node_modules`).
6. Diff (`unchanged`, `install.rs:416-441`): link target, version, every bin present (a `stat` each) and equal
   integrity. Changed packages go through the same fetch/place path as `ci`. Replaced packages keep their nested
   node_modules by renaming them aside and back (`install.rs:641-700`). Unwanted packages are removed after all
   downloads succeed.
7. **The hidden lockfile is rewritten even when nothing changed** (`install.rs:922`; strace shows the
   `O_TRUNC` open on every no-op).

A no-op on large: about 1,940 `openat` (1,693 ENOENT), 1,144 `statx`, 436 `getdents64`; package-lock.json
opened 3 times and .package-lock.json read twice and written once. CPU (perf): glibc malloc/free 35%,
serde_json/indexmap 17%, libc mem* 9%, kernel 20%. It is allocation churn from building and cloning `Value`
trees.

## A.4 Resolution (`src/resolve/`)

- **Metadata**: the **full packument** (`accept: application/json`, `resolve/registry.rs:98`), not the
  abbreviated `application/vnd.npm.install-v1+json`. The code comment says npm's resolver uses full documents.
  npm's own cache came out at a similar size (666 MB against Kite's 708 MB for 1,007 packages), which fits.
- **Cache**: `<store>/packuments/<name>.json` (raw body) plus `<name>.etag` (ETag and fetch time). A copy younger
  than 300 s is used without a request (`FRESH_SECS`, matching the registry's `max-age=300`). Otherwise
  `If-None-Match` is sent; on a 304 the cached body is re-read and **re-parsed**. Bodies are written to a tmp file
  and renamed (`registry.rs:71-119`).
- **Fetching**: 24 worker threads. `packument(name)` moves the name to the front of the queue and blocks on a
  condvar. `fetch_manifest` prefetches every dependency name of each picked manifest
  (`resolve/build.rs:499-513`), and `build_deps` prefetches the root's problem edges (`build.rs:697-712`).
  **Every parsed packument stays in memory as `Arc<Value>`** for the whole run: 5.0 GB peak RSS on large.
- **Parsing**: `serde_json::from_slice::<Value>` on the whole body in the worker thread (`registry.rs:104`).
  `pick` (npm-pick-manifest) walks `versions`, parses every version string, filters by range, then sorts by
  engines/deprecated/version (`registry.rs:219-291`). The chosen manifest is **cloned** out of the packument
  and normalised (`normalize_manifest`).
- **Placement**: a port of arborist's `build-ideal-tree` / `place-dep` / `can-place-dep`
  (`resolve/build.rs`, `resolve/place.rs`, 959 + 734 lines). It is a single-threaded queue loop over an arena
  tree, with `Tree::refresh` recomputing edges (9% of resolve CPU) and ICU-like collation (`collate.rs:63`,
  which allocates a `Vec` per comparison) for npm's ordering.
- **Output**: `save::lockfile_text` + `write_atomic`.

## A.5 `kite build`

- **tsconfig discovery**: `find_config` walks upward from cwd, or uses `--project` (`build.rs:26,303-321`).
  `tsconfig::load_project` resolves `extends` chains, `files`/`include`/`exclude`, `paths` and so on
  (`tsconfig.rs`).
- **File walk**: serial recursive `walk_include` (`tsconfig.rs:293-330`). `entries()` calls `read_dir` and
  then **`fs::metadata` per entry** instead of using `d_type` (`tsconfig.rs:276-288`), and `**` patterns read
  each directory twice and `canonicalize` every subdirectory.
- **Compile**: `compile_all` (`build.rs:231-301`) works in rounds. Each round is a `pool::map(batch, jobs)` that
  reads and transpiles every file, then serially resolves the imports found to discover the next round (tsc
  compiles imported project files too). Per file, `transpile` (`transpile.rs:376-490`) creates a fresh
  `oxc::allocator::Allocator`, then runs `Parser::parse` -> a `Scan` visitor (refusals and specifiers) ->
  `SemanticBuilder` (scoping) -> `Transformer` (TS strip, target esnext, nothing lowered) -> `Codegen`
  (4-space indent, comments kept unless `removeComments`). Source maps are taken from Codegen's JSON
  **round-tripped through `serde_json`** (`transpile.rs:456-468`).
- **Finish**: source-map assembly runs serially on the main thread (`build.rs:331-349`). Writes go through
  `pool::map`, and `write_if_changed` reads the old file and compares it first (`build.rs:203-229,352-362`).
  **An unchanged build still parses and transforms every file**: there is no mtime or content cache, so an
  unchanged build costs about the same as a clean one.

## A.6 Not supported today (README roadmap and refusals)

- Workspaces and `overrides` (refused, `resolve/mod.rs:182-186`).
- Registries other than registry.npmjs.org, any `.npmrc` (auth, scopes, `cafile`, proxy settings), and custom CAs
  (see caveat 1).
- git, tarball-URL and `file:` tarball dependencies (only `file:` directories link). Packages shipping
  `bundleDependencies` or `npm-shrinkwrap.json`.
- lockfileVersion 1 and 2 (only 3).
- `publish`, `audit`, `outdated`, `ls`, `dedupe` and every other command outside install and run.
- Windows. There is no global install or global store and no isolated (pnpm-style) linker. On Linux there is no
  copy-on-write reflink (`FICLONE`); only macOS uses `clonefile`.
- `kite build`: enums, namespaces (zod 4 is refused on this), decorators, JSX, `import =`/`export =`, JSON
  imports, CommonJS output, `module: Preserve`, targets below ES2022, declaration files, and package-name
  imports into workspace sources. Source-map mappings are coarser than tsc's.

---

# Part B: measurements

All values are wall-clock medians in ms with (min) where useful, 5 runs for cold, 7-11 for warm and no-op.
Scripts are off everywhere (`--ignore-scripts`). User and sys times are rusage of the child process tree.

## B.1 Cold install (empty store/cache, no node_modules)

| fixture | DNS | kite | bun | pnpm | npm |
| --- | --- | ---: | ---: | ---: | ---: |
| medium | default (8.8.8.8, throttled) | **12,815** (12,781) | 4,355 (3,541) | **2,944** (2,634) | 8,495 (8,197) |
| medium | pinned, set 2 | 3,442 (3,290) | 4,019 (1,898) | 3,143 (2,948) | 9,287 (8,708) |
| medium | pinned, set 1 | 4,319 (**1,704**) | 4,410 (**870**) | 4,406 (3,339) | 9,676 (8,967) |
| large | pinned, set 2 | **1,752** (1,396) | 4,704 (3,678) | 5,104 (5,054) | 15,160 (14,088) |
| large | pinned, set 1 | 8,719 (1,570) | 5,505 (**1,285**) | 7,085 (5,316) | 16,534 (14,797) |

CPU per cold install (median user / sys seconds): medium kite 1.3 / 10*, bun 0.78 / 12*, pnpm 4.1 / 4.8,
npm 6.6 / 13*; large kite 2.2 / 2.9-25*, bun 1.4-1.6 / 16*, pnpm 7.9 / 5.8, npm 11.7 / 19*.
(*Sys is dominated by the ext4 artefact in caveat 3 and varies 5x between runs.)

What the cold numbers support:
- With **default DNS, Kite is the slowest tool, 3-4x slower than bun and pnpm**. It is the only tool that calls
  `getaddrinfo` per request (A.1), and a throttled resolver turns that into seconds. `KITE_NETWORK_CONCURRENCY`
  of 8, 16, 32, 64 and 128 all gave 11.4-12.7 s, so the DNS bottleneck is outside the pool. This is
  environment-specific, but a slow or flaky resolver is common in CI and corporate networks.
- With DNS pinned, the first (cleanest) runs put Kite at 1.4-1.7 s and bun at 0.87-1.29 s. That matches the
  README's ranking (bun faster cold). Kite uses about 1.6x bun's user CPU (2.2 s against 1.4 s on large).
- On tmpfs with DNS pinned, `kite ci` on large took 1.14 / 2.40 / 4.29 s in three runs (`KITE_TIMING`). The
  64 worker threads together spent 35-37 thread-seconds downloading and unpacking 175 MB, so threads mostly wait
  on the network.

**Where cold CPU goes** (perf, large, tmpfs; component share of samples): inflate (zlib-rs AVX2) **39.7%**,
kernel (file creation, writes, lookups) 36.9%, sha512 (AVX2 software) 9.3%, libc mem* 3.8%, malloc 2.7%,
TLS (ring AES-GCM) 1.4%, crc32 0.9%, DNS (`to_socket_addrs`) 1.0%. An earlier medium cold profile on ext4 showed
`ext4_create` -> `recently_deleted` / `insert_inode_locked` as the top kernel cost.

`KITE_TIMING` for cold large: validate 21-35 ms · fetch+store 1,070-4,219 ms · bins 7-11 ms · hidden-lock
10-12 ms. Apart from fetch+store, the serial phases add up to about 50 ms.

## B.2 Warm install (store/cache populated, node_modules absent)

| setting | fixture | kite | bun | pnpm | npm |
| --- | --- | ---: | ---: | ---: | ---: |
| tmpfs, interleaved, 11 runs | medium | 92 (80) | **39** (33) | 931 | - |
| tmpfs, interleaved, 11 runs | large | 177 (151) | **67** (61) | 1,360 | - |
| ext4, interleaved, 11 runs | medium | 171 (129) | **96** (87) | 1,123 | - |
| ext4, interleaved, 11 runs | large | 350 (310) | **192** (162) | 1,801 | - |
| ext4, sequential sets, 7 runs | medium | 147 | 127 | 1,177 | 7,272 |
| ext4, sequential sets, 7 runs | large | 701 | 451 | 2,251 | 12,263 |

On this machine **Bun 1.4.4's warm install is 1.8x (ext4) to 2.4x (tmpfs) faster than Kite's**. This
contradicts the README's "about 30% faster than Bun 1.2 warm on Linux x64" (different Bun version, runner and
method). Kite user CPU is 49 / 108 ms (medium / large) against Bun's 4 / 14 ms. Sys is 162 / 288 ms against
98 / 172 ms.

**Breakdown, warm large on tmpfs** (`KITE_TIMING`, three runs, about 170 ms total):
validate (lockfile parse + ideal-tree build) **28 ms** · clear 9 ms · fetch+store (index reads, per-file
verify and depth-1 placement) **100-119 ms** · nested place 6-8 ms · bins 8-12 ms · hidden-lock 10-14 ms.
About 60 ms (35%) is serial main-thread work that Bun barely has (Bun's whole user time is 14 ms).

**CPU profile, warm large on tmpfs** (perf, children %): `linkat` **38.6%**, `statx` **18.1%** (17.4% in
`store::verify`), `mkdir` 4.3%, `chmod` 0.7%. Overall: kernel 69%, glibc malloc/free 10.8%, other user code
13%, serde_json/indexmap 2.9%.
**On ext4** (after deletions) the picture flips: `mkdir` 58.6% (ext4 inode allocation, `recently_deleted`),
`linkat` 19.8%, `statx` 5.5%.

Experiments (warm large, tmpfs, interleaved, per-run cleanup):
- **Store validation**: 220 ms with the `linked` markers (verify runs) against 192 ms with markers removed (no
  verify), so validation costs **about 28 ms, 13% of wall** (statx on 40,020 files). On ext4 the difference was
  within noise (267 against 262 ms).
- **Download-pool size, which also does depth-1 placement**: `KITE_NETWORK_CONCURRENCY` 1 -> 325 ms, 4 -> 153,
  16 -> 177, 64 (the default) -> 177. **Four threads beat the default 64** by about 14%; one thread is 2.1x
  slower.
- **`--jobs` 1/2/4/8**: 212 / 214 / 219 / 235 ms, no effect, because jobs governs only nested levels (about 7 ms).

Statements of the requested form:
- "Warm install of 914 packages / 40,020 files on tmpfs: about 177 ms wall. About 39% of CPU is in `linkat`
  and about 18% in store-validation `statx`; validation alone is about 28 ms of wall. About 60 ms is serial
  JSON/tree work before and after linking."
- "Warm install of the same tree on ext4 right after `rm -rf`: 350-700 ms. About 59% of CPU is in `mkdir`
  (ext4 inode allocation), 20% in `linkat` and 5% in validation `statx`."

## B.3 No-op install (`kite install` / `npm install` / `bun install` / `pnpm install`, nothing to change)

| fixture | kite | bun | pnpm | npm |
| --- | ---: | ---: | ---: | ---: |
| medium (ext4, 7 runs) | 40 | **8** | 482 | 450 |
| large (ext4, 7 runs) | 97 | **24** | 948 | 918 |
| medium (tmpfs, interleaved, 11 runs) | 39 | **10** | - | - |
| large (tmpfs, interleaved, 11 runs) | 111 | **21** | - | - |

Kite matches its README (40 ms against npm's 430 ms) and is about 10x faster than npm and pnpm, but **4-5x
slower than Bun**. About 90% of Kite's no-op time is user CPU (91 of 111 ms on large), mostly malloc/free and
`serde_json::Value` clone/drop (A.3: 3 lockfile parses, 2 ideal-tree builds, 2 hidden-lockfile parses and a
rewrite). The `node --version` spawn costs about 3 ms.

## B.4 Resolution (fresh lockfile from the large package.json, `--lockfile-only`, DNS pinned, 3 runs)

| | kite | npm |
| --- | ---: | ---: |
| metadata cache empty | 8,862-9,440 | 28,139-28,591 |
| metadata cache fresh (Kite: <300 s, no requests; npm: warm cache) | **6,172-7,208** | 9,691-10,808 |
| cache present, all revalidated (Kite: 304s) / npm `--prefer-offline` | 8,368-9,151 | 9,359-10,441 |

The two lockfiles have identical `packages`. **With every packument cached and no network at all, Kite takes
6.4 s wall, 6.9 s user, 4.5 s sys and 5.0 GB peak RSS** (`/usr/bin/time`). A DWARF perf profile puts **69% of
CPU in the 24 registry threads parsing 708 MB of full packuments into `serde_json::Value`** (IndexMap insert
with SipHash alone is about 37%). The main thread's `build_deps` is 29%, including `Tree::refresh` (9%) and
string hashing and lowercasing. The main thread waits on those parses, so resolution time is effectively JSON
DOM construction time.

## B.5 `kite build` against tsc, esbuild and swc

Fixture: the `effect` package's `src/` (npm tarball, 904 .ts files, **902 compiled, 715k lines, 30 MB**;
heavy JSDoc), tsconfig target ES2022, module ESNext, isolatedModules, outDir. zod 4 was refused (namespace);
rxjs and others were smaller. A "clean" build removes the output directory before each run (not timed).

| tool | tmpfs, 9 runs | ext4, 7 runs | user CPU |
| --- | ---: | ---: | ---: |
| kite build, clean, `--jobs 4` (default) | **113** | 156 | 286 ms |
| kite build, clean, `--jobs 2` | 215 | 445 | 289 ms |
| kite build, clean, `--jobs 1` | 371 | 432 | 302 ms |
| kite build, unchanged output | 117 | 122 | 298 ms |
| esbuild 0.28.2 (902 entry points, no bundle) | 813 | 881 | 2,069 ms |
| swc CLI 0.8.2 / core 1.16.30 | 1,177 | 1,448 | 1,772 ms |
| tsc 6.0.2 `--noCheck` (5 runs) | 8,352 | 8,685 | 13,249 ms |

Kite is 74x faster than `tsc --noCheck` here (the README claims 63x on its own fixture) and 7-10x faster than
the esbuild and swc CLIs as invoked. The swc number includes Node startup and the CLI's file handling, and
esbuild's includes its handling of 902 entry points, so this is not a pure transform comparison. Kite scales
3.3x from 1 to 4 threads. **An unchanged build costs the same as a clean one** (117 against 113 ms) because
everything is re-parsed. CPU split (perf, tmpfs): oxc_parser 28%, kernel (I/O) 22%, oxc_semantic 17%,
oxc_codegen 11%, oxc_transformer 7%, Kite's `Scan` visitor 5%, mem*/malloc 5.5%. Semantic analysis is needed
only for the import elision and refusal checks.

## B.6 Measurements not done, and why

- yarn: not benchmarked (optional; time went to fixing the cold noise).
- Lifecycle scripts: off everywhere, as requested.
- macOS `clonefile` path: not measurable on Linux.
- Hardware perf counters (cache misses, IPC) are unavailable in this VM; perf used software clock sampling.
- Cold absolute numbers are unreliable (caveats 2 and 3). I report medians and mins and do not adjust them.

---

# Suspected hot spots and open questions (ranked)

1. **Resolution parses full packuments into a `serde_json::Value` DOM and keeps them all.** [measured] 6.4 s
   and 5 GB RSS with zero network on a 1,000-package app; 69% of CPU in `from_slice::<Value>` and IndexMap
   inserts. To look for in rivals: abbreviated (corgi) metadata, and if full docs are needed, lazy or partial
   parsing (simd-json, borrowed `&str`, skipping `readme` and `time` and unneeded versions), a binary
   pre-parsed cache (bun's manifest cache, uv's rkyv cache), and dropping documents after `pick`.
2. **DNS is resolved per request, and there is no DNS cache.** [measured] It turns a throttled resolver into a
   12.8 s cold install where bun takes 4.4 s and pnpm 2.9 s. To look for: resolve once per host (bun, pnpm via
   undici/agent caches), Happy Eyeballs, HTTP/2 multiplexing (uv/reqwest, bun) instead of 64 HTTP/1.1
   connections and 64 blocking threads.
3. **The warm link loop uses absolute-path syscalls, one per file and per directory.** [measured] `linkat` with
   two absolute 150-200-byte paths per file (38.6% of warm CPU on tmpfs), `mkdir` + unconditional `chmod` per
   directory, an `is_dir` stat per package, and no dirfd-relative `linkat`/`mkdirat`. Bun issues the same number
   of `linkat` and `mkdir` calls but no `statx` or `chmod`, all dirfd-relative, and its warm install is 2.4x
   faster. To look for: bun's `*at` + dirfd pattern, pnpm's `importIndexedDir`, Linux `FICLONE` reflink
   (btrfs/xfs), and copying a whole directory where possible.
4. **The no-op path and the serial main-thread work before and after linking.** [measured] Warm: about 60 ms
   serial (validate 28, clear 9, bins 10, hidden lockfile 12). No-op: 111 ms, about 90% user CPU, glibc malloc
   35%. Causes: the lockfile is parsed 3 times, the ideal tree is built twice (`resolve::run` plus
   `ci_ideal_flags`), the hidden lockfile is parsed twice and rewritten on every no-op, and every tree node
   holds a cloned `serde_json::Map`. To look for: bun's binary lockfile and early "nothing changed" exit (8-21 ms),
   arena or interned strings, a faster allocator (mimalloc/jemalloc), and skipping the second ideal tree.
5. **Store validation (`verify`) runs one statx per file on every warm reuse.** [measured] About 28 ms (13%)
   of a 220 ms tmpfs warm install; within noise on ext4. To look for: how bun and pnpm decide a cache entry is
   intact (pnpm's `index.json` per package with checked-at times; bun trusts its cache), and whether a single
   directory mtime or a hash of the index could replace per-file stats under the same safety promise.
6. **Thread layout: depth-1 placement runs on the 64-thread download pool even when nothing downloads.**
   [measured] `KITE_NETWORK_CONCURRENCY=4` gives 153 ms against 177 ms with 64 on a warm install. On cold
   installs, downloading and CPU work (inflate, hash, file creation) share the same 64 threads with no split
   between network and CPU pools. Threads are spawned per `pool::map` call. To look for: bun's and uv's separate
   I/O event loop plus a CPU pool, and work-stealing pools (rayon/tokio).
7. **Cold CPU: inflate 40%, SHA-512 9%, 8 KiB file writes.** [measured / hypothesis on fixes] zlib-rs is already
   AVX2; options are libdeflate-style whole-buffer inflate for small tarballs (most are under 64 KB), larger
   write buffers (2.9 writes per file now), and an `lstat` pass to build `index` that could reuse metadata from
   the write. The second `lstat` per file and `ensure_dirs` probes make 90k statx, 48k of them ENOENT. Compare
   bun's extraction (libdeflate, buffered whole-tarball extract) and uv's async unzip+hash.
8. **The `kite build` unchanged build re-parses everything.** [measured] 117 ms against 113 ms clean. To look
   for: esbuild/swc/tsc `--incremental`-style caches keyed by mtime or content hash. Serial pieces (the
   `walk_include` stat per entry, source-map JSON round-trip, serial import resolution between rounds) are
   [hypothesis] minor at this size.
9. **No per-file dedupe in the store and no reflink on Linux.** [hypothesis for disk and cold-cache size,
   not timed] The store is keyed by tarball. pnpm's CAS dedupes files across versions, which matters for
   multi-project machines and CI cache size.
10. **TLS and trust store.** [measured as a functional gap] webpki-roots only, no `SSL_CERT_FILE`/`NODE_EXTRA_CA_CERTS`/
    `.npmrc cafile`, so Kite fails behind TLS-inspecting proxies where npm, bun and pnpm all work. rustls+ring
    TLS costs only about 1.4% of cold CPU.

Open questions for later agents:
- Does npm 10 really resolve from full packuments in every case Kite emulates, or would corgi documents give
  byte-identical lockfiles for most projects (with full documents only for `--before` or engines edge cases)?
  If corgi is enough, item 1 shrinks by an order of magnitude.
- On GitHub's x64 runners the README reports Kite beating Bun 1.2 warm by about 30%. Is the gap here Bun 1.4
  improvements, the VM's ext4 behaviour, or the harness (bun re-migrating package-lock.json each run in
  `bench.sh`)? Re-running `harness/bench.sh` exactly as CI does would settle it.
- How much of the ext4 "mkdir after mass delete" cost do real CI runners see (a fresh VM has nothing recently
  deleted; Docker layer rebuilds might)?
