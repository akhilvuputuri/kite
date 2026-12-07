# 32 - Prototypes: warm `kite ci` and no-op `kite install`

Lane `warm-noop`. Work dir `/tmp/claude-0/s/745826722896/scratchpad/work/warm-noop/`. The source is a git repo
(`src-kite`, branch `master` = baseline kite-src). Each idea is on its own branch, cut from `master`, so each one
was measured **alone** against the baseline. Branch `all` merges every idea. Patches against `master` are in
`patches/<idea>.diff`. Raw JSONL results are in `results/`, and the scripts (`il.py`, `run.sh`, `parity.sh`,
`check.sh`, `check-fast.sh`, `probe.sh`, `floor.py`) are in `scripts/`.

**Method.** Every number comes from the repo's release profile (`lto = true`, `codegen-units = 1`).
- Each session runs on a private tmpfs (`unshare -m` + `mount -t tmpfs`). The Kite store and the Bun cache are
  copied in before timing.
- Variants run round-robin. Warm uses 11-21 runs per variant, no-op 15-21.
- Nothing is deleted inside a timed run. A warm run dir is removed after its timing, like the baseline's
  "clean" rows.
- I report median (p25-p75) and min, plus user/sys CPU medians, with every timed command under the shared CPU
  lock.
- Bun 1.4.4 runs on its own `bun.lock` (`--frozen-lockfile`), as in the baseline.

**Noise.** Other agents were running unlocked work (node matrices, perf report; load average up to 6.6). Same
session, baseline against itself:
- Large warm: medians 224 against 221 ms. Medium warm: 112.5 against 109.5 ms.
- Within one variant the p25-p75 spread was 15-60 ms on large warm and 5-20 ms on no-op.
- The baseline's own large-warm median moved between sessions from 210 to 268 ms.

So I compare only within a session, and I call a single-idea gain under about 15 ms on large warm "not
distinguishable".

## Summary table

Large = 914 packages / 40k files. Medium = chief, 306 packages. tmpfs. Milliseconds: median (p25-p75).

| # | Idea | Diff | Parity | Warm large: base -> idea | No-op large: base -> idea | Verdict |
|---|------|------|--------|--------------------------|---------------------------|---------|
| 1 | dirfd-relative `linkat`/`mkdirat`; chmod only when the umask would not already give npm's mode | +138 link.rs | identical under umask 022/002/077 | **224 -> 182** (same-session base2 221); medium 112 -> 99 | n/a | **adopt** |
| 2 | Link-sized pool when everything is stored (`KITE_LINK_JOBS`, default = CPUs); same pool for nested levels | +22 | identical | 213 -> 210, 244 -> 232, 268 -> 268 (3 sessions); in `all`: j2 154, j4 119, j8 126, j64 124 | n/a | **not worth it** (keep a cap; no measurable gain here) |
| 3 | Store validation by `fstatat` relative to the package fd (guarantee unchanged) | +43 store.rs | identical | 250 -> 236 (21 runs); unsafe no-validation lower bound 220 | n/a | **adopt** (small, free) |
| 4 | Serial-work shrink: lockfile entries own their maps (no deep clone), `load_deps` borrows, hidden-lockfile text built during linking, bin fix skips copy+chmod when mode is already right | +109/-69 | identical (ci, install x4, resolve) | 216 -> 196 | 121 -> 106 | **adopt** |
| 4g | Cache npm ci's validation result (dependency flags) in the store, keyed by Kite version + package.json + lockfile + link targets' package.json; only if built without registry data | +63 | identical (cold and cached) | 224 -> 200 | n/a | **adopt with caveat** (the cache key is the risk) |
| 5 | ci on the freshly emptied node_modules: no destination probes or removals, optimistic mkdir, one pool for all depths | +39 | identical | 221 -> 225 | n/a | **not worth it alone** (an enabler; cheap) |
| 6 | Allocator: mimalloc / jemalloc | +4 each | identical | mimalloc **212 -> 255 (worse, sys +180 ms)**; jemalloc 212 -> 219; at 4 threads: base 198, mi 185, je 184 | mimalloc 128 -> 98, jemalloc 128 -> 101 | **adopt jemalloc** (or mimalloc only with a capped thread count) |
| 7 | No-op: reuse the parsed lockfile and built tree when the lockfile is unchanged; hidden lockfile parsed once and rewritten only when needed | +105/-28 | identical (incl. stale and missing-package scenarios) | n/a | **102 -> 75**; medium 37.5 -> 26.7 | **adopt** |
| 8 | Exact no-op fast path (state in the store, hashes + arborist freshness walk) | +232 | identical, plus 6 fast-path mutation scenarios | n/a | **98 -> 10.3** (Bun 22.1); medium 32 -> 4.7 (Bun 8.0) | **adopt** |
| 9 | Cache `node --version` keyed by the real node binary (path, dev, inode, size, mtime, ctime) | +57 | identical | n/a (3 ms of ~200) | 105.6 -> 101.2; medium 39.5 -> 36.0 | **adopt with caveat** (version-manager shims) |
| all | 1+2+3+4+4g+5+7+8+9+jemalloc | +794/-96 | identical: chief under umask 022/002/077, large, install x4, resolve, fast-path x6, `cargo test` 57/57 | **210 -> 120 (105-130)**, Bun 67; medium 103 -> 66, Bun 41 | **128 -> 9.4**, Bun 26; medium 37 -> 5.1, Bun 9.7 | |

