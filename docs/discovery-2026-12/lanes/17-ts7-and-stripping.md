# 17 - `kite build` against its parity target: TypeScript 6 and 7 (Go), plus type stripping (amaro, ts-blank-space)

Lane: `kite build`. Repos: `repos/typescript` (microsoft/TypeScript, main = Go port "Corsa", shallow since 2025-10-01),
`repos/ts-blank-space`, `repos/amaro`. Kite paths are relative to `/home/user/kite`. TypeScript paths are relative to
the clone root (Go code is under `tsc/internal/...`; TS 6.0 Strada code was read with `git show v6.0.3:src/...`).

Evidence labels: **[src]** verified in source, **[notes]** release notes/docs, **[inf]** inferred.
Web access: `devblogs.microsoft.com` and `infoq.com` could not be reached from this session. Official 6.0/7.0/7.1 blog
text was therefore **not read**. Release claims below rest on tags, commits and source, plus search-result snippets
where marked. Nothing from TS 7 was built or run.

## 0. Versions and dates (from tags, [src])

| Tag | Date | Notes |
|---|---|---|
| v5.9.3 | 2025-09-25 | Kite's parity pin (`harness/build-parity.sh:12`) |
| v6.0-beta / v6.0.2 / v6.0.3 | 2026-02-09 / 2026-03-16 / 2026-04-15 | last JS ("Strada") line |
| v7.0.2 | 2026-07-07 | first stable Go release (the 7.0 blog post is dated 2026-07-08 per search snippets) |
| v7.1-beta / v7.1-rc | 2026-10-19 / 2026-12-03 | main's `packages/typescript/lib/version.cjs` already says `7.2` |

Kite's README claim ("the JavaScript `tsc` 5.9.3 would write", `README.md:120-163`, `CHANGELOG.md` 0.2.0) now targets a
version two majors old. Most new TypeScript projects scaffolded since March 2026 will be on 6.x or 7.x defaults.

## 1. TS 5.9 -> 6.x -> 7.x: what changes emitted JS or the config surface

### 1a. Changed defaults (all [src])

| Change | Version / source | Emit effect | Kite file:line affected |
|---|---|---|---|
| **`alwaysStrict` defaults to true, independent of `strict`** ("Previously a strict-mode flag, but no longer") | 6.0, commit `ffd1c3a198`; `v6.0.3:src/compiler/utilities.ts` computedOptions `alwaysStrict: compilerOptions.alwaysStrict !== false` (5.9: derived from `strict`, `v5.9.3:src/compiler/utilities.ts:9198-9203`) | **Yes.** Every *script* (non-module file) gets `"use strict"` unless `alwaysStrict: false` | `src/tsconfig.rs:477-481` computes `alwaysStrict` from `strict`, defaulting to false. Under 6/7 rules it must default to true. Feeds `src/transpile.rs:476-493` |
| `strict` defaults to true | 6.0, `01c23d68b1`; TS7 `tsc/internal/core/compileroptions.go:122-127` (`Strict != TSFalse`) | Only through `alwaysStrict` (5.9), which 6.0 decoupled. Otherwise check-only | none beyond the row above |
| **`rootDir` defaults to the tsconfig's folder** (not the common folder of the sources) | 6.0, `7affa9e540` "Assume rootDir is the current configuration directory"; `v6.0.3:src/compiler/emitter.ts:649-653` (5.9 did this only for `composite`, `v5.9.3:.../emitter.ts:649`); TS7 `tsc/internal/outputpaths/commonsourcedirectory.go:28-33` | **Yes, output paths.** `src/a.ts` with `outDir: dist` and no `rootDir` gives `dist/a.js` in 5.9 but `dist/src/a.js` in 6/7 | `src/build.rs:325-329` (falls back to `common_dir`), `src/tsconfig.rs:519` (config dir only for `composite`) |
| **`target` defaults to "latest standard"** (ES2025 in 6.0 and 7.0; ES2026 in 7.1) | 6.0, `95e3aaa903`; `v6.0.3:src/compiler/types.ts:7690` `LatestStandard = ES2025`; `v7.0.2:tsc/internal/core/compileroptions.go:526`; main `tsc/internal/core/options_generated.go:801` = ES2026 (`75e50a46dd`, 2026-09-28) | Changes which features are lowered when `target` is unset. ES2022 and later lower nothing that Kite accepts (see 1c) | `src/tsconfig.rs:447` defaults to `"es5"` and so **refuses** a config with no `target`. `src/tsconfig.rs:448` accepts only es2022/2023/2024/esnext, so it also refuses `es2025` and `es2026` |
| `module` default derived from target (ESNext for ESNext; ES2022 for target >= ES2022) | 6.0, `97d51a7448`; `v6.0.3 utilities.ts` computedOptions `module`; TS7 `core/compileroptions.go:30-49` | Small. See the `export * as` finding in 1d | `src/tsconfig.rs:453` defaults to `"es2015"` |
| `moduleDetection` defaults to `force` under node16..nodenext | already in 5.x; TS7 `core/compileroptions.go:67-76` | as in 5.9 | Kite already does this (`src/tsconfig.rs:488`) |
| `types` defaults to `[]`, with a `"*"` wildcard | 6.0, `f09a0e598a` | none (affects which `@types` load; check and speed only) | none. Kite does not read `types` |
| `esModuleInterop` and `allowSyntheticDefaultImports` default to true; `false` is deprecated | 6.0, `f450c1b80c` | none for ESM output | none |
| `useDefineForClassFields` defaults to `target >= ES2022` | unchanged; TS7 `core/compileroptions.go:166-175` | as in 5.9 | Kite refuses `false` (`src/tsconfig.rs:441-443`), which is still correct |

