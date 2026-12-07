# Kite

**A fast JavaScript package manager written in Rust that is a drop-in replacement for npm.**

kite installs, resolves and runs JavaScript projects using npm's own `package-lock.json`.
Unlike other npm alternatives, it does not convert your lockfile or build a "similar" tree.
It produces **exactly** what npm 10 produces, byte for byte, and gets there faster.

It also builds TypeScript: `kite build` writes the JavaScript `tsc` would write for the
project, without type checking, in milliseconds.

```sh
kite ci                      # npm ci
kite install                 # npm install
kite install zod@^3 -D       # npm install zod@^3 --save-dev
kite uninstall left-pad      # npm uninstall left-pad
kite update [pkg...]         # npm update
kite run build -- --watch    # npm run build -- --watch
kite test                    # npm test
kite exec tsc --noEmit       # npx tsc --noEmit
kite build                   # tsc, JavaScript only, no type check
```

## Install

```sh
curl -fsSL https://raw.githubusercontent.com/akhilvuputuri/kite/main/install.sh | sh
```

The script downloads the release binary for your platform (Linux x64, Linux arm64 or macOS
arm64) and checks its SHA-256 before installing it to `~/.local/bin`. Binaries and checksums are
also on the [releases page](https://github.com/akhilvuputuri/kite/releases). npm
(`npm i -g kite-pm`), Homebrew and crates.io packages are on the way.

## Why Kite

- **Exactly npm's results.** The same `node_modules` tree, file for file and mode for mode.
  The same `package-lock.json`, byte for byte. The same `package.json` edits. You can switch
  a project, a CI pipeline or a single developer without touching the lockfile, and switch back
  at any time.
- **Fast.** Verified packages are kept extracted in a content-addressable store, so a warm
  install clones (`clonefile` on macOS) or hard-links (Linux) files instead of unpacking
  tarballs. Registry metadata is fetched in parallel and cached with HTTP revalidation.
- **Verifiable releases.** Every release binary is built twice and must be byte-identical, is
  checked against npm before publishing, and carries a SHA-256 checksum and, from 0.1.1, a GitHub build
  provenance attestation (`gh attestation verify kite-linux-x64 -R akhilvuputuri/kite`).
- **One self-contained binary.** No Node.js is needed to install kite itself, and it has no
  runtime dependencies beyond the system C library. Release builds ship for Linux x64,
  Linux arm64 and macOS arm64, each with a SHA-256 checksum.
- **Strict integrity.** Every tarball is hashed against the lockfile's `integrity` as it streams
  in, and its files only become a store entry once the whole tarball matched. Store entries that
  were ever hard-linked into a project are checked (mode, size and modification time of every
  file) before each reuse and re-downloaded if anything changed. This catches ordinary in-place
  edits through `node_modules`; it is not a defence against someone deliberately rewriting a file
  and restoring its timestamp. On macOS, packages are cloned copy-on-write instead, so edits in
  `node_modules` cannot reach the store at all.

## Kite or Bun?

Both are fast, native package managers. They make different promises.

**Choose Kite** when you want npm's exact results, only faster:
- It keeps `package-lock.json` and produces npm's `node_modules` byte for byte. Bun converts to
  `bun.lock` and builds a slightly different tree. Teammates, CI and anything else that reads
  `package-lock.json` keep working, and you can switch back to npm at any time.
- Warm installs, which CI caches and Docker rebuilds mostly hit, match or beat Bun's (about
  30% faster on Linux x64, on par on Linux arm64).
- Dependency install scripts run exactly as npm runs them. By default Bun runs them only for
  packages on its trusted list.
- Anything it cannot reproduce exactly is refused with a clear error instead of approximated.

**Choose Bun** when you want its wider toolkit: it is also a runtime, test runner and bundler,
it supports workspaces, overrides and Windows, and its cold installs are still faster.

Clean install of a 367-package lockfile on GitHub's Linux x64 runners (4 CPUs, median of 5,
scripts off, [bench workflow](.github/workflows/bench.yml)):

| | cold | warm |
| --- | ---: | ---: |
| npm 10.9 | ~9 s | ~7 s |
| **Kite** | 1.35 s | **0.29 s** |
| Bun 1.2 | **0.96 s** | 0.41 s |

A repeated `kite install` with nothing to change is a no-op: about 40 ms against npm's 430 ms
(macOS, same project).

