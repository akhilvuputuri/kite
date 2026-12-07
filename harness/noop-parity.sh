#!/usr/bin/env bash
# The no-op fast path of `kite install`, against `npm install`.
#
#   harness/noop-parity.sh <fixture-dir> <kite-binary> <scenario> <fast|slow> <change> [install args...]
#
# Installs the fixture with npm ci and copies the tree twice. In Kite's copy,
# plain `kite install` runs until it records that nothing changed, and the
# next one must take the fast path. Then <change> (a shell snippet) runs in
# both copies, followed by `npm install` and `kite install` with the given
# arguments, and the trees (node_modules with every link target's), package.json
# and package-lock.json are compared. Kite's last run must take the fast path
# exactly when the fourth argument is `fast`.
#
# RECORD_ARGS: arguments for the recording runs (default: the install args).
# KITE_ENV: extra `NAME=value` words for Kite's last run only.
set -euo pipefail
fixture=$(cd "$1" && pwd)
kite=$(cd "$(dirname "$2")" && pwd)/$(basename "$2")
scenario=$3
expect=$4
change=$5
shift 5
here=$(cd "$(dirname "$0")" && pwd)
work=${PARITY_WORK:-$(mktemp -d)}
mkdir -p "$work"
marker="nothing changed since the last install"
record_args=${RECORD_ARGS-$*}
base=$work/$scenario-base
rm -rf "$base" && cp -R "$fixture" "$base"
(cd "$base" && npm ci --no-audit --no-fund --loglevel=error >/dev/null)
roots() {
  node -e '
    const lock = require(process.argv[1]);
    const roots = ["node_modules"];
    for (const k of Object.keys(lock.packages)) if (k && !k.includes("node_modules/") && !lock.packages[k].link) roots.push(k + "/node_modules");
    console.log(roots.join(" "));
  ' "$1/package-lock.json"
}
fail() {
  echo "noop parity: $scenario — $*"
  exit 1
}
for tool in npm kite; do
  dest=$work/$scenario-$tool
  rm -rf "$dest" && cp -Rp "$base" "$dest"
  if [ "$tool" = npm ]; then
    (cd "$dest" && eval "$change" && npm install --no-audit --no-fund --loglevel=error "$@" >/dev/null)
  else
    out=$work/$scenario-kite.out
    taken=no
    # A no-op run records; the first may instead rewrite npm's hidden
    # lockfile, so the fast path must be taken by the third run.
    for _ in 1 2 3; do
      # shellcheck disable=SC2086
      (cd "$dest" && KITE_TIMING=1 "$kite" install $record_args >"$out" 2>&1) || fail "recording run failed: $(tail -3 "$out")"
      if grep -q "$marker" "$out"; then
        taken=yes
        break
      fi
    done
    [ $taken = yes ] || fail "the unchanged tree did not take the fast path"
    # shellcheck disable=SC2086
    (cd "$dest" && eval "$change" && env KITE_TIMING=1 ${KITE_ENV:-} "$kite" install "$@" >"$out" 2>&1) ||
      fail "kite install failed: $(tail -3 "$out")"
    if grep -q "$marker" "$out"; then got=fast; else got=slow; fi
    [ "$got" = "$expect" ] || fail "expected the $expect path, kite took the $got one"
  fi
  # shellcheck disable=SC2046
  node "$here/snapshot.mjs" "$dest" $(roots "$dest") >"$work/$scenario-$tool.snap"
  for f in package.json package-lock.json; do cp "$dest/$f" "$work/$scenario-$tool.$f"; done
done
status=0
for f in snap package.json package-lock.json; do
  if ! diff -u "$work/$scenario-npm.$f" "$work/$scenario-kite.$f" >"$work/$scenario.$f.diff"; then
    echo "noop parity: $scenario $f — DIFFERENT, see $work/$scenario.$f.diff"
    status=1
  fi
done
[ $status = 0 ] && echo "noop parity: $scenario ($expect path) — identical"
exit $status
