# Kite discovery report, December 2026

This report answers three questions about Kite 0.2.0: which features rivals have that Kite lacks, where
rivals are heading, and how to make Kite faster for its real use (Docker image builds and CI).

How it was produced:

- 24 rival and reference repositories were cloned and read at their December 2026 state (Bun, pnpm, npm,
  Yarn 4 and 6, aube, nub, utoo, vlt, orogene, Deno, uv, oxc, swc, esbuild, TypeScript 5.9 to 7,
  ts-blank-space, amaro, Turborepo and others).
- Kite itself was profiled to find its hot spots (`lanes/00-kite-baseline.md`).
- Defects that the reading suggested were reproduced or refuted (`lanes/20-verification.md`).
- The top speed ideas were built as throwaway prototypes on copies of Kite and measured, with the npm parity
  harness and `cargo test` run after each (`lanes/30` to `lanes/34`). The patches are in `patches/`.

The study itself changed nothing in `src/`. Every number comes from one 4-CPU Linux x64 sandbox, on tmpfs unless stated,
with baseline and prototype binaries run alternately in the same session. Trust the ratios more than the
absolute times. Bun always ran on its own `bun.lock`, so its rows are timing comparisons only: it does not
produce npm's tree.

## What has been implemented since

Items 2, 3 and 6 of the suggested order, the registry-certificate part of item 4, and most of item 9 are now
in the code on this branch (see `CHANGELOG.md`, "Unreleased"). Each change passed the npm or tsc parity
harness and `cargo test`:

- Custom certificate authorities and `.npmrc` proxy settings (part of Part 1, gap 1). Private and scoped
  registries and auth tokens are still missing.
- DNS cache, `KITE_LINK_MODE`, `kite fetch`, and the README's Docker section (ranked changes 2, 3, 9).
- All nine defects in "Confirmed defects" except the cosmetic usage-text gap in the README command table.
- The resolver changes (ranked change 5) and speculative prefetch (10).
- The no-op fast path, parse-once and less serial work (4, 7), and fewer system calls (6).
- The `kite build` coverage changes, without declaration files and the build record.

Held back for a decision: libdeflate and jemalloc (each adds a C library), the `kite build` record that skips
unchanged files (it slows clean builds by about 27 ms), oxc 0.162 (it prints some numbers in hex where tsc
keeps them as written), and declaration files (97.2% match). Not started: workspaces, `overrides`, private
registries and auth, the npm 11 and 12 profiles, and the README benchmark re-run.

## Summary

**The main findings**

1. **`kite ci --omit=dev` in a later Docker layer is the most expensive thing in the owner's flow, and it is
   avoidable today.** It took 3.95 s in a real Docker build of the 306-package Chief fixture, because
   hard-linking from the store in the layer below makes overlayfs copy and sync every file.
   `kite install --omit=dev` leaves the same tree as `npm ci --omit=dev` in 0.09 s.
2. **Bun 1.4 is ahead of Kite on warm and no-op installs.** The README compares against Bun 1.2.23. On this
   machine Bun 1.4.4 was 1.8 to 2.4 times faster warm and 4 to 5 times faster on a no-op.
3. **The prototypes close most of that.** Cold installs reach Bun's speed on the medium fixture, no-op
   installs become 2 to 2.8 times faster than Bun, fresh resolution gets 4 times faster with 20 times less
   memory, and warm installs improve by about 40% (Bun stays about 1.8 times ahead there).
4. **Kite's parity target has moved.** Kite matches npm 10.9, which only Node 22 ships. Node 24 and 26 ship
   npm 11.21, and npm 12 blocks dependency install scripts by default. `kite build` matches TypeScript 5.9.3;
   TypeScript 6 changed defaults and 7 is out.
5. **The biggest adoption blocker is registry configuration**: no private or scoped registries, no auth, no
   custom certificate authority. Workspaces and `overrides` come next.
6. **Nine defects were found**, including one where Kite silently installs fewer files than npm from a
   multi-part gzip tarball.
7. **`kite build` is Kite's strongest area.** It is about 10 times faster than TypeScript 7's `tsc --noCheck`
   and about 60 times faster than 5.9 on a 902-file project. Running that real project also exposed two
   output differences from tsc that the CI fixtures miss.

**Suggested order of work**