On Linux arm64 the same run measured Kite at 0.80 s cold and 0.19 s warm, and Bun at 0.56 s and
0.20 s.

## Proven compatibility

Every change is checked against npm itself (npm 10.9.9, the npm in Node 22.23.4) on Linux x64,
Linux arm64 and macOS:

- **Installs.** `harness/parity.sh` installs a project with `npm ci` and with `kite ci`,
  then diffs every path, file type, permission, symlink target and content hash, including
  `node_modules/.package-lock.json`. The checks run with and without `--omit=dev` and
  `--ignore-scripts`. They cover real projects built on Next.js, NestJS, Angular, Storybook,
  Vite/React, webpack, Jest/Babel, Prisma, Express and ESLint, plus local `file:` packages and
  CRLF/tab-formatted manifests. The result is zero differences.
- **Resolution.** `harness/resolve-parity.sh` runs the same command with
  `npm ... --package-lock-only` and with kite, then diffs `package-lock.json` and
  `package.json`. It covers fresh resolutions, no-op installs, adds (prod, dev, exact, tags,
  ranges, peer-heavy packages), uninstalls and updates. The result is identical output, and
  identical `ERESOLVE` refusals where npm refuses.
- **Semantics.** `harness/fuzz.mjs` compares kite's semver engine with node-semver and its
  key ordering with Node's ICU collator, over tens of thousands of random cases.
- **TypeScript builds.** `harness/build-parity.sh` compiles fixture projects with `tsc`
  and with `kite build`, then compares the JavaScript by syntax tree and the source maps by
  the files they name. The fixtures cover classes, parameter properties, type-only
  imports and exports, import elision, scripts and forced modules, files reached only
  through imports, `extends`, `paths` and both module settings. The script first checks
  that the comparison itself tells equal code from different code.

kite follows npm down to its quirks: arborist's placement and peer-set rules, the
order-dependent dev/optional flag calculation, pacote's file modes and `.gitignore` renaming,
bin-links' conflict order and CRLF shebang fix, the lifecycle script phases, and the validation
`npm ci` uses to reject an out-of-sync lockfile.

## Building TypeScript

`kite build` reads the project's `tsconfig.json` and writes the JavaScript `tsc` would
write: the same files in `outDir`, with the same syntax tree. It does not check types and
writes no declaration files, so keep `tsc --noEmit` for checking.

```sh
kite build                              # the tsconfig.json here or in a folder above
kite build --project packages/api       # another project, or a tsconfig file
kite build --project lib --skip-declarations
```

On one 232-file, 124,000-line project it takes 27 ms against 1.7 s for
`tsc --noCheck` 5.9 (Apple M4, medians of 11 and 5 runs). TypeScript 7's native compiler
narrows the gap: on the 902 files of Effect's sources it is 151 ms against 1.5 s for
`tsc --noCheck` 7.0.2 and 9.0 s for 5.9.3 (4-core Linux, medians of 11 interleaved runs).
An unchanged build rewrites no files, and a build that is refused writes nothing.

- **What "the same" means.** Layout and comments differ; the code does not. CI compiles
  fixture projects with `tsc` 5.9.3, 6.0.3 and 7.0.2 and with `kite build` and compares
  each pair of files as syntax trees (`harness/build-parity.sh`), then does the same for
  every `module` and `target` pair (`harness/build-matrix.mjs`). Three spellings count as
  equal: `import {} from "x"` and `import "x"`, `{ a: a }` and `{ a }`, and a single
  statement with or without braces around it. Regular expressions and `</script` inside
  strings are printed as written, as `tsc` does.
- **Which TypeScript's rules.** TypeScript 6 changed the defaults of `target`,
  `alwaysStrict` and `rootDir`, and 7 dropped `baseUrl` and `alwaysStrict: false`.
  `kite build` applies the defaults of the TypeScript installed for the project (the
  nearest `node_modules/typescript`: 5, 6 or 7). With none installed it builds what every
  version agrees on, and refuses the rest with the setting that settles it: an unset
  `target`, a script with `alwaysStrict` unset, `baseUrl`, or an unset `rootDir` when the
  sources do not share the config's folder.
