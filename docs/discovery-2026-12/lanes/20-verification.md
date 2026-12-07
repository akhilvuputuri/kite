# 20 — Verification of claimed Kite defects (by actually running things)

Kite under test: `work/baseline/bin/kite` (0.2.0, built from `/home/user/kite` at 9cdba4d). Where a run needed the
registry I used `work/baseline/bin/kite-tls`, the same source plus one benchmark-only patch in `fetch.rs` that trusts
`SSL_CERT_FILE` (the sandbox proxy re-signs TLS; stock `kite` fails with `invalid peer certificate: UnknownIssuer`).
I diffed `work/baseline/kite-src` against the repo: that patch is the only change. Oracle: npm 10.9.9 on Node 22.23.5,
`typescript@5.9.3`. All reproduction files are under `work/verify/` (= `/tmp/claude-0/s/745826722896/scratchpad/work/verify/`).
The machine was busy (load average 8 from the parallel benchmark agent), so timings in claim 7 are noisy.

| # | Claim | Verdict |
|---|---|---|
| 1 | Multi-member gzip tarballs | **Confirmed by run** (with an extractor harness, not end to end). It is worse than claimed: one case drops files silently. Also a new divergence in the other direction |
| 2 | `export * as ns` at `module` es2015/es6/unset | **Confirmed by run** |
| 3 | Hard-link fallback is process-wide and silent | **Confirmed by run** |
| 4 | `kite run` / lifecycle env differs | **Confirmed by run**. Real breakage shown for node-gyp and `only-allow` |
| 5 | `--ignore-scripts` and `prepare` for `file:` links | Kite **matches** npm 10.9 (no defect) |
| 6 | `kite install --omit=dev` as a prune | **Works, identical to npm** (claim of a gap refuted). Cosmetic: it reports "0 removed" |
| 7 | bench.sh timestamp bias of 40-60 ms | **Partly refuted**: the bias is real but measured at about 29 ms (load 8), applies equally to all tools, and compresses ratios |
| 8 | Old Bun pinned in the benchmark | **Confirmed by reading**. The workflow also never measures npm or pnpm |

---

## 1. Multi-member gzip tarballs — confirmed by run (via harness)

**Reading.** `src/extract.rs:67` wraps the stream in `flate2::read::GzDecoder`, which decodes one gzip member.
Lines 70-74 then drain the rest of the decoder and the raw input into a sink "so that a hash wrapped around it sees
every byte". So bytes after the first member are hashed (integrity still passes) but never decompressed or extracted.

**How tested.** Kite's registry is hard-coded (`src/fetch.rs:10`), so I could not point it at a local registry.
Instead I built a scratch crate, `work/verify/c1-gzip/harness/`, that contains a verbatim copy of `src/extract.rs`. The
only edit is that `crate::install::current_umask()` becomes a local copy. It uses the same `flate2 =1.1.10` (zlib-rs)
and `tar =0.4.46` as `Cargo.lock`, and calls `extract_stream` through a byte-counting reader, as `store.rs:166-171` does.
`work/verify/c1-gzip/make.py` crafts the tarballs. `npm-extract.cjs` extracts them with npm's own bundled
`pacote` (tar 7.5.22), the code path `npm install`/`npm ci` uses.

```
$ python3 -I make.py; for t in tgz/*.tgz; do node npm-extract.cjs $t out/npm-$n; extract-harness $t out/kite-$n; done
== control                 npm: OK [a.js,b.js,package.json]        kite: OK [package.json,a.js,b.js]
== two-members-entry-split npm: OK [a.js,b.js,package.json]        kite: OK [package.json,a.js]        <- b.js silently missing
== two-members-mid-data    npm: OK [a.js,b.js,package.json]        kite: ERR unexpected EOF during skip
== two-complete-tars       npm: OK [a.js,package.json]             kite: OK [package.json,a.js]        (same: both stop at first EOF blocks)
== trailing-garbage        npm: ERR Z_DATA_ERROR zlib: incorrect header check
                           kite: OK [package.json,a.js,b.js]                                           <- Kite accepts what npm rejects
== trailing-zeros          npm: OK (all 3)                          kite: OK (all 3)
== tar-after-eof-entry     npm: OK [a.js,package.json]             kite: OK [package.json,a.js]        (same)
== tar-after-eof-junk      npm: OK [a.js,package.json]             kite: OK [package.json,a.js]        (same)
```
I confirmed the npm side through the real CLI as well. `npm install ../tgz/two-members-entry-split.tgz` gives
`node_modules/mm/{a.js,b.js,package.json}`. `npm install ../tgz/trailing-garbage.tgz` fails with
`npm error zlib: incorrect header check`.