| # | Do this | Why first |
|---|---|---|
| 1 | Change the Dockerfiles: prune with `kite install --omit=dev` | No code. Saves seconds on every image build. |
| 2 | Fix the confirmed defects | Each one is a case where Kite differs from npm without saying so. |
| 3 | Ship the small measured speed changes: DNS cache, link mode, no-op fast path | Small diffs, parity held, large effect in CI and Docker. |
| 4 | Registry configuration: `registry`, scoped registries, auth, `cafile`, proxy | The most common reason a team cannot use Kite at all. |
| 5 | An npm 11 behaviour profile, chosen from the Node on `PATH` | Most users on a current LTS have npm 11. |
| 6 | The resolver changes (typed metadata parse, trimmed cache, lazy edges) | 7.2 s to 1.8 s, and 4.9 GB to 248 MB, which matters in small CI containers. |
| 7 | Re-run and correct the README benchmark | The published comparison is against a Bun version from before its rewrite. |
| 8 | Workspaces, then `overrides` | The next blockers after registries. |
| 9 | The remaining speed work (fewer system calls, libdeflate, `kite fetch`) | Real but smaller gains. |
| 10 | An npm 12 profile and TypeScript 6 defaults | Needed before Node 27 and as new projects move to TypeScript 6 and 7. |

## Part 1: Feature gaps

Ranked by how many rivals have the feature, how often it blocks adoption, and how well it fits Kite's
"same result as npm, or refuse" rule. The last column says whether Kite can add it and still produce npm's
exact output.

| # | Gap | Who has it | Why it matters | Parity |
|---|---|---|---|---|
| 1 | **Private and scoped registries, auth tokens, custom certificate authorities.** Kite reads `.npmrc` but refuses any `registry` other than npmjs (`src/config.rs:242-248`), ignores auth lines, and cannot trust a CA outside its built-in list (no `cafile`, no `SSL_CERT_FILE`). | Every rival. Bun also reads `NPM_CONFIG_USERCONFIG` as `actions/setup-node` writes it. | The most common blocker in a company: private packages, a registry mirror, or a TLS-inspecting proxy. The CA gap reproduced here: stock Kite cannot download in this sandbox. | Safe. npm defines the behaviour. |
| 2 | **Workspaces.** | Every rival. pnpm's and Bun's 2026 feature streams assume monorepos. | The most common blocker for monorepos. `--workspace` selection in `run` depends on it. | Safe but large: npm's workspace placement and lockfile entries must be matched exactly. |
| 3 | **`overrides`.** | aube, utoo, Bun, pnpm, Yarn, npm. | The standard way to patch a vulnerable transitive dependency. Kite refuses a project that has them (`src/resolve/mod.rs:182`). | Safe; npm's override rules are intricate. |
| 4 | **Supply-chain controls, as npm defines them:** `min-release-age` (npm 11.10), the script allowlist `allowScripts` (default in npm 12), `audit`. | All rivals, most as defaults. | This is where the ecosystem moved in 2026 (Part 2). Kite runs every install script (`src/install.rs:857-899`) and has only an absolute `--before`. | Safe if Kite follows npm's own keys and defaults per npm version. Copying rivals' stricter defaults would break parity. |
| 5 | **Docker and CI commands:** `kite fetch` (fill the store from the lockfile alone), a link-mode setting, store management (`store dir`, `prune`, `clean`), `--offline`, a GitHub Action. | pnpm `fetch`; Bun `pm fetch`, `pm cache pack/unpack/prune`, `--offline`; uv `UV_LINK_MODE`, `cache prune --ci`; nub ships `nubjs/nub/npm-ci@v0`, aimed at exactly Kite's `ci` use. | Matches the owner's usage. `fetch` and link mode were prototyped and measured (Part 3). | Safe: none changes the installed tree. |
| 6 | **Git, tarball-URL and `file:` tarball dependencies.** | Every rival. | A minority of projects need them, but each one is a hard refusal today. npm 12 refuses git and tarball-URL dependencies by default, so demand should fall. | Safe. |
| 7 | **Inspection commands:** `why`, `outdated`, `ls`. | Bun, pnpm, npm, utoo, vlt. | Daily-use commands; without them users keep npm installed. | Safe: read-only, output format is the only question. |
| 8 | **Running several scripts at once** (`--parallel`, `--sequential`, name patterns) and **remote `exec`** (`npx`-style). | Bun, pnpm, aube. Not npm. | Convenience. Remote `exec` is a deliberate omission today (`src/run.rs:349`); users who run `npx create-...` still need npm. | An extension beyond npm, so opt-in. |
| 9 | **`kite build` coverage:** enums, namespaces, decorators, JSX, declaration files, CommonJS, `rewriteRelativeImportExtensions`. | swc, esbuild, oxc, TypeScript 7. | Each refusal sends a project back to `tsc`. See Part 3 for what was prototyped. | Each needs the tsc-equality harness; oxc's enum, namespace and decorator output differs from tsc's today. |
| 10 | **`patch` and `packageExtensions`.** | Bun, pnpm, Yarn; npm 12 adds both, with lockfile version 4. | Arrives with an npm 12 profile. | Safe once npm 12 is a target. |
| 11 | **Windows.** | Bun, pnpm, aube, nub, uv. | Needed for general adoption, not for Docker or CI on Linux. | Safe, large. |

