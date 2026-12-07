# 13 - npm as Kite's parity target: how npm 10.9 -> 11.x -> 12.x moves

Repos: `repos/npm-cli` (default branch `latest` = npm 12.2.3; tags v10.9.x, v11.x, v12.x, arborist-v*)
and `repos/pacote`. npm/cli commits its bundled dependencies under `node_modules/`, so bin-links,
pacote, @npmcli/run-script, @npmcli/package-json, semver, cacache, make-fetch-happen and
@npmcli/agent were compared by `git diff <tag> <tag> -- node_modules/<pkg>/lib`.

Labels: **[src]** verified in source (tag diff), **[CL]** from CHANGELOG / commit message,
**[web]** from nodejs.org, **[inf]** inferred, not tested.

Kite file references are to `/home/user/kite/src/...`. The baseline report
(`00-kite-baseline.md`) did not exist when this was written; Kite claims below come from reading the
Kite source directly.

---

## 0. Summary

- **Who has which npm (verified from https://nodejs.org/dist/index.json, fetched 2026-12-07)** [web]:
  - Node 22 (LTS "Jod", latest v22.23.5, 2026-11-11) ships **npm 10.9.9**. It has never shipped 10.9.10 or 10.9.11.
  - Node 24 (LTS "Krypton", latest v24.23.0, 2026-11-30) ships **npm 11.21.3** (it started at 11.3.0).
  - Node 26 (LTS "Lithium", latest v26.14.0, 2026-11-30) ships **npm 11.21.3** (it started at 11.12.1).
  - Node 25 (EOL, last v25.9.0) shipped 11.12.1, and Node 23 (EOL) shipped 10.9.2.
  - **npm 12 ships only in Node 27 pre-releases** (v27.0.0-alpha.0.0.0 with 12.1.0 on 2026-10-29;
    v27.0.0-alpha.0.2.0 with 12.2.3 on 2026-11-25). No stable Node line bundles npm 12 yet. People
    get npm 12 by `npm i -g npm@12` or corepack. npm 12's own engines field is `^22.22.2 || ^24.15.0 || >=26.0.0`
    [CL 12.0.0].
  - So today **most users on a current LTS have npm 11.21.3** (Node 24 and 26), and Node 22 users
    have 10.9.9. Kite's single target (10.9.9) covers only the oldest LTS still in support.
- **npm 11 vs 10 on disk** is a small, enumerable delta: one new lockfile key (`libc`), a rewritten
  dev/optional/peer flag algorithm, several resolution fixes around `peerOptional` and failed
  optionals, `--ignore-scripts` now also skips link `prepare`, `npm_command=run`, and semver 7.8 range
  semantics. Most of it can be switched on a version flag.
- **npm 12 vs 11** is a policy break. Dependency install scripts are **blocked by default**
  (allowScripts). Root `preinstall` runs **before** reify. `npm-shrinkwrap.json` is ignored.
  `hasShrinkwrap` is gone from lockfiles. **lockfileVersion 4** is used when patches or package
  extensions are present. git and remote-tarball deps are refused by default. `npm start` no
  longer falls back to `server.js`.
- **Recommendation:** use **behaviour profiles selected by npm version**, not a single target. The
  default profile should follow the npm the user would otherwise get (Node on PATH: 22 -> 10.9.9,
  24/26 -> 11.21.3), with an explicit override. The 10 -> 11 differences are each about a dozen
  lines of branching in Kite. npm 12 is worth a profile now, because its default-deny scripts and
  root-preinstall order change what ends up in `node_modules`, and because it is where Node 27
  (October 2027 LTS) will land [inf].

---

## 1. Changes since 10.9 that alter on-disk results

### 1a. Within the 10.9.x line itself (Kite's README pins 10.9.9)

| Change | Where | Effect on Kite |
|---|---|---|
| `semver` 7.7.4 -> **7.8.6** in npm **10.9.10** (2026-11-02; commit `a880419`). It is also in 11.21.x and 12.2.x. | [src] `git diff v10.9.9 v10.9.11 -- node_modules/semver`: `classes/range.js` strips build metadata from ranges (`BUILDSTRIPRE`), comparator-whitespace trimming is rewritten (`internal/trim-comparator-whitespace.js`, new), `invalidXRangeOrder` makes ranges like `x.1` stay literal, and `~1.2` under includePrerelease gains `-0` on the lower bound. `ranges/subset.js` now uses `c.test()`. | Kite's semver engine (`src/semver.rs`) is fuzzed against node-semver (README "Semantics"). Pin the fuzz oracle per profile: **7.7.4 for 10.9.9**, **7.8.6 for 11.21.3 / 12.x**. Range edge cases (build metadata in ranges, odd X-ranges) can resolve differently. |
| bin-links 5.0.0 -> **5.0.1** in 10.9.10 | [src] `lib/get-paths.js` now runs `npm-normalize-package-bin` on the manifest before computing bin paths. These paths are used to *remove* bins on uninstall or replace. | `kite uninstall` / replace of a package whose `bin` is non-normalized (string, `directories.bin`, odd names): check that Kite removes the same `.bin` entries [inf]. |
| pacote 19.0.3 in 10.9.10 | [src] adds `#verifyManifestIdentity` (only when verifying signatures or attestations) | None for install. |
| `file:` paths containing `#` are no longer written as `%23` (10.9.3, `78dc057`, "stop working around bug fixed in npm-package-arg@12.0.2") | [src] `shrinkwrap.js` and `build-ideal-tree.js` drop `.replace(/#/g, '%23')` | Only affects `file:` deps whose path has a `#`. Kite matches 10.9.9, which already has the change. |
| 10.9.5-10.9.7 backports of `install-strategy=linked` fixes, plus 10.9.11 "preserve alias registry credentials" | [CL] [src] `isolated-reifier.js`, `override-set.js`, `reify.js` | Kite refuses `install-strategy` other than hoisted (`config.rs:243`) and refuses overrides (`resolve/mod.rs:182`), so there is no impact. |

Conclusion: within 10.9.x, only the **semver bump** can change a hoisted, no-overrides install,
and only when a user runs a self-upgraded 10.9.10+ instead of Node 22's 10.9.9.

### 1b. npm 11 parity (10.9.x -> 11.21.3)

Ordered by likely impact on real projects.

| # | Change (first npm 11 release, commit) | Evidence | What Kite does today | What Kite must do for an "npm 11" profile |
|---|---|---|---|---|
| 1 | **`libc` is written to `package-lock.json`** and to the hidden lockfile for every package that declares it (11.11.0, `07e6edd`, arborist 9.4.0 #9025) | [src] `shrinkwrap.js` `pkgMetaKeys` gains `'libc'` after `'cpu'` (`git diff v10.9.11 v11.21.3`) | `src/lockmeta.rs:23-42` `PKG_META_KEYS` deliberately omits `libc`. The test `meta_drops_unknown_and_libc` (`lockmeta.rs:234`) asserts that it is dropped. | Insert `"libc"` after `"cpu"` in the npm-11/12 profile. **This is the most visible byte difference.** Every lockfile with `@rollup/rollup-linux-*-gnu`, `@esbuild/*`, `@next/swc-*`, `lightningcss-*` and similar packages gains `"libc": ["glibc"]` / `["musl"]` lines, so `npm install` on npm 11 rewrites lockfiles that Kite wrote, and the reverse. `node_modules/.package-lock.json` changes the same way. |
| 2 | **dev/optional/devOptional/peer flag calculation rewritten** from an order-dependent treeverse walk to a fixpoint "unset-only" queue (11.6.1 `d389614` "corrects peer dependency flag propagation"; 11.6.3 `b1aee62` #8645 "dep flag calculation"; 11.6.2 `13d8df6` #8537 "optional set calculation"). `reset-dep-flags` now calls `node.resetDepFlags()`, and link targets only get flags *unset* (no clobbering). Also: "only optional peer dependencies should stay extraneous", and devOptional is cleaned up at the end. | [src] `calc-dep-flags.js` (full rewrite), `optional-set.js` (boundary now `!set.has(edge.to) && !edge.from?.inert`), `reset-dep-flags.js` | `src/resolve/flags.rs:1-2` says: "ported step for step (including treeverse's stack order), because the result depends on visiting order". The README lists "the order-dependent dev/optional flag calculation" as a reproduced quirk. | Add a second implementation of `calc_dep_flags` (it is shorter: a work queue plus a final devOptional sweep) and a new `optional_set` boundary rule (`resolve/build.rs` `optional_set`). Lockfile `dev`/`optional`/`devOptional`/`peer` flags differ in graphs where the dev and optional subgraphs overlap deep down, and for optional peers. This shows up as `"devOptional": true` vs `"dev": true` churn, and in which packages `--omit=dev` prunes. **That matters for the owner's `kite ci --omit=dev` Docker layer.** |
| 3 | **Failed optional deps stay in the ideal tree as `inert`** instead of being detached (11.3.0, `a96d8f6` #8184, by zkat). Saving then skips inert nodes without a version (11.15.0, `d7e195a` #9362). | [src] `build-ideal-tree.js` `#pruneFailedOptional` sets `node.inert = true` instead of `node.parent = null`; `reify.js` `[_handleOptionalFailure]` marks the set inert; `shrinkwrap.js` `if (node.inert && !node.package.version) continue` | `src/resolve/build.rs:876-890` detaches the optional set (`self.t.detach(m)`), as in npm 10. | In an npm-11 profile, keep failed optional nodes (that have a version) in the lockfile and leave them off disk. This fixes npm/cli#4828 (lockfile losing optional deps), so lockfiles written after a failed optional fetch differ. It is rare on the public registry and only matters when an optional dep fails to *resolve*. Platform-mismatched optionals already stayed in the lockfile in npm 10, because reify (not buildIdealTree) trashed them. |
| 4 | **peerOptional resolution fixes** (resolution-changing for `install`/`update`): (a) re-queue already-seen nodes when a later placement makes a peerOptional edge invalid while saving; ignore invalid peerOptional edges when `save=false` (11.10.1, `bb135cc` #8981). (b) Prune nodes that are still `peer && optional` after the flag calculation, as a special kind of extraneous (11.5.0, `8042af3` #8431). (c) On a peerOptional conflict, prefer an existing satisfying node in the tree over fetching a new one (11.14.0, `e19b349` #9283). (d) Skip fetching/placing a peerOptional that is missing from the virtual root when the real tree has none or a compatible one (11.20.0, `7e0d7e2` #9903 / `dc43591` on 12). (e) ETARGET instead of ERESOLVE for unresolvable peer targets (11.21.x/arborist 9.9.3, `21fe6b8`). | [src] `build-ideal-tree.js` diffs in those commits | Kite ports 10.9's `build-ideal-tree` (`src/resolve/build.rs`, `place.rs`) and checks it with `harness/resolve-parity.sh`. | Port each as a profile branch in `build.rs` (`#idealTreePrune`, problem-edge collection, `#loadPeerSet`). These change which versions land and where, mostly in peer-heavy stacks (jest/ts-jest, eslint plugins, React meta-frameworks). (e) only changes the error message for Kite's ERESOLVE-identical refusals. |
| 5 | **`npm ci` validation** builds the ideal tree from a *fresh* Arborist, separate from the virtual tree, so lockfile optional deps for other platforms no longer fail validation (11.11.1, `76c76e5` #9083). Combined with 4(a), invalid `peerOptional` edges are not treated as problems when `save=false`. | [src] `lib/commands/ci.js` (`virtualArb` vs `arb`); `build-ideal-tree.js` | Kite reproduces npm 10's ci validation (README "the validation `npm ci` uses to reject an out-of-sync lockfile"). | npm-11 profile: accept lockfiles that npm 10 `ci` rejects in these two cases. Without this, Kite refuses a `ci` that npm 11 completes. That is fail-safe, but it is a parity miss. |
| 6 | **`--ignore-scripts` now also skips `prepare` for linked (`file:` directory) deps** (11.0.0-pre.0, `6995303`, breaking) | [src] `rebuild.js`: `if (!this.options.ignoreScripts) await this.#runScripts('prepare')` | `src/install.rs:889-890` runs link `prepare` unconditionally, with the comment "rebuild.js runs `prepare` for links even with --ignore-scripts". | Gate it on `!opts.ignore_scripts` in the npm-11/12 profiles. This changes on-disk output for `file:` packages that build in `prepare` (for example `dist/`). |
| 7 | **`npm_command` for `npm run` is `run`**, no longer `run-script`. `run` is now the canonical command and `run-script` an alias (11.4.0, `57aa89f` #8265). | [src] `lib/utils/cmd-list.js` (`'run-script': 'run'`); `lib/npm.js:211` `process.env.npm_command = this.command` | `src/main.rs:310-314` passes `"run-script"`, which `run.rs:133` exports. | Profile switch to `"run"`. Scripts that branch on `npm_command` (some build tools do) behave differently. |
| 8 | `canDedupe` became override-aware: it takes the other node on `eq`, or on `gt` when this node is not `overridden`, or on `explicitRequest` (11.6.3, `e9f0418` #8689). place-dep's `legaycPeerDeps` typo was fixed (now passes `legacyPeerDeps`). | [src] `node.js`, `place-dep.js` | Kite refuses overrides and `legacy-peer-deps=true` (`config.rs:247`). | No change without overrides or legacy-peer-deps. It needs a profile only when those features are added. |
| 9 | binDir normalization: `@npmcli/package-json` 7 adds `binDir` to `normalizeSteps`, so `directories.bin` expands into `bin` whenever arborist reads a package.json from disk (load-actual, link targets, rebuild) (npm 11.6.1 era: `read-package-json-fast` was replaced by `@npmcli/package-json`, 9.1.5 / 11.6.1, `#8576`) | [src] `normalizeSteps` per tag; `normalize.js:477` | Kite reads link-target and root manifests itself. | Packages that use `directories.bin` without `bin` and are read from disk (link targets, a no-op install reading the actual tree) can gain bin links and a lockfile `bin` field [inf]. Add a parity fixture. |
| 10 | Within-range downgrade during `audit fix` (11.19.1/arborist 9.9.1, `ca41636`) | [src] `can-place-dep.js` `auditFixDowngrade` | Kite has no `audit`. | None. |
| 11 | `prune removed-workspace entries`, workspace override fixes, `keep nested file: deps and re-resolve changed git refs` (#9530; `dep-valid.js` now compares a named git ref with the locked committish) | [src] | Kite refuses workspaces and git deps. | None until those features exist. |

Unchanged in 11.x (verified by empty or trivial diffs): `@isaacs/string-locale-compare` 1.1.0 and
`json-stringify-nice` 1.1.4, so lockfile key ordering is the same. The `npm-install-checks` lib
(platform/libc logic) is unchanged. pacote extraction modes (`fetcher.js` `[_mode]`, `noChmod`) are
unchanged through 21.5.2 and 22.0.1. bin-links 6.0.3's `fixBin` still does an unconditional chmod.
Default `install-strategy` is still `hoisted`. The default `lockfileVersion` is still 3 [src].

### 1c. npm 12 parity (11.21.3 -> 12.2.3), on top of 1b

| # | Change (version, commit) | Evidence | Kite today | Work for an "npm 12" profile |
|---|---|---|---|---|
| 1 | **Dependency lifecycle scripts blocked by default.** `preinstall`/`install`/`postinstall`/`prepare` (and the implicit `node-gyp rebuild`) of dependencies run only if the root `allowScripts` policy maps them to `true`. `null` (unreviewed) and `false` both block. Bins are **still linked** for blocked packages. Workspaces and `--dangerously-allow-all-scripts` bypass the gate. Bundled deps can never be allowed. (12.0.0, `5cd5150` #9424; Phase 1 in 11.16.0 `a10c7ca` was deny-list only) | [src] `rebuild.js` (`scriptsAllowed = dangerouslyAllowAllScripts \|\| node.isWorkspace \|\| isScriptAllowed(node.target, policy) === true`, with the v11 code `=== false` in the diff); `script-allowed.js:7-36` | `src/install.rs:857-868` and `886-899` run all dependency scripts unless `--ignore-scripts`. `config.rs` refuses unknown keys, so an `allow-scripts` setting is refused (fail-safe). | Implement `script-allowed.js` matching. Keys are npa specs. Registry deps match by the **name and version parsed from the lockfile `resolved` URL**, not the tarball's package.json. `file`/`link`/`remote` deps match exactly on `resolved`. git deps match on hosted ssh URL plus a short SHA. Only exact versions joined by `\|\|`, a bare name, or `name@*` are allowed (`lib/utils/resolve-allow-scripts.js` `validatePolicy`). Sources: `package.json#allowScripts`, the `allow-scripts` config list, `strict-allow-scripts`, `dangerously-allow-all-scripts`, `allow-scripts-pin`, `allow-scripts-pending`. Under npm 12 the default `kite ci` of a Prisma/esbuild/sharp project leaves the same files as npm, **with no postinstall output**. Kite's README pitch "Dependency install scripts run exactly as npm runs them" (vs Bun's trusted list) is no longer a differentiator against npm 12: npm 12 is stricter than Bun. |
| 2 | **Root `preinstall` runs before reify** (before any fetch/extract) for `npm ci` (after lockfile validation and the `node_modules` wipe) and for a bare `npm install` (12.0.0-pre.1, `2a03860`, breaking) | [src] `lib/commands/ci.js`, `install.js`; docs `using-npm/scripts.md` | `src/install.rs:933-951` runs root `preinstall` with the post-install root scripts. | Move root `preinstall` ahead of fetching. It can change results: a root preinstall that writes `.npmrc`, generates files, or touches `node_modules` now runs first. |
| 3 | **`npm-shrinkwrap.json` no longer loaded**, at the root or inside dependency tarballs. `npm shrinkwrap` was removed. The `hasShrinkwrap` key was removed from `pkgMetaKeys` and `nodeMetaKeys`, so it is never written. (12.0.0, `2e5dcad` #9262) | [src] `shrinkwrap.js` diff v11.21.3..v12.2.3 | It refuses a root `npm-shrinkwrap.json` (`resolve/mod.rs:187-188`) and packages with `_hasShrinkwrap` (`resolve/build.rs:483-485`, `install.rs:476-478`). It writes `hasShrinkwrap` (`lockmeta.rs:37`, `117-118`). | npm-12 profile: ignore a root shrinkwrap (use `package-lock.json`) and treat deps that ship shrinkwraps as ordinary deps. **This removes a Kite refusal.** Never write `hasShrinkwrap`. |
| 4 | **lockfileVersion 4** is written only when a node has a `patched` record or packageExtensions / `.npm-extension` state. A newer lockfileVersion (>4) throws `ELOCKFILEVERSION`. The hidden lockfile stays pinned at 3. New node keys: `patched`, `packageExtensionsApplied`, `npmExtensionApplied`. New root-entry keys: `packageExtensionsHash`, `npmExtensionHash`. (12.0.0-pre.1/pre.2, `1db885c` #9439, `ce7681f` #9496, `58cd8f5` #9586) | [src] `shrinkwrap.js` (`patchedLockfileVersion = 4`, `maxLockfileVersion = 4`, `nodeMetaKeys`) | `src/lockfile.rs:74-81` accepts only lockfileVersion 3. `install.rs:1090` writes 3. | Refusing v4 is correct until patches/extensions are implemented (section 3). A project that adopts `npm patch` or `packageExtensions` becomes un-installable by Kite. That is clean, but users will hit it. |
| 5 | **`allow-git` and `allow-remote` default to `none`** (git and user-supplied tarball-URL deps are refused; registry tarballs are exempt; `root` allows only root-direct deps) (12.0.0-pre.1, `caa3295` #9466; the configs were added in 11.9.0 and 11.14.0/11.15.0 with default `all`) | [src] definitions diff; pacote `FetcherBase.get` `canUse` (`EALLOWGIT`, `EALLOWREMOTE`, ...) | Kite refuses git and tarball-URL deps anyway (README roadmap). | When Kite adds git or URL deps, implement `allow-*` with per-profile defaults (`all` for 11, `none` for 12). |
| 6 | **`npm start` without a `start` script no longer runs `node server.js`** (`@npmcli/run-script` 11, adapted in 12.0.0-pre.1 `fc3ef5a`). The `serverjs` step was also dropped from `@npmcli/package-json` `prepareSteps`. | [src] run-script `lib/run-script-pkg.js` (`is-server-package.js` deleted); `lib/commands/run.js` | `src/run.rs:240` falls back to `node server.js`. | Profile: error `Missing script: "start"`. |
| 7 | **Run banner moved** from a stdout banner `\n> id event\n> cmd args\n` to `log.notice('run', ...)` lines. These go through npm's log display at notice level, i.e. stderr [inf: format not checked] (run-script 11; `lib/utils/display.js` banner special-casing removed in `fc3ef5a`) | [src] run-script `run-script-pkg.js` | `src/run.rs:292-298` prints the npm 10/11 banner to stdout. | Profile switch. `npm run x > out.txt` no longer captures the banner on npm 12. |
| 8 | bin-links 7: `fixBin` now does `stat` first and **chmods only if `(mode & execMode) !== execMode`**. It no longer links man pages (`link-mans.js` deleted). `checkLink`/`linkGently`/`shimBin` use exact-or-`path+sep` prefix checks instead of `indexOf(path) === 0`. (12.0.0-pre.1, `b62db95`) | [src] `node_modules/bin-links/lib/fix-bin.js`, `index.js` | `src/bins.rs:164-171` always chmods to `0o777 & ~umask`. | A difference only appears when a bin target already has a superset of the exec mode, such as setuid/setgid/sticky bits or group/other write bits that survived extraction. Kite's `extract.rs:32-33` keeps bits `& 0o7777`. npm 12 keeps them, npm 10 strips them. Profile-gate `fix_bin`. Skipping the chmod also saves one syscall per bin and avoids touching the shared store inode on hard-linked installs. The prefix-check fix changes clobber decisions only for sibling names (`foo` vs `foo-bar`). |
| 9 | `.package-lock.json` hidden lockfile: no `hasShrinkwrap`; pinned at lockfileVersion 3 even when the main lockfile is 4; `libc` as in 11 | [src] `shrinkwrap.js` | `src/install.rs` `write_hidden_lockfile` | Follow items 1b-1 and 1c-3. |
| 10 | `overrides` normalization: `@npmcli/package-json` 8 adds an `overrides` step that deletes a non-object or empty `overrides` (12.0.0) | [src] `normalize.js:241-253` | `resolve/mod.rs:182` refuses any `overrides` key, even `{}`. | Accept an empty `overrides: {}` (all versions treat it as a no-op) [inf]. |
| 11 | `pkg`/`view`/`pack`/`publish` JSON output, `init` license default `''`, unknown CLI flags now throw | [CL] 12.0.0 | n/a | Error-message parity only. Kite already refuses unknown `.npmrc` keys, which is stricter than npm 12, where unknown `.npmrc` keys only warn unless `strict-npmrc` is set. |

### 1d. Default config values that changed (parsed from `definitions.js` at each tag) [src]

| key | 10.9.11 | 11.21.3 | 12.2.3 |
|---|---|---|---|
| allow-git / allow-remote | - | `all` | **`none`** |
| allow-file / allow-directory | - | `all` | `all` |
| allow-scripts | - | `''` (no gate) | `''`, but **unreviewed scripts are blocked** (gate in arborist) |
| strict-allow-scripts / dangerously-allow-all-scripts / allow-scripts-pin / allow-scripts-pending | - | false / false / true / false | same |
| min-release-age / min-release-age-exclude | - | null / [] | null / [] |
| shrinkwrap | true | true | removed |
| init-license | ISC | ISC | `''` |
| progress | `!isCI` | also off when not a TTY or `TERM=dumb` | same |
| new in 12: strict-npmrc, patches-dir (`patches`), allow-unused-patches, ignore-patch-failures, extension-file, ignore-extension, global-ignore-file | | | |

Unchanged: `install-strategy` hoisted, `maxsockets` 15, `save-prefix` `^`, `lockfile-version` default 3.

### 1e. One target or select by version?

- 10.9.9 cannot stay the only target. Node 24 and 26 LTS users run 11.21.3. Every Kite
  `install` that writes a lockfile without `libc` gets rewritten by their next `npm install`,
  and the reverse. That breaks the "switch back at any time" promise for most current users.
- The deltas are local: one meta key, one flag algorithm, five or so resolver branches, three script
  rules, one env var, the semver oracle version. A `Profile { npm: V10_9 | V11 | V12 }` threaded
  through `lockmeta`, `resolve::flags`, `resolve::build`, `install` (scripts) and `run` is cheaper
  than maintaining forks.
- Selection order (suggested): an explicit `--npm-version` or `KITE_NPM_VERSION`; `packageManager` /
  `devEngines.packageManager` in package.json (npm 10.9 supports devEngines); then the major of
  `node` on PATH (22 -> 10.9.9, 24/26 -> 11.21.3, 27+ -> 12). Refuse unknown majors. The parity
  harness would need to run against 10.9.9 and 11.21.3, and later 12.2.x.
- An npm-12 profile also needs the allowScripts engine (1c-1). It lets Kite *drop* the shrinkwrap
  refusals (1c-3).

---

## 2. npm by Node line

Verified from `https://nodejs.org/dist/index.json`, fetched 2026-12-07 [web]:

| Node line | status | first npm | current npm (latest Node release) |
|---|---|---|---|
| 22 "Jod" | LTS (maintenance) | 10.5.1 (v22.0.0, 2024-04-24) | **10.9.9** (v22.23.5, 2026-11-11) |
| 23 | EOL | 10.9.0 | 10.9.2 (v23.11.1) |
| 24 "Krypton" | LTS | 11.3.0 (v24.0.0, 2025-05-06) | **11.21.3** (v24.23.0, 2026-11-30) |
| 25 | EOL | 11.6.2 | 11.12.1 (v25.9.0) |
| 26 "Lithium" | LTS | 11.12.1 (v26.0.0, 2026-05-05) | **11.21.3** (v26.14.0, 2026-11-30) |
| 27 | pre-release only | 12.1.0 (v27.0.0-alpha.0.0.0, 2026-10-29) | 12.2.3 (v27.0.0-alpha.0.2.0, 2026-11-25) |

Supporting evidence in the repo: npm 12's release-integration matrix tests Node 22, 24, 26 and nightly
(`.github/workflows/release-integration.yml` on `latest`). npm 11's matrix was 22, 23 and nightly
(`v11.21.3:`), and npm 10's was 18, 20 and nightly [src].

Not verified: whether Node 22 will ever move to 10.9.10+ (with semver 7.8), whether Node 24/26 will
ever take npm 12 (by Node's usual policy they will not take a semver-major npm [inf]), and the date
Node 27 goes stable or LTS.

---

## 3. New npm features since 10.9 (in or near Kite's scope)

### 3a. The five arborist files the inventory flagged

- **`script-allowed.js` / `unreviewed-scripts.js` / `install-scripts.js` (allowScripts, RFC npm/rfcs#868)**.
  Phase 1 shipped in 11.16.0 (`a10c7ca`), where only explicit `false` blocks. Tooling and hardening
  came in 11.17.0 (`8ff3e48`). Commands are namespaced under `npm install-scripts approve|deny|...`,
  pruning arrived in 11.18.0, and npm 12.0.0 made deny the default (`5cd5150`).
  - Config surface: `package.json#allowScripts` (object `spec -> true|false`); the `allow-scripts`
    list config (CLI/user/global; `exec`/`npx` ignore the project policy:
    `lib/commands/exec.js` `skipProjectConfig: true`); `--strict-allow-scripts` (a preflight
    that fails the install if unreviewed scripts exist: `lib/utils/strict-allow-scripts-preflight.js`);
    `--dangerously-allow-all-scripts`; `allow-scripts-pin` (approvals record exact versions);
    `allow-scripts-pending`.
  - `unreviewed-scripts.js` builds the post-install advisory listing packages whose scripts were
    not run or reviewed. `install-scripts.js` (`getInstallScripts`) enumerates the would-run scripts,
    reading package.json from disk on lockfile installs (`a81f2f8`).
  - Effect on install results: blocked packages are extracted and their bins linked, but no
    lifecycle output appears (no `node-gyp` build, no downloaded binaries such as esbuild's or
    Prisma engines' postinstall fetches). Workflow: `npm install-scripts approve` then
    `npm rebuild`.
- **`release-age-exclude.js` (min-release-age)**. `min-release-age=<days>` shipped in 11.10.0
  (`66d6e11`). It coexists with `--before` (11.15.0) and gained `min-release-age-exclude` (exact
  names or minimatch globs with `nonegate`/`nocomment`/`noext`; matched against the trusted
  registry name, using the alias target for `npm:` aliases) in 11.17.0 (`ae8ac4e`). Pack honours
  it from 11.19.0. It works like `--before`: `npm-pick-manifest` picks the highest version
  published before the cutoff. **It forces full packuments**: pacote sets
  `fullMetadata = before ? true : opts.fullMetadata` (`pacote lib/fetcher.js:78-79`). It affects
  resolution only (`install`/`update`), not `ci`. If `audit fix` is blocked by the window, npm warns
  and exits non-zero (11.18.0).
- **`package-extensions.js` (`packageExtensions`)**, npm 12.0.0-pre.1 (`ce7681f`). This is root-only
  `package.json` policy that adds missing `dependencies`/`optionalDependencies`, or merges
  `peerDependencies`/`peerDependenciesMeta`, into third-party manifests before resolution. Keys are
  `name[@range]` and at most one selector may match a package. Deletions are not allowed. Installed
  package.json files are not rewritten. Effects: it changes the graph and therefore placement, records
  `packageExtensionsApplied` on nodes and `packageExtensionsHash` on the root entry, forces
  lockfileVersion 4, and lets `npm ci` detect stale extension state. Publishing a non-private
  package that contains it is refused. Docs: `docs/lib/content/configuring-npm/package-json.md:1036`.
- **`npm-extension.js` (`.npm-extension.mjs`/`.cjs`)**, 12.0.0-pre.2 (`58cd8f5`). An imperative
  `transformManifest(pkg, context)` that runs before `packageExtensions`. It may change only the
  four dependency fields. It records `npmExtensionApplied` / `npmExtensionHash` and forces v4.
  Config: `extension-file`, `ignore-extension`. A parity tool would have to **execute project JS
  during resolution** to reproduce it. Kite would have to refuse it or shell out to node.
- **`patched-dependencies.js` / `patch.js` (`npm patch`)**, 12.0.0-pre.1 (`1db885c`).
  `patchedDependencies` in the root package.json maps a selector to unified diffs in `patches/`.
  Patches are applied during reify, after extraction, for any install strategy. They are **not**
  disabled by `--ignore-scripts`. A content hash is recorded per node (`patched`) and forces
  lockfileVersion 4. Failures are hard errors by default (`--allow-unused-patches`,
  `--ignore-patch-failures`). Commands: `npm patch add|commit|update|ls|rm`. pacote 22 strips
  `patchedDependencies` from packed manifests. Effect: the files in `node_modules/<pkg>` differ from
  the tarball, so Kite's hard-link-from-store model must store patched variants under a different key.

### 3b. Other features in Kite's area

- **Install-script policy:** see 3a. In **npm 12, dependency scripts are not run by default**. In
  npm 11.16+ they run unless explicitly denied, with an advisory.
- **`--before` / minimum release age:** see 3a. `--before` itself predates 10.9.
- **`overrides`:** a series of correctness fixes, all affecting trees that use overrides: conflict
  resolution (11.2.0/arborist 9.0.1 `b9225e5`), workspaces respect overrides on later installs
  (9.0.2), semantic conflict detection (11.6.3), sibling override sets via the common ancestor
  (11.12.0), propagation through Link nodes (11.14.0), only forwarding Link overrides when a rule
  names the target (11.15.0), across `file:`/workspace link boundaries (11.18.0), an infinite loop
  with bundled deps plus overrides (12), override-aware `canDedupe`, and normalization of empty
  overrides (12) [CL][src]. **Implication: if Kite implements overrides, target the npm 11.21
  semantics.** npm 10.9's override handling was visibly buggy and was only partly backported in
  10.9.7 (`bbcd455`).
- **Workspaces:** removed workspaces are pruned from the lockfile (11.15.0), `npm link <path>
  --workspace` scope (11.18.0), many linked-strategy workspace fixes, `npm exec` uses a workspace's
  own `node_modules/.bin` (11.18.0), and `query --package-lock-only` in workspaces (11.7.0). The
  hidden-lockfile freshness check (`assertNoNewer`) now also walks workspace dirs outside
  `node_modules` (11.x) [src]. Prepare scripts in workspaces run concurrently (documented 11.7.0).
- **`install-strategy=linked`** (isolated, pnpm-like `.store`) **graduated to stable** in
  11.18.0 / 12.0.0-pre.2 (`abd8c6b` / `86416a6`). It is still not the default. npm itself now
  recommends `linked` "to catch phantom dependencies" (`fdcfcee`). The hidden lockfile records the
  `.store` layout (`6968015`). For Kite this is an opt-in mode with an npm-defined on-disk format.
- **`npm ci` validation:** 1b-5 (fresh ideal tree, peerOptional leniency); npm 12 rejects stale
  patch/extension hashes, `ELOCKFILEVERSION` for >4, and ignores shrinkwraps.
- **Registry/auth:** optional env-var replacement `${VAR?}` in `.npmrc` (11.6.0, `bdcc10d`; Kite
  reads `.npmrc` layers in `config.rs`, so check that such lines are skipped or refused, not
  misparsed); `replace-registry-host` accepts URL prefixes (11.18.0); the registry protocol and path
  are preserved when replacing a host (9.1.0/9.1.4); proxy env vars shown in `config list` (11.8.0);
  `cafile` replaces `certfile` (11.0, then certfile brought back in 11.6.1); git `https` URLs are
  preserved instead of becoming `git+ssh` (12 / pacote 22).
- **`npm sbom`** (pre-dates 10.9): deduped components (11.1.0, 11.14.0), legacy license arrays
  (11.11.0), CycloneDX `serialNumber` preserved (11.8.0), percent-encoded `vcs_url` (11.18.0); in 12,
  CycloneDX names come from package.json, not directory names (breaking).
- **Provenance and signatures:** `npm audit signatures` handles keyless (Sigstore/Fulcio)
  attestations (11.11.0; pacote 21.4.0 skips the registry-key check for keyless), `audit
  --include-attestations` outputs bundles (11.12.0; pacote 21.5.0 exposes `_attestationBundles`),
  pacote 22.0.1 (npm 12.2.2) rejects signed manifests whose name, `_id` or version key mismatch
  (`EMANIFESTMISMATCH`, also in pacote 19.0.3 for 10.9.10; not checked for 11.21.3's pacote 21.5.2),
  `--provenance-file` wins over OIDC auto-provenance (11.20.0).
- **Trusted publishing:** OIDC publish (11.5.0, `1cce318`), provenance by default only for OIDC
  (11.5.1), CircleCI OIDC (11.11.0), `npm trust` to configure trusted publishers (11.10.0) with
  permissions (11.15.0), `dist-tag` via OIDC (11.21.0 / 12.2.0), `npm stage` (staged publishing,
  11.15.0) and stage-only granular tokens (11.20.0). Out of Kite's scope (no `publish`).
- **Misc:** `npm undeprecate` (11.1.0), `u` alias for update (11.13.0), `npm cache npx` (11.2.0),
  concurrent npx calls (11.6.1), `lockfileString()` arborist API (11.14 / arborist 9.5.0).

---

## 4. Performance work inside npm since 10.9

npm's install architecture has not changed. The visible performance work is small CPU trimming.

- **Node compile cache**: `module.enableCompileCache()` if present (10.9.1 `c7fe0db`, 11.0
  `e19bff0`) [CL]. This cuts startup by caching V8 bytecode.
- **arborist CPU fast paths (Nov 2026; arborist 10.0.5 / 9.9.4, npm 12.2.3 / 11.21.3)** [CL][src]:
  - `case-insensitive-map.js`: skip `normalize('NFKD').toLowerCase()` for keys that are already
    lowercase ASCII (`dc95d49`). Measured on a large workspace: lockfile writer CPU 6.39 -> 5.29 s
    (-17%), wall -22%.
  - `node.js` named-edge refresh returns early for empty leaves (`d1994aa`): -9% CPU, -12% wall.
  - Bundled-dependency traversal uses a Set (`85bc51e`), and bundle checks are skipped when no
    override applies (`f2dea93`).
  - These show npm's resolve/lockfile path costing **seconds of CPU** on big trees. Kite's Rust
  equivalents should already be far below that. One idea to take: avoid Unicode case-folding for
  ASCII names when Kite builds its case-insensitive lookups [inf: check `src/resolve/tree.rs`].
- **Network**: `@npmcli/agent` now applies the idle timeout to kept-alive sockets, and drains requests
  queued behind `maxSockets` when a connect fails, which fixes hangs (npm/cli#9386) [src].
  `promise-retry` was replaced with `@gar/promise-retry` (11.11.0). Optional peers that cannot be
  installed are no longer fetched (11.20.0 / 12.1.0, `dc43591`), which saves packument requests.
  There is **no HTTP/2**: no `http2` or `allowH2` reference in `make-fetch-happen/lib` or
  `@npmcli/agent/lib` at v12.2.3 [src]. Transport is minipass-fetch over Node `https` agents,
  `maxsockets` **15 per origin** (default unchanged since 10.9: `definitions.js` at both tags).
- **cacache**: writes a `CACHEDIR.TAG` (new `lib/util/cache-dir.js`) and has small write/tmp/index
  changes. There is no structural change [src].

How npm's network layer behaves on the cold path (for reference; v12.2.3) [src]:

- **Packuments**: pacote `RegistryFetcher` asks for the abbreviated ("corgi") document,
  `Accept: application/vnd.npm.install-v1+json; q=1.0, application/json; q=0.8, */*`
  (`pacote lib/registry.js:15`). It switches to the full document (`fullMetadata`) when `before`
  or `min-release-age` is set (`fetcher.js:78-79`), when `verifySignatures` is set
  (`registry.js` `manifest()`), or when a corgi request 404s. The latter is a fallback for registries
  without corgi support (`registry.js:105-112`). Results are memoized per command in
  `packumentCache` keyed by `full:` or `corgi:` plus the URL (`registry.js:37, 82-103`), so the same
  name is never fetched twice in one run. For Kite, a `min-release-age` feature means full
  packuments, which are often 10-100x larger. Kite should cache those separately from corgis, as pacote does.
- **HTTP cache**: make-fetch-happen stores responses in cacache. Index entries are appended to bucket
  files under `index-v5/` (path from the sha256 of the key), each line holding the sha1 of the JSON
  entry. Content goes under `content-v2/<algo>/<hex>`, addressed by SRI integrity. Default
  `cache: 'default'` revalidates with ETag / Last-Modified per http-cache-semantics [src: module
  layout; known design]. Tarballs are stored compressed and **extracted on every install**. npm has
  no extracted store and no hard links, which is why npm's warm path (~7 s) is barely better than
  its cold path (~9 s).
- **Concurrency**: buildIdealTree drains its dependency queue with
  `promiseCallLimit(queue)`, whose default limit is `availableParallelism() - 1`
  (`node_modules/promise-call-limit/.../index.js:32-35`), so manifest fetches are bounded by
  CPU count, not by the 15 sockets. On a 4-CPU CI runner that is 3 concurrent resolution tasks
  [inf: the exact inner fan-out per task was not traced]. Reify extraction also uses `promiseCallLimit`
  (`reify.js:1054`).
- Kite takeaway: npm offers nothing to copy for the cold path beyond the corgi/full split and the
  per-run packument memo, which Kite already has in kind. Kite's levers remain connection reuse,
  HTTP/2 if the registry offers it, more concurrency, and streaming decompression.

---

## 5. What npm still does not do, where a parity-bound tool cannot follow rivals by copying npm

- **No reusable extracted store**: every install re-extracts tarballs from cacache. Rivals (pnpm, Bun,
  aube) and Kite link from a store. Kite already diverges here *invisibly*, which is the right place
  to diverge.
- **No HTTP/2 or HTTP/3, a fixed 15 sockets per origin, CPU-bounded resolution concurrency** (section 4).
- **No side-effects cache** for built native deps (pnpm caches post-build package contents). With npm
  12 blocking scripts by default this matters less for npm users, but rivals use it to make
  script-heavy warm installs cheap.
- **No catalogs or version-sharing primitives** for workspaces (pnpm/yarn/bun catalogs). There is no
  topological, parallel `npm run --workspaces` (npm runs workspaces sequentially; prepare runs
  concurrently).
- **Isolated layout is opt-in**: `linked` is stable but not the default. A parity tool can offer
  `linked` as an opt-in mode only if it reproduces npm's `.store` layout and hidden-lockfile
  records exactly. Rivals' isolated layouts (pnpm's `.pnpm`, Bun's) are not npm-compatible.
- **No auto-install before `run`** (aube's `aubr`, nub). A tool that must produce npm's tree can
  still offer a "run, and `ci` first if the hidden lockfile is stale" convenience, since that changes
  no on-disk format.
- **Trusted-dependency defaults**: Bun ships a built-in trusted list. npm 12 has no default allow-list
  (an empty policy blocks everything). A parity tool must not add a default list in the npm-12
  profile, because that would change `node_modules`. It can offer one as an opt-in.
- **Binary or other fast lockfiles**: npm keeps JSON lockfiles, and Kite must too.

---

## Work lists

### npm 11 parity (target 11.21.3, the npm in Node 24/26 LTS)
1. Write `libc` in lockfile and hidden lockfile metadata (`lockmeta.rs:23-42`; flip test at `:234`). **S**
2. Port the npm 11 fixpoint `calcDepFlags` and the new `optionalSet` boundary (`resolve/flags.rs`, `resolve/build.rs` `optional_set`). **M**
3. Keep failed optional nodes as inert in the lockfile; skip versionless ones (`resolve/build.rs:876-890`; lockfile writer). **S/M**
4. peerOptional resolver fixes a-d (`resolve/build.rs`): re-queue on save, peer&&optional prune, prefer existing node, skip uninstallable optional peers. **M**
5. `ci` validation: fresh ideal tree (ignore foreign-platform optional lockfile entries) and peerOptional leniency when save=false. **S/M**
6. Respect `--ignore-scripts` for link `prepare` (`install.rs:889-890`). **S**
7. `npm_command=run` (`main.rs:313`). **S**
8. Semver oracle 7.8.6 (build metadata stripped from ranges, X-range order, `~` with includePrerelease) (`semver.rs` and fuzz harness). **S/M**
9. Add parity fixtures for `directories.bin` packages read from disk, and for bin removal with non-normalized `bin` (bin-links 5.0.1 / package-json binDir). **S**
10. Run `harness/parity.sh` and `resolve-parity.sh` against Node 24's npm 11.21.3 in CI, next to 10.9.9.

### npm 12 parity (target 12.2.x; only in Node 27 pre-releases today)
1. allowScripts engine: `script-allowed.js` identity rules, policy sources, default-deny, bins still linked, workspace and dangerously-all bypass, bundled never allowed (`install.rs:857-899`, `config.rs`). **L**
2. Root `preinstall` before fetch/extract (`install.rs:933-951`). **S**
3. Ignore root and in-tarball `npm-shrinkwrap.json`; stop refusing `_hasShrinkwrap` deps; never write `hasShrinkwrap` (`resolve/mod.rs:187`, `resolve/build.rs:483`, `install.rs:476`, `lockmeta.rs:37,117`). **S**
4. `npm start` without a script: no `server.js` fallback (`run.rs:240`); banner moved to notice logs (`run.rs:292-298`). **S**
5. bin-links 7 `fixBin` (stat, then chmod only if needed) (`bins.rs:164-171`). **S**
6. lockfileVersion 4: keep refusing until (7). Accept empty `overrides: {}`. **S**
7. Later, as features: `patchedDependencies` (needs a patched-variant store key), `packageExtensions` (pure data, feasible), `.npm-extension` (needs a JS runtime; refuse), `min-release-age` (needs full packuments), `allow-git`/`allow-remote` defaults with git/URL deps.

### Could not verify
- The exact stderr format of npm 12's `log.notice('run', ...)` banner.
- Whether 11.21.3's bundled pacote 21.5.2 contains the manifest-identity check (there is no tag in the pacote clone; 19.0.3's appears in npm 10.9.10).
- The binDir effect on real installs (item 1b-9) and the exact concurrency fan-out of buildIdealTree: inferred, not tested.
- Future Node bundling (Node 22 picking up 10.9.10+, Node 27 GA date).
