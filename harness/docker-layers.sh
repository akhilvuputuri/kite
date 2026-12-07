#!/usr/bin/env bash
# An image build that installs in one step and prunes to production in the
# next, like Chief's Dockerfile: `kite ci`, then `kite ci --omit=dev` in a
# new layer. The second step must succeed, reuse the store from the layer
# below without downloading, copy (not hard-link) from it with the store's
# modification times, and leave npm's `npm ci --omit=dev` tree; with
# KITE_LINK_MODE=hardlink it hard-links again. Later steps prune dev packages in a layer above a
# full install (as Chief's Dockerfiles do), damage a store entry, and replace a
# package with nested node_modules, all from lower layers.
#
#   harness/docker-layers.sh <kite-binary> <fixture-dir>
#
# Set DOCKER_BUILDKIT=0 for the legacy builder (Ubuntu's docker.io has no
# buildx).
set -euo pipefail
kite=$1
fixture=$2
ctx=$(mktemp -d)
trap 'rm -rf "$ctx"' EXIT
cp -R "$fixture"/. "$ctx/"
cp "$kite" "$ctx/kite"
cp "$(dirname "$0")/snapshot.mjs" "$ctx/snapshot.mjs"
cat >"$ctx/Dockerfile" <<'DOCKERFILE'
FROM node:22.23.4-bookworm-slim
COPY kite /usr/local/bin/kite
COPY snapshot.mjs /snapshot.mjs
WORKDIR /app
COPY . .
# The snapshot roots, as harness/parity.sh computes them.
RUN node -e 'const l = require("./package-lock.json"); const r = ["node_modules"]; \
  for (const k of Object.keys(l.packages)) if (k && !k.includes("node_modules/") && !l.packages[k].link) r.push(k + "/node_modules"); \
  console.log(r.join(" "))' >/roots
RUN kite ci
# The store from the layer below is reused as it is. Its entries may be in
# a lower image layer, so auto link mode copies them (hard links would make
# overlayfs copy each file up), keeping the store file's modification time
# so the containerd differ still leaves unchanged files out of the layer.
RUN kite ci --omit=dev >/tmp/omit.out 2>&1; s=$?; cat /tmp/omit.out; [ $s = 0 ] \
 && grep -q '(0 downloaded)' /tmp/omit.out && grep -q 'the store is on overlayfs' /tmp/omit.out \
 && f=node_modules/express/package.json \
 && key=$(node -p 'const [a, d] = require("./package-lock.json").packages["node_modules/express"].integrity.split("-"); a + "-" + Buffer.from(d, "base64").toString("hex")') \
 && s=$(ls -d /root/.cache/kite/v2/*/"$key")/package/package.json \
 && test "$(stat -c %h "$f")" = 1 && test "$(stat -c %Y "$f")" = "$(stat -c %Y "$s")" \
 && node /snapshot.mjs /app $(cat /roots) >/kite-omit.snap
# The copied tree is npm's.
RUN mkdir /npm && cp -R /app/. /npm/ && cd /npm && rm -rf node_modules \
 && npm ci --omit=dev --no-audit --no-fund --loglevel=error \
 && node /snapshot.mjs /npm $(cat /roots) >/npm-omit.snap && diff /npm-omit.snap /kite-omit.snap && rm -rf /npm
# KITE_LINK_MODE=hardlink restores hard links from the layer below.
RUN KITE_LINK_MODE=hardlink kite ci --omit=dev >/tmp/hl.out 2>&1; s=$?; cat /tmp/hl.out; [ $s = 0 ] \
 && ! grep -q 'overlayfs' /tmp/hl.out && test "$(stat -c %h node_modules/express/package.json)" -gt 1
# Pruning in a later layer, as Chief's Dockerfiles do, removes only dev packages.
RUN kite ci >/tmp/ci.out 2>&1; s=$?; cat /tmp/ci.out; [ $s = 0 ] && grep -q '(0 downloaded)' /tmp/ci.out
RUN kite install --omit=dev >/tmp/prune.out 2>&1; s=$?; cat /tmp/prune.out; [ $s = 0 ] && grep -q ', 0 placed, ' /tmp/prune.out && test ! -d node_modules/typescript
# A damaged entry from a lower layer is discarded in place and fetched again.
RUN e=$(dirname "$(ls -d /root/.cache/kite/v2/*/*/linked | head -1)") \
 && printf x >> "$e/package/package.json" \
 && kite ci 2>&1 | tee /tmp/damaged.out && grep -q '(1 downloaded)' /tmp/damaged.out
# Replacing a package keeps its nested node_modules from the layer below.
RUN sed -i 's/"version": "[^"]*"/"version": "0.0.0-changed"/' node_modules/express/package.json \
 && ls node_modules/express/node_modules >/tmp/nested.before \
 && kite install 2>&1 | tee /tmp/install.out && grep -q ', 1 placed, 0 removed (0 downloaded)' /tmp/install.out \
 && ls node_modules/express/node_modules | diff /tmp/nested.before - \
 && ! grep -q 0.0.0-changed node_modules/express/package.json
DOCKERFILE
docker build -t kite-docker-layers "$ctx"
docker rmi kite-docker-layers >/dev/null
echo "docker layers: store reused (copied from the layer below, npm's tree), dev packages pruned, damaged entry replaced, nested node_modules kept"
