# 34 — Prototypes, `build` lane (kite build)

Work copy: `/tmp/claude-0/s/745826722896/scratchpad/work/build/kite` (git, one commit per idea, base `2c27e7b` = kite 9cdba4d + fetch patch).
Patches: `/tmp/claude-0/s/745826722896/scratchpad/work/build/patches/0001..0008`. Results and logs: `/tmp/claude-0/s/745826722896/scratchpad/work/build/res/`.
`/home/user/kite` was not modified.

## Summary

| # | Idea | src diff | Parity (tsc 5.9.3 / 6.0.3 / 7.0.2 / 7.1.1-rc) | Time (effect, 902 files, 4 cores, tmpfs) | Verdict |
|---|------|---------|-----------------------------------------------|-------------------------------------------|---------|
| 1 | `export * as ns` under module unset/es2015/es6; refuse `import source`; module x target matrix | +131 | Matrix 70 settings x 4 versions: **4 mismatches -> 0** | n/a | **Adopt** |
| 2 | Version-aware defaults (installed TS major 5/6/7, refuse on disagreement when none installed) | +173/-19 | 14 version fixtures: every one matches its own tsc or is refused | n/a | **Adopt** |
| 3 | oxc 0.158 -> 0.162 | +1/-1 (Cargo) | All pass, no source change | not distinguishable (134.1 vs 136.5 / dup 133.8 ms) | **Adopt with caveat** (MSRV 1.98, +370 KB) |
| 3b | (found while doing 3) regex flag order and `</script` kept as written | +86/-3 | effect corpus **897/902 -> 902/902** | n/a | **Adopt** (real parity bug in the shipped binary) |
| 4 | Arena reuse per worker, finish fused into write workers, size check first | +46/-18 | All pass | clean 124.1 vs 124.0 / dup 124.2 ms | **Not worth it** |
| 5 | Build record outside the project (stat incl. ctime + racy-clean SHA-1) | +384/-38 | All pass | no-change **120 -> 54 ms**, one file changed **145 -> 64 ms**, clean **119 -> 146 ms** | **Adopt with caveat** (clean +27 ms) |
| 6 | Type-only namespaces | +37/-2 | 2 fixtures pass on 5.9/6/7 | n/a | **Adopt** |
| 7 | JSX `preserve` / `react-native` (also fixes a latent `createReactClass` displayName bug) | ~+60 (in commit 8) | 2 fixtures pass on 5.9/6/7 | n/a | **Adopt** |
| 8 | `.d.ts` via oxc isolated declarations | ~+120 (in commit 8) | Effect: same 442 files refused as tsc blocks; **447/460 = 97.2 %** of emitted d.ts AST-equal; 13 differ | n/a | **Not at the bar.** Shipped off by default (`KITE_EXPERIMENTAL_DTS=1`) |
| 9 | `rewriteRelativeImportExtensions` | — | — | — | Not attempted (time) |
| — | TS 7 `tsc --noCheck` vs kite build | — | tsc 7.0.2 output vs kite: **902/902 AST-equal** | kite 151 ms, tsc 7.0.2 1498 ms, 7.1 1205 ms, 5.9.3 8986 ms, 6.0.3 9068 ms | kite ~10x faster than tsc 7, ~60x faster than 5.9 on this machine |

Final binary (all 8 commits, release, lto, cu=1): `cargo test` 64/64; `build-parity.sh` on all 10 fixtures passes against 5.9.3, 6.0.3, 7.0.2; matrix 0 mismatches on 5.9.3/6.0.3/7.0.2/7.1.1-rc (plus `src-next` on 6.0.3/7.1.1-rc); version fixtures 0 differ on all four (5.9: 10 built/4 refused; 6 and 7.0: 13/1; 7.1: 14/0).

Measurement method for every number: `scripts/buildab.py`, project copies on /dev/shm, tools interleaved run by run, 11–21 runs, median (min–max), outputs removed outside the timed phase, release profile with lto and codegen-units=1, `flock` on the shared CPU lock. Noise is shown by running the baseline twice ("dup"); medians spread 0.2–3 ms at 4 jobs and up to 20 ms at 1 job.

---