Two smaller items that are cheap and visible:

- **A relative `--before`** (`--before 7d`), the "cooldown" every rival now has. Kite already has the
  absolute form (`src/resolve/mod.rs:50`).
- **`proxy` and `https-proxy` in `.npmrc` are silently ignored** (`src/config.rs:64-65` lists them as
  harmless). Where npm would use the proxy, Kite fails to connect with no hint why.

What Kite has that no rival does: every Rust rival that offers a hoisted `node_modules` (aube, utoo, Yarn 6,
pnpm's hoisted linker) uses its own placement algorithm and its own state files, and none tests its tree
against real npm. "Exactly npm's output" is still unique to Kite. That is the reason to add the features
above in npm's shape and not a rival's.

## Part 2: Where rivals are heading

State of the field in December 2026, checked in each project's git history:

| Tool | Now | Notable in the last year |
|---|---|---|
| Bun | 1.4.5, **rewritten in Rust** (1.4.0, August 2026) | 8-thread linking, streaming extraction, `--offline`, `pm fetch`, `pm cache pack/unpack`, `minimumReleaseAge`, a security-scanner hook, `audit` |
| pnpm | 12.27, **rewritten in Rust** (12.0, August 2026); the TypeScript line continues as 11.x | secure defaults, lockfile re-verification, npm-exact tarball parsing, hard-link-first, linking during downloads |
| npm | 10.9 on Node 22, 11.21 on Node 24 and 26, 12.x on Node 27 pre-releases | `min-release-age`, `libc` in lockfiles, default-deny install scripts, lockfile version 4, `patch` |
| Yarn | 4.x; Yarn 6 ("zpm", Rust, GPL-3.0) at release candidate | default-deny scripts (4.14), one-day cooldown (4.15), approved-source lists |
| aube (jdx) | 2.11, new in April 2026, Rust, MIT | near-weekly speed releases, OSV malware checks, provenance hooks, build sandboxing planned as default |
| nub | new in 2026; a fork of aube plus oxc | positions itself as a faster `npm ci`, ships a GitHub Action |
| utoo (Ant Group), vlt | active | server-side dependency resolution; vlt tried npm's smaller metadata format and reverted |
| uv (Python) | 0.13 | profile-guided builds, reflink by default, cache I/O work, relative cooldown, `audit` |
| TypeScript | 6.0 (March 2026), 7.0 (July 2026, the Go port) | new defaults; the `typescript` package stops exporting the compiler API in 7 |
| esbuild | frozen since August 2026 | none |

Six directions stand out.

**1. Rust everywhere, so speed alone no longer sets a tool apart.** Bun, pnpm and Yarn all moved their
installers to Rust within one year, and two new Rust tools appeared. They trade the same techniques release
after release: fewer system calls per file, linking while downloads are still running, capped link threads
(Bun 8, pnpm 16), one-pass decompression, memory-mapped metadata caches, profile-guided builds. pnpm gates
every pull request on an integrated benchmark with a 5% or 2 ms tolerance.

**2. Secure-by-default installs.** This is the clearest shift of 2026:

- Dependency install scripts are blocked unless allowlisted in Yarn 4.14+, Yarn 6, pnpm 11+, Deno, aube and
  now **npm 12**. Bun runs them only for a built-in trusted list.
- A 24-hour release-age cooldown is the default in Yarn, pnpm, Deno and aube. npm has the setting
  (`min-release-age`, 11.10) but leaves it off.
- pnpm re-checks every lockfile entry against policy on frozen installs, to catch a lockfile written under
  weaker settings. pnpm 12.24 also reads every tarball "the way npm does, or refuses it".
- Audit against OSV, provenance checks and trust-downgrade checks are spreading (pnpm, aube, Bun, uv).

For Kite this is mostly a parity matter: once npm 12 is a target, default-deny scripts are npm's behaviour.

**3. Docker and CI as first-class uses.** `fetch` from a lockfile alone, offline installs, packing the cache
into one file, link-mode settings and official GitHub Actions are now standard. pnpm documents the overlayfs
problem that Kite's `ci --omit=dev` step hits.

**4. npm itself is moving.** See "The parity target is moving" below.

**5. Resolution is moving to the server.** utoo, vlt and pnpm's registry product resolve the dependency
graph remotely and send the client a finished plan. Kite cannot use this and keep npm parity, but it shows
where rivals think the remaining cold time is: metadata. That matches the baseline, where parsing registry
metadata was Kite's largest hot spot.

**6. TypeScript is changing under `kite build`.** TypeScript 6 changed defaults (`rootDir`, `alwaysStrict`,
newer `target` values) and TypeScript 7 removes `baseUrl`. Node now strips types natively, which covers the
simplest uses of a transpiler. oxc gained isolated declarations, which makes `.d.ts` output possible without
a type checker. esbuild is frozen; swc and oxc are the active Rust transpilers.

A smaller theme: utoo, vlt and pnpm are adding machine-readable output and permission settings aimed at
coding agents.

## Part 3: Speed roadmap

### Where Kite stands

Medians in milliseconds unless stated. "Large" is a 914-package, 40,000-file project; "medium" is
`tests/fixtures/chief` (306 packages). Each "prototypes" figure is the combined build of one lane. The lanes
were not merged into one binary, so no single build has been measured with everything. Sessions differ by up to 25% for the same binary, which
is why the baseline's own figures elsewhere in this folder are not identical to these.

| Path | Kite 0.2.0 | Prototypes | Bun 1.4.4 | npm 10.9 |
|---|---:|---:|---:|---:|
| Docker prune step, medium, real Docker | 3,950 (`ci --omit=dev`) | 88 (`install --omit=dev`, no code change) | not comparable | not run in Docker |
| Cold install, medium, local mirror | 565 | 399 | 414 | not run |
| Cold install, large, local mirror | 910 | 719 | 738 | not run |
| Cold install, large, mirror with 20 ms latency | 1,164 | 964 to 1,011 | 876 | not run |
| Cold install, medium, real registry, slow DNS | 12,784 | 493 to 1,069 | 3,188 to 4,199 | about 8,500 |
| Warm install, large | 210 | 120 | 67 | 7 to 12 s (ext4) |
| Warm install, medium | 103 | 66 | 41 | 7 to 12 s (ext4) |
| No-op install, large | 128 | 9.4 | 26 | 918 |
| No-op install, medium | 37 | 5.1 | 9.7 | 450 |
| Fresh resolve, large, metadata cached | 7.2 s, 4.9 GB | 1.8 s, 248 MB | 0.11 s | 11.4 s |
| Fresh resolve, medium, metadata cached | 1.26 s, 1.06 GB | 0.22 s, 55 MB | 0.03 s | 3.2 s |

`kite build` on a 902-file TypeScript project (clean build, then a rebuild with nothing changed):

| Tool | Clean | Nothing changed |
|---|---:|---:|
| Kite 0.2.0 | 119 | 120 |
| Kite with the build-record prototype | 146 to 151 | 54 to 59 |
| `tsc --noCheck` 7.1.1-rc (Go) | 1,205 | 1,173 |
| `tsc --noCheck` 7.0.2 (Go) | 1,498 | 1,550 |
| `tsc --noCheck` 5.9.3 | 8,986 | not run |

Kite is about 10 times faster than TypeScript 7 on a clean build and about 60 times faster than 5.9.
TypeScript 7.0.2's output matched Kite's on all 902 files.

### Ranked changes

Ranked by measured gain against effort and parity risk, weighted toward Docker builds and CI. Effort: S means
the prototype is most of the work, M means several hundred lines plus tests, L means a new subsystem. Every
row passed the parity harness against npm and `cargo test` in its prototype form.

| # | Change | Path | Measured | Effort | Risk | Patch |
|---|---|---|---|---|---|---|
| 1 | **Prune with `kite install --omit=dev`** instead of `kite ci --omit=dev` | Docker | medium 3.95 s to 0.09 s in Docker; large 12.8 s to 0.62 s on an ext4 overlay; layer 15.5 MB to 0.2 MB | none (Dockerfile) | `install` semantics: stray files in `node_modules` survive, install scripts are not re-run | none |
| 2 | **Resolve each host once per process** | cold | no change on a fast resolver; 12.8 s to 0.6 to 0.8 s on this sandbox's rate-limited resolver (medium, real registry) | S (+63 lines) | none found | `cold-install/idea1-dns` |
| 3 | **Link mode** (`KITE_LINK_MODE=auto\|hardlink\|copy\|clone`): copy when the store is in a lower overlay layer or on another filesystem, keep the store file's modification time, print one notice | Docker | `ci --omit=dev` over a lower-layer store: 3.95 s to 1.49 s in Docker, 8.4 s to 1.04 s on ext4 overlay; layer size unchanged | S to M (+172 lines) | a store in the *same* overlay layer (a dev container) is copied where a link was free: 2 times slower warm until `hardlink` is set | `docker-layers/0001`, `0004` |
| 4 | **No-op fast path** and parse-once | no-op | large 128 to 9.4; medium 37 to 5.1 | M | the saved state must cover everything that can change the result; six mutation scenarios passed | `warm-noop/p7`, `p8` |
| 5 | **Resolver: typed metadata parse, trimmed on-disk extract, lazy edge resolution** | resolve | large 7.2 s to 1.8 s and 4.9 GB to 248 MB; a cached `install express` 186 to 81 | M (six stacked patches) | a new cache file format shared between Kite versions needs a version key | `resolve/stack/0001`, `0003` to `0006` |
| 6 | **Fewer system calls per file**: directory-relative `openat`/`linkat`/`mkdirat`, no chmod where the umask already gives npm's mode, one `fstat` per file | cold, warm | cold 5 to 15% in every test (371k to 248k calls); warm large 224 to 182 | M: the cold and warm patches overlap in `link.rs` and `store.rs` and need merging | none found; modes checked under three umasks | `cold-install/idea4-syscalls`, `warm-noop/p1`, `p3` |
| 7 | **Less serial work in a warm install**: fewer lockfile copies, hidden lockfile built during linking, cached `ci` validation flags | warm | large 216 to 196 and 224 to 200 | S to M | the validation cache key must be complete | `warm-noop/p4`, `p4g` |
| 8 | **libdeflate** for tarballs up to 2 MiB, streaming above | cold | 3 to 14% wall, 30% less user CPU; also fixes the gzip defect below | M (+223 lines, needs the download and unpack split from `idea2`) | adds a C library (`libdeflate-sys`); without the 2 MiB limit it is 11% slower on a bandwidth-limited link | `cold-install/idea3-gunzip`, `idea2-split` |
| 9 | **`kite fetch`**: fill the store from `package-lock.json` alone | Docker | rebuild after a `package.json`-only change: 0.51 s (medium) and 1.23 s (large) instead of a cold install | S (+65 lines) | only pays off with change 3; without it the same flow takes 8.5 s | `docker-layers/0002` |
| 10 | **Prefetch transitive metadata speculatively** | cold resolve | 8.1 s to 5.4 s against a local replay server with 50 ms latency | S to M | a wrong guess costs one extra request | `resolve/p6` |
| 11 | **jemalloc** | no-op | no-op large 128 to 101; warm unchanged | S | adds a C library; skip if the fast path (4) lands, since it removes most of the same time | `warm-noop/p6j` |
| 12 | **Skip unchanged files in `kite build`**, using a record kept in Kite's cache | build | nothing changed 120 to 54; one file changed 145 to 64; clean build 119 to 146 (27 ms slower) | M (+384 lines) | relies on file change times, with a content hash for files changed in the same instant | `build/0006` |

Estimated only, not built: starting tarball downloads during resolution (1 to 3 s off a cold install with no
lockfile).

### Tried and not worth it

| Idea | Result |
|---|---|
| mimalloc | 8 to 15% slower cold and 20% slower warm with Kite's 64 threads |
| Separate network threads from CPU work, alone | no measurable change (it is only the frame libdeflate needs) |
| Place nested packages without waiting for the top level | no change; the wait costs 7 to 9 ms |
| Other SHA-512 libraries (`sha2` with assembly, `ring`, `aws-lc-rs`) | all 700 to 722 MB/s on this CPU, which has no SHA-512 instructions |
| Parallel writes inside large tarballs | no change |
| Fewer link threads | no change; the baseline's "4 threads beat 64" did not reproduce |
| A hand-written metadata scanner | no change once the typed parse is in |
| npm's abbreviated metadata | not usable: it lacks `license` and `libc`, and npm 10.9 itself fetches full metadata |
| Reusing one oxc arena per build thread | 124.1 against 124.0 ms |
| No marker writes on overlayfs | no change; the link-mode change already removes every store write |
| Skipping the tree wipe in `ci --omit=dev` | breaks `npm ci` semantics for no gain over change 1 |

### Why Bun is still ahead where it is

- **Warm installs (about 1.8 times).** Both tools now make the same 40,000 `linkat` calls at the same cost
  per call. Kite additionally checks every store file before linking it (about 38,000 `fstatat` calls,
  10 ms), spends about 40 ms more user CPU on index and lockfile handling, and has about 10 ms of tail work.
  Closing the gap fully means reflinks or giving up per-file validation, which Bun does not do at all.
- **Fresh resolution (9 to 17 times).** After the typed parse, a third of Kite's remaining time is
  recomputing dependency edges; an incremental version is the next thing to try. Bun also resolves into its
  own lockfile format, with none of npm's placement rules to reproduce.
- **Cold installs on the large fixture.** The remainder is two 40 to 50 MB tarballs that each hold one
  157 MB file, handled on one thread, and `next` starting late in lockfile order.

### `kite build`: coverage and correctness prototypes

These are not speed changes, but they came out of the same lane. All eight commits together pass
`cargo test`, `harness/build-parity.sh` on all 10 fixtures against tsc 5.9.3, 6.0.3 and 7.0.2, and a
70-setting `module` by `target` matrix with no mismatches on four tsc versions.

| Change | Result | Verdict | Patch |
|---|---|---|---|
| Rewrite `export * as ns` as tsc does when `module` is unset, `es2015` or `es6`; refuse `import source` | matrix mismatches 4 to 0 | adopt | `build/0001` |
| Pick tsconfig defaults by the installed TypeScript major (5, 6 or 7); with none installed, refuse settings the versions disagree on | each of 14 version fixtures matches its own tsc or is refused | adopt | `build/0002` |
| oxc 0.158 to 0.162 | no source change, no speed change, binary 370 KB larger; `rust-version` must rise to 1.98 | adopt | `build/0003` |
| Keep regex flag order and `</script` as written | 897 of 902 files matched tsc before, 902 of 902 after (a defect in 0.2.0, below) | adopt | `build/0004` |
| Accept namespaces that hold only types | fixtures pass on 5.9, 6 and 7 | adopt | `build/0007` |
| JSX `preserve` and `react-native` | fixtures pass on 5.9, 6 and 7 | adopt | `build/0008` |
| `.d.ts` through oxc's isolated declarations | Kite refused exactly the 442 files tsc refuses, and 447 of the other 460 (97.2%) matched tsc | not ready: the other 13 depend on tsc's type checker, so it stays off unless `KITE_EXPERIMENTAL_DTS=1` | `build/0008` |

`rewriteRelativeImportExtensions` was not attempted.

### Docker recipe for today's Kite

```dockerfile
FROM node:22-bookworm-slim AS build
WORKDIR /app
COPY package.json package-lock.json ./
RUN kite ci                    # store and node_modules in one layer: hard links share the data
COPY . .
RUN kite run build
RUN kite install --omit=dev    # removes dev packages in place; same tree as npm ci --omit=dev

FROM node:22-bookworm-slim
WORKDIR /app
COPY --from=build /app/package.json ./
COPY --from=build /app/node_modules ./node_modules
COPY --from=build /app/dist ./dist
```

For a single-stage image, keep everything up to the prune step and only swap `kite ci --omit=dev` for
`kite install --omit=dev`. If the final stage should install by itself, mount the builder's store read-only:
`RUN --mount=type=bind,from=build,source=/root/.cache/kite,target=/root/.cache/kite kite ci --omit=dev`
(0.4 s, no store in the image). `lanes/30-proto-docker-layers.md` has the full measurements, the Dockerfile
for after changes 3 and 9, and draft README wording.

Two facts explain the Docker numbers:

- The cost of linking from a lower layer is overlayfs syncing each copied-up file, not the copy. On tmpfs
  there is no gap; on a real disk it is 2.4 to 9 times.
- Docker's containerd image store ships only files that differ from the layer below, so today's hard-linked
  `ci --omit=dev` layer is 15.5 MB even though 290 MB were copied on the build machine's disk. A plain copy
  would ship 370 MB; keeping the modification time brings it back to 15.5 MB.

## Confirmed defects

| # | Defect | Evidence | Fix |
|---|---|---|---|
| 1 | **Multi-part gzip tarballs.** Kite reads only the first gzip member (`src/extract.rs:67`): files in later members are silently dropped while the integrity check passes. npm extracts all of them. Kite also accepts trailing garbage that npm rejects. | Reproduced; whether such tarballs exist on the public registry is not known. | The libdeflate prototype matches npm on all 8 edge cases. |
| 2 | **`export * as ns` with `module` unset, `es2015` or `es6`.** tsc 5.9.3 rewrites it to an import plus an export; Kite passes it through. All CI fixtures use `ESNext`. | Reproduced. | `build/0001` fixes it and adds a `module` by `target` matrix. |
| 3 | **Silent fallback to copying.** After the first cross-filesystem link error Kite copies every file for the rest of the run and prints nothing (`src/link.rs:58-67`). Any Docker cache mount triggers it. | Reproduced. | Link mode (change 3) prints one notice. |
| 4 | **Script environment differs from npm.** `npm_config_*` variables are missing, `node-gyp-bin` is not on `PATH`, and the user agent is `kite/0.2.0 linux x64` (`src/run.rs:81-154`). | A `node-gyp rebuild` install script fails with exit 127 under `kite ci`; `only-allow npm` exits 1; `kite run env` exits 1. | Not prototyped. Small. |
| 5 | **`kite run` never loads configuration** (`src/main.rs:263-316`), so `ignore-scripts` and `script-shell` have no effect on it. | Read in source. | Not prototyped. |
| 6 | **An empty stray folder in `node_modules`** is removed by npm and kept by Kite. | Found during the warm lane; the unmodified baseline does the same. | Not prototyped. |
| 7 | **Regex literals and `</script` in `kite build`.** oxc's printer sorts regex flags (`/mg` becomes `/gm`) and escapes `</script`; tsc does neither. | 5 of 902 files in a real project differed from tsc. The CI fixtures did not catch it. | `build/0004`. Add a large real project to the build parity run. |
| 8 | **`displayName` added to `createReactClass({...})` calls** by `kite build`, even in files with no JSX. tsc never does this. | Reproduced with the 0.2.0 binary. | `build/0008` turns the oxc JSX transform off. |
| 9 | **Cosmetic:** `kite install --omit=dev` prints `0 removed` after removing the dev packages, and the usage text for `install` omits `--omit`. | Reproduced. | Not prototyped. |

Checked and found correct: `--ignore-scripts` with `prepare` matches npm 10.9, and `kite install --omit=dev`
is a correct prune. One lead is unsettled: npm may skip the implicit `node-gyp` build for a `file:` link
where Kite runs it.

## The parity target is moving

**npm.** From nodejs.org's release index on 2026-12-07:

| Node line | npm it ships |
|---|---|
| 22 (LTS) | 10.9.9 |
| 24 (LTS) | 11.21.3 |
| 26 (LTS) | 11.21.3 |
| 27 (pre-release) | 12.2.3 |

- **npm 11 against 10.9** is a short list of on-disk differences: a `libc` key in lockfiles (11.11.0),
  a rewritten dev/optional/peer flag calculation (11.6.1 to 11.6.3), failed optional dependencies kept as
  inert entries (11.3.0), `peerOptional` resolution fixes, `--ignore-scripts` also skipping `prepare` for
  `file:` links, `npm_command=run`, and semver 7.8 range handling. Each is roughly a dozen lines of branching.
- **npm 12 against 11** is a change of policy: dependency install scripts blocked unless listed in
  `allowScripts`, root `preinstall` run before anything is installed, `npm-shrinkwrap.json` ignored,
  lockfile version 4 when patches or package extensions are present, git and tarball-URL dependencies
  refused by default, and no `server.js` fallback for `npm start`.

Recommendation: select behaviour by npm version, defaulting to the npm bundled with the `node` on `PATH`,
with an explicit override. Today a Kite user on Node 24 gets a lockfile their own npm would write
differently. Details and source references are in `lanes/13-npm-target.md`.

**TypeScript.** `kite build` matches 5.9.3. TypeScript 6 defaults `rootDir` to the tsconfig folder, turns
`alwaysStrict` on, and moves the default `target`; Kite refuses `es2025` and `es2026`. TypeScript 7 removes
`baseUrl` and its `typescript` package no longer exports the compiler API, so the AST-comparison harness must
keep a 5.9 or 6.x parser. The build lane prototyped defaults chosen by the installed TypeScript major: with
it, every version fixture matches its own tsc or is refused (`patches/build/0002`).

## Benchmark claims to correct

- `.github/workflows/bench.yml:28` and `release.yml:109` pin `bun@1.2.23`, the last Bun before its Rust
  rewrite. Against Bun 1.4.4 on this machine Kite was slower warm (92 against 39 ms medium, 177 against 67 ms
  large) and on a no-op. The README's warm-install lead needs re-measuring on GitHub's runners before the
  wording changes in either direction.
- The bench workflow never measures npm or pnpm, so the README's npm row has no source in the workflow.
- Bun converts its lockfile on each cold run in the current setup, which inflates its cold time.
- The timing method adds about 29 ms to every sample, equally for all tools; it matters now that warm
  installs are under 100 ms.
- The README's `kite build` comparison ("27 ms vs 1.7 s") does not name the tsc version. It holds against
  5.9; against TypeScript 7 the gap is about 10 times.
- Worth adding: pnpm 12 and aube as rows, alternating runs, and the medians with their spread. pnpm's
  5%-or-2 ms gate on every pull request is a good model once the numbers are stable.

## Not verified, and what was blocked

- **Chief's real build logs.** The CloudWatch reader this session was given has no Logs permissions (every
  call returned `AccessDeniedException`), so "our usage" is taken from `harness/docker-layers.sh` and the
  changelog, not from measured Chief builds. See `lanes/02-chief-usage.md` for the policy it needs.