Bottom line:
- **No-op:** Kite now beats Bun by 2-2.8x (9.4 against 26 ms large; 5.1 against 9.7 medium) with an exact check
  that keeps npm parity.
- **Warm:** the gap to Bun went from 3.1x to 1.8x on large (120 against 67 ms) and 1.6x on medium (66 against
  41 ms). Bun is still faster warm, and the reason is mostly the per-file store validation, which Kite promises
  and Bun does not do (see the last section).

---

## 1. dirfd-relative linking, and the chmod question

**Change** (`link.rs`, Linux only). `materialize` opens the store package dir and the destination package dir
once (`O_PATH|O_DIRECTORY`). Then, per file, it calls `linkat(srcfd, rel, dstfd, rel, 0)`, and per directory
`mkdirat(dstfd, rel, 0777)`. Paths go into a reused buffer, so there is no allocation per file. The fallbacks
keep today's behaviour:
- `EEXIST`: unlink and link again.
- Any other link error sets `HARDLINK_FAILED` and copies.
- Packages with install scripts still get copies.

The per-package-root fd was chosen over one fd per subdirectory. It costs 2 opens per package instead of 2 per
directory (about 5k directories on large), and paths stay a few components long.

`create_dir` (used by `mkdirp` and `place`) now chmods only when `mode != 0777 & ~umask`. Because the store is
keyed by umask and `dir_mode(umask) = 0777 & ~umask`, that test is always false in practice. This removes 5,121
`chmod` calls on large.

**What npm does.**
- pacote passes `noChmod: true`, `dmode: 0o777`, `fmode: 0o666` and `umask: 0` (pacote `fetcher.js`) to node-tar.
- Arborist creates package folders with `mkdir(..., {recursive: true})` (mode 0777).
- So npm's directory modes are `mkdir(0777)` filtered by the process umask, and npm never chmods. Kite after P1
  does exactly that.
- One case where the old unconditional chmod was actually *less* npm-like: in a setgid project directory, mkdir
  inherits `S_ISGID`, and `chmod(0755)` cleared it, while npm keeps it. I did not run this case through the
  harness. It follows from the syscalls.

**Parity.** `harness/parity.sh` on chief gives an identical tree under umask 022, 002 and 077. The 002 and 077
runs were cold for the store, so they also went through the new link path. Modes are in the snapshot.

**Measurement.**
- Large warm: 224 (210-231) -> 182 (170-188) ms, min 187 -> 146. The second baseline in the same session read
  221. CPU: user 122 -> 83, sys 380 -> 287 ms.