## 1. `export * as ns` at module unset / es2015 / es6

**Change** (`37ed32f`, src +131): tsc's esnextAnd2015 transform rewrites `export * as ns from "m"` to `import * as ns_1 from "m"; export { ns_1 as ns };` when the raw `module` option is unset (target < es2020 default), `es2015` or `es6`. It also handles `export * as default` (`default_1`) and string names. Kite now does the same AST rewrite. It refuses when the file already uses the generated name, so tsc's renaming (`ns_2`…) never has to be guessed. Kite also now refuses `import source x from`: tsc 5.9.3, 6.0.3 and 7.0.2 cannot parse it (TS1005), while 7.1 keeps it.

**Matrix** (`harness/matrix/run.mjs`, ~44 construct files, 10 modules x 7 targets, each output AST-diffed, files Kite refuses dropped and the build rerun):
- **Base binary:** the only accepted mismatches were the 4 `export * as` forms at unset/es2015/es6, in all 4 TS versions.
- **After the fix:** 0 mismatches in 70 settings x 4 versions.

**Reported, not changed.** tsc reports errors on these constructs and still writes identical output, while Kite builds them silently:
- TS1323 dynamic import (es2015/es6)
- TS1343 import.meta
- TS1378/TS1432 top-level await
- TS2823/TS1324 import attributes
- TS18057 string export names
- TS18060 import defer
- TS1501 regex /v
- TS4112

This is the same as "no type check", but the README could say so.

**Verdict:** adopt. Effort 1 day including the harness. Risk: low; the rewrite is guarded by a name-collision refusal.

## 2. tsc version matrix and version-aware defaults

**Versions tested:** 5.9.3, 6.0.3, 7.0.2 (npm `latest`) and 7.1.1-rc (`rc`). `next` is 7.2.0-dev and was not tested. The TS 7 package has no JS API, so the harness parses outputs with 6.0.3 (`PARSER_VERSION`).

**Base binary against 6/7.** The 14 version fixtures (`tests/fixtures/ts-versions/`) show these real differences:
- **rootDir default:** 6/7 write `dist/src/…` (TS5011).
- **"use strict" in scripts without `strict`:** 6/7 add it.
- **`target` unset:** es5 in 5, es2025 in 6 and 7.0, es2026 in 7.1.
- **es2025/es2026 targets:** 6/7 accept es2025; only 7.1 accepts es2026.
- **`alwaysStrict:false`:** honoured by 6 (TS5107), ignored by 7 (TS5108).
- **`baseUrl`:** followed by 6 (TS5101), not by 7 (TS5102).

Kite's existing repo fixtures already pass on 6/7.

**Change** (`c3a265c`, src +173/-19):
- `installed_typescript()` reads `node_modules/typescript/package.json` up the ancestors and selects V5, V6 or V7{minor}. Any other major is refused.
- **Fallback when nothing is installed:** evaluate the project under all three majors and refuse only what they disagree on: an unset target, es2025/es2026, baseUrl, a script file when alwaysStrict differs, and rootDir when the common dir is not the config dir.
- **Result:** every fixture matches its own tsc or is refused with a message; matrix 0 mismatches.

**Verdict:** adopt. Effort 1 day. Risk: a future 7.x minor that changes a default needs a table entry, but unknown majors refuse rather than guess.

## 3. oxc 0.158 -> 0.162

**Change** (`6b98988`): compiles with no source change. oxc 0.162 requires Rust 1.98 (crate MSRV 1.90, toolchain here 1.99.1), so `rust-version` must rise.

**Results:**
- **Parity:** passes on 5.9/6/7.
- **Binary:** 5,755,648 -> 6,125,368 bytes (+370 KB, +6.4 %).
- **Time, 4 jobs, 21 runs:** before 136.5 (118.9–162.3), dup 133.8, after 134.1 (115.9–151.6) ms.
- **Time, 1 job:** 380.4 / 401.0 / 383.6 ms.
- **User CPU:** 320 -> 312 ms.
- **Verdict on time:** not distinguishable.

**Verdict:** adopt with caveat (MSRV, size). Risk: low; oxc also now keeps numeric raw text (`0x7fffffff`), which is AST-equal to tsc anyway.