### 1b. Deprecated in 6.0, removed in 7.0 ([src])

6.0 deprecations: `v6.0.3:src/compiler/program.ts:4531-4562`. They are errors unless `"ignoreDeprecations": "6.0"`
(`:4434`). TS 7 removals: `tsc/internal/compiler/program.go:1160-1213`, under the comment "Removed in TS7"
(`Option '{0}' has been removed. Please remove it from your configuration`).

| Option | 6.0 | 7.x | Kite today |
|---|---|---|---|
| `baseUrl` | deprecated | removed; the message suggests `"paths": {"*": ["./*"]}` (`program.go:1162-1174`) | **reads and follows it** (`src/tsconfig.rs:492`, `src/build.rs:162-164`, README list) |
| `alwaysStrict: false` | deprecated | removed (`program.go:1198`) | honoured (`src/tsconfig.rs:477-481`) |
| `target: ES5` (ES3 already gone) | deprecated | removed (`program.go:1180`). The Go downleveler's floor is ES2016-level transforms (`tsc/internal/transformers/estransforms/definitions.go:41-42`) | refused (below ES2022) |
| `outFile` | deprecated | removed | refused (`src/tsconfig.rs:419`) |
| `module: amd/umd/system/none` | deprecated | removed (`program.go:1184-1192`) | refused (ESM only) |
| `moduleResolution: classic`, `node10` | deprecated | removed (`program.go:1194-1211`). In 7, an unset value resolves to bundler/node16/nodenext (`core/compileroptions.go:51-65`) | not read. Kite has its own resolver (`src/build.rs:93-175`) |
| `esModuleInterop: false`, `allowSyntheticDefaultImports: false` | deprecated | removed | not read |
| `downlevelIteration` | deprecated | removed | not read |
| `import ... assert {}` | deprecated (`1fd0c5389d`, `206ed1a00f`) | - | JSON imports are refused anyway |
| `module Foo {}` keyword for namespaces | deprecated (`16b933fb7b`) | - | refused as a namespace |

### 1c. Emit in the Go implementation ([src] unless marked)

- **Transform pipeline is a straight port.** `tsc/internal/compiler/emitter.go:129-191`: metadata, then type eraser
  (`tstransforms/typeeraser.go`), then import elision (only when `verbatimModuleSyntax` is off,
  `emitter.go:138,170-172`), then runtime syntax (enum, namespace, parameter properties,
  `tstransforms/runtimesyntax.go`), then legacy decorators, JSX, the ES downleveler, the module transform, and
  `useStrict` (`emitter.go:191`). Kite reproduces the same steps with oxc (`src/transpile.rs:422-493`).