Kite's results by case:
- **Split at an entry boundary:** the tar reader sees a clean EOF after member 1 and stops. The second member is
  hashed and thrown away, and the store entry is committed with files missing. There is no error, and integrity passes.
- **Split in the middle of a file:** extraction fails. `store.rs` maps the error to `Failure::Retry`, so Kite
  re-downloads and then fails the install, where npm succeeds.
- **Trailing non-gzip bytes:** Kite installs the package, but npm (minizlib) fails the install. This is a divergence the
  claim did not mention.
- **Trailing data after the tar end-of-archive blocks:** Kite and npm agree. Both ignore it.

**Not tested:** I ran the extractor through a harness, not through a full `kite ci`, because a real registry tarball
would need a registry override, which Kite does not have. I did not determine whether multi-member tarballs exist on the
public registry. `npm pack` and `npm publish` write a single member, so such a tarball would have to be packed by other
tools, for example BGZF/`bgzip`-style or concatenating packers. I did not scan the registry and did not verify the
pnpm 12.24 changelog reference.

**Impact:** rare in practice, but in the entry-boundary case Kite silently installs an incomplete package that npm
installs fully. That breaks the "byte for byte" promise without any error. Using `MultiGzDecoder` would close the main
gap. Matching npm on trailing garbage needs an explicit check.

## 2. `export * as ns from "x"` — confirmed by run

Project: `work/verify/c2-exportns/p-<module>/`, with `target: es2022`, `isolatedModules`, `outDir`, `strict`, and
`moduleResolution: bundler` (omitted for the unset case). `src/index.ts` is
`export * as ns from "./lib.js"; export * from "./lib.js";`.

```
module=es2015 / es6 / unset   tsc:  import * as ns_1 from "./lib.js"; export { ns_1 as ns }; export * from "./lib.js";
                              kite: export * as ns from "./lib.js"; export * from "./lib.js";   (kite build exit 0)
                              ast-diff: "1 differ - index.js children 4 vs 3"  exit 1
module=es2020 / esnext        tsc == kite; ast-diff "2 files have the same syntax tree" exit 0
```
With `module` unset and target ES2022, tsc defaults to ES2015 module output, so the unset case behaves like es2015.
Kite builds without a refusal in all five settings. Fixture coverage: the only `export * as` in
`tests/fixtures/typescript` is `verbatim/src/values.ts`, and every fixture tsconfig uses `module: ESNext`, so CI never
exercises es2015 or unset.

**Impact:** the runtime meaning is the same, but Kite emits ES2020 syntax where the project asked for ES2015 output. That
breaks the "tsc-equal" promise and would break an ES2015-only consumer. Kite should rewrite this form at
es2015/es6/unset or refuse it.

## 3. Hard-link fallback is process-wide and silent — confirmed by run

**Reading** (`src/link.rs:18,57-67`): `static HARDLINK_FAILED: AtomicBool`. Any `hard_link` error except
`AlreadyExists` (EXDEV, EMLINK, EPERM and so on) sets it. That file and every later file in every later package in the
process is then copied. There is no log line anywhere: the only uses of `HARDLINK_FAILED` are in `link.rs`. The failing
file itself is still copied, so no data is lost.

**Runs** (`work/verify/c3-link/proj`, 3 packages, `--jobs 1`):
```
store on same ext4:  kite: 3 packages, 3 placed ... exit 0   -> package.json link counts 2 2 2
store on /dev/shm (tmpfs), project on ext4:
                     kite: 3 packages, 3 placed ... exit 0   -> link counts 1 1 1   (no warning printed)
one store file made immutable (chattr +i left-pad/package.json), same ext4 store, warm:
  kite: 3 packages, 3 placed, 0 removed (0 downloaded) in 0.00s   exit 0
  is-number/* nlink 2 (linked before the failure); left-pad/* nlink 1; ms/* nlink 1 (unrelated, later package, copied)
```
**Impact:** the user sees identical output whether files were linked or copied. A store on a different filesystem
(a common CI cache mount or Docker layout) silently loses the warm-install speed. A single EPERM or EMLINK on one file
turns every later package into copies. The result is correct, but the slowdown is invisible.

## 4. Script environment — confirmed by run

