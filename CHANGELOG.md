# Changelog

## Unreleased

- `kite ci` and `kite install` no longer fail with "Directory not empty" when another
  program adds a file to a folder while it is being removed, as Finder does with
  `.DS_Store`. The removal is tried again, up to five times.

### Networking and Docker

- Custom certificate authorities are trusted: `cafile` from `.npmrc` or
  `npm_config_cafile` replaces the built-in roots, as in npm; `NODE_EXTRA_CA_CERTS` and
  `SSL_CERT_FILE` add to them. kite can now download behind a TLS-inspecting proxy.
- npm's proxy settings (`https-proxy`, `proxy`, `noproxy`) are used instead of being
  ignored, and `${VAR}` references in `.npmrc` are expanded as npm expands them.
- Each registry host is resolved once per process, not once per request. Cold installs
  on a slow resolver no longer wait on DNS.
- `KITE_LINK_MODE=auto|hardlink|copy|clone`. `auto` (the default) copies from a store on
  another filesystem or in a lower overlay layer, keeping modification times, so a later
  Docker layer no longer pays overlayfs's copy-up. A failed hard link falls back per file,
  with a notice, instead of silently copying for the rest of the run.
- New command `kite fetch [--omit=...]`: fills the store from `package-lock.json` alone,
  so a Docker layer can cache downloads until the lockfile changes.
- README: a Docker section. Prune with `kite install --omit=dev`, not
  `kite ci --omit=dev`.

### Matching npm

- Tarballs with several gzip members are unpacked in full, and trailing data is
  rejected, as npm does. kite used to drop the files of later members.
- Scripts get npm's `npm_config_*` variables, user agent, `npm_command` and node-gyp, so
  `only-allow npm` and `node-gyp rebuild` work. A missing node-gyp is reported clearly.
- `kite run` reads `.npmrc` and `npm_config_*` (`ignore-scripts`, `if-present`,
  `loglevel`, `script-shell`) and refuses the workspaces settings.
- `kite install` removes empty folders and stray entries from `node_modules` as
  `npm install` does.
- `kite install --omit=dev` reports the packages it removes.
- The implicit `node-gyp rebuild` follows npm: it is skipped for a lockfile link with
  no `scripts` key, and the root package now gets it.

### Speed

- Resolving reads registry metadata without building a full JSON tree and keeps a
  compact copy next to each cached response. A fresh resolve of a 914-package project
  with metadata cached went from 9.5 s and 4.9 GB to 0.76 s and 224 MB.
- The resolver no longer recomputes every edge after each placement, and with a cold
  metadata cache it fetches likely transitive dependencies ahead of time. The lockfile
  is unchanged.
- Linking, store checks and unpacking work relative to open folder descriptors: warm
  `kite ci` is about 20 to 30% faster and cold installs 6 to 16% faster. Folders are no
  longer chmodded after creation, so a folder in a setgid folder keeps the setgid bit,
  as with npm.
- A repeated `kite install` with nothing to do finishes in a few milliseconds. kite
  records what it checked in its store and keeps npm's freshness walk; anything npm
  would notice takes the full path.
- `kite ci` caches its lockfile validation in the store and does less single-threaded
  work in a warm install. `node_modules/.package-lock.json` is no longer rewritten when
  its contents would not change.

### kite build

- `export * as ns from "x"` is rewritten as tsc does when `module` is ES2015 or unset,
  and `import source` is refused.
- Regex flags and `</script` are printed as written, and `createReactClass` calls no
  longer gain a `displayName`.
- Namespaces that hold only types are erased, as tsc does.
- `.tsx` compiles under `jsx` "preserve" (to `.jsx`) and "react-native" (to `.js`).
- Unset `target`, `alwaysStrict`, `rootDir` and `baseUrl` behaviour follow the installed
  TypeScript 5, 6 or 7. With none installed, the settings those versions disagree on are
  refused, naming the setting that settles each.
- Build parity is checked against tsc 5.9.3, 6.0.3 and 7.0.2, and across every `module`
  and `target` pair.

## 0.2.0

- New command `kite build`: compiles a TypeScript project to JavaScript from its
  `tsconfig.json`, without type checking. The output has the same syntax tree as `tsc`'s;
  layout and comments differ. On one 232-file project it takes 27 ms against 1.7 s for
  `tsc --noCheck`.
- Like `tsc`, it compiles the project files the selected files import, ends a module with
  nothing left to import or export with `export {}`, and opens a script with
  `"use strict"` under `strict`. An unchanged build rewrites no files, and a refused build
  writes nothing.
- It reads `extends`, `files`, `include`, `exclude`, `${configDir}`, `rootDir`, `outDir`,
  `target`, `module`, `moduleDetection`, `strict`, `alwaysStrict`, `verbatimModuleSyntax`,
  `isolatedModules`, `removeComments`, `baseUrl`, `paths`, `sourceMap`, `inlineSourceMap`
  and `inlineSources`.