- **What it compiles.** Syntax that erases to the JavaScript underneath, plus
  constructor parameter properties, for `target` ES2022 or later and ES module output
  (`module` ES2015 to ESNext, or a Node setting). Like `tsc`, it also compiles the
  project files that the selected files import, drops imports only used as types unless
  `verbatimModuleSyntax` is on, ends a module that has nothing left to import or export
  with `export {}`, opens a script with `"use strict"` where the project's TypeScript
  does, erases namespaces that hold only types, and rewrites `export * as ns from "x"`
  into an import and an export when `module` is ES2015 or unset. `.tsx` files compile
  under `jsx` `"preserve"` (to `.jsx`) and `"react-native"` (to `.js`), with the JSX
  left as written.
- **What it reads.** `extends` (paths, packages and lists), `files`, `include`, `exclude`,
  `${configDir}`, `rootDir`, `outDir`, `target`, `module`, `moduleDetection`, `strict`,
  `alwaysStrict`, `verbatimModuleSyntax`, `isolatedModules`, `removeComments`, `baseUrl`,
  `paths`, `jsx`, `sourceMap`, `inlineSourceMap` and `inlineSources`.
- **What it refuses.** Anything `tsc` would turn into different JavaScript, with the
  file and line: enums, namespaces that hold values, decorators, JSX under any other
  `jsx` setting (and `jsxFactory`, `jsxFragmentFactory`, `reactNamespace` or
  `jsxImportSource` with it, or a `@jsx` pragma, unless `verbatimModuleSyntax` is on),
  regular expressions and `</script` it cannot print as written, `import =` and
  `export =`, `import source`, JSON imports, exports of `declare`d names, CommonJS
  output, `module` Preserve, `using` or `accessor` below `target` ESNext, and a TypeScript
  major other than 5, 6 or 7. A project must set `outDir`, and
  `isolatedModules` or `verbatimModuleSyntax`, so that every file compiles on its own.
  Declaration files need `tsc`; `--skip-declarations` says the JavaScript alone is
  wanted.
- **Known gaps.** `tsc` compiles every project file an import leads to. `kite build`
  follows relative imports, `paths` and `baseUrl`, in source and declaration files, but
  not an import by package name that leads to a workspace package's sources, and it
  resolves a folder only to its `index` file, not through the folder's own
  `package.json`. Source maps name the same files as `tsc`'s; their mappings are coarser.

## Commands

| Command | Does |
| --- | --- |
| `ci [--omit=dev\|optional\|peer] [--ignore-scripts]` | Clean install from `package-lock.json`, refusing if it is out of sync with `package.json` |
| `install [pkg[@spec]...] [-D\|-O\|-P\|--save-peer] [-E] [--lockfile-only]` | Resolve, update `package.json` and `package-lock.json`, then install |
| `uninstall <pkg>... [--lockfile-only]` | Remove dependencies and prune what only they needed |
| `update [pkg...] [--lockfile-only]` | Re-resolve within the ranges in `package.json` |
| `run <script> [--] [args...]` | Run a `package.json` script with npm's environment, `PATH`, pre/post scripts and exit codes |
| `test`, `start` | Shortcuts for `run test` and `run start` |
| `exec <bin> [--] [args...]` | Run a binary from `node_modules/.bin` |
| `build [--project PATH] [--skip-declarations]` | Compile a TypeScript project to JavaScript from its `tsconfig.json`, without type checking |

Global options: `--prefix DIR` (or `-C DIR`), `--store DIR` (default `$KITE_STORE` or the
user cache directory), `--jobs N` (CPU work), `--quiet`. `KITE_NETWORK_CONCURRENCY` sets how many
downloads run at once (default 64). `install` also takes `--before DATE`.

### Behind a proxy or private CA

kite trusts the same certificate authorities npm does on Node: the built-in Mozilla roots
plus the certificates in `NODE_EXTRA_CA_CERTS`, or only those in `cafile` when it is set
(`.npmrc` or `npm_config_cafile`). Like npm, it skips a `cafile` that does not exist or is
empty; one it cannot read or that holds no certificate is an error. kite also adds the
certificates in `SSL_CERT_FILE`, which most OpenSSL- and Rust-based tools read and which CI
images often point at a company CA. Node only reads it with `--use-openssl-ca`, but it can
only add trust, never remove it. A file in either variable that cannot be used is skipped
with a warning, as Node does.