- **Docker's classic `overlay2` storage driver** was not run; by the raw overlay measurements its step-2
  layer would be the full 290 MB with either link or copy. The large fixture had one Docker run.
- **Latency numbers** come from a mirror that emulates delay itself; the kernel here has no packet shaping.
  The slow-DNS result is specific to a rate-limited resolver and is three runs on the medium fixture.
- **Platforms:** nothing was measured on ext4 for warm installs, on arm64, on macOS, or on a reflink
  filesystem.
- **Claims from secondary sources only:** that the Deno team is winding development down; that utoo and Yarn
  6 do not verify npm's `integrity`; that aube's hoisted tree differs from npm's (running `harness/parity.sh`
  against `aube ci --node-linker=hoisted` would settle it).
- **The patches are prototypes.** Each applies to the repository plus `patches/base-ssl-cert-file.diff`, a
  one-function change that made Kite trust `SSL_CERT_FILE` so it could download here. They carry tests only
  where a lane added them, and patches from different lanes touch the same files.

## What is in this folder

| Path | Contents |
|---|---|
| `lanes/00-kite-baseline.md` | Kite's architecture map, measurements and hot spots |
| `lanes/01-repo-inventory.md` | The repositories read, with licences and versions |
| `lanes/02-chief-usage.md` | The blocked Chief log lane |
| `lanes/10` to `lanes/19` | One analysis per rival group, each ending in a table of ideas with Kite `file:line` references |
| `lanes/20-verification.md` | Reproductions of the claimed defects |
| `lanes/30` to `lanes/34` | The prototype lanes: Docker layers, cold install, warm and no-op, resolve, build |
| `patches/<lane>/` | One patch per prototyped idea, plus each lane's combined diff |

Yarn 6 (`zpm`) is GPL-3.0 and pnpm's `pnpr/` directory is under PolyForm Shield. Ideas from them are
described in the lane reports in our own words; no code from either was copied into a patch.
