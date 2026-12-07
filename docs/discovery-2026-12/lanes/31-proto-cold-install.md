# 31 - Prototypes: cold install (`kite ci`, empty store)

Lane dir: `/tmp/claude-0/s/745826722896/scratchpad/work/cold-install/` (git repo `kite-src/`, one branch per idea,
patches in `patches/`, raw JSONL in `results/`, scripts in `scripts/`). All numbers come from the repo's release profile
(`lto = true`, `codegen-units = 1`) for every binary. Bun is 1.4.4, on its own `bun.lock`, as in the baseline.

## Summary

| # | Idea | Diff (src) | Parity (medium + large, cold and warm reuse) | Loopback, large / medium (median ms, prototype vs baseline) | 20 ms RTT, large / medium | Verdict |
|---|---|---|---|---|---|---|
| 1 | DNS once per process (caching ureq resolver + prewarm) | +63 / -3 | identical | 1012 vs 1023 / 482 vs 512 (noise) | 1056 vs 1067 / 577 vs 561 (noise) | **adopt**. Real registry, default DNS: **12.8 s -> 0.6-0.8 s** (Bun 3.2-4.2 s) |
| 2 | Split network from CPU (64 download threads, 1 unpack worker/core, buffer <= 2 MiB) | +156 / -16 | identical | 1019 vs 1023 / 476 vs 512 (noise) | 1087 vs 1067 / 589 vs 561 (noise) | alone: **not worth it**; it is the frame the gunzip change needs |
| 3 | Buffer, verify, one-shot libdeflate gunzip, write files from the buffer | +223 / -12 | identical; **gzip edge cases now match npm 8/8** | 926 vs 1023, 1083 vs 1253 / 458 vs 512, 446 vs 480 | 1036 vs 1067, 1090 vs 1144 / 547 vs 561, 569 vs 570 | **adopt with caveat**: user CPU -30%, sys +15-35% (page faults); stream large tarballs |
| 4 | Syscall diet (O_EXCL open, dirfd `openat`/`mkdirat`, 1 MiB writes, index from `fstat` of the open fd, store dirs once, no checks on a fresh ci tree) | +201 / -68 | identical, index bytes identical, warm reuse verifies | 917 vs 1023, 1071 vs 1253, 866 vs 910 / 445 vs 512, 465 vs 480, 484 vs 565 | 1014 vs 1067, 1002 vs 1144, 1048 vs 1164 / 518 vs 561, 536 vs 570, 561 vs 590 | **adopt** (best single idea, consistent 5-15%, -33% syscalls) |
| 5 | Place nested packages as soon as they and their parent are ready | +62 / -4 | identical | 985 vs 1023 / 479 vs 512 (noise) | 1095 vs 1067 / 568 vs 561 (noise) | **not worth it** (the barrier costs 7-9 ms here) |
| 6 | Faster SHA-512 | none built | n/a | microbench: sha2 0.10, sha2+asm, ring, aws-lc-rs all 700-722 MB/s | - | **not worth it on this CPU** (no SHA-512 instructions); see below for other hosts |
| 7 | mimalloc global allocator | +4 | identical | 1104 vs 1023 / 557 vs 512 (**slower**) | 1139 vs 1067 / 647 vs 561 (**slower**) | **not worth it** (sys +300-400 ms) |
| 8a | Parallel file writes in tarballs > 32 files (chunks of 64) | in combined, env-gated | identical | 959 vs 904 (comb) / 382 vs 377 | 989 vs 1003 / 522 vs 484 | **not worth it** |
| 8b | Largest-first ordering | not built | - | - | - | not feasible for `ci` without sizes (lockfile has none) |
| C | **Combined** (1+2+3+4+5, no mimalloc, pooled buffers) = branch `combined2` | +944 / -102 | identical | **719 vs 910 (Bun 738)** / **399 vs 565 (Bun 414)** | **1011 vs 1164 (Bun 876)** / **518 vs 590 (Bun 524)** | see conclusion; ship with a 2 MiB streaming threshold |