Requests go through the proxy npm would use: `https-proxy`, else `proxy` (`.npmrc` or
`npm_config_*`), else `HTTPS_PROXY`, except for hosts matched by `noproxy` or `NO_PROXY`.
kite also still reads `ALL_PROXY` and `HTTP_PROXY`. Only `http://` and `https://` proxies
are supported.

## Docker

Install all dependencies in one step, build, then prune with `kite install --omit=dev`. It
removes the dev-only packages in place and leaves the same `node_modules` as
`npm ci --omit=dev`, in well under a second. Avoid `kite ci --omit=dev` in a later step: it
re-creates every production file from the store in the layer below, which costs seconds
for no smaller image. (`install` keeps stray files inside `node_modules` and does not re-run
install scripts, as `npm install` would.)

For a small image, use a multi-stage build and copy only what the app needs into the final
stage:

```dockerfile
FROM node:22-bookworm-slim AS build
WORKDIR /app
COPY package-lock.json ./
RUN kite fetch                    # downloads only; cached until package-lock.json changes
COPY package.json ./
RUN kite ci                       # no network: everything is in the store
COPY . .
RUN kite run build
RUN kite install --omit=dev       # same tree as npm ci --omit=dev

FROM node:22-bookworm-slim
WORKDIR /app
COPY --from=build /app/package.json ./
COPY --from=build /app/node_modules ./node_modules
COPY --from=build /app/dist ./dist
```

`kite fetch [--omit=dev]` fills the store from `package-lock.json` alone and writes nothing
in the project, so a change to `package.json` scripts or to the source does not download
again. It refuses the same lockfiles `kite ci` refuses. To install in the final stage
instead, mount the builder's store read-only; no store ends up in the image:

```dockerfile
RUN --mount=type=bind,from=build,source=/root/.cache/kite,target=/root/.cache/kite \
    kite ci --omit=dev
```

**How files get from the store into `node_modules`** is set by `KITE_LINK_MODE`:

- `auto` (default): hard links, except where they would not share anything. When the store
  is on another filesystem (`RUN --mount=type=cache`, a bind mount), files are copied. When
  the store is on overlayfs, packages that were already in it may be in an earlier image
  layer, where a hard link makes the kernel copy and sync each file into the new layer, so
  they are copied too; packages downloaded in the same step are still hard-linked. kite
  says once per run when it copies for one of these reasons.
- `hardlink`, `copy` or `clone` (reflinks where the filesystem supports them) force one way.
  Set `hardlink` in a dev container whose store lives in the same layer as the project, and
  `copy` to silence the notice on a cache mount.

Copies keep the store file's modification time, so Docker's containerd image store still
leaves unchanged files out of the new layer.

## Roadmap

These are not supported yet. When a project needs one, kite says so clearly instead of
guessing:

- workspaces and `overrides`;
- registries other than registry.npmjs.org, and `.npmrc` settings;
- git, tarball-URL and `file:` tarball dependencies;
- packages that ship `bundleDependencies` or `npm-shrinkwrap.json`;
- `publish`, `audit` and other npm commands outside install and run;
- in `kite build`: enums, namespaces, decorators, JSX, CommonJS output, declaration files
  and targets below ES2022.

## Notes

- `kite exec` runs the binary directly instead of through a shell, so arguments are passed
  exactly as given and never globbed.
- `kite run x --flag` passes `--flag` to the script. npm would treat it as its own option.
- Scripts get the environment npm 10.9 gives them, including its configuration as
  `npm_config_*` and npm's user agent (`npm/10.9.9 node/v22... linux x64 workspaces/false`),
  so tools that check for npm, such as `only-allow npm`, accept kite. Two variables differ on
  purpose: `npm_execpath` names the kite binary, so tools that call `$npm_execpath run ...`
  stay in kite, and `npm_config_npm_version` is the npm kite follows, whatever npm is installed.
- Native builds use the node-gyp bundled with the npm next to `node`, as npm does, or else a
  node-gyp on `PATH`. With neither, a package with a `binding.gyp` fails with a message
  saying so.
- `kite run` reads npm's configuration like npm: `ignore-scripts` skips the pre and post
  scripts but still runs the one named, and `if-present`, `loglevel=silent` and
  `script-shell` work as in npm (`script-shell` also applies to install scripts). Settings
  that would make npm run something else, such as `workspaces`, are refused.

## License

MIT