- Medium: 112 -> 99 ms (base2 109.5).
- This is the biggest single warm win, about 40 ms on large.

**Effort.** Small: the prototype is close to production. The work left is a macOS/other-unix variant (the
`*at` calls are POSIX) and keeping the copy fallback paths tidy. **Risk:** low.

## 2. Pool size and a single scheduler

**Change.** If every `unique` entry already has a store `index` (a `stat` each), the depth-1 pool uses
`link_jobs` instead of 64. Nested levels use the same `link_jobs`, not `jobs*2`. `link_jobs` comes from
`KITE_LINK_JOBS` (a prototype knob) and defaults to the CPU count.

**Measurement.**
- On the baseline code: 4 threads against 64 gave 210 against 213, 232 against 244 and 268 against 268 in three
  sessions. 2 threads: 316 (worse). 8 and 16 threads were inside the noise.
- On `all`: j2 154, **j4 119**, j8 126, j64 124 (p25-p75 about 108-132).
- So the baseline's "4 threads beat 64 by 14%" did not reproduce under today's load. Once paths are short (P1),
  thread count from 4 to 64 hardly matters. Fewer than the CPU count hurts.
- 64 threads cost about 30 ms more sys in `all` (250 against 217 ms). That is a CPU cost, not a wall cost.

**Single scheduler** (all depths in one pool, as asked): it is only safe when nothing under the root
node_modules is removed or set aside, so it lives in P5.

**Verdict.** Not worth it as a speed change. Capping link threads at CPU count (Bun caps at 8) is still sensible
for CPU use, and it matters with mimalloc (P6).

## 3. Cheaper store validation

The guarantee kept: every file of an entry that was ever hard-linked is checked for type, mode, size and mtime
before reuse.

**Options:**

| Option | Result |
|--------|--------|
| (a) `fstatat(pkgfd, rel, AT_SYMLINK_NOFOLLOW)` instead of `lstat(absolute path)` | **implemented**. Same checks, same guarantee. Large warm (21 runs): 250 (216-277) -> 236 (218-251). user+sys 493 -> 437 ms. |
| Unsafe lower bound (no validation, `KITE_NO_VERIFY_UNSAFE=1`, measurement only) | 220 (198-232). Validation costs about 30 ms on baseline code; (a) recovers about half. In `all`: 116 with validation, 105 without, so about 10 ms remain. |
| (b) Validate in the same pass as linking | Not built. Its ceiling is the 10 ms that remain in `all`. It would also need undo logic: if the 500th file of a package fails, the already-linked files must be removed and the entry re-downloaded and re-placed. Not worth the complexity for at most 10 ms. |
| (c) `getdents`-based batch | Rejected. `getdents64` returns name, inode and `d_type`, not mode, size or mtime, so it cannot back the guarantee. It could only detect added or removed names. |
| (d) Skip when the entry was reflinked or cloned | Correct in principle: no shared inode, so nothing to check, and the code already skips entries without the `linked` marker, which is how macOS clonefile works today. But Linux Kite has no FICLONE path, and tmpfs and ext4 cannot reflink, so this is **not measurable here**. On btrfs or XFS, a FICLONE-first link (report 15, idea 1) would make this free. |

**Verdict.** Adopt (a). Effort small, risk none (the same fields are compared).

## 4. Shrinking the serial work

Profile of the baseline no-op (perf, DWARF). Of all CPU:
- `resolve::run` 92%
- both `Builder::new` 25%
- `save::lockfile_text` 15.5%
- two `Lockfile::parse` 14.8%
- `calc_dep_flags` 12%
- `load_actual` 14% (freshness walk 9.8%)
- `write_hidden_lockfile` 8.9%
- glibc malloc/free about 30% of self time

**Warm `KITE_TIMING`, baseline, large:**

| validate | clear | fetch+store | place | bins | hidden-lock |
|---|---|---|---|---|---|
| 24-35 | 7-10 (includes a `node --version` spawn in `plan`) | 102-120 | 7-9 | 8-13 | 10-15 |