Numbers in the table are from matrix 3 (11 interleaved runs) for the combined row and from matrices 1-2 (9 runs) for
single ideas (each idea run alone against the baseline in the same session; several comma-separated pairs are separate
sessions). Noise: an A/A run of the baseline against a copy of itself gave medians 496 vs 484 ms on medium loopback; the
baseline's own p25-p75 range is 50-200 ms per session on large. Differences under ~5% are "not distinguishable".

## Benchmark built (step 0)

- **Mirror**: every `resolved` tarball of `medium` and `large` (1,229 files, 943 MB incl. unused platform binaries;
  integrity of all 1,377 lockfile entries checked) in `mirror/files/`, served by a small Rust server
  (`mirrorsrv/`, rustls + ring, files preloaded in RAM, one thread per connection, HTTP/1.1 keep-alive).
- **TLS kept**: the server presents a cert for `registry.npmjs.org` signed by a local CA; Kite trusts it through
  `SSL_CERT_FILE` (the existing bench patch), Bun and npm through `NODE_EXTRA_CA_CERTS`.
- **No code override needed**: each benchmark runs inside `unshare -n -m` (`scripts/nsrun.sh`): a private loopback,
  `/etc/hosts` bind-mounted to map `registry.npmjs.org` to 127.0.0.1, the server on :443, and a private tmpfs for stores
  and node_modules. Kite, Bun and npm all hit the mirror unchanged; nothing can reach the real network.
- **Shaping**: this kernel has no `sch_netem` (only tbf/htb), so latency is emulated in the server: 2 RTT before the TLS
  handshake of a new connection (TCP + TLS 1.3), 1 RTT per request, and TCP slow start per connection (10 segments,
  doubling per RTT up to 8 MiB). Bandwidth is a global token bucket. Profiles: loopback (no delay), **20 ms RTT unlimited
  bandwidth**, and **50 ms RTT 500 Mbit/s** (aube's setting). At 500 Mbit/s every tool is bandwidth-bound (large = 175 MB,
  medium about 100 MB), so that profile only shows regressions. The 20 ms profile reproduces the real-registry gap: baseline
  1.07-1.21 s vs Bun 0.84-0.88 s on large (the baseline report saw 1.4-1.7 vs 0.9-1.3 s on the real registry).
- **Server cost**: about 0.2 s CPU per large install (TLS + copies), shared by every tool, on the same 4 cores. It is
  not a bottleneck (about 0.9 GB/s per core) but it is not free; client user/sys numbers exclude it.
- **Harness**: `scripts/cold.py` (interleaved round-robin with rotating order, fresh copy and empty store per run, cleanup
  after timing, everything on tmpfs), run under the CPU lock. `scripts/parity.sh` runs the harness's own
  `snapshot.mjs` on a cold `kite ci` and on a following warm `kite ci` (same store, `KITE_TIMING` must report
  "0 store entries replaced") and diffs both against an `npm ci` snapshot made on the same mirror; it also hashes the
  store `index` files (mode, size, path). This is the `parity.sh` method, extended to `large`. All variants passed on
  both fixtures. `cargo test` passes on every branch (58 tests where the gunzip test exists).

## Where the cold time goes (new facts)

- On large, **the critical path is two tarballs**: `@next/swc-linux-x64-musl` (50 MB, one 157 MB file) and
  `-gnu` (42 MB). In the baseline their single-thread chain (download, SHA-512, inflate, write) takes 0.85 s on loopback
  and 1.1-1.25 s at 20 ms, while 64 threads compete for 4 cores. `next` (20 MB, 6,384 files) starts late (lockfile
  order) and finishes last at 20 ms. `KITE_TIMING`: nested `place` is only 7-9 ms; serial phases about 60 ms.
- Micro-benchmark over all 839 large tarballs (`micro/`): **libdeflate 745-823 ms vs zlib-rs 1,370-1,466 ms** (1.7-1.9x),
  and zlib-rs one-shot into a presized buffer is no faster than its 8 KiB streaming (it is the library, not the API).
  SHA-512 is 250 ms for 175 MB in every implementation.
- Thread counts on the baseline: `KITE_NETWORK_CONCURRENCY` 4 / 16 / 64 give 956 / 910 / 959 ms on loopback (no
  difference), but at 20 ms RTT 16 threads take **1,582 ms vs 1,070**. The warm-path "4 beats 64" does not carry over:
  cold needs about 64 connections for latency.