- **`"use strict"`**: `estransforms/usestrict.go:30-49`. It is skipped for an ES module emitted as ESM and added
  otherwise. This is the same rule Kite implements (`src/transpile.rs:476-493`). Only the *default* moved (1a).
- **`export {}`**: I did not find Go-specific changes. [inf] Same as 5.9.
- **Downlevel table** (`estransforms/definitions.go:8-43`): ESNext runs only decorators and class fields.
  ES2021-ES2026 also run the `using` transform. "2023/2024/2026: no new downlevel syntax; 2025: only module syntax".
  So **ES2025 and ES2026 targets emit exactly what ES2022 does** for the syntax Kite accepts, and Kite's existing
  "`using`/`accessor` only at ESNext" refusal (`src/transpile.rs:186-203`) stays correct for 6/7.
  Decorators are lowered even at ESNext (`definitions.go:9,28`), which justifies Kite refusing them.
- **Import elision** still needs the checker-backed `EmitResolver` unless `verbatimModuleSyntax` is on
  (`emitter.go:141-146`). The behaviour is unchanged.
- **7.1 emit tweaks** (commits between v7.0.2 and v7.1-rc):
  - `09b1db0617` elides `import d, {} from "x"` to `import d from "x"` under `verbatimModuleSyntax`. Kite's
    `harness/ast-diff.mjs:39-41` already treats these as equal.
  - `9973e1c8b5` parenthesizes `new` callees. The AST diff ignores parentheses.
  - `f995d487a1` emits per-checker files in a deterministic order.