## 3b. Parity bug found in the shipped binary: regex flags and `</script`

The base binary differed from tsc on **5 of 902 effect files**:
- oxc's printer sorts regex flags (`/mg` -> `/gm`).
- It escapes `</script` inside templates and strings as `<\/script`.

tsc writes both as in the source. The existing harness only covered fixtures, which is why this was never caught.

**Change** (`a8e836f`, +86/-3): the original flag order is restored after codegen, and the `<\/script` escape is undone. Kite refuses when the source itself contains `<\/script`, so the undo is unambiguous.

**Result:** 902/902 AST-equal against 5.9.3, and against 7.0.2 with the final binary.

**Verdict:** adopt. Also worth adding the effect corpus (or any large real project) as a parity check in CI.

## 4. Arena reuse, finish in workers, size check first

**Change** (`8875ccc`, +46/-18):
- One thread-local oxc `Allocator` per worker, `reset()` between files.
- finish+write moved into the `pool::map` workers.
- `write_if_changed` compares sizes before reading the old output.
- The rootDir check stays before any write, so a refusal still writes nothing.

| case | c4 (before) | c4 dup | arena |
|---|---|---|---|
| clean, 4 jobs (21) | 124.0 (113.2–135.7) | 124.2 | 124.1 (111.8–145.5) |
| no-change, 4 jobs (21) | 131.3 | 129.2 | 132.8 |
| clean, 1 job (15) | 337.8 | 333.7 | 332.9 |

Minor faults fell from ~21.3k to ~20.3k; RSS stayed ~71 MB.

**Verdict:** not worth it. All differences are inside the noise; the allocator is not where time goes.

## 5. Cheap no-change builds

**Change** (`7787b94`, +384/-38, new `src/buildcache.rs`).

**Location:** the record lives in `Store::default_root()/build/<sha1(config path)>.json`, never in the project or outDir. `KITE_BUILD_CACHE` overrides the folder; `off` disables it.

**Key:** sha1 of the Kite version + the running binary's stat + `Debug` of the fully resolved project (every option and the selected file list). A different key discards the record.

**When a file is trusted unchanged:** size, mtime, ctime, inode and device must all match. ctime cannot be set back from user space. As in git's racy-clean rule, a file whose ctime is within 3 s of the record's write time is trusted only if its SHA-1 still matches.

**Outputs:** they are recorded the same way. A missing or edited output is rewritten. Each source's import specifiers are kept, so resolution and refusal checks still run on cached files.

**Results** (15 runs, `SETTLE=4` so ctimes are outside the racy window):

| case | before (c4) | dup | record |
|---|---|---|---|
| clean | 119.4 (110.0–128.7) | 119.5 | **146.0** (138.3–168.5) |
| no-change | 120.4 | 122.0 | **54.0** (46.8–70.3), user 41 ms |
| one file changed | 144.8 | 137.9 | **63.6** (57.4–86.6) |

Re-measured with the final binary, interleaved with tsc (11 runs): no-change 59.2 ms vs 151.0 with the cache off; one file changed 70.7 vs 140.4.

A no-change build right after a clean build (all files racy, so all hashed) takes 67.6 ms.

**Where the remaining time goes:** 12,407 `statx` calls (directory walk plus module resolution probes) and parsing a 523 KB JSON record.

**Verdict:** adopt with caveat.
- **Clean cost:** a clean build costs +27 ms (hashing every source and output, writing the record).
- **Further work:** skipping resolution probes for unchanged files and a binary record would cut the no-change time further.
- **Risk:**
  - The correctness argument rests on ctime plus the racy window. A file system without reliable ctime (some FUSE or network mounts) would need the cache off.
  - A record from another binary is discarded via the exe stat in the key.
- **Effort:** 1.5 days.

## 6. Type-only namespaces

**Change** (`7c8ecc3`, +37/-2): `only_types()` applies tsc's non-instantiated rule. A namespace holding only interfaces, type aliases, nested such namespaces and `export` forms of those is erased, as tsc erases it. Namespaces with values are still refused.