## Per idea

### 1. DNS once per process
- Change: `src/fetch.rs` builds the agent with `Agent::with_parts(config, DefaultConnector, SharedResolver)`; the
  resolver caches successful lookups per scheme+authority for the process, single-flight per host (concurrent first
  lookups wait for one), failures not cached. `install.rs` starts a background lookup once it knows there is something to
  download. Patch `patches/idea1-dns/`.
- Measured: on the mirror (`/etc/hosts` lookups) the 842 per-request lookups (`openat /etc/hosts`, `fstat`, `read`,
  `lseek`, `getpid`, 842 each in strace) cost nothing measurable. **Real registry, default DNS (8.8.8.8, throttled),
  medium, 3 interleaved runs: baseline 12,719-12,799 ms, idea 1 alone 596-831 ms, Bun 3,188-4,199 ms** (combined:
  493-1,069). So the baseline's worst case was entirely DNS, and with the cache Kite beats Bun on that resolver by 4x.
- Risks: a process-lifetime cache ignores TTL changes (an install lasts seconds; fine). Effort S. Verdict adopt.

### 2. Split network from CPU
- Change: `fetch::open_sized` returns Content-Length; `Store` gains `lookup`, `fetch_or_buffer` (buffer bodies up to
  `KITE_STREAM_MIN`, default 2 MiB, else stream-extract on the download thread as today) and `store_buffer`; install
  runs 64 download threads feeding a bounded channel to `available_parallelism()` unpack workers that verify, unpack,
  store and place. Failures fall back to the old download path with its retries. Patch `patches/idea2-split/`.
- Measured: indistinguishable from baseline in all four cells. `KITE_CPU_WORKERS=8` in the combined build: no gain.
  The theory (64 threads oversubscribe 4 cores) does not hold here because the kernel schedules the CPU work fine and
  the critical path is the single big-tarball chain, which the split does not shorten.
- Verdict: not worth it alone; it is the structure that makes idea 3 cheap on memory and lets hashing move off the CPU
  pool. Effort M. Risk: buffered memory (bounded by channel size x 2 MiB).

### 3. One-shot gunzip (libdeflate) into a buffer presized from ISIZE
- Change: new `src/gunzip.rs` on `libdeflate-sys` (`libdeflate_gzip_decompress_ex`), the store reads the whole tarball,
  **verifies the hash before unpacking anything** (stricter than today), inflates in one call and writes each file
  from the buffer with one `write`. Follow-up commit: per-thread buffer reuse (<= 4 MiB). Patch `patches/idea3-gunzip/`.
