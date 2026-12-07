#!/usr/bin/env bash
# Compiles each TypeScript fixture project with `tsc` and with `kite build`, then compares
# the JavaScript by syntax tree and the source maps by the names they carry. Exits
# non-zero on any difference.
#
#   [TYPESCRIPT_VERSION=6.0.3] harness/build-parity.sh <kite-binary> [fixture-dir...]
#
# Fixtures default to every folder in tests/fixtures/typescript and tests/fixtures/ts-versions.
# tsc is TYPESCRIPT_VERSION (5.9.3 unless set), installed with npm into the work folder,
# where kite build finds it as the project's TypeScript. Each fixture is also built by kite
# with no TypeScript installed, which must give tsc's output just the same.
#
# A fixture's `expect-refused` file lists, one per line, where kite must refuse it instead:
# a TypeScript major (`5`), a major and minor (`7.0`), or `none` for no TypeScript
# installed. Anywhere else it must build.
#
# With no fixtures named, the module x target matrix (harness/build-matrix.mjs) runs too;
# BUILD_MATRIX=0 skips it and BUILD_MATRIX=1 runs it after named fixtures as well.
set -euo pipefail

TYPESCRIPT_VERSION=${TYPESCRIPT_VERSION:-5.9.3}
major=${TYPESCRIPT_VERSION%%.*}
minor=${TYPESCRIPT_VERSION#*.}
minor=$major.${minor%%.*}
# TypeScript 7's package has no JavaScript compiler API, so ast-diff.mjs reads the syntax
# trees with a 6.x parser installed beside it.
PARSER_VERSION=6.0.3

kite=$(cd "$(dirname "$1")" && pwd)/$(basename "$1")
shift
here=$(cd "$(dirname "$0")" && pwd)
work=${PARITY_WORK:-$(mktemp -d)}
mkdir -p "$work"
work=$(cd "$work" && pwd)
# Copies built here have no node_modules/typescript in any folder above them.
bare=$(mktemp -d)
trap 'rm -rf "$bare"' EXIT
matrix=${BUILD_MATRIX:-}
if [ $# -eq 0 ]; then
  set -- "$here"/../tests/fixtures/typescript/*/ "$here"/../tests/fixtures/ts-versions/*/
  matrix=${matrix:-1}
fi

installed() { node -e 'try { console.log(require(process.argv[1]).version) } catch { console.log("") }' "$1/node_modules/typescript/package.json"; }
if [ "$(installed "$work")" != "$TYPESCRIPT_VERSION" ]; then
  (cd "$work" && npm install --no-save --no-audit --no-fund --loglevel=error "typescript@$TYPESCRIPT_VERSION" >/dev/null)
fi
parser=$work
if [ "$major" -ge 7 ]; then
  parser=$work/parser
  if [ "$(installed "$parser")" != "$PARSER_VERSION" ]; then
    mkdir -p "$parser" && (cd "$parser" && npm install --no-save --no-audit --no-fund --loglevel=error "typescript@$PARSER_VERSION" >/dev/null)
  fi
fi
above=$bare
while :; do
  if [ -e "$above/node_modules/typescript/package.json" ]; then
    echo "$above/node_modules/typescript is installed above $bare, where builds must see none" >&2
    exit 1
  fi
  [ "$above" = / ] && break
  above=$(dirname "$above")
done

# The comparison must tell equal code from different code, or it proves nothing.
check=$work/self-check
same() {
  rm -rf "$check" && mkdir -p "$check/a" "$check/b"
  printf '%s\n' "$1" > "$check/a/x.js"
  printf '%s\n' "$2" > "$check/b/x.js"
  (cd "$parser" && node "$here/ast-diff.mjs" "$check/a" "$check/b" >/dev/null)
}
equal() { same "$1" "$2" || { echo "ast-diff rejects equal code: $1 | $2" >&2; exit 1; }; }
differ() { if same "$1" "$2"; then echo "ast-diff misses a difference: $1 | $2" >&2; exit 1; fi; }
equal 'export const a = -1 + (2);' 'export const a = -1 + 2;'
equal 'import {} from "x"; const o = { a: a }; if (a) { b(); }' 'import "x"; const o = { a }; if (a) b();'
equal 'const n = 0x10n; const t = `a`;;' 'const n = 16n; const t = `a`;'
differ 'export const a = -1 + 2;' 'export const a = +1 + 2;'
differ '({ a = 1 } = o);' '({ a = 2 } = o);'
differ 'if (x) ; else y();' 'if (x) y();'
differ 'import defer * as ns from "x";' 'import * as ns from "x";'
differ 'import {} from "x"; a();' 'a();'
differ 'export {} from "x";' 'export {};'
differ '"use strict"; a();' 'a();'
differ 'a(); export {};' 'a();'
differ 'if (a) { let b; }' 'if (a) let b;'
differ 'class A { static x = 1; }' 'class A { x = 1; }'
differ 'let a = 1;' 'const a = 1;'
equal 'const a = (<a b="1">{c}</a>);' 'const a = <a b="1">{c}</a>;'
differ 'const a = <a b="1">x  y</a>;' 'const a = <a b="1">x y</a>;'
differ 'const a = <a>x &amp; y</a>;' 'const a = <a>x & y</a>;'

# compare <name> <tsc-output> <kite-output>: the same files, syntax trees and map names.
compare() {
  local bad=0
  (cd "$parser" && node "$here/ast-diff.mjs" "$2" "$3") || bad=1
  if ! diff <(cd "$2" && find . -type f | sort) <(cd "$3" && find . -type f | sort); then
    echo "$1: the two builds wrote different files" >&2
    bad=1
  fi
  node -e '
    const fs = require("node:fs"), path = require("node:path");
    const [a, b] = process.argv.slice(1);
    const maps = (dir) => fs.readdirSync(dir, { recursive: true }).map(String).filter((f) => f.endsWith(".map")).sort();
    let bad = 0;
    for (const file of maps(a)) {
      const pick = (dir) => { const m = JSON.parse(fs.readFileSync(path.join(dir, file), "utf8")); return JSON.stringify([m.version, m.file, m.sourceRoot, m.sources, typeof m.mappings, "sourcesContent" in m]); };
      if (pick(a) !== pick(b)) { console.error(`${file}: ${pick(a)} vs ${pick(b)}`); bad = 1; }
    }
    process.exit(bad);
  ' "$2" "$3" || bad=1
  return $bad
}

# kite_case <name> <label> <copy> <token>...: builds the copy with kite, which must refuse
# exactly when one of the tokens is listed in the fixture's expect-refused.
kite_case() {
  local name=$1 label=$2 copy=$3 token refuse=no
  shift 3
  for token in "$@"; do
    if [ -f "$copy/expect-refused" ] && grep -qxF -- "$token" "$copy/expect-refused"; then
      refuse=yes
    fi
  done
  token=$*
  local out
  if out=$(cd "$copy" && "$kite" --quiet build 2>&1); then
    if [ $refuse = yes ]; then
      echo "$name ($label): kite built it, but expect-refused lists $token" >&2
      return 1
    fi
    compare "$name ($label)" "$work/$name-tsc/dist" "$copy/dist"
  else
    if [ $refuse = no ]; then
      echo "$name ($label): kite refused: $out" >&2
      return 1
    fi
    if [ -e "$copy/dist" ]; then
      echo "$name ($label): kite refused but wrote $copy/dist" >&2
      return 1
    fi
    echo "$name ($label): refused as expected: ${out#kite: }"
  fi
}

failed=0
for fixture in "$@"; do
  name=$(basename "$fixture")
  for copy in "$work/$name-tsc" "$work/$name-kite" "$bare/$name"; do
    rm -rf "$copy"
    cp -R "$fixture" "$copy"
    rm -rf "$copy/dist"
  done
  # tsc type-checks too, so a fixture that is not valid TypeScript fails here. Option
  # errors (TS5xxx: deprecated, removed or conflicting options; TS6046: an unknown value)
  # are what some fixtures are about, and tsc still writes its output after them.
  if ! checked=$(cd "$work/$name-tsc" && "$work/node_modules/.bin/tsc" -p . 2>&1); then
    if printf '%s\n' "$checked" | grep -E 'error TS[0-9]+' | grep -vqE 'error TS(5[0-9]{3}|6046):'; then
      printf '%s\n' "$checked" >&2
      echo "$name: tsc $TYPESCRIPT_VERSION reports errors in the code" >&2
      failed=1
      continue
    fi
    echo "$name: tsc $TYPESCRIPT_VERSION option errors: $(printf '%s\n' "$checked" | grep -oE 'error TS[0-9]+' | sort -u | tr '\n' ' ')"
  fi
  mkdir -p "$work/$name-tsc/dist"
  kite_case "$name" "TypeScript $TYPESCRIPT_VERSION" "$work/$name-kite" "$major" "$minor" || failed=1
  kite_case "$name" "no TypeScript installed" "$bare/$name" none || failed=1
  echo "$name: compared"
done
if [ "$matrix" = 1 ]; then
  node "$here/build-matrix.mjs" "$kite" "$work/node_modules/.bin/tsc" "$parser" "$work/matrix" || failed=1
fi
exit $failed