- It refuses what it cannot show matches `tsc`, naming the file and line: enums, namespaces,
  decorators, JSX, `import =`, `export =`, JSON imports, exports of `declare`d names,
  CommonJS output, `module` Preserve, `using` and `accessor` below target ESNext, and
  targets below ES2022.
  Declaration files still need `tsc`; `--skip-declarations` builds the JavaScript alone.
- Not followed: an import by package name that leads to a workspace package's sources,
  unless `paths` or `baseUrl` maps it, and a folder import that its own `package.json`
  points somewhere other than `index`.
- New CI check: fixture projects are compiled with `tsc` 5.9.3 and with `kite build` and
  compared by syntax tree.
- The binary grows from about 2.4 MB to about 5.7 MB (macOS arm64), for the TypeScript
  parser and printer.

## 0.1.3

- Multi-step Docker builds work on Docker's containerd image store (the default for a fresh
  Docker 29 install). `kite ci` in one build step followed by `kite ci --omit=dev` in the next
  failed there: image layers keep file times only to the second, so Kite treated its store as
  modified and then could not rename the store folder, because overlayfs without `redirect_dir`
  refuses to rename a folder from a lower layer. Kite now accepts times kept to the second, and
  removes a store entry in place when it cannot be renamed. Confirmed on Chief's host, where the
  step failed with `cannot replace damaged store entry …: Cross-device link (os error 18)`.
- The later step reuses the store instead of downloading every package again.
- `kite install` in a later build step keeps a replaced package's nested `node_modules` in place
  when overlayfs refuses to move it, instead of failing. An interrupted in-place removal of a store
  entry can no longer leave a partial entry that is trusted.
- New CI check: an image build on the containerd image store with the legacy builder, covering
  store reuse across layers, a damaged lower-layer entry, and replacing a package with nested
  `node_modules`.

## 0.1.2

- `kite install`, `uninstall` and `update` now work like `npm install`: they compare the installed
  tree with the lockfile and only add, replace or remove the packages that differ. Unchanged
  packages and anything else in `node_modules` (such as `.cache`) are left alone, and install
  scripts run only for added or changed packages. The result stays byte-identical to npm's.
- The installed tree comes from `node_modules/.package-lock.json` when npm's freshness rules
  allow (nothing newer, every package listed and present, dot folders ignored). Otherwise each
  package's `package.json` is read, with integrity taken from `package-lock.json` where the
  versions match, as npm does. Deleting one package by hand reinstalls just that package.
- A repeated install with nothing to change takes about 40 ms on a 300-package project, against
  about 430 ms for npm.
- Replacing a linked package with a registry package never touches the link target's folder.
  A linked folder's own `node_modules` is only checked while the link to it exists, as in npm.
- On case-insensitive filesystems (macOS), a package whose folder name changed case is kept.
- `kite ci` is unchanged: a clean install.

## 0.1.1

lockstep is now **Kite**: the repository is `akhilvuputuri/kite`, the command is `kite` and the
crate is `kite-pm` (npm and Homebrew packages to follow). Old repository and release links
redirect.

- Renamed environment variables: `KITE_STORE` (`LOCKSTEP_STORE` is still read in this release),
  `KITE_NETWORK_CONCURRENCY`, `KITE_TIMING`. The default store moves to `~/.cache/kite`
  (`~/Library/Caches/kite` on macOS); the old `lockstep` cache directory can be deleted.
- Downloads keep 64 requests in flight regardless of core count (it was 4 per CPU, so 16 on
  4-CPU CI runners).
- `node --version` is asked once per run and only when an engines check needs it.
- An install script verifies the release checksum.
- Release binaries carry GitHub build provenance attestations, and workflow actions are pinned
  to commits.

## 0.1.0

Released as lockstep.

The first release: a drop-in replacement for npm's install, dependency and script commands,
with byte-identical results.

- `lockstep ci`: clean install from `package-lock.json` (lockfileVersion 3) into the same
  `node_modules` tree as `npm ci`, through a verified content-addressable store. It supports
  `--omit`, `--ignore-scripts`, install scripts, bins, `file:` links and platform-specific
  optional packages, and refuses out-of-sync lockfiles the way npm does.
- `lockstep install`, `uninstall` and `update`: npm's resolver (arborist's ideal tree, peer
  sets and dependency flags) writing the same `package-lock.json` and `package.json` as npm.
- `lockstep run`, `test`, `start` and `exec`: package scripts and local binaries with npm's
  environment, `PATH`, pre/post scripts, exit codes and signals.
- Static Linux binaries (x64, arm64) and a macOS arm64 binary, built reproducibly, with
  SHA-256 checksums.