**Results:** fixtures `type-namespaces-loose` and `type-namespaces-verbatim` pass on 5.9.3/6.0.3/7.0.2.

**Verdict:** adopt. Effort small; risk low, because it is the exact tsc rule (`getModuleInstanceState`), syntactic only.

## 7. JSX `preserve` / `react-native`

**Change** (part of `9332e1e`; items 7 and 8 share `transpile.rs`/`tsconfig.rs` and are one commit):
- `preserve` writes `.jsx`.
- `react-native` writes `.js`.
- JSX is printed as written.

**Behaviour fix:** the oxc JSX transform is now always disabled. In the shipped binary it added `displayName` to `createReactClass({...})` calls even in non-JSX files, and tsc never does. Confirmed with the base binary (matrix file `react-class-call.ts`) and fixed.

**Harness:** `ast-diff.mjs` now walks `.jsx` with `JsxText` compared exactly. Self-checks were added for whitespace inside JSX text.

**Results:** fixtures `jsx-preserve` and `jsx-react-native` pass on 5.9.3/6.0.3/7.0.2.

**Verdict:** adopt (the displayName fix on its own merits too). Effort small.

## 8. `.d.ts` via oxc isolated declarations — can it meet "same as tsc or refuse"?

**Change** (part of `9332e1e`):
- When `declaration`/`composite` and `isolatedDeclarations` are set, Kite runs oxc `IsolatedDeclarations` on the untransformed program.
- Any isolatedDeclarations error refuses the file. tsc also blocks d.ts emit for a file with errors.
- Kite applies tsc's namespace export stripping: inside a namespace where every member is `export`ed, d.ts drops the `export`.
- `declarationMap` and `emitDeclarationOnly` are refused.
- `ast-diff.mjs` now diffs `.d.ts`; `ParenthesizedType` is ignored like `ParenthesizedExpression`.
- Binary +207 KB.

**Fixture** `isolated-declarations` covers classes (abstract, parameter properties, accessors, `#private`, computed `Symbol.iterator`, static), overloads, generics with variance, `as const`, default export class, `declare enum`/`keyof typeof`, `export *` and `export * as`, aliased re-exports, `declare module` augmentation, `declare global`, type namespaces, mapped/conditional types and assertion predicates. **4/4 files AST-equal** on 5.9.3, 6.0.3 and 7.0.2.

**Effect corpus** (902 files, `declaration`+`isolatedDeclarations`):
- **tsc 5.9.3:** 2 m 27 s, 9,551 errors. TS9xxx errors fall in 442 files; 6,808 of the errors are TS5097 import extensions. It wrote 460 d.ts.
- **Kite:** refused exactly those same 442 files and wrote the same 460.
- **AST-equal:** 398/460 (86.5 %) at first. After namespace stripping and ParenthesizedType: **447/460 (97.2 %)**.

**The 13 that still differ, by class:**

| class | files | why | detectable from one file? |
|---|---|---|---|
| a. imports tsc elides | Cache, FiberMap, FiberSet, HashRing, RequestResolver, HttpEffect | `import * as Iterable` (or `Request`/`Response`) shares a name with a global type used as `Iterable<A>`. The checker resolves the type reference to the global, because a namespace import has no type meaning, so tsc drops the import; oxc keeps it by name | Partly: a syntactic refusal "namespace import whose name is only used as an unqualified type reference" would catch these, but proving it equals tsc needs the checker's meaning rules |
| b. renamed type parameters | Request, AsyncResult, doNotation, internal/stream | tsc renames `infer A` / type parameters to `A_1`, `_E_1`, `O_1` when the printed type would capture an outer name | No: depends on the scopes the checker prints into |
| c. namespace `export` stripping | Record (`ReadonlyRecord`), HttpApiClient | tsc strips in cases my "all members exported" rule does not cover (declaration merging, mixed members) | Possibly, with more of `declarations.ts` ported |
| d. local declarations copied in | internal/stream, SchemaRepresentation | tsc emits non-exported `declare const Stream: …` / `ErrorRepresentationPayload` that exported types refer to via `typeof`, plus `export {}` | Possibly: oxc's own visibility tracking misses these `typeof` paths |