Setup: `work/verify/c4-env/proj`. The root has `dump` and `postinstall` scripts, plus a `file:./dep` dependency whose
`postinstall` writes `process.env` to JSON (`dump.cjs`). The full diff is in `work/verify/c4-env/env-diff.txt`.
`npm_config_audit`/`fund` appear in that diff only because I passed `--no-audit --no-fund` to npm, so ignore them.

Differences, identical in `run dump`, root `postinstall` under `ci`, and dep `postinstall` under `ci`:

| var | npm 10.9.9 | kite |
|---|---|---|
| `npm_config_user_agent` | `npm/10.9.9 node/v22.23.5 linux x64 workspaces/false` | `kite/0.2.0 linux x64` |
| `npm_execpath` | `/opt/node22/lib/node_modules/npm/bin/npm-cli.js` | path of the kite binary |
| `npm_config_node_gyp` | `.../npm/node_modules/node-gyp/bin/node-gyp.js` | unset |
| `npm_config_local_prefix` | project root | unset |
| `npm_config_global_prefix`, `npm_config_prefix` | `/opt/node22` | unset |
| `npm_config_cache` | `/root/.npm` | unset |
| `npm_config_globalconfig` | `/opt/node22/etc/npmrc` | unset |
| `npm_config_init_module` | `/root/.npm-init.js` | unset |
| `npm_config_npm_version` | `10.9.9` | unset |
| `npm_config_<flag>` for CLI flags, e.g. `npm_config_omit=dev` under `ci --omit=dev` | set | unset |
| `COLOR` | `0` (non-TTY) | unset |
| `EDITOR` | `vi` | unset |
| `PATH` | has `.../npm/node_modules/@npmcli/run-script/lib/node-gyp-bin` after the `node_modules/.bin` chain | no such entry; otherwise identical |
| `_` | npm | kite (shell artefact) |

The following were equal: cwd (`proj`, and `proj/dep` for the link dep), `INIT_CWD`, `npm_command` (`run-script` / `ci`),
`npm_lifecycle_*`, `npm_package_*`, `npm_package_json`, `NODE`, `npm_node_execpath`, and the `node_modules/.bin` chain.

`kite run env` (no `env` script):
```
npm run env  -> prints environment, exit 0
kite run env -> kite: Missing script: "env" in .../package.json   exit 1
```

Behaviour breakage demonstrated:
- **node-gyp** (`work/verify/c4-env/gyp2`): a `file:` dep with `binding.gyp` and `"install": "node-gyp rebuild"`, with
  no global node-gyp.
  `npm ci` -> `gyp info ok`, exit 0, `build/` created.
  `kite ci` -> `kite: node_modules/native install script failed (exit code 127): node-gyp rebuild / sh: node-gyp: not found`, exit 1.
  This hits every native module without prebuilt binaries, unless node-gyp happens to be on PATH.
- **only-allow** (`work/verify/c4-env/onlyallow`, script `only-allow npm`): `npm run check` exits 0. `kite run check`
  prints the `Use "npm install" for installation in this project` box and exits 1. The same check in a `preinstall`
  (`npx only-allow npm` is the documented pattern) would fail `kite ci`.
- Side finding (`work/verify/c4-env/gyp`): a `file:` link dep with `binding.gyp` and no scripts. `npm ci` does **not**
  run the implicit `node-gyp rebuild` (no output, no `build/`, exit 0, even with `hasInstallScript: true` in the
  lockfile). `kite ci` runs it and fails, as above. `npm install` (non-ci) does run it. I did not check whether this
  differs for registry packages. Treat it as a lead, not a settled finding.

**Impact:** native-module installs fail outright under Kite on machines without a global node-gyp. Tools that inspect
`npm_config_user_agent` (only-allow, which-pm-runs, create-* scaffolders, some telemetry) treat Kite as a foreign package
manager. Scripts that read `npm_config_local_prefix`, `npm_config_omit` and similar get nothing.

## 5. `--ignore-scripts` and `prepare` for `file:` links — Kite matches npm 10.9

Setup: `work/verify/c5-prepare/proj`. Both the root and the `file:./dep` have every lifecycle script, and each appends
`name:event` to `markers.txt`.
```
npm ci / kite ci / npm install / kite install:
  dep:preinstall dep:prepare dep:install dep:postinstall root:preinstall root:install root:postinstall root:preprepare root:prepare root:postprepare
npm ci --ignore-scripts / kite ci --ignore-scripts / npm install --ignore-scripts / kite install --ignore-scripts:
  dep:prepare
```
The outputs are identical, including the npm 10 quirk that the link target's `prepare` runs even under
`--ignore-scripts`, and that its `preprepare`/`postprepare` do not run.