**P4 changes:**
1. `Lockfile::parse` shift-removes `packages` from the top map and moves each entry's map into `Entry.raw`
   instead of `obj.clone()`. Every reader of `raw` already skipped the `packages` key, and `shift_remove` keeps
   the order of the others, so byte-for-byte output is unchanged. `preserve_order` stays, because the hidden
   lockfile and package-lock writers depend on it.
2. `Tree::load_deps` no longer clones the whole package map per node; it borrows and collects the edges first.
   A similar fix in `virtual_root` hit borrow-checker work and was dropped.
3. The hidden-lockfile text is computed on a scoped thread while packages are linked, and written last. It must
   stay the newest thing in node_modules for the freshness rule. If an optional package's script fails, the text
   is recomputed.
4. `fix_bin` skips `make_private` (copy + rename) and `chmod` when the target already has mode `0777 & ~umask`.
   The CRLF rewrite path writes a new inode anyway, so the store is never touched.

**P4 measurement** (15 runs):
- Warm large 216 (201-239) -> 196 (181-210).
- No-op large 121 (104-140) -> 106 (100-122).
- In `all` the phases are now: validate 4-5 ms (with 4g), hidden-lock 0.8 ms, bins 6 ms.

**4g: avoid building the ideal tree when validating `ci`.**
- The ideal tree depends only on package.json, the lockfile, link targets' package.json and the Kite version.
- It never depends on the registry when the lockfile is in sync. Kite counts packument requests, and only a run
  with zero requests is cached.
- The cache lives in `<store>/ci-flags/<sha256>` as one line per location with 4 flag bits. Validation errors
  are never cached, because a failing run writes nothing.
- Measurement: large warm 224 (209-234) -> 200 (199-210). validate 26 -> 4-5 ms.
- **Caveat:** correctness rests on the key covering every input the builder reads. I covered the files it opens;
  a later builder change that reads something new would have to extend the key. A mismatch cannot occur within
  one Kite version for the same bytes, because the cache holds the output of the same code.

**Effort.** M overall. Item 1 is S, items 2-4 S, 4g S-M. **Risk:** low.

## 5. Skip destination checks on a fresh `node_modules`

**Change.** In Clean mode, for locations under the root node_modules (link targets' node_modules are not
emptied, so they keep the general path), `place` does no `symlink_metadata`, no set-aside, no `remove_path` and
no bin unlinks. Parents are created with an optimistic `mkdir` that walks up only on ENOENT. Because nothing is
removed, order no longer matters, so every depth is placed by the same pool as soon as its entry is stored.
This also removes the nested-level barrier on cold installs.

**Measurement.** Large warm 221 -> 225: no measurable change. It saves about 4 syscalls per package, about 3.7k
in all.

**Verdict.** Not worth it on its own merit for warm. It is cheap, and it is what makes the single scheduler and
cold-path overlap safe. Risk: if a tarball ever contained a `node_modules/` subtree (Kite refuses bundled
dependencies), files would merge rather than be replaced.

## 6. Allocator

| | No-op large | Warm large (64 threads, default) | Warm large (4 threads) |
|---|---|---|---|
| glibc | 128 (116-147) | 212 (202-234) | 198 (186-208) |
| mimalloc 0.1.52 | **98** (88-119) | **255** (245-266), sys 383 -> 566 ms | 185 (167-206) |
| jemalloc (tikv 0.6) | **101** (87-116) | 219 (214-225) | 184 (179-196) |

- mimalloc is a regression on the stock warm path. With 64 placement threads, its per-thread heaps and segment
  reservations add about 180 ms of sys time. With 4 threads that cost disappears.
- jemalloc is neutral on warm and saves about 27 ms on the (pre-P7/P8) no-op.
- `all` uses jemalloc: about 1.5 min extra build time (C compile) and a larger binary.
- If P2 caps link threads, mimalloc is fine too. The 64-thread download pool on cold installs would then need
  checking with mimalloc; not measured here, because cold runs hit the network.

## 7. No-op: parse once, build once, rewrite only when needed