- **New syntax:**
  - ES2025 target (6.0, `ee09569714`) and ES2026 target and lib (7.1, `75e50a46dd`).
  - `#/` subpath imports (6.0, `3b9acae97c`).
  - **source-phase imports `import source x from "..."`** (7.1, `2f9fd09a10`).
  - `import defer` (5.9; Kite's harness already distinguishes it, `harness/build-parity.sh:43`).
- **New config surface in 7.x:**
  - `contentMappers`: external JSON-RPC processes that map non-TS files to TS
    (`tsc/internal/tsoptions/contentmappers.go`, `packages/typescript/schemas/contentmapper.schema.json`).
  - `--disableDynamicImportExtensionRewriting` (7.1, `b5f1effdc2`), related to `rewriteRelativeImportExtensions`.
  - `--checkers`, `--builders`, `--singleThreaded` (section 2).
  - `stableTypeOrdering` (6.0 `0208948c95`; default true in 7, `tsoptions/declarations_generated.go:531-535`).
- `tsc/CHANGES.md` (the official Strada-to-Corsa difference list) covers only JS-file checking, JSDoc, and `.d.ts`
  emitted *from .js input*, plus parser AST shape (UTF-8 positions, no `OmittedExpression`, the shorthand
  `EqualsToken`). **It lists no JS-emit difference for .ts input.** [inf] Kite's syntax-tree promise should carry over
  from 5.9 to 7 for the erasable subset, apart from the default changes in 1a. This has to be proven by running the
  harness against 6.0.3 and 7.x.

### 1d. A parity bug found while reading (present against 5.9.3 too)

`export * as ns from "x"` is **rewritten by tsc** into `import * as ns_1 from "x"; export { ns_1 as ns };` whenever the
raw `module` option is unset or is `es2015`/`es6`. Evidence:
- `v5.9.3:src/compiler/transformers/module/esnextAnd2015.ts:333-336`:
  `compilerOptions.module !== undefined && compilerOptions.module > ModuleKind.ES2015`.
- The same rule in Go: `tsc/internal/transformers/moduletransforms/esmodule.go:207` (`Module > ES2015`, raw field).

Kite accepts both configurations (`src/tsconfig.rs:453` defaults to `es2015`; `:459` accepts `es2015`/`es6`) and
passes the statement through unchanged (`src/transpile.rs:431` transforms as esnext). The only fixture using
`export * as` sets `module` ESNext or NodeNext (`tests/fixtures/typescript/verbatim/src/values.ts:3`), so CI does
not catch this. [inf, not run] Fix: refuse `export * as` when `module` is unset/es2015/es6, or lower it the same
way. This matters more under 6/7, where leaving `module` unset is normal because it is derived from target.

### 1e. Harness consequence: TS 7 has no classic JS API ([src])

`harness/ast-diff.mjs:16` does `require("typescript")` and uses `createSourceFile`, `SyntaxKind` and `forEachChild`.
In 7.x the `typescript` package's `"."` export is only `./lib/version.cjs`, which exports `version` and
`versionMajorMinor` (`packages/typescript/package.json` exports; `packages/typescript/lib/version.cjs`). The AST lives
in `typescript/ast`, and parsing goes through an IPC client to the Go binary
(`packages/typescript/src/api/sync/api.ts:865-916` `createSourceFile`; `:987-1058` `transpileModule` and
`transpileDeclaration`). The published name is still `typescript`, with per-platform binaries as optional
dependencies `@typescript/typescript-<os>-<arch>` (`Herebyfile.mjs:2310, 2502-2505, 2796`).

To compare against tsc 7, the harness can either keep a 6.x parser for the differ (e.g. an aliased
`typescript6@npm:typescript@6.0.3`), or port `ast-diff.mjs` to the new `typescript/ast` API (its node shapes differ,
per `tsc/CHANGES.md` "Parser"). The first is a one-line change.

Side note for Kite's package-manager lane: installing `typescript@7` depends on correct `os`/`cpu` filtering of
optional dependencies.

### 1f. Work lists

**"TS 6 parity" (all S unless noted):**
1. `alwaysStrict` defaults to true, independent of `strict` (`src/tsconfig.rs:477-481`).
2. `rootDir` defaults to the config folder (`src/tsconfig.rs:519`; `src/build.rs:325-329` keeps `common_dir` only for
   the no-config case). The existing "not under rootDir" refusal (`src/build.rs:332-337`) then matches tsc 6's
   `File is not under rootDir` error.
3. An unset `target` means ES2025 and is accepted. Add `es2025` to the accepted list (`src/tsconfig.rs:447-452`).
4. Treat `module` as "raw unset" separately from es2015 (`src/tsconfig.rs:453`), and fix 1d.
5. Honour `ignoreDeprecations: "6.0"`. Otherwise refuse, or match tsc's behaviour, for deprecated options Kite reads:
   `baseUrl` and `alwaysStrict: false`. [inf] tsc 6 still emits despite option errors unless `noEmitOnError` is set,
   so the parity choice is "emit as 6.0 does and warn".
6. Run the harness against `typescript@6.0.3` as a second pinned version (`harness/build-parity.sh:12`). Add
   fixtures with no `rootDir`, no `target`, no `strict` + script files, and `export * as` under default `module`.

**"TS 7 parity":**
1. Everything above, with `target` unset meaning ES2025 (7.0) or ES2026 (7.1). Add `es2026` (`src/tsconfig.rs:448`).
2. Removed options become refusals, since tsc 7 reports them as errors: `baseUrl` (stop resolving through it,
   `src/build.rs:162-164`), `alwaysStrict: false`, `moduleResolution: node10/classic`, `esModuleInterop: false`,
   `downlevelIteration`.
3. Refuse `contentMappers` (or any unknown top-level key that changes inputs) and `import source` (7.1) until they
   are proven.
4. Keep a 6.x parser in the harness for the AST diff (1e). Pin the 7.x version in CI; the platform binaries
   download per OS.
5. `--disableDynamicImportExtensionRewriting` only matters once `rewriteRelativeImportExtensions` is supported
   (still refused, `src/tsconfig.rs:423`).

**One version or select by installed version?** Select by the project's installed major, read from
`node_modules/typescript/package.json`. When none is installed, use the newest supported major, and refuse majors
Kite has not been tested against. Reasons:
- The emit *transforms* for the accepted subset are the same across 5.9/6/7 ([inf] from 1c).
- What differs is a small, enumerable table of defaults and removals (rows in 1a and 1b), maybe 40 lines in
  `src/tsconfig.rs`.
- Pinning to 7 silently moves output files for every 5.9 project without `rootDir` (`dist/x.js` -> `dist/src/x.js`).
  Pinning to 5.9 does the reverse for new projects.

The parity promise is "what *your* tsc writes", so it should follow *your* tsc. The harness then runs each
fixture × {5.9.3, 6.0.3, 7.x}.

## 2. How fast is TS 7's transpile-only path?

**What exists ([src]):**
- `--noCheck` exists in 7 (`tsc/internal/tsoptions/declarations_generated.go:170-175`, "Disable full type checking
  (only critical parse and emit errors will be reported)").
- `--singleThreaded`, `--checkers` (default "4 unless singleThreaded", `:216-234`) and `--builders` for `--build`
  (default 4, `:1103-1107`).
- Single-file `transpileModule`/`transpileDeclaration` were ported (`tsc/internal/transpile/transpile.go:76-110`,
  commit `bbf7371f50`, 2026-08-10). They are exposed only through the IPC API (`tsc/internal/api/session.go:955-962`),
  not as a CLI mode.

**How it is parallelised ([src]):**
- File loading/parsing fans out goroutines with an unlimited work group (`core/workgroup.go:21-36`;
  `compiler/fileloader.go:187,370`).
- Emit transforms run one task per checker group, in a fixed order (`compiler/program.go:2142-2170`), because
  transforms can query the checker. Printing is queued as separate tasks, with a `sync.Pool` of writers
  (`program.go:2083-2087`).
- With `verbatimModuleSyntax` and isolated modules, the reference resolver is binder-only (`emitter.go:141-146`), so
  emit needs no checker. Without it, import elision uses the checker-backed resolver.
- A default PGO profile was added in 7.1 (`#64986`).
- **Emit-only work still parses the whole program**: default `lib` `.d.ts` files, `@types` (fewer under 6/7's
  `types: []`), and every imported declaration file. Kite parses only the project's own sources.

**Published numbers ([notes], search snippets only):**
- The 7.0 RC/release posts say 7.0 is "often about 10 times faster than 6.0". Secondary coverage says 8-12x.
- These are **full type-checking builds**. I found **no published emit-only (`--noCheck`) numbers** from the
  TypeScript team. The repo has no benchmark docs (no `*.md` beyond `tsc/CHANGES.md`); the perf commits
  (`git log --since=2025-10-01 | grep perf`) are about the checker, LSP, API and scanner.

**What closes the gap ([inf], not measured):**
- Kite's 27 ms vs 1.7 s comes from: (a) Node startup plus loading and JIT-ing ~9 MB of `typescript.js` (a
  few hundred ms); (b) single-threaded parse/bind of sources *plus* lib/@types; (c) emit.
- Go removes (a) and parallelises (b). A ~10x across-the-board speedup would put tsc 7 `--noCheck` around
  **150-250 ms** on that 232-file project; less with `types: []`.
- That still leaves Kite roughly **5-10x faster**. The absolute gap shrinks from ~1.7 s to ~0.1-0.2 s, which
  matters little in a Docker layer or CI step.
- The owner should measure `npx tsc@7 -p . --noCheck` on the same project before restating the README number. The
  current comparison is against a JS `tsc` most users will soon not run.

## 3. What TS 7 offers that a transpile-only tool cannot, and what is left for Kite

| TS 7 capability | Source | Sensible parity-preserving addition to `kite build`? |
|---|---|---|
| Type checking | - | No (out of scope by design) |
| **Declaration emit with `isolatedDeclarations`** | option at `tsoptions/declarations_generated.go:439-443`; single-file `TranspileDeclaration` forces `IsolatedDeclarations=true` (`transpile/transpile.go:96-110`) | **Yes, the best addition.** With `isolatedDeclarations: true`, every `.d.ts` follows from one file's syntax, so it is checkable by the same AST diff. oxc already ships `oxc_isolated_declarations` (inventory). Removes the need for `--skip-declarations` (`src/tsconfig.rs:412-417`) for libraries. Refuse when `isolatedDeclarations` is off. Effort M-L |
| Project references / `--build` (`--builders` parallel) | `declarations_generated.go:1060-1107` | Possible after the d.ts row: build referenced projects in dependency order, output-for-output. `composite` is refused today (`src/tsconfig.rs:412`). Effort L. Monorepo users would care, and the README roadmap lacks workspaces anyway |
| Incremental `.tsbuildinfo` | `IsIncremental`, `core/compileroptions.go:162`; parallel signature computation `cf567eb670` | No to writing `.tsbuildinfo` (internal format; writing a different one breaks parity). Kite already rewrites no unchanged files, and recompiling 232 files takes 27 ms. A content-hash skip cache is optional and low value |
| Watch | `-w`, `declarations_generated.go:37-44` | Cheap UX add (`kite build --watch`); no parity risk. Low priority, since the owner's use is Docker/CI |
| API (sync/async IPC, AST, `transpileModule`) and LSP | `packages/typescript/src/api/sync/api.ts` | No. Nothing to mirror |
| `rewriteRelativeImportExtensions` (5.7+, refined in 7.1) | `b5f1effdc2` | **Yes, moderate value.** Projects that run `.ts` directly under Node (section 4) write `import "./x.ts"` and rely on this to build. Static specifiers are a simple rewrite. Dynamic `import()` needs tsc's helper shim. Refused today (`src/tsconfig.rs:423`) |

## 4. Type stripping as the new baseline

**Node ([notes], `nodejs.org/download/release/v25.9.0/docs/api/typescript.html`):**
- Type stripping was added in v22.6.0 and `--experimental-transform-types` in v22.7.0.
- **Enabled by default in v23.6.0 and v22.18.0.** No warning from v24.3.0/v22.18.0. **Stable in v25.2.0.**
- Node ignores `tsconfig.json`, requires explicit `.ts` extensions, does not run `.tsx`, and refuses files under
  `node_modules`.
- It errors on enums, namespaces with runtime code, parameter properties and import aliases unless
  `--experimental-transform-types` is passed. Decorators are a parser error.
- "Since inline types are replaced by whitespace, source maps are unnecessary."
- amaro's repo now tests Node 26 (`9a153f39`). I did not verify Node 26's own docs.

**"Erasable syntax only" ([src]):** `erasableSyntaxOnly` is a *checker* option, so `--noCheck` does not enforce it.
In TS 7 it errors on:
- parameter properties (`checker/checker.go:2749-2751`);
- non-ambient enums, `const enum` included (`:5207`);
- *instantiated* namespaces only (`:5303-5305`);
- every non-ambient `import =` (`:5661`);
- `export =` (`:5802`);
- angle-bracket assertions `<T>x` (`:12570`).

Decorators are not on the list.

**amaro ([src]):**
- **Strip mode** replaces type syntax with whitespace, so positions are preserved and no map is needed (`README.md`
  "Stack traces are preserved").
- **Transform mode** generated JS for enums and parameter properties and needed `--enable-source-maps`
  (`v1.3.0:README.md:55-80`).
- **Transform mode was deleted on main after v1.3.0**: `5fbc12b4` "feat!: remove TypeScript transform mode"
  (2026-10-30, unreleased), which removed `crates/amaro/src/transform.rs` and `src/transform-loader.ts`. amaro is
  now strip-only. It also rejects even type-only `import type x = require()`, as `erasableSyntaxOnly` does
  (`README.md`; `f8cf8bb5`).
- [inf] This suggests Node's own transform-types flag is on its way out. I found no Node release note confirming it.

amaro release themes, 2026:
- Switch engine to **"SWC Next"** (`swc_next_type_strip` =0.9.1, `crates/amaro/Cargo.toml:39-42`; `81d853f9`,
  `acd69aeb`).
- `module.registerHooks` loaders (v1.3.0).
- Perf: 16 MiB initial wasm memory (`9c9475f5`); skipping the deprecated-`module` re-parse (`2ea0581d`, `96046d13`).
- Diagnostics: BOM handling, source-order errors, a fix hint for angle-bracket assertions (`2a78e61b`).
- Otherwise steady swc bumps (CHANGELOG 1.1.x-1.3.0).

**ts-blank-space ([src]):**
- About 840 lines of JS (`src/index.ts`) over the Strada parser.
- Unsupported: enums, instantiated namespaces, non-ambient `module`, `import =`, `export =`, parameter properties,
  legacy decorators (`docs/unsupported_syntax.md`).
- Recommends `erasableSyntaxOnly` and `verbatimModuleSyntax`. Does *not* add `export {}` (`README.md` "Ensuring ESM
  output").
- Depends on `typescript` "5.1.6 - 6.0.x" (`package.json`). [inf] It **cannot move to TS 7** without a new parser,
  since 7 has no in-process JS API (1e).

ts-blank-space release themes:
- v0.7.0 (2026-01): `.mts` support.
- v0.8.0 (2026-03): TypeScript 6.0 (`bfc7349`).
- v0.9.0 (2026-05): errors for problematic type assertions (`453c280`).
- v0.10.x: sync loader via `Module.registerHooks` (`c1b8cf2`).
- Since then **mostly ASI-hazard fixes** (`f72e02c`, `ba04b4e`, `cb639a8`, `28f658f`, Oct-Nov 2026) and trusted npm
  publishing (`7147153`).
- Its own perf table is dated 2024 (`perf/README.md`): "only 4 times slower than a native multi-threaded transformer".

**How Kite's refusals line up** (Kite: `src/transpile.rs:146-203`, `src/tsconfig.rs:418-469`):

| Construct | `erasableSyntaxOnly` | Node strip / amaro | ts-blank-space | Kite |
|---|---|---|---|---|
| enum / const enum | error | error | error | refuse (same) |
| instantiated namespace | error | error | error | refuse (same) |
| **type-only namespace** (`namespace N { export type T = 1 }`) | **allowed** | allowed | allowed | **refuses** (`transpile.rs:152-155` refuses any non-`declare` namespace). Kite is stricter than needed; tsc erases it |
| parameter properties | error | error | error | **compiles** (Kite is more permissive; matches tsc) |
| `import =` / `export =` | error | error | error | refuse (same) |
| `<T>x` assertion | error | error (amaro) | partly | compiles (more permissive; tsc emits the same) |
| decorators | allowed | parser error | legacy ones refused | refuse (justified: tsc lowers them even at ESNext) |
| JSON import, export of `declare`d name, `using`/`accessor` below ESNext, JSX, `.cts` | n/a | n/a | n/a | refuse (emit-shape reasons, not erasability) |

Kite's accepted set ≈ erasable ∪ {parameter properties, angle-bracket assertions} − {type-only namespaces,
decorators, low-target `using`/`accessor`, JSON}. A cheap win is accepting non-instantiated namespaces (and
`import A = N.T` inside them, which tsc erases).

**Would a "blank-space" output mode be meaningful?** Yes, as an opt-in (`kite build --preserve-positions`), and it can
stay inside the parity promise:
- Kite's parity check is a syntax-tree diff that ignores layout (`harness/ast-diff.mjs:1-8`). Under
  `verbatimModuleSyntax` and with no parameter properties, blanking type spans gives the same tree as tsc.
- The two additions tsc makes do not shift positions. `export {}` is appended at the end. `"use strict";` can be
  prefixed on line 1, which shifts only line-1 columns.
- Benefits: exact line/column stack traces with no maps. That fixes the README's "mappings are coarser" gap
  (`README.md`, Known gaps). It also skips oxc codegen.
- Cost and risk: ASI hazards. ts-blank-space is still shipping ASI fixes two years in, so this is M effort with a
  long tail.
- Refuse the mode when `verbatimModuleSyntax` is off (import elision deletes whole statements, which is fine to
  blank, but needs care) or when the file has parameter properties.

## 5. Applicability (kite build only)

No baseline report (`00-kite-baseline.md`) existed when this was written. Kite citations are from source.

| # | Idea | Where in the rival | Kite today | Benefit (path, size) | Effort | Parity risk |
|---|---|---|---|---|---|---|
| 1 | Select defaults by the installed TS major (5.9 / 6 / 7 table) | 1a, 1b above | fixed 5.9 defaults, `src/tsconfig.rs:441-519` | build: correctness for every 6/7 project (output paths, `"use strict"`, no-target refusals) | S-M | none (raises parity) |
| 2 | `alwaysStrict` default true (6+) | `v6.0.3 utilities.ts` computedOptions; TS7 `program.go:1198` | `src/tsconfig.rs:477-481` | build: emit correctness for scripts | S | none |
| 3 | `rootDir` = config folder (6+) | `v6.0.3 emitter.ts:649-653`; `outputpaths/commonsourcedirectory.go:28-33` | `src/build.rs:325-329`, `src/tsconfig.rs:519` | build: file layout parity | S | none |
| 4 | Accept unset `target` and `es2025`/`es2026` | `core/options_generated.go:801`; `estransforms/definitions.go:11-15` | refused, `src/tsconfig.rs:447-452` | build: fewer refusals | S | none |
| 5 | Fix `export * as` under unset/es2015 `module` | `esnextAnd2015.ts:333-336` (5.9); `esmodule.go:207` (7) | not lowered or refused, `src/transpile.rs:431` | build: correctness bug today | S | none (fixes one) |
| 6 | Harness: 6.0.3 and 7.x pins; keep a 6.x parser for `ast-diff.mjs` | `packages/typescript/package.json` exports | 5.9.3 only, `harness/build-parity.sh:12`, `ast-diff.mjs:16` | proof for 1-5 | S | none |
| 7 | Accept type-only namespaces | `checker.go:5303`; ts-blank-space `docs/unsupported_syntax.md` | refused, `src/transpile.rs:152-155` | build: fewer refusals | S | none |
| 8 | Declaration emit for `isolatedDeclarations` projects (oxc), AST-diffed against tsc | `transpile/transpile.go:96-110` | refused without `--skip-declarations`, `src/tsconfig.rs:412-417` | build: libraries can drop tsc from the build step | M-L | none if diffed; refuse otherwise |
| 9 | `rewriteRelativeImportExtensions` (static specifiers first) | 7.1 `b5f1effdc2` | refused, `src/tsconfig.rs:423` | build: Node-native-TS projects | M | none if the helper shape matches |
| 10 | Opt-in blank-space output | ts-blank-space `src/index.ts`; amaro strip | oxc codegen, `src/transpile.rs:439-453` | build: exact stack traces, no maps | M | opt-in; AST-equal under the stated limits |
| 11 | Project references / `--build` | `declarations_generated.go:1060-1107` | `composite` refused | build: monorepos | L | none, after #8 |
| 12 | `--watch` | `declarations_generated.go:37` | none | dev UX | S-M | none |

**Feature gaps this exposes (ranked by likely user impact):**
1. TS 6/7 defaults. Today a fresh `tsc --init`-style 6/7 project is refused (no `target`) or, worse, built to
   different paths than its tsc writes.
2. Declaration files (`isolatedDeclarations`).
3. `rewriteRelativeImportExtensions` and `.ts`-extension imports for projects that also run under Node strip mode.
4. `#/` subpath imports and package-name imports into workspace packages (resolver, `src/build.rs:126-175`; README
   known gap).
5. Project references.

**How the ground is shifting.**
- **tsc 7 closes most of the *absolute* speed gap.** Inferred: from ~1.7 s to a few hundred ms on the README's
  project, with Kite still several times faster. "27 ms vs 1.7 s" will soon read as a comparison with an obsolete
  compiler.
- **Node runs erasable TypeScript natively and is going strip-only.** Stable since v25.2; amaro dropped transform
  mode on main. So for applications, "no build at all" is a growing alternative, and the syntax Kite refuses is
  exactly what the ecosystem is being told to stop writing. That last part helps Kite.

Where a small Rust transpiler still has an edge:
- It **is not a per-platform Go binary plus a JS shim** in `devDependencies` (binary size not verified here). It is
  already present when the package manager is Kite.
- It **parses only the project's sources**, not `lib`/`@types`.
- It **can promise "exactly what your tsc writes"** across 5.9, 6 and 7 because the transforms for the erasable
  subset have not changed. Only the defaults have.
- It **can produce outputs Node strip mode cannot**: compiled `dist/` for publishing, parameter properties,
  `export {}` and `"use strict"` fidelity, and, if built, isolated `.d.ts`.

The case for `kite build` is shifting from "faster tsc" to "the publish-ready build step with zero extra install,
provably identical to your tsc". That only holds if it tracks the user's tsc version (#1-#6) and adds declarations
(#8).
