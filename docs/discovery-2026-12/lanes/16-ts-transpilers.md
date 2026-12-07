# 16 - TypeScript transpilers: oxc, swc, esbuild (lane: `kite build`)

Date: 2026-12-07. Clones: oxc `16e667fd9` (2026-12-07, tags up to `crates_v0.161.0` of 2026-11-30), swc
`0d9e9a7e25` (2026-12-07, v1.16.30), esbuild `f6058f83` (2026-08-09, v0.28.2). Paths are relative to each
clone root. Kite paths are `kite:src/...`. No baseline report (`00-kite-baseline.md`) existed when this was
written, so every Kite claim below was checked against Kite's source.

Labels: **[src]** verified in source, **[notes]** from release notes, changelogs or docs, **[inf]** inferred.

---

## 0. Kite's baseline (what is being compared)

- **Pipeline per file** (`kite:src/transpile.rs:376-500`): `Allocator::default()` (a new arena for every file,
  `transpile.rs:390`), `Parser::new(..).parse()`, a refusal `Visit` pass (`Scan`, `transpile.rs:145-241`),
  `settle_empty_module_statements` (`:268-291`), `SemanticBuilder::new().build()` (`:423`), the declared-export
  check (`:295-325`), `Transformer` built from `TransformOptions::from_target("esnext")` with only
  `only_remove_type_imports` set (`:431-433`), `Codegen` with 4-space indent and an optional source map
  (`:439-453`). After printing, Kite appends `export {};` or inserts `"use strict";` and shifts the mappings by
  one `;` (`:469-493`). It re-serialises the map: `to_json_string()`, then a parse with `serde_json`, to get
  `names`/`mappings` (`:455-466`). `finish()` then builds the map JSON again in tsc's field order (`:89-116`).
- **Project driver** (`kite:src/build.rs:231-376`): works in *rounds*. Each round reads and transpiles every
  newly found file in parallel with `pool::map` (`build.rs:247`), resolves the specifiers it found, and puts
  the new files in the next round (`:278-298`). Every `pool::map` call spawns a fresh set of scoped threads
  (`kite:src/pool.rs:19-45`), so each round is a barrier. `finish()` (map JSON, sourceMappingURL) runs
  **sequentially** (`build.rs:331-351`). Writes run in parallel through `write_if_changed`, which reads the
  existing file in full and compares bytes (`build.rs:203-212, 352-362`). Nothing is written until every file
  has compiled (refusal is atomic).
- **tsconfig** (`kite:src/tsconfig.rs:381-545`): refuses `declaration`/`composite` without
  `--skip-declarations` (`:412-417`), plus `outFile`, `allowJs`, `emitBOM`, `rewriteRelativeImportExtensions`
  (`:418-430`), `sourceRoot`, `mapRoot`, `importsNotUsedAsValues`, `preserveValueImports` (`:431-440`),
  `useDefineForClassFields: false` (`:441-443`), a `newLine` other than LF (`:444-446`), a target below ES2022
  (`:447-452`), `module` Preserve (`:455-458`) and non-ESM `module` (`:459-463`). It also requires
  `isolatedModules` or `verbatimModuleSyntax` (`:464-469`). Defaults follow tsc 5.x: `target` defaults to
  `es5` (`:447`), `module` to `es2015` (`:453`), and `alwaysStrict` follows `strict`, which defaults to false
  (`:477-481`). `references`, `jsx`, `experimentalDecorators`, `declarationMap`, `incremental` and
  `preserveConstEnums` are not read at all (grep of `tsconfig.rs`/`build.rs`).
- **Parity harness**: `kite:harness/build-parity.sh` builds each fixture with tsc 5.9.3 and with Kite, then
  compares the JS by syntax tree (`kite:harness/ast-diff.mjs`). Identifiers, `var/let/const`, child counts and
  order must all match, so helper names and temp-variable names matter. Maps are compared only on
  `version/file/sourceRoot/sources/typeof mappings/sourcesContent` (`build-parity.sh:68-78`), never on mapping
  content.
- In tsc terms Kite accepts **`erasableSyntaxOnly` plus parameter properties** and nothing else. [inf]

---

## 1. Pipelines compared (parse -> transform -> print)

| | Parse | Transform | Print | Unit of parallelism |
|---|---|---|---|---|
| **Kite** | oxc parser, new arena per file | refusal visitor, oxc semantic, oxc TS transform only | oxc codegen, then text patches | file, in barrier-separated rounds |
| **oxc** (as a library) | `Parser::new(&alloc, src, ty)` (`crates/oxc_parser/src/lib.rs:336`) | `Transformer::build_with_scoping` (`crates/oxc_transformer/src/lib.rs:132`). TS, JSX, legacy decorators, ES2015-ES2022/ES2026 lowering (`crates/oxc_transformer/src/es20*`) | `Codegen` with an optional `SourcemapBuilder` (`crates/oxc_codegen/src/sourcemap_builder.rs`) | the caller's choice. oxc's own CLIs use rayon plus an `AllocatorPool` (`apps/oxfmt/src/cli/service.rs:46,62`; `crates/oxc_linter/src/service/runtime.rs:498,1294`) [src] |
| **swc** | `swc_ecma_parser` | `swc_ecma_transforms_typescript` (strip, enum, namespace, `import =` modes) plus `resolver`/`hygiene`/`fixer` passes. A separate **fast strip** (`crates/swc_ts_fast_strip`) blanks types in the source text | `swc_ecma_codegen` | CLI: one `par_iter` task per file that reads, transforms and writes (`crates/swc_cli_impl/src/commands/compile.rs:900-907`) [src] |
| **esbuild** | TS is parsed inside the JS parser (`internal/js_parser/ts_parser.go`) | lowering is mixed into the parse/visit passes. Per-file AST cache for rebuilds (`internal/cache/cache_ast.go:139-170`) | `internal/js_printer` | goroutine per file (`internal/bundler/bundler.go:3278`), goroutine per chunk in the linker (`internal/linker/linker.go:659`) [src] |