**Change:**
- `resolve::run` already builds npm's tree from the lockfile. When the lockfile text is unchanged and the
  command has no package arguments, that tree is exactly what `ci_ideal_flags` would build (same root package,
  default requests). So it passes the parsed `Lockfile` and the flags to a new `reify_with`, skipping the second
  read and parse and the second tree build. An unpruned copy is kept for `previous` only if pruning would
  remove entries.
- `hidden_lockfile_load` returns the parsed hidden lockfile and its text from the freshness check, so it is
  parsed once.

**npm's behaviour.** `Shrinkwrap.save` writes `node_modules/.package-lock.json` unconditionally at the end of
every reify (arborist `reify.js` -> `actualTree.meta.save()` -> `writeFile`), so npm bumps its mtime on every
no-op. Kite's freshness rule, like arborist's `assertNoNewer`, trusts the hidden lockfile only if no folder is
newer than it.

**Rule.** Skip the write only when all of these hold:
1. The hidden lockfile was current at the start of this run.
2. Nothing was placed, removed or failed.
3. The new bytes equal the old ones.

In that case every folder is already older than the existing file, so the next run's decision (Kite's or
npm's) is the same as if the file had been rewritten. If the hidden lockfile was stale (for example a tool
touched a package folder), it is rewritten as npm would, so the next run is trusted again. The `stale` harness
scenario covers this.

**Measurement** (15 runs): no-op large 102 (97-113) -> **75** (74-88); medium 37.5 -> **26.7**. User CPU
77 -> 58 ms.

**Parity.** ci, install noop/missing package/stale/add, resolve: all identical.

## 8. A true no-op fast path

**Scheme** (`src/fastpath.rs`). The state lives in the **store**, at `<store>/state/<sha256(canonical project
path)[:32]>`. It is never in the project: a state file in node_modules would break tree parity, because npm
leaves no such file there. pnpm and aube keep theirs inside node_modules; Kite cannot.

**Written** only after a plain `kite install` (no package arguments, no `--lockfile-only`, no `--before`) that
kept package-lock.json **and made zero packument requests**. Under those conditions, the same inputs make the
resolver do the same thing again. The state holds:
- A key: Kite version, umask, the effective omit flags, ignore-scripts, platform os/cpu/libc, and the identity
  of `node` on PATH (path, size, mtime), because engines checks depend on it.
- SHA-256 of package.json, package-lock.json and node_modules/.package-lock.json.
- The locations the hidden lockfile lists.
- The bin-link paths that `unchanged()` would check.
- The installed count, for the summary line.

**Check** on the next plain install, before anything large is parsed:
- Read the state; the key must match.
- `npm-shrinkwrap.json` must be absent.
- **Hash all three files every time.** This is about 1.1 MB of SHA-256 on large, under 1 ms with SHA-NI. Content
  is always compared by hash, so a same-size rewrite with a restored mtime cannot give a false "nothing to do".
  Mtimes are used only where arborist uses them.
- Run arborist's freshness walk against the recorded locations: the same `fresh_walk` code that
  `hidden_lockfile_current` uses (no folder newer than the hidden lockfile, every folder listed, every listed
  folder present), minus the JSON parse.
- `stat` every recorded bin. Arborist's diff treats a missing or dangling bin as a change.
- If all pass, print the same summary, run the root lifecycle scripts if they are not ignored (npm runs them even
  on a no-op), and exit.
- A failed check deletes the state and takes the normal path.

**Why it cannot say "nothing to do" wrongly:**
- Identical package.json and lockfile bytes, the same key, and a previous run that kept the lockfile without
  registry access mean the resolver keeps it again.