**Honest answer:** not yet. On files both tools emit, 97 % match, and the refusal set is exactly tsc's. But classes a and b come from checker decisions (symbol meaning, name capture). Kite cannot see them per file, so it can neither copy them nor reliably refuse them. Today it would write a different `.d.ts` for ~3 % of a real project's emitted files without saying so.

**What I did:** the code is in, but it stays off unless `KITE_EXPERIMENTAL_DTS=1`. Without it, `declaration` projects are refused exactly as before. The fixture opts in via `kite.env`, and the harness now supports that.

**Path to the bar, if wanted:**
- Port tsc's namespace stripping and local-declaration rules (c, d; maybe 2–3 days).
- Add conservative refusals for a (namespace or default import names that collide with a global lib type name) and b (any `infer`/type parameter whose name is also bound in an enclosing scope).
- Re-measure on several real corpora. Expect the match rate to approach 100 % with a few % more files refused.

**Effort so far:** ~1.5 days. **Risk if enabled today:** silent d.ts drift.

## 9. `rewriteRelativeImportExtensions`

Not attempted, for time. The base binary's behaviour is unchanged by this work.

## TS 7 `tsc --noCheck` vs kite build

Effect corpus (902 files, 4 cores, tmpfs, 11 interleaved runs). Final kite binary, record cache off for the clean comparison:

| tool | clean median (min–max) ms | user ms |
|---|---|---|
| kite | 150.9 (116.8–165.4) | 357 |
| kite dup | 147.9 (111.7–164.0) | 367 |
| tsc 7.0.2 `--noCheck` | 1,498 (1,362–1,728) | 4,072 |
| tsc 7.1.1-rc `--noCheck` | 1,205 (1,095–1,269) | 3,425 |
| tsc 5.9.3 `--noCheck` | 8,986 (8,369–9,553) | 14,268 |
| tsc 6.0.3 `--noCheck` | 9,068 (8,415–9,510) | 14,239 |

No-change: kite 59.2 ms with the record vs tsc 7.0.2 1,550 / 7.1 1,173 ms (tsc rewrites everything). One file changed: kite 70.7 vs 1,489 / 1,171 ms.

tsc 7.0.2's output is **902/902 AST-equal** to Kite's.

So against TS 7, the speed claim becomes "~10x clean (8x vs 7.1), ~20x no-change". The README's "27 ms vs 1.7 s" (60x) is against tsc 5.9 on another machine and project, and on this corpus 5.9 is again ~60x slower. If the README compares against tsc, it should name the version.

## Files

- **Source:** `/tmp/claude-0/s/745826722896/scratchpad/work/build/kite/src/{transpile.rs,tsconfig.rs,build.rs,buildcache.rs}`
- **Harness:**
  - `/tmp/claude-0/s/745826722896/scratchpad/work/build/kite/harness/{build-parity.sh,ast-diff.mjs}`
  - `/tmp/claude-0/s/745826722896/scratchpad/work/build/kite/harness/matrix/{run.mjs,fixtures.mjs,src/,src-next/}`
- **Fixtures:** `/tmp/claude-0/s/745826722896/scratchpad/work/build/kite/tests/fixtures/typescript/{export-star-es2015,printer-spellings,type-namespaces-loose,type-namespaces-verbatim,jsx-preserve,jsx-react-native,isolated-declarations}`, `/tmp/claude-0/s/745826722896/scratchpad/work/build/kite/tests/fixtures/ts-versions/*`
- **Benchmark scripts:** `/tmp/claude-0/s/745826722896/scratchpad/work/build/scripts/buildab.py`, `/tmp/claude-0/s/745826722896/scratchpad/work/build/scripts/summ.py`
- **Patches:** `/tmp/claude-0/s/745826722896/scratchpad/work/build/patches/0001…0008-*.patch`
- **Results:** `/tmp/claude-0/s/745826722896/scratchpad/work/build/res/` (matrix-*, fx-*, logs-parity-final-*, t*.jsonl)
- **Binaries:** `/tmp/claude-0/s/745826722896/scratchpad/work/build/bin/` (kite-base, kite-oxc162, kite-c4, kite-arena, kite-cache, kite-final)