The key design difference: **oxc, swc and esbuild aim for runtime-equivalent output. Kite aims for tsc's
syntax tree.** None of the three measures its output against tsc's emitted JavaScript (details in §2.3), so
any construct Kite takes from them has to be proven with Kite's own harness.

---

## 2. Question 1 and 2: oxc 0.158 -> 0.161, and lifting Kite's refusals with oxc

### 2.1 What changed, 0.158 -> 0.161 (and since mid-2026)

Releases are weekly: 0.158.0 on 2026-11-09, 0.159.0 on 11-16, 0.160.0 on 11-23, 0.161.0 on 11-30
(`git tag`). [src]

**Breaking changes (umbrella `crates/CHANGELOG.md:49-56, 178-185`)** [notes]
- 0.161: object methods split into `ObjectMethodProperty` (#29951). Source-phase imports recorded as source
  bindings in module records (#30295). BigInt literals get exact values in a separate lane (#30199).
- 0.160: `base` field removed from `NumericLiteral`/`BigIntLiteral` (#29919). `NumberBase`/`BigintBase` removed.
  `NamedSource`/`SourceCode` changes in diagnostics.
- Not in the BREAKING section, but breaking in commit `44f34d2e5` ("refactor(ast)!: make computed property keys
  explicit", #29907): `computed: bool` removed from `ObjectProperty`, `MethodDefinition`,
  `PropertyDefinition`, `AccessorProperty` and others, replaced by `PropertyKey::Static*` variants and
  `key.is_computed()`. [src, commit message]

**Impact on Kite: very likely none at compile time.** Kite's visitor overrides
(`visit_ts_global_declaration`, `visit_export_from_declaration`, `visit_ts_import_type`,
`visit_accessor_property`, `visit_import_meta`, ...) all still exist at `crates_v0.161.0`
(`crates/oxc_ast_visit/src/generated/visit.rs:164,570,630,1098,1128`), and `build_with_scoping` is unchanged
(`crates/oxc_transformer/src/lib.rs:132`) [src]. Kite never touches numeric `base`, `computed`, object
methods or module-record source bindings (`kite:src/transpile.rs:13-24` imports). [inf] The `oxc_sourcemap`
v11 bump (`9401bd84b`, 2026-12-01) lands *after* 0.161, so it is not part of this upgrade. [src]

**Behaviour changes that could move parity (re-run `build-parity.sh` after the upgrade):** [notes]
- Transformer TS fixes: "keep TypeScript assign semantics for preserved classes" (#29930), "preserve computed
  key context" (#30148), "don't evaluate keys of `declare` fields with removeClassFieldsWithoutInitializer"
  (#30272) (`crates/oxc_transformer/CHANGELOG.md:7-71`). Most affect `useDefineForClassFields: false` or
  decorator paths that Kite refuses. Low risk. [inf]
- Parser: about 40 correctness fixes in 0.161 (`crates/CHANGELOG.md:76-123`), several of which now *reject*
  code that was accepted (decorators on non-class exports, `abstract`/`declare` on decorated JS classes, and
  others). "Treat `import x = require()` as module syntax" (#29908, 0.160) affects module detection, but Kite
  refuses `import =` anyway.
- Codegen: "Map a call with a generated callee at the call's span" (#30204). 0.159 adds "Print label names
  from scoping" (#29613), which only applies when codegen is given `Scoping`; Kite does not pass it
  (`kite:src/transpile.rs:450-453`).
- isolated_declarations: "retain types used by exported ambient variables" (#28996), "preserve const literal
  initializers through parentheses" (#29041).

**Free speed-ups from upgrading** [notes]
- 0.159 parser/lexer: about 45 perf commits: copyable checkpoints, fewer arena reallocations, buffered lists,
  less speculation on arrows and type arguments (`crates/oxc_parser/CHANGELOG.md:102-160`).
- 0.160 parser: tokens dispatched through finishing handlers, comments read once, a cover grammar for `(...)`
  (`crates/CHANGELOG.md:270-296`). Semantic: the `Scoping` arena is sized from counts (#29809).
- 0.161: SIMD128 lexer paths (wasm only, irrelevant to Kite). AVX2/Neon `classify` instruction trims (#30110-30114).
- Codegen source map speed-ups landed in 0.158 (SWAR line scanning, #28939/#28400), so Kite already has them.

**Themes over the last 6 months** (git log of the five crates since 2026-06; 524 commits since 2026-09-07
alone) [src]:
- *Features*: legacy-decorator correctness (about 15 transformer commits), standard decorators **groundwork
  only** (runtime helpers `22e4d0b36`, compat data `37ec2e29d` and conformance tests `76818e679`, all
  2026-11-19, but no lowering yet). AST cleanups (explicit computed keys, `ExportFromDeclaration`,
  `ClassHeritage`), allocator parent chunks (#29903).
- *Performance*: parser and lexer (Boshen's series), codegen source maps, SIMD.
- *Source map accuracy*: "keep one mapping per generated position" (#28844), "map call-chain punctuation for
  correct V8 stack columns" (#22789), "leave closing braces of generated blocks unmapped" (`bbe1817d8`,
  2026-12-03).
- *Security*: nothing transpiler-specific.

### 2.2 How oxc's conformance numbers should (and should not) be read

- `tasks/coverage/snapshots/transformer_typescript.snap:1-5`: "Positive Passed: 10030/10050 (99.80%)" over
  TypeScript's test cases. **This is an idempotency test, not a tsc comparison.** `run_transformer`
  transforms, prints, reparses the output as JS, transforms and prints again, and checks the two prints are
  equal (`tasks/coverage/src/tools.rs:558-588`). It runs `TransformOptions::enable_all()` (`tools.rs:261-271`).
  `codegen_typescript.snap` (100%) is the same kind of round-trip test. [src]
- `tasks/transform_conformance` compares against **Babel's** fixtures and oxc's own expected outputs
  (`tasks/transform_conformance/README.md:1-12`). Current totals: oxc fixtures 375/495, Babel 758/1231
  (`snapshots/oxc.snap.md:3`, `snapshots/babel.snap.md:3`). [src]
- The legacy-decorator tests are copied from TypeScript, but **their expected outputs are regenerated by
  oxc**. The script says so: "our implementation is based on Babel, so the output is largely different, and
  we should only pay attention to the transform result that is handled by legacy decorator"
  (`tasks/transform_conformance/tests/legacy-decorators/test/fixtures/update-fixtures.js:1-8`). That suite
  passes 44/124 (`snapshots/oxc.snap.md:214`). Most failures are scope/symbol bookkeeping mismatches, not
  output mismatches (`oxc.snap.md:215-300`). [src]
- The **only** comparison against tsc baselines is `transpile.snap`: TypeScript's `tests/cases/transpile`
  cases that have `declaration` set, run through **isolated declarations** (20/21, the one mismatch being
  `declarationBasicSyntax.ts`; `tasks/coverage/snapshots/transpile.snap:1-6`;
  `tasks/coverage/src/typescript/transpile_runner.rs:1-50`). That covers `.d.ts`, not JS. [src]
- oxc's TypeScript test data path is `typescript/tsc/testdata/...` (`tasks/coverage/src/typescript/mod.rs:20-21`),
  the layout of the Go-based TypeScript 7 repository, so oxc tracks TS 7's tests. [src]

**Consequence for Kite:** no oxc number tells you how often oxc's output has tsc's syntax tree for any
construct. Kite's own harness is the only parity evidence.

### 2.3 Per-construct verdicts

| Refused construct | Does oxc implement it? | Matches tsc's AST? | Verdict |
|---|---|---|---|
| **Enums** (non-const) | Yes, `crates/oxc_transformer/src/typescript/enum.rs` | **No.** oxc emits `var Foo = /*#__PURE__*/ function(Foo) { Foo[Foo["X"]=1]="X"; return Foo; }(Foo \|\| {})`. A `let` is used when exported or nested, `({})` when it is not redeclared, and a bare assignment for a merged redeclaration (`enum.rs:152-164, 241-320`). tsc emits `var Foo; (function (Foo) { ... })(Foo \|\| (Foo = {}));`. Different statement count, call shape and argument. It also requires `SemanticBuilder::with_enum_eval(true)` (`enum.rs:175-183`; `crates/oxc_semantic/src/builder.rs:248-253`), which Kite does not set (`kite:src/transpile.rs:423`). [src; tsc shape from tsc knowledge, inf] | **Supported with documented differences**: Babel/esbuild IIFE-with-return shape, `let` vs `var`, different argument. Not tsc's AST. |
| **Const enums** | `optimize_const_enums` inlines **same-file** uses and deletes the declaration (`typescript/options.rs` field docs; `enum.rs:33-60, 563-600`) | **No.** Under `isolatedModules`, tsc *keeps* const enum declarations (`ShouldPreserveConstEnums = PreserveConstEnums \|\| isolatedModules`, TypeScript `tsc/internal/core/compileroptions.go:106-108` [src, TS 7 Go port]). tsc's checker also inlines member uses across files, which a per-file tool cannot do. [inf] | **Not matchable** for cross-file uses. Same-file only with Kite-side lowering (see §8). |
| **Namespaces** | Yes, `typescript/namespace.rs` | **No.** oxc emits `let Foo; (function (_Foo) { const Bar = _Foo.Bar = 1; })(Foo \|\| (Foo = {}))` (`namespace.rs:36, 153-171`). tsc uses `var Foo;`, a parameter named `Foo` (`Foo_1` on clashes) and `Foo.Bar = 1;` with references rewritten. [src; tsc shape inf] swc's output is much closer to tsc's (`N.x = 40`, `(N \|\| (N = {}))`; swc `crates/swc_ecma_transforms_typescript/tests/lowering/class-properties/standard/enum-semantics/constants/output.js`). | **Supported with documented differences**: `let` vs `var`, renamed parameter, extra `const` local per export. |
| **Legacy decorators** (`experimentalDecorators`, `emitDecoratorMetadata`) | Yes, `crates/oxc_transformer/src/decorator/legacy/` | **No.** Calls `_decorate`/`_decorateParam` helpers, which by default are imported from `@oxc-project/runtime` or taken from `babelHelpers` (`decorator/legacy/mod.rs:1-36`; `common/helper_loader.rs:84-110`). Inline helpers are "not currently implemented" (`helper_loader.rs:85-94`). tsc inlines `var __decorate = (this && this.__decorate) \|\| function ...`, or imports `__decorate` from `tslib` under `importHelpers`. The maintainers say the output is "largely different" from TypeScript's (`update-fixtures.js:4-8`). [src] | **Supported with documented differences**: helper source and name. The decorate-call skeleton follows TypeScript's `legacyDecorators.ts` (`legacy/mod.rs:37-41`), so a Kite pass that swaps helper references for tsc's names *might* reach parity. Needs measuring. |
| **Standard (TC39) decorators** | **No lowering.** `DecoratorMode` is only `Preserve` or `Legacy` (`decorator/options.rs:50-60`); runtime helpers and compat data landed 2026-11-19 but the transform has not [src] | tsc lowers them with `__esDecorate`/`__runInitializers`. Preserving them is not tsc's output. [inf] | **Not supported** (work in progress upstream). |
| **JSX** (`react`, `react-jsx`, `react-jsxdev`) | Yes, `crates/oxc_transformer/src/jsx/jsx_impl.rs`, "based on @babel/plugin-transform-react-jsx" (`jsx_impl.rs:84-89`) | **Unmeasured.** Import names match tsc's convention (`jsx as _jsx`, `jsxs`, `Fragment as _Fragment` from `react/jsx-runtime`; classic mode `React.createElement(.., null, ..)`; `jsx_impl.rs:26-80`). oxc never compares against tsc's JSX baselines (§2.2). Dev mode adds `_jsxFileName` with an absolute path (`jsx_impl.rs:36-49`), and tsc's path handling may differ. [src; inf] | **Supported, parity unknown.** Probably the closest of the rewriting constructs. Test with fixtures. |
| **JSX `preserve` / `react-native`** | No transform needed: oxc parses TSX and codegen prints JSX [inf from parser/codegen JSX support] | Should match, since only types are erased. tsc writes `.jsx` for `preserve` and `.js` for `react-native`. [inf] | **Supported (type erasure only)**. Cheapest refusal to lift. |
| **CommonJS output** | **No.** `Module::CommonJS` only inserts `"use strict"` and lowers `export =`. The source says "Once we have a commonjs plugin, we can consider moving this logic there" (`typescript/module.rs:31-40`). There is no ESM-to-CJS pass in `crates/oxc_transformer/src` (grep). [src] | n/a | **Not supported.** |
| **`import x = N.y` (entity alias)** | Yes: `var x = N.y` (`typescript/module.rs:104-150`) | Probably the same as tsc's `var x = N.y;` [inf]. It is dropped when only used as a type (`module.rs:109-117`). | **Supports, likely matches**. Easy to verify. |
| **`import x = require("m")`** | Lowered to `const x = require("m")`. It errors only when `module` is `Esm` (`module.rs:152-171`), and Kite runs with the default `Module::Preserve` (`kite:src/transpile.rs:431`) | **No.** Under `module: node16/nodenext` with ESM output, tsc emits a `createRequire` shim. swc reproduces tsc's exact shim in its `NodeNext` mode: `import { createRequire as _createRequire } from "module"; const __require = _createRequire(import.meta.url);` (swc `crates/swc_ecma_transforms_typescript/src/config.rs:72-79`). [src] | **Not supported** for ESM output (oxc emits a bare `require`). Kite could write the three-statement shim itself. |
| **`export =`** | Lowered to `module.exports =`, an error in `Esm` mode (`module.rs:60-70`) | In ESM output tsc reports an error (TS1203). [inf] | Correct to keep refusing. |
| **Targets below ES2022** | Partly. ES2015 has **arrow functions only** (`crates/oxc_transformer/src/es2015/`); ES2016-ES2021 transforms exist; ES2022 class properties and static blocks (`es2022/`) | **No.** Helpers are Babel-style (`babelHelpers.x` or `@oxc-project/runtime` imports) where tsc inlines `__awaiter`, `__classPrivateFieldGet` and similar or uses `tslib`. Temp names follow Babel (`_x`, `_prop2`) where tsc uses `_a`, `_b` (see `tasks/transform_conformance/tests/legacy-decorators/test/fixtures/typescript/decoratedBlockScopedClass1/output.js`). No class, `let`, destructuring, spread, template or generator lowering for ES5. [src] | **Not supported** at tsc parity, and ES5/ES2015 not supported at all. |
| **`useDefineForClassFields: false`** | Yes, via `remove_class_fields_without_initializer` plus the `set_public_class_fields` assumption, documented as equivalent (`typescript/options.rs` doc on that field) | Unmeasured. Recent fixes in this area (#29911, #29930, #30148, #30272) show it is still settling. [notes] | **Supports, parity unknown.** |
| **`rewriteRelativeImportExtensions`** | `rewrite_import_extensions` (`typescript/rewrite_extensions.rs`) | **No.** It is Babel's plugin: it rewrites *any* specifier containing `/` or `\`, not only relative ones (`rewrite_extensions.rs:1-30`). `foo.d.ts` becomes `foo.d.js`, `.tsx` always becomes `.js` (`:38-45`), and there is no `__rewriteRelativeImportExtension` helper for non-literal `import()`. tsc rewrites only relative specifiers, skips `.d.ts`, and uses `.jsx` for `.tsx` under `jsx: preserve`. [src; tsc rules inf] | **Supported with differences.** Kite should implement the rule itself (§8). |

---

## 3. Question 3: declaration files

**oxc `isolated_declarations`** [src unless marked]
- API: `IsolatedDeclarations::new(&allocator, IsolatedDeclarationsOptions { strip_internal })
  .build(&program)` returns a `.d.ts` `Program` plus diagnostics (`crates/oxc_isolated_declarations/src/lib.rs:40-50, 92-102`).
  It needs only the parsed `Program`: no semantic pass, no type checker. The only option is
  `strip_internal` (`stripInternal`).
- What it requires of the source: TypeScript's `isolatedDeclarations` rules. Exported functions need explicit
  return types, exported variables explicit types, and so on (`README.md`, "Isolated Declarations Concept").
  It infers only what is locally obvious (literals, `as const`, simple expressions; `src/inferrer.rs`) and
  reports a diagnostic otherwise.
- How it is tested: insta snapshots of 66 local fixtures plus an imported Deno suite
  (`tests/mod.rs:1-60`, `tests/fixtures`, `tests/deno`). Against tsc there are only TypeScript's 21
  `transpile` cases with `declaration` set, 20 of which match (`transpile.snap:1-6`). The crate's guide says
  to "compare TypeScript declaration output with matching options" by hand (`AGENTS.md:7-9`). So coverage
  against tsc is thin.
- Activity: steady small fixes, roughly one to four per release (`CHANGELOG.md:7-120`): enum template
  initializers, accessor mutability, auto-accessor inference, ambient enums, readonly params.

**What `kite build` would need to emit `.d.ts`** (for projects with `isolatedDeclarations: true` plus
`declaration` or `composite`):
1. Accept `declaration`/`composite` only when `isolatedDeclarations` is true. Keep refusing otherwise; today
   the refusal is at `kite:src/tsconfig.rs:412-417`.
2. Enable the `isolated_declarations` feature of `oxc` (`crates/oxc/Cargo.toml` features list). Run
   `IsolatedDeclarations` on the **untransformed** program, i.e. before `Transformer::build_with_scoping`
   mutates it (`kite:src/transpile.rs:433`), in the same arena. Refuse on any diagnostic: tsc itself would
   error in those cases.
3. Print with `Codegen`, keeping JSDoc comments unless `removeComments` is set (oxc's own runner keeps them
   with `CommentOptions { jsdoc: true, .. }`, `transpile_runner.rs:150-158`). Write `x.d.ts` / `x.d.mts` under
   `declarationDir ?? outDir`. Honour `stripInternal`, and `declarationMap` via the codegen source map.
4. Also emit `.d.ts` for files tsc emits for. Kite already walks declaration files for imports
   (`kite:src/build.rs:249-255`). Handle `emitDeclarationOnly` (refused today, `tsconfig.rs:407-411`); it then
   becomes "write only `.d.ts`".
5. Parity: extend `ast-diff.mjs` to parse `.d.ts` with `ScriptKind.TS`. It parses everything as JS today
   (`kite:harness/ast-diff.mjs:85`) and only walks `.m?js` (`:83-84`). Expect tsc-vs-oxc printing differences
   to surface: `/// <reference>` retention, `export {}` placement, modifier order. Not measured anywhere. [inf]
6. With `.d.ts` in place, `composite` projects and project references (§9) become reachable.
Effort: M. Parity risk: none (still opt-in by tsconfig; refuse whatever is unproven).

**swc**: `swc_typescript::fast_dts::FastDts` (`crates/swc_typescript/src/fast_dts/mod.rs:40-58`), tested
against Deno and oxc fixtures (`crates/swc_typescript/tests/{deno_test.rs,oxc_fixture,typescript.rs}`).
v1.16.30 (2026-12-05) "Enable `isolated-dts` for CLI and bindings" (#12727) and "Emit `.d.mts` and `.d.cts`
declarations for `.mjs`/`.cjs` outputs" (#12729) (`CHANGELOG.md` 1.16.30 section). The CLI writes the
declaration beside the JS (`crates/swc_cli_impl/src/commands/compile.rs:425-428`). [src/notes]
**esbuild**: emits no declarations and does not want `.d.ts` input ("You aren't supposed to feed `.d.ts`
files to esbuild", `CHANGELOG-2022.md:3219`). [notes]

---

## 4. Question 4: source maps

| Tool | Where mappings are added | Granularity |
|---|---|---|
| **oxc** | `add_source_mapping(span.start)` at node starts, `add_source_mapping_for_name` for identifiers, `add_source_mapping_end` for closing `}` of blocks (`span.end - 1`), and a postfix end-mapping after `)`/`]` in call chains "mirroring how Babel and TSC give every node a trailing end-mapping" (`crates/oxc_codegen/src/lib.rs:1175-1290`). 156 call sites. Since 0.158 there is one mapping per generated position (#28844). [src] | starts plus some ends |
| **swc** | `srcmap!(emitter, node, true)` maps `span_lo`; `srcmap!(.., false)` maps `span_hi - 1` (`crates/swc_ecma_codegen/src/macros.rs:141-160`). 128 sites. [src] | starts **and ends** of most nodes, closest to tsc |
| **esbuild** | `addSourceMapping(loc)` where `logger.Loc` carries only a start offset (`internal/js_printer/js_printer.go:333-345`). 132 sites. [src] | starts only, coarsest |
| **swc fast strip** | none needed: types are overwritten with whitespace so every position is kept (`crates/swc_ts_fast_strip/src/erase/mod.rs:1-5`), and strip-only returns `map: None` (`crates/swc_ts_fast_strip/src/lib.rs`, StripOnly branch) [src] | identity |
| **tsc** | emits source positions at the start and end of nearly every emitted node and at many tokens (`emitSourcePos` around nodes, `emitTokenWithComment`) [inf from tsc's emitter design; not checked in the clone] | densest |

**What would make Kite's as fine as tsc's**
1. **Measure it first.** The harness checks only that `mappings` is a string (`build-parity.sh:72-73`). Add a
   check that decodes both maps and reports, per file, the share of tsc's generated-to-original segments that
   Kite also has (or that resolve to the same original token). Effort S. That gives a number to drive the rest.
2. **Upstream end-of-node mappings in oxc codegen**, swc-style: one `add_source_mapping_end(span)` per
   statement and expression kind. oxc is visibly working on mapping accuracy (#22789, #28844, #30204,
   `bbe1817d8`), and the postfix comment shows the maintainers already think in tsc/Babel terms. Effort M
   (upstream PR). This is the only route to tsc density without forking codegen.
3. **Stop losing mappings in Kite's own patches.** The `"use strict"` insertion is handled
   (`transpile.rs:484-492`), and the appended `export {};` correctly maps to nothing. Re-serialising the map
   through `serde_json` (`transpile.rs:455-466`) loses nothing but costs time; use the `oxc_sourcemap::SourceMap`
   accessors and set `file`/`sources`/`sourcesContent` directly.
4. Parity risk: none. Maps are not part of the syntax-tree promise. README already says mappings are coarser
   (README "Known gaps").

---

## 5. Question 5: speed

### Techniques in the rivals
- **Arena reuse (oxc guidance).** oxc's allocator docs give three reasons to reuse one `Allocator` across
  files: no system calls on create/drop, warm CPU cache, and capacity that settles to a single chunk ("If
  workload is completely uniform, it reaches stable state on the 3rd round";
  `crates/oxc_allocator/src/allocator.rs:80-160`). `reset()` keeps the biggest chunk (`:33-34`).
  `AllocatorPool` (feature `pool`, `crates/oxc_allocator/src/pool/mod.rs`; `Cargo.toml` features) is what
  oxfmt and oxlint use per rayon thread (`apps/oxfmt/src/cli/service.rs:46,62`;
  `crates/oxc_linter/src/service/runtime.rs:498,1294`). 0.161 adds `Allocator::new_in_parent`, so arena chunks
  can come from a custom parent allocator (`allocator.rs:262-303`). [src]
  **Kite does not follow this guidance**: `Allocator::default()` for every file (`kite:src/transpile.rs:390`)
  and every declaration scan (`:353`). The umbrella `oxc` crate has no `pool` feature, so Kite would either
  depend on `oxc_allocator` with `pool` directly or keep one `Allocator` per worker thread (a `thread_local!`
  plus `reset()`), which needs no new feature. [src/inf]
- **Fused per-file pipeline.** swc's CLI reads, transforms and writes each file inside one parallel task
  (`compile.rs:900-907`). Kite separates read+transpile (parallel), finish (serial) and write (parallel), with
  barriers between them (`kite:src/build.rs:247, 331-351, 352-362`). [src]
- **Barrier-free discovery.** esbuild starts a goroutine per file as soon as an import is resolved
  (`internal/bundler/bundler.go:1756, 3278`). Kite discovers imports in rounds and spawns new threads every
  round (`build.rs:236-299`; `pool.rs:19-45`). [src] For a project whose `files` lists one entry point, every
  import depth level is a round, and each round's slowest file stalls the rest. [inf]
- **Rebuild caches.** esbuild keeps parsed ASTs keyed by path and reuses them when contents and options are
  equal (`internal/cache/cache_ast.go:139-170`). nub caches oxc transforms by content hash (see
  `reports/10-aube-nub.md` §TypeScript via oxc). [src]
- **Watchers.** swc: the `notify` crate, recursive watch roots, a channel of change batches
  (`crates/swc_cli_impl/src/commands/compile/watch.rs:1-80`). esbuild: a polling watcher that checks a random
  subset of files each tick plus a short list of recently changed files (worst case about 2 s), chosen to
  avoid cgo and platform APIs (`pkg/api/watcher.go:3-23`). [src]
- **Not rewriting unchanged outputs.** Kite already does this and the rivals mostly do not: swc's CLI always
  `fs::write`s (`compile.rs:396-430`). esbuild 0.28.2 added "avoid overwriting input files without
  `--allow-overwrite`" (`CHANGELOG.md:61`), a safety rule, not a no-op path. [src/notes]
- **Allocation trimming in the parser** (oxc 0.159/0.160 perf series): free with the upgrade.

### What Kite's `build.rs` / `transpile.rs` could take
1. **One arena per worker thread, `reset()` between files.** S effort. Benefit: build path only, likely a
   single-digit to low-double-digit percent cut in per-file CPU for small files (arena create/drop and page
   faults dominate small inputs). [inf]
2. **Fuse finish+write into the parallel stage**, and compare sizes from `fs::metadata` before reading old
   outputs (`build.rs:203-205`). S effort. Benefit: removes a serial loop over all files and halves no-op I/O
   for files whose size changed. The atomic-refusal guarantee is kept as long as writes still start only
   after every file compiled. [inf]
3. **Work-queue discovery instead of rounds** (a channel plus a fixed set of workers, new paths pushed when
   found). M effort. Benefit: matters when `files`/`include` names few entry points and imports go deep. [inf]
4. **Content-hash cache** (source bytes, effective options, Kite version, oxc version) mapping to output
   bytes. M effort. Benefit: no-op and incremental builds skip parse entirely. Kite's published 27 ms for 232
   files is already low, so this pays off mainly for watch mode and large monorepos. [inf]
5. **Upgrade oxc to 0.161** for the parser speed-ups. S effort, re-run parity.
6. Kite keeps `regular_expression` off by `default-features = false` (`kite:Cargo.toml:19`), which already
   skips regex parsing. Keep it that way. [src]

---

## 6. Question 6: swc and esbuild as reference points

**TypeScript-stripping semantics vs tsc**

| Topic | swc | esbuild | Kite |
|---|---|---|---|
| Import elision | Elides unused imports unless `verbatim_module_syntax` (`config.rs:7-9`). Has a deprecated `importsNotUsedAsValues` mode (`config.rs:15-17`). Fast strip keeps every non-`type` import, i.e. verbatim semantics: `import { type A }` becomes `import { }` (`erase/declarations.rs:42-50`) [src] | Elides unused imports ("TypeScript always trims unused imports", `js_parser.go:17395`) unless `verbatimModuleSyntax`/`preserveValueImports`. **Knowingly ignores those settings when bundling or minifying identifiers** (`js_parser.go:17359-17378`) [src] | follows tsc: elides unless `verbatimModuleSyntax`, and emulates tsc's handling of empty import/export forms (`transpile.rs:268-291`) |
| `useDefineForClassFields` | `native_class_properties` switch (`config.rs:11-13`) | read from tsconfig; defaults to true when target >= ES2022 (`js_parser.go:6613-6614`). Since 0.27.5 it emits parameter-property field declarations as tsc does (`CHANGELOG.md:306-330`), with a lowering fix in 0.27.7 (`:254-283`). Its old output put the field *after* the constructor (`:276-282`) [src/notes] | refuses `false` (`tsconfig.rs:441-443`) |
| `export {}` | emitted by default; `no_empty_export` turns it off (`config.rs:19-25`) [src] | not verified | emits as tsc does (`transpile.rs:472-475`) |
| Enums | IIFE-with-return (`... output.js` above). `ts_enum_is_mutable` controls same-module inlining (`config.rs:30-36`) | IIFE-with-return. Nested enums fall back to namespace code (`ts_parser.go:1954-1975`) | refused |
| `import =` | `TsImportExportAssignConfig`: Classic / Preserve / **NodeNext (tsc's createRequire shim)** / EsNext (error) (`config.rs:60-86`) | removes unused import-equals (`js_parser.go:17318, 17595`) | refused |
| "Strip types only" | **Yes**: `swc_ts_fast_strip`, `Mode::StripOnly` (default) vs `Transform` (`lib.rs:148-152`). It refuses enums, namespaces, `import =`, `export =`, parameter properties, `<T>x` assertions and a unary-exponentiation hazard (`erase/mod.rs:32-66`). It keeps positions, so no map is needed. Node uses it through amaro. | no separate mode | effectively erasable-only plus parameter properties, re-printed by codegen (layout changes, so a map is needed) |

How swc's strip-only differs from Kite: it keeps every byte position (fast, maps are trivial) but leaves
blank runs and `import { }` shapes. It also refuses **parameter properties**, which Kite accepts. Its output
is "the source minus types". tsc's is "a reprint", and the two differ in layout only, so a whitespace-
preserving mode would still pass Kite's AST comparison. That suggests a possible opt-in fast path with
trivially exact source maps (§8, idea 9). [inf]

**Where they knowingly diverge from tsc:** esbuild drops `verbatimModuleSyntax` semantics under bundling or
identifier minification (above), and its namespace and enum shapes differ. swc's enums are Babel-style. Both
call themselves runtime-equivalent transformers, not tsc emitters. [src/inf]

**Recent release themes** [notes]
- **swc** (v1.16.0 on 2026-08-14 to v1.16.30 on 2026-12-05; 419 commits since 2026-09-07): AST breaking
  reshapes (`FunctionBody`, split `this` params), parser TS alignment (#12535 and others), fixer
  paren-preservation for TS, `ts/fast-strip` "preserve runtime boundaries during type erasure" (#12575),
  isolated dts in CLI and bindings (#12727), `.d.mts`/`.d.cts` (#12729), a forked React Compiler with source
  maps. **Removed `swc_bundler` and `swc_node_bundler`** (1.16.30, BREAKING #12874). Performance: mostly
  minifier work and disabling default features (`3771f82934`).
- **esbuild** (v0.27.3 on 2026-02-05 to v0.28.2 on 2026-08-08; last commit 2026-08-09; 8 unreleased commits):
  security fixes for the dev server and Deno integrity (0.28.1), parameter-property define semantics,
  `es2025`/`es2026` tsconfig targets, `with { type: 'text' }`, and a warning for syntax that TypeScript 7
  rejects (`CHANGELOG.md:110-131`). **What 90+ days of silence means:** esbuild is stable and still widely
  embedded, but it is no longer a moving target. It will not track TS 7 emit changes, new tsconfig options
  or declaration emit. As a rival to `kite build` it is a frozen reference, not a competitor that will close
  gaps. [inf]

**TypeScript itself moved.** The `typescript` clone shows the Go port is now TypeScript's main line (v7.0.2 on
2026-07-07, v7.1-rc on 2026-12-03, per `reports/01-repo-inventory.md`). Its defaults differ from the 5.9
defaults Kite encodes: `GetEmitScriptTarget` falls back to `ScriptTargetLatestStandard`, not ES5
(`repos/typescript/tsc/internal/core/compileroptions.go:23-28`), and `GetStrictOptionValue` treats an unset
`strict` as **true** (`:122-127`). Kite assumes `target` = `es5` (`kite:src/tsconfig.rs:447`) and
`strict` = false (`:477-481`). With TS 7, a tsconfig without `target` builds with tsc but is refused by Kite,
and a script without `strict` gets `"use strict"` from tsc 7 but not from Kite. Kite pins 5.9.3, so this is
not a bug today. It is the biggest looming parity decision for `kite build`: which tsc does "the same" mean?
[src]

---

## 7. Question 7: feature ideas seen in these tools

See the ranked table in §8. In short: watch mode (swc `notify`, esbuild polling), content-hash caching
(esbuild AST cache, nub), isolated declarations (oxc, swc), `rewriteRelativeImportExtensions`-style rewriting
(oxc, Babel-flavoured), JSX modes, `module: preserve`, minify and bundling (oxc minifier/mangler, esbuild;
swc just *dropped* its bundler), and a strip-only mode (swc).

---

## 8. Applicability to Kite (ranked)

| # | Idea | Where in the rival | Kite today | Benefit (path, size, reasoning) | Effort | Parity risk |
|---|---|---|---|---|---|---|
| 1 | **Emit `.d.ts` with oxc isolated declarations** when `isolatedDeclarations: true` | `crates/oxc_isolated_declarations/src/lib.rs:40-102`; swc `fast_dts` + CLI (#12727) | refuses `declaration`/`composite` (`tsconfig.rs:412-417`) | build: removes the main reason projects still need `tsc` for emit. Libraries and `composite` monorepos are blocked today. Large user value. | M | none if refused unless `isolatedDeclarations` and checked by an extended AST diff |
| 2 | **Lift JSX `preserve`/`react-native`** (type erasure only) | oxc parses and prints JSX as is | refuses every `.tsx` (`build.rs:78-82`; `transpile.rs:385-389`) | build: unblocks many React/Solid projects that let a bundler compile JSX. Output `.jsx` for preserve. | S | none (erasure only; prove with fixtures) |
| 3 | **Implement `rewriteRelativeImportExtensions` in Kite** (relative only, skip `.d.ts`, `.tsx` to `.jsx` under preserve, refuse non-literal `import()`, which tsc handles with a helper) | oxc's Babel-flavoured version: `typescript/rewrite_extensions.rs:1-45` (do **not** use as is) | refused (`tsconfig.rs:421-424`) | build: the setup the TS team recommends for code that also runs with Node's type stripping. Kite already parses every specifier (`transpile.rs:136-142`). | S | none if rules mirror tsc's; oxc's version would break parity |
| 4 | **Per-thread arena reuse** | `allocator.rs:80-160`; `AllocatorPool` in oxfmt/oxlint | new `Allocator` per file (`transpile.rs:353,390`) | build: lower per-file CPU and page faults, most for many small files. Modest but free. | S | none |
| 5 | **Upgrade oxc 0.158 to 0.161** | changelogs §2.1 | 0.158 (`Cargo.toml:19`) | build: parser speed-ups (0.159/0.160 series), more parser correctness. No API break in the surface Kite uses. | S | low; re-run `build-parity.sh` |
| 6 | **Source-map density check, then upstream oxc end-mappings** | swc `macros.rs:141-160` as model; oxc `lib.rs:1175-1290` | maps only checked for shape (`build-parity.sh:68-78`) | build/debugging: closes the README's "coarser mappings" gap; better stack traces and breakpoints. | S (check) + M (upstream) | none |
| 7 | **Fuse finish+write into workers; metadata size check before reading outputs** | swc `compile.rs:900-907` | serial finish (`build.rs:331-351`), full read on every write (`:203-205`) | build/no-op: removes a serial pass and some I/O. Small at 232 files, grows with project size. | S | none (keep "write only after all compiled") |
| 8 | **`kite build --watch`** with an in-memory cache of unchanged files | swc `compile/watch.rs`; esbuild `pkg/api/watcher.go`, `cache_ast.go` | none | dev loop: tsc's `--watch` replacement without type checking. A sync `notify` fits Kite's no-async design, or poll like esbuild to avoid the dependency. | M | none |
| 9 | **`module: preserve`** | oxc's default `Module::Preserve` already does what tsc's Preserve needs for ESM | refused (`tsconfig.rs:455-458`) | build: a common setting for bundler-fed libraries (TS 5.4+). tsc writes no `export {}` and no `"use strict"`, per Kite's own comment. | S | none if proven |
| 10 | **Work-queue discovery instead of rounds** | esbuild `bundler.go:1756,3278` | rounds with a thread spawn each time (`build.rs:236-299`; `pool.rs:19-45`) | build: helps deep import graphs from few entry points. | M | none |
| 11 | **Kite-native enum and namespace lowering in tsc's exact shape**, using oxc semantic's enum evaluation (`with_enum_eval`) for member values; refuse const-enum uses that cross files | oxc `enum.rs`/`namespace.rs` show the moving parts; swc namespace output is close to tsc's | refused (`transpile.rs:146-160`) | build: enums are the most common refusal in app code. oxc's own output cannot pass the AST diff (§2.3), so Kite must emit tsc's form itself. | M-L | none if diffed; const enums partly unmatchable |
| 12 | **`import x = require()` under nodenext as tsc's createRequire shim**; `import x = N.y` via oxc | swc `config.rs:72-79`; oxc `module.rs:104-150` | refused (`transpile.rs:178-184`) | build: unblocks older Node-style TS code. Narrow audience. | S | none if diffed |
| 13 | **Opt-in strip-only mode** (whitespace-preserving, identity source maps) | swc `swc_ts_fast_strip` | n/a | build: exact maps for free, and even faster. tsc parity of the AST is kept but the layout is not, so the output differs visibly from tsc. | M | opt-in only |
| 14 | **Legacy decorators via oxc plus helper renaming to tsc's `__decorate`/`__metadata`/`__param`** | oxc `decorator/legacy/` | refused | build: Angular/NestJS/TypeORM users. Parity uncertain (oxc says output is "largely different"). | L | needs proof; likely refuse many shapes |
| 15 | Minify / bundle | oxc `minifier`/`mangler` features; esbuild | n/a | not tsc behaviour; swc just removed its bundler, which says something about demand | M-L | opt-in only (changes output) |
| 16 | Path-alias rewriting in output | (common in third-party tools) | n/a | tsc never rewrites `paths`; doing so breaks the promise | S | breaks parity (opt-in only) |

### Feature gaps this lane exposes (ranked by likely user care)
1. **Declaration files** (needs `isolatedDeclarations`; idea 1). Libraries cannot drop `tsc` emit today.
2. **JSX** (`.tsx` refused outright; idea 2 for preserve, then the runtimes, parity unmeasured).
3. **Enums** (the most common non-erasable construct; idea 11).
4. **Watch mode** (idea 8).
5. **TS 7 defaults** (`target`, `strict`): needs a decision on which tsc Kite matches (§6).
6. **`rewriteRelativeImportExtensions` / `module: preserve`** (ideas 3 and 9): cheap and modern.
7. **Project references / `tsc -b`**: `references` is silently ignored (not read anywhere in
   `tsconfig.rs`). Realistic only after idea 1, because `composite` implies declarations.
8. Decorators, CommonJS, lower targets: oxc cannot give tsc-shaped output (§2.3). Keep refusing.

---

## 9. Not verified / caveats
- tsc's exact emit shapes for enums, namespaces, decorators and `import =` are from knowledge of tsc 5.x, not
  re-checked in a TypeScript clone (the clone is the TS 7 Go port, shallow). The const-enum preservation rule
  was verified in the Go port only.
- oxc JSX output was not compared with tsc. No such comparison exists in oxc either.
- Whether esbuild emits `export {}` for type-only modules was not checked.
- Speed benefits in §5 and §8 are estimates. No benchmarks were run (CPU-light rules).
- That Kite compiles against 0.161 without changes is inferred from API presence and changelogs. Nothing was
  compiled.