- An identical hidden lockfile plus a passing freshness walk means `load_actual` would read the same actual tree
  (the last run's wanted set). Present bins mean `unchanged()` is true for every package.
- So the slow path would place nothing, remove nothing, and (with P7) not even rewrite the hidden lockfile.
- What it shares with npm and does not catch: an edit *inside* a package file that changes no folder's mtime.
  npm does not catch that either.

**Compared with rivals:**
- Bun reads each installed package.json with a name/version-only checker: O(packages) file reads, 22 ms here.
- aube stats the lockfile (size, mtime) and hashes only on change, then checks direct dependencies only. It
  misses deleted transitive packages; report 10 says Kite should not copy that.
- pnpm digests the manifests and lockfile against a state file in node_modules.
- Kite's scheme is stricter than aube's and Bun's: it does a full-tree walk, as npm does.

**Fast-path parity scenarios** (`check-fast.sh`). Kite's copy first records state and confirms the fast path is
taken, then is mutated; then `npm install` and `kite install` are compared:
- no change: identical
- `rm -rf node_modules/zod`: identical (walk rejects)
- `rm node_modules/.bin/semver`: identical (bin check rejects)
- `rm node_modules/zod/package.json`: identical
- `install is-number@7.0.0`: identical (not plain)
- `mkdir node_modules/zz-extra`: the fast path correctly rejects it (unlisted folder), but the slow path then
  differs from npm. **The baseline binary shows the same difference.** That is a pre-existing Kite defect: npm
  removes an empty extraneous folder, while Kite's `scan_node_modules` skips a folder without package.json and
  leaves it in place.

**Measurement** (15 runs, interleaved with Bun):

| | Kite baseline | P8 | Bun |
|---|---|---|---|
| no-op large | 98.1 (93-109) | **10.3** (9.5-11.9), user 3 / sys 6 ms | 22.1 (19-24) |
| no-op medium | 32.3 | **4.7** (4.6-5.0) | 8.0 |

**Floor** (31 runs, Python spawn): `kite --version` 1.47 ms, `bun --version` 1.76, `/bin/true` 1.13,
`node --version` 2.95. Large no-op is therefore about 8 ms above process start. That is the freshness walk
(about 1,900 directories: readdir + stat) plus hashing. The walk is the remaining cost, and it is what npm
semantics require.

**Effort.** M. Productionising means:
- The state format and versioning.
- Writing the state after ci when the lockfile would also be kept (today only `install` records, so the first
  `install` after a `ci` is slow).
- Garbage-collecting state files.
- Locking against concurrent runs (the write is atomic already).

**Risk.** It is concentrated in the key: any new input to the plan must be added. Stale state cannot cause a
wrong install, only a missed fast path, because every check is against current bytes.

## 9. The `node --version` spawn

`node --version` runs once per `ci` or `install` that has an optional package with `engines.node` (both
fixtures do). It costs about 1.8 ms above process start, about 7 ms under strace.

**P9 cache.** The cache is `<store>/node-version`, holding `identity\nversion`. The identity is the canonical
path, dev, inode, size, mtime and **ctime** of the `node` binary found on PATH; a replaced binary always gets a
new ctime, even when an archive restored its mtime. The cache is used only if the canonical file is named `node`
and is native (ELF or Mach-O magic). That excludes version-manager shims such as volta-shim (ELF, but named
`volta-shim`) and asdf scripts, which choose a version per project.

**Measurement.** No-op medium 39.5 -> 36.0, large 105.6 -> 101.2. That is the expected 3-4 ms, inside the noise
band (p25-p75 about 6-16 ms). The P8 fast path never needs the version: it uses only a stat of node for its key.

**Verdict.** Adopt with caveat. A shim that is a real binary named `node` and picks versions by directory would
be cached wrongly. I know of no such manager (nvm and fnm resolve to real per-version binaries), but this is the
risk. An alternative is to cache per project dir as well.

---

## Why is Bun still faster warm, and what is the gap made of?

Measured on the same tmpfs, large fixture, `all` against Bun 1.4.4 (strace -c -f on one run, wall from
interleaved runs):

| | Kite `all` | Bun |
|---|---|---|
| Wall (median, 15 runs) | 116-120 ms | 67-71 ms |
| user / sys CPU | 51-53 / 225-239 ms | 12 / 173-176 ms |
| Tree: files / dirs / symlinks | 39,958 / 4,987 / 62 (npm's tree) | 39,903 / 4,998 / 61 (Bun's own hoisting) |
| `linkat` | 39,943 | 39,903 |
| `newfstatat` (store validation) | **38,459** | 165 |
| `statx` | 5,568 | 0 |
| `mkdir` + `mkdirat` | 1,959 + 3,945 | 5,038 |
| `openat` / `close` | 3,627 / 3,625 | 6,096 / 6,046 |
| `getdents64` | 0 | 9,734 (it walks the cache dir instead of reading an index) |
| `renameat` | 0 | 906 (staging dir per package) |
| `chmod` | 28 | 0 |
| Total syscalls | 100,226 | 69,247 |

Baseline Kite for comparison: 46,134 statx + 39,943 linkat + 5,121 chmod + 5,002 mkdir + 1,075 openat.

`all` breakdown (`KITE_TIMING`): validate 4-5 · clear 3-5 · fetch+store (index reads, validation, linking)
70-72 · place 0.5 · bins 6 · hidden-lock 0.8 ms.

**The remaining gap is about 50 ms:**
1. **Store validation, about 10 ms of wall** (116 against 105 ms with the unsafe no-validation knob) and about
   38k syscalls. Bun validates nothing: it trusts its cache. This is the price of Kite's integrity promise. It
   can only disappear where entries are reflinked rather than hard-linked (btrfs/XFS FICLONE, as macOS
   clonefile does today).
2. **User CPU, about 40 ms more than Bun, spread over 4 threads.** This covers index file parsing (one text
   index per package, about 1,800 `read`s), path and `String` handling, `HashMap`s of locations, the remaining
   lockfile parse (about 4 ms of the 4-5 ms validate), and plan/graph building. Bun loads one binary-ish
   lockfile into struct-of-arrays and walks directories.
3. **Tail work, about 10 ms:** bins (6 ms: `canonicalize` costs 843 `readlink`s, plus per-bin stats), plan and
   clear (3-5 ms), node_modules setup.
4. **Linking itself is now the same order as Bun's** (about 40k `linkat` each). With paths fd-relative, Kite's
   per-link cost (67 µs under strace) matches Bun's (73 µs).

**Rough remaining headroom without dropping guarantees:** validation in the link pass (≤10 ms), a cheaper bin
pass (about 5 ms), a binary or mmap'd per-package index (a few ms). That would put Kite at about 90-100 ms
against Bun's 67 on large. Matching Bun outright needs either trusting the store (an opt-in that weakens the
README promise: edits through a hard link would go unnoticed) or reflinks.