**Impact:** none today. If Kite moves its target to npm 11, it must follow npm 11's changed behaviour.

## 6. `kite install --omit=dev` as a prune — works and matches npm (gap refuted)

Fixture: `tests/fixtures/pi` (179 lock entries, 33 dev). The snapshots use `harness/snapshot.mjs` (path, type, mode,
sha256 or link target, including `node_modules/.package-lock.json`).
```
A  npm ci --omit=dev (fresh)                    16459 entries
B  kite ci, then kite install --omit=dev        16459 entries   (full tree before: 16762)
C  npm ci, then npm prune --omit=dev            16459 entries   (npm prints "up to date")
D  kite ci --omit=dev (fresh)                   16459 entries
A vs B, A vs C, A vs D, B vs C: identical. Full trees (kite ci vs npm ci) also identical.
.package-lock.json sha256 76250df0... in A, B and C. package-lock.json sha256 50fd61f6... unchanged in all four; package.json unchanged.
```
Cosmetic bug: the pruning run prints `kite: 121 packages, 0 placed, 0 removed` although it removed `tsx`, `prettier`
and the rest (verified with `ls` before and after). A later plain `kite install` restores them (`7 placed`).

**Impact:** none for correctness. The "0 removed" summary is misleading, and the usage text does not mention that
`install` accepts `--omit`.

## 7. bench.sh timestamp bias — partly refuted (magnitude)

`harness/bench.sh` defines `now() { node -e 'console.log(Date.now())'; }` and times `start=$(now); (cd dir && cmd); end=$(now)`.
The bias is the time from `Date.now()` in the first node process to `Date.now()` in the second: node teardown, plus
fork and exec, plus node start-up. `work/verify/c7-bench/overhead.sh` measures that around an empty command, 20 times:
```
samples: 22 24 25 26 26 27 28 28 28 29 30 30 31 32 32 34 34 35 38 39
median: 29 ms         (full `node -e 0` wall time median: 25 ms; load average 8.3 during the run)
```
That is about **10% of a 0.29 s warm sample** (about 7% of Bun's 0.41 s). I could not confirm the 40-60 ms in the
claim. A slower runner could approach it, but I did not measure one. The bias is a constant added to every tool, the
same in cold and warm runs, so it favours no one but compresses ratios. For example, true values of 0.26 s and 0.38 s
would be reported as 0.29 s and 0.41 s, so Kite's warm lead shrinks from about 1.46x to about 1.41x, and Bun's cold
lead shrinks slightly too.

**Impact:** small. Absolute warm numbers are inflated by roughly 30 ms, and ratios are slightly understated for
whichever tool is faster.

## 8. Bun/pnpm versions in the benchmark — confirmed by reading

- `.github/workflows/bench.yml` pins Node 22.23.4 and runs `npm install -g bun@1.2.23`. Locally I have Bun 1.4.4.
- **pnpm is never benchmarked by the workflow.** The workflow does not install pnpm and calls only
  `BENCH_TOOLS=bun harness/bench.sh ...` and `BENCH_TOOLS=kite ...` (with a `KITE_NETWORK_CONCURRENCY` sweep of
  16/32/48/64/96). **npm is not run either**, so the README's "npm 10.9 ~9 s / ~7 s" row does not come from this
  workflow, despite the link. When run by hand, bench.sh uses whatever `pnpm` is on PATH (unpinned) and does
  `pnpm import` outside the timed window.
- Bun's lockfile: every sample does `rm -rf $dir && cp -R fixture $dir`, so only `package-lock.json` is present.
  In **cold** runs the timed `bun install` therefore migrates `package-lock.json` on every sample. In **warm** runs the
  untimed fill run migrates first and leaves `bun.lock` in `$dir`, because only `node_modules` is deleted, so the timed
  warm run reads `bun.lock` and does not convert. I checked that Bun writes `bun.lock` after migrating with local
  Bun 1.4.4 (`work/verify/c7-bench/bunlock`). I did not verify this for 1.2.23.

**Impact:** the README compares against a year-old Bun (1.2.23). Bun's cold time includes lockfile migration on every
sample. The npm row is not reproducible from the cited workflow.