- **Gzip semantics chosen: Node zlib as npm uses it** (verified against minizlib's behaviour in report 20): after a
  member ends, remaining input whose first byte is not 0 is decoded as another member (all members read; trailing
  non-gzip bytes are an error like npm's `Z_DATA_ERROR`), input starting with a 0 byte is ignored (npm accepts zero
  padding). A wrong ISIZE trailer is corrupt data. The combined build applies the same rule to the streaming path
  (`NpmGz` over `flate2::bufread::GzDecoder`). On the 8 crafted tarballs from report 20 both paths now give npm's result
  in all 8 cases (baseline Kite differed in 3: dropped `b.js`, failed mid-data split, accepted trailing garbage).
- Measured: user CPU **-30 to -35%** (1,966 -> 1,310 ms large), but page faults go from 15k to 200k (fresh buffers
  for 676 MB of tar output), sys +130 to +390 ms. Net wall: -5 to -14% on loopback, -3 to -5% at 20 ms, within noise on
  medium 20 ms. The per-thread reuse follow-up barely changes it (the big tarballs dominate the bytes).
- **Caveat measured in the combined build**: buffering big tarballs whole serialises download then unpack. Under 50 ms /
  500 Mbit the combined build with a 64 MiB buffer limit was **11% slower than baseline on large (3,695 vs 3,323 ms)**
  and 6% on medium. With Bun's 2 MiB threshold (stream larger tarballs with zlib-rs) it is equal to baseline
  (3,297 / 1,781 ms). Verdict adopt with that threshold. Effort S-M (adds a C dependency built by `cc`; the release
  byte-identical double build needs checking).

### 4. Fewer syscalls per extracted file
- Change (`extract.rs`, `store.rs`, `install.rs`): package dir opened once (`O_PATH`), files created with
  `openat(O_CREAT|O_EXCL)` with no prior `lstat` (on `EEXIST`: check for a directory, then `O_TRUNC`, keeping node-tar's
  "first mode wins"); directories with `mkdirat` and a look only on `EEXIST`; contents written in pieces of up to 1 MiB
  from a reused buffer; the index line's size and mtime taken with `fstat` on the still-open fd right after the last
  write (no second `lstat` pass); store `tmp/` and `v2/` created once per process; the per-package pre-clean
  `remove_dir_all` dropped (only on `EEXIST`); the tmp `package` chmod skipped when the umask already gives the mode; on
  `ci`, `place` skips the `lstat`s and `remove_path` of destinations inside the freshly emptied root `node_modules`.
- **mtime**: the index needs the exact mtime the later `verify` will see. Taking it from `fstat` after the final write is
  exact: nothing writes the private tmp folder afterwards and `rename` of the parent does not touch file mtimes. Setting
  a synthetic mtime would cost a `futimens` per file instead. Warm reuse after a cold install verified every entry
  ("0 store entries replaced") on both fixtures, and the index files are byte-identical apart from the time column.
- Syscalls, cold large on tmpfs (`strace -c -f`): **total 370,940 -> 247,897 (-33%)**; `write` 116,086 -> 39,555;
  `statx` 90,050 -> 43,480 (ENOENT 48,463 -> 3,574); `mkdir` 12,112 -> 6,685 + 3,746 `mkdirat`; `chmod` 5,960 -> 5,120
  (the rest are link.rs's unconditional chmods, warm lane). Per store file: about 7.2 -> 4 (open, write, fstat, close).
- Measured: the most consistent single win: -5 to -15% wall in every cell, sys -150 to -200 ms. Effort S-M. Risk: raw
  `libc` calls need Linux/macOS care (`O_PATH` is Linux; macOS needs `O_DIRECTORY` alone).

### 5. Nested placement without the barrier
- Change: on `ci`, a nested package is placed once it is stored and its parent package is placed (single mutex,
  publish-then-check on both sides so no event is missed); the level loop handles the rest. Patch `patches/idea5-nested/`.
- Measured: within noise; the `place` mark it removes is 7-9 ms on large. Verdict not worth its 60 lines here. It could
  matter for trees with many nested copies on slow disks; not on these fixtures.

### 6. SHA-512
- Measured (`results/micro-3.txt`, 175 MB, best of 5, twice): sha2 0.10 (AVX2 via cpufeatures) 707-722 MB/s, sha2 with
  `asm` 715-718, ring 697-719, aws-lc-rs 710-717. No candidate is distinguishable, so no Kite patch was built. SHA-512 is
  about 250 ms CPU per large install (8%); in the combined build hashing can happen on the mostly idle download threads
  (`combined3`), which did not improve wall time either.
- Other hosts (not measurable here): arm64 with the SHA-512 extension (Apple M1+, Graviton 3/4) is already accelerated
  in both sha2 0.10 (aarch64 backend via cpufeatures) and ring. x86 CPUs with SHA512 instructions (Intel Arrow Lake /
  Lunar Lake) would need a backend that uses them; I could not verify which crates do, so treat that as open.

### 7. Allocator
- mimalloc 0.1 as `#[global_allocator]`: **slower in all four cells** (+8% to +15%), sys +300-400 ms, page faults drop
  (15k -> 2k) but task-clock rises. Not tuned (no `MIMALLOC_PURGE_DELAY` etc.): first honest measurement. jemalloc not
  tried. Verdict not worth it for cold; it may still help resolve or no-op paths (other lanes).

### 8. Parallel writes inside large tarballs / largest-first
- Built in the combined branch (`KITE_PAR_WRITE_MIN`, chunks of 64 on `available_parallelism()` threads, directories
  first; falls back to ordered writes for duplicate paths or file/dir clashes). Parity identical. Not distinguishable
  from the combined build (large 959 vs 904 loopback, 989 vs 1003 at 20 ms; medium 382 vs 377, 522 vs 484). The longest
  tarballs here are single huge files, which this cannot split.
- Largest-first: the lockfile has no sizes, so `ci` cannot order by size without extra metadata. Not built.

## Follow-ups tried on the combined build (reported separately)
- `combined` (with mimalloc) -> `combined2` (without it, pooled download buffers, unpack workers keep up to 64 MiB):
  the mimalloc removal recovered 50-90 ms on medium.
- `combined3`: hash during download and unpack tarballs > 2 MiB on their own download thread, after a trace showed
  `webpack` waiting 300 ms in the unpack queue behind the two swc tarballs. Result: slightly worse than combined2 in all
  four cells (779 vs 719, 1032 vs 1011, 440 vs 399, 545 vs 518). Not kept.
- `KITE_STREAM_MIN=2 MiB` on combined2 (`s2m`): loopback 970 / 392 vs 904 / 377, 20 ms 964 / 512 vs 1003 / 484,
  50 ms/500 Mbit 3,297 / 1,781 vs 3,695 / 1,877. This is the setting to ship: it costs a little CPU-bound speed and
  removes the bandwidth-bound regression.

## Combined result against Bun (identical conditions, matrix 3, 11 runs; 5 runs at 500 Mbit)

| profile | fixture | baseline | combined2 | combined2, 2 MiB stream | Bun 1.4.4 |
|---|---|---:|---:|---:|---:|
| loopback | large | 910 | **719** | 970 (m2) | 738 |
| loopback | medium | 565 | **399** | 392 (m2) | 414 |
| 20 ms RTT | large | 1,164 | 1,011 | 964 (m2) | **876** |
| 20 ms RTT | medium | 590 | **518** | 512 (m2) | 524 |
| 50 ms, 500 Mbit | large | 3,323 | 3,695 | 3,297 | **3,177** |
| 50 ms, 500 Mbit | medium | 1,773 | 1,877 | 1,781 | **1,757** |
| real registry, default DNS | medium | 12,784 | 493-1,069 | 747-1,147 | 3,188-4,199 |

(m2 = matrix 2, same method, different session.) User CPU on large: baseline 1.9-2.0 s, combined2 1.3 s, Bun 1.4 s.

**How much of the gap closes.** On loopback and on medium at 20 ms the gap to Bun closes completely (Kite is level or
2-5% ahead). On large at 20 ms RTT it closes by about half (288 -> 135 ms; 2 MiB variant about 90 ms behind). The rest
is the single-thread chain of the two 40-50 MB swc tarballs plus the late start of `next`. Bandwidth-bound runs are
equal for everyone. On a throttled resolver, the DNS cache alone turns the worst result in the baseline (12.8 s) into the
best (0.6 s against Bun's 3-4 s).

**What carries it.** (1) The DNS cache (all of the real-registry worst case). (2) The syscall diet (5-15% everywhere,
cheapest robust win). (3) libdeflate one-shot for small tarballs (-30% user CPU), which needs the split to stay cheap in
memory and a 2 MiB streaming threshold to avoid hurting bandwidth-bound installs.

**Not worth their complexity here:** the network/CPU split alone, nested placement without the barrier (7-9 ms
available), parallel writes inside big tarballs, hashing on download threads, more unpack workers, mimalloc (slower), and
alternative SHA-512 crates (no faster on this CPU).

## Could not measure / caveats
- No real packet-level latency (no netem); the server-side emulation ignores loss, receive windows and Cloudflare
  behaviour. The 20 ms profile reproduces the real-registry ranking but not its absolute numbers.
- The server competes for the same 4 cores (about 0.2 s CPU per large install). Other agents ran during the session;
  sessions differ by up to 25% for the same binary, which is why every comparison is within one interleaved session.
- ext4 not measured (all tmpfs, by design); the syscall diet should matter more on ext4, untested.
- arm64 and SHA512-capable x86 not available.
- Real-registry runs: 3 per variant only, medium only, as the brief asked to be sparing.