**On the README's "beats Bun warm" claim.** It does not hold against Bun 1.4.4 on this machine even after all
prototypes (1.6-1.8x slower). It **does** hold for no-op installs once P8 is in (2-2.8x faster than Bun).

## What I could not measure

- **ext4 warm:** skipped, because of the post-delete artefact and the shared disk running low. All numbers are
  tmpfs.
- **Reflink options:** no reflink-capable filesystem is available here.
- **Validation fused into linking (3b):** not built; its ceiling of about 10 ms comes from the no-validation knob.
- **Cold installs** with P5, P6 and P2: the network makes them unreliable, and they are outside this lane.
- **The setgid-directory mode difference** that P1 fixes was derived from syscalls, not run through the harness.
- **Absolute numbers are inflated about 20-50% against the baseline report** (base large warm 210-268 here
  against 177 there) because of concurrent load. Every comparison above is within one interleaved session.

## Housekeeping

- At one point the parity work dirs grew to 20 GB (install-parity copies trees with `cp -Rp`) and filled the
  shared disk. They were deleted, and the scripts now clean up after themselves. I also removed the seed trees,
  perf data, the umask-002/077 store entries and extra target profiles.
- What remains in the lane: `stores/` (kite 1.1 GB + bun 1.1 GB, needed only to rerun benchmarks; safe to
  delete), `target/` (about 1 GB), `bin/`, `patches/`, `results/`, `scripts/`, and `src-kite` with all branches.
