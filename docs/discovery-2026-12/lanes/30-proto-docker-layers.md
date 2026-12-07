# 30 - Prototype lane `docker-layers`: Kite in multi-step image builds

Lane directory: `/tmp/claude-0/s/745826722896/scratchpad/work/docker-layers/` (source `src-kite/`, one git commit per
idea, patches in `patches/`, raw results in `results/ovl.jsonl` and `results/docker.jsonl`, scripts in `scripts/`,
logs in `logs/`, tree snapshots in `snaps/`). `/home/user/kite` was not modified.

## Summary table

| # | Idea | Diff | Parity | Key measurement (medians) | Verdict |
|---|---|---|---|---|---|
| 0 | **Use `kite install --omit=dev` instead of `kite ci --omit=dev` in the second step** (no code change) | none | identical to `npm ci --omit=dev` on medium and large, in every overlay variant | step 2: medium 50-90 ms vs 0.6-8.4 s, large 0.38-0.62 s vs 0.9-12.8 s; layer 0.1-0.2 MB (whiteouts only) | **adopt now (docs)** |
| 1 | `KITE_LINK_MODE=auto\|hardlink\|copy\|clone`; auto copies store entries that already existed when the store is on overlayfs, or always across filesystems; one notice | +152/-4, 3 files | chief parity identical (auto, copy, `--omit=dev`); every overlay run identical to npm | `kite ci --omit=dev` from a lower-layer store: ext4-backed overlay 8.42 s -> 1.04 s (medium), 12.8 s -> 1.41 s (large); XFS 3.17 s -> 1.31 s; real Docker (BuildKit, containerd store) 3.95 s -> 1.49 s; tmpfs: not distinguishable | **adopt, only together with 1b** |
| 1b | Copy/clone keep the store file's mtime, as a hard link does | +20/-13, 1 file | identical | real Docker layer for `ci --omit=dev` with copy: 370 MB without 1b, 15.5 MB with 1b (same as hard links) | **adopt (required by 1)** |
| 2 | On overlayfs, verify every reused entry instead of writing `linked` markers | +24/-3, 2 files | n/a (store only) | forced hard links from a marker-less lower store: 8.50 s vs 8.51 s, 299 fewer files in the layer; subsumed by idea 1 in auto mode | **not worth it** |
| 3 | `kite fetch [--omit=...]`: fill the store from `package-lock.json` alone | +65, 2 files | fetch then offline `ci`/`install --omit=dev` tree identical to npm | rebuild after a `package.json`-only change: today a cold `kite ci` (12.6 s / 33.5 s here, ~1.35 s on GitHub's runners per the README) vs 0.51 s / 1.23 s with ideas 1+3 (ext4 overlay). **Without idea 1 the same flow costs 8.45 s / 16.0 s**, slower than a fast cold download | **adopt with caveat (needs idea 1; builder stage only)** |
| 4a | Skip the wipe in `ci --omit=dev` when the tree matches | not built | - | idea 0 already gives the result with npm parity | **not worth it** (breaks `npm ci` semantics for no gain) |
| 4b | Read-only bind mount of the builder's store in the final stage | none | identical | 0.39-0.48 s, 370 MB final layer, no store in the image | **adopt now (docs)** |

Noise: tmpfs overlay, baseline against itself (two copies of the same binary, interleaved, 9 runs): medium
`ci --omit=dev` 593 vs 602 ms (min-max 497-684), large 885 vs 891 ms (796-1045). ext4-backed and XFS-backed loop
devices and real Docker builds are noisier (run-to-run spread 10-30%, Docker up to 2x on the shared disk), so only
the large effects below are claimed.

---

## 1. Setup and method

- Fixtures: `medium` = `tests/fixtures/chief` (306 installed packages, 298 production, 27.5k files in the full
  tree, 24.2k in the production tree) and `large` = `work/baseline/large` (914 installed, 124 production, 45k files
  full, 20.9k production). Scripts off (`--ignore-scripts`) everywhere except the parity harness.
- Binaries, all from the repo's release profile (`lto = true`, `codegen-units = 1`) in one target dir:
  `kite-base` (baseline = repo + SSL_CERT_FILE patch), `kite-base2` (same bytes, noise control), `kite-p1` (idea 1),
  `kite-all` (ideas 1+3+2+1b). After the runs, the build directories, loop images and Docker data were deleted to
free the shared disk; `bin/`, `patches/`, `src-kite/`, `results/`, `logs/` and `snaps/` remain. Env variants (`kite-*-hardlink|copy|clone`) are 2-line `sh` wrappers that set
  `KITE_LINK_MODE` (adds about 1 ms).
- **Raw overlay layers** (`scripts/ovl.py`): step 1 is run once into a plain directory (the "lower layer"), holding
  `/app` (fixture plus `node_modules`) and `/store` (Kite's store, hard-linked to `node_modules` exactly as `kite ci`
  leaves it, `linked` markers present). Every timed run mounts a fresh `overlay` (lowerdir = step 1, new upperdir and
  workdir), runs the step-2 command in `<merged>/app`, then, outside the timed phase, walks the upper dir: unique
  bytes, files, extra hard links, directories, whiteouts, bytes under `store/` and `app/`, and a **"diff" figure** that
  emulates a content-aware differ (a file counts only if the lower layer does not have a regular file at the same
  path with the same mode, size and mtime-second). The upper dir is what Docker's `overlay2` graph driver tars as the
  layer; the diff figure turned out to match what Docker's containerd image store ships (section 3).
  Scenarios are interleaved round-robin, 7-9 runs, each matrix under one `flock` of the CPU lock.
- Backing filesystems: a private **tmpfs** (like the baseline's method), a fresh **ext4** loop image on the VM disk
  (`discard`), and an **XFS** loop image with `reflink=1`. Docker on a real host keeps layers on ext4 or XFS, so the
  ext4/XFS numbers are the realistic ones; the loop device sits on the VM's ext4, so absolute fsync costs are
  higher than on bare metal.
- **Real Docker**: `dockerd` 29.9.3 started here, with its default **containerd image store** (snapshotter
  `overlayfs`, data on the VM's ext4). Docker Hub was rate-limited (429), so the base image is a minimal rootfs
  imported from this host (node 22.23.5, coreutils, the Kite binaries). Step 1 copies a seed store into
  `/root/.cache/kite` in the same `RUN` and runs `kite-base ci` (the same layout a cold `kite ci` leaves, without
  network); step 2 is rebuilt each time with a cache-busting `ARG` and times itself with `date +%s%N` inside the
  `RUN`. Layer size is `docker history` of the step-2 layer. Both BuildKit and the legacy builder were run.
  I did **not** get to run Docker's `overlay2` graph driver (containerd store off); see section 3.

## 2. Today's Kite in the owner's flow (scenarios a-e)

### 2.1 Step 2 from a step-1 lower layer (store + full tree in the layer below)

Medium (ms, median and min-max; layer = upper dir unique MB / files + extra hard-link names / dirs; "diff" = what a
content-aware differ keeps):

| step 2 | tmpfs | ext4 overlay | XFS overlay | upper dir | diff |
|---|---:|---:|---:|---|---:|
| a. `kite ci --omit=dev` | 593 (563-684) | **8,424** (7,947-9,130) | 3,165 (2,951-3,534) | 289.9 MB, 24,207 files + 24,072 links, 5,172 dirs; **275 MB of it is the store copied up** | 14.9 MB |
| b. `kite install --omit=dev` | **50** (43-62) | **71** (60-151) | - | 0.1 MB, 1 file, 12 whiteouts | 0.1 MB |
| c. `rm -rf node_modules && kite ci --omit=dev` | 630 (558-764) | - | - | same as a | - |
| d. `npm ci --omit=dev` (npm cache in the lower layer, `--offline`) | 7,646 (7,379-8,063) | - | - | 289.8 MB, 24,206 files, 2,477 dirs | - |
| d. `npm prune --omit=dev` | 437 (421-450) | - | - | 0.3 MB | - |
| d. `bun install --production` on Bun's full tree | 13 | - | - | **0 bytes: Bun leaves the dev packages in place** ("no changes") | - |
| d. `rm -rf node_modules && bun install --production` | 606 (555-785) | - | - | 253 MB (Bun's layout, not npm's) | - |

Large:

| step 2 | tmpfs | ext4 overlay | upper dir | diff |
|---|---:|---:|---|---:|
| a. `kite ci --omit=dev` | 885 (841-971) | **12,809** (12,141-15,728) | 442.4 MB, 20,896 files + 20,892 links, 4,735 dirs, 442 MB store copied up | 0.1 MB |
| b. `kite install --omit=dev` | 395 (322-456) | 616 (562-757) | 0.1 MB, 706 whiteouts | 0.1 MB |
| c. `rm -rf node_modules && ...` | 897 (823-997) | - | same as a | - |
| d. `npm ci --omit=dev` | 9,089 | - | 442.6 MB | - |
| d. `npm prune --omit=dev` | 1,368 | - | 0.8 MB | - |

Parity: the production tree after a, b and c (and after the multi-stage variants below) is byte-identical
(`harness/snapshot.mjs`: path, type, mode, sha256) to `npm ci --omit=dev`'s on both fixtures (26,695 and the large
fixture's entries). `npm prune --omit=dev` also gives the same tree.

What this shows:
- **The copy-up mechanism is confirmed at scale.** In scenario a every production file is hard-linked from a lower
  layer, so overlayfs copies each store file into the new layer first. The upper dir then holds the store's copies
  (275 MB of 290 MB on medium, all 442 MB on large) plus a second name for each, and twice the directories npm's
  layer has.
- **On a real disk the copy-up is the expensive part, and the cause is fsync.** On tmpfs, a takes 0.6-0.9 s. On an
  ext4-backed overlay it takes 8.4 s / 12.8 s with only ~4 s of CPU (sys). Mounting the same overlay with
  `-o volatile` (no sync on copy-up) brings it back to 1,066 ms, against 1,009 ms for copy mode (3 runs each), so the
  cost is overlayfs's per-file fsync of each copied-up file, not the data copy. Docker does not mount with
  `volatile` (the mountinfo of a build container shows `rw,lowerdir=...,upperdir=...,uuid=on`).
- **c (rm first) is the same as a.** Kite already empties `node_modules` itself.
- **b is the cheapest way with today's Kite, by 1-2 orders of magnitude**, and its layer is whiteouts only. On large
  it still costs 0.4-0.6 s: overlayfs must copy up every directory of the 790 dev packages to delete their files.
  It is faster than `npm prune` (437 ms / 1.37 s).
- Kite's `install --omit=dev` prints `0 removed` although it removed the dev packages (cosmetic bug already noted in
  `20-verification.md` #6).

### 2.2 Step-1 variants (store in the layer vs a separate filesystem)

| step 1 | medium | large | upper dir |
|---|---:|---:|---|
| store in the layer, cold (registry, this sandbox's throttled DNS, 2 runs) | 12,553 | 33,517 | 364 / 648 MB: store + `node_modules` hard-linked, data stored once |
| store on a separate warm tmpfs (as `RUN --mount=type=cache`), tmpfs layer | 306 (276-323) | 528 (476-555) | 347 / 653 MB: copies only, no store in the image |
| store in a **lower** layer without markers (a "fetch layer"), tmpfs | 334 (289-344) | 602 (527-713) | 348 / 645 MB **plus 25k/40k second names and the store's folders** |
| same, ext4-backed overlay | **8,453** (8,189-9,843) | **16,008** (13,905-19,920) | as above |
| same, XFS-backed overlay | 3,766 (3,000-4,041) | - | as above |

- With the store on another filesystem, Kite silently falls back to copying after the first `EXDEV`
  (verification claim 3 reproduced: no message, and the first package still writes a `linked` marker into the
  cache). The copy is fast (0.3-0.5 s on tmpfs) because it is just a copy, with no copy-up.
- Keeping the store in the same layer as `node_modules` costs nothing extra in that layer: the hard links share the
  data. The cost appears only in the *next* layer that links from it.

### 2.3 Scenario e: multi-stage, final stage gets only the production tree

| final stage | tmpfs overlay | real Docker (BuildKit) | final layer |
|---|---:|---:|---|
| e1. builder: `kite ci` + `kite install --omit=dev`; final: `COPY --from=builder /app/node_modules` | `cp -a`: 674 / 796 ms | 1.9 s + 0.2 s for the two `COPY` steps (first build; later builds hit BuildKit's content cache) | 333 + 37 MB (Docker accounting), no store |
| e2. final: `RUN --mount=type=cache,target=/root/.cache/kite kite ci --omit=dev` (warm cache) | 332 / 416 ms | - | 290 / 442 MB, no store |
| e3. final: `RUN --mount=type=bind,from=builder,source=/root/.cache/kite,target=/root/.cache/kite kite ci --omit=dev` | - | Kite 390-480 ms, step 1.1-2.3 s | 370 MB, no store |

All three give npm's production tree (e1/e2 snapshot-checked; e3 is the same code path as e2). e3 works with
today's Kite although the bind mount is **read-only**: the `linked` marker write fails, `materialize` then copies,
and verification only reads. It needs no warm cache on the CI runner and no prune step, so it is the cheapest
option that leaves neither dev packages nor the store in the final image.

## 3. Real Docker builds

Medium, step 2 timed inside the `RUN` (ms), layer from `docker history`:

| builder / store | `kite-base ci --omit=dev` | `kite-p1` (copy, no 1b) | `kite-all` (copy + 1b) | `kite-base install --omit=dev` |
|---|---|---|---|---|
| BuildKit, containerd image store | **3,951** (3,753-4,973, n=7), layer **15.5 MB** | 2,642 (1,435-3,569, n=4), layer **370 MB** | **1,487** (1,466-2,346, n=3), layer **15.5 MB** | **88** (76-97, n=6), layer 0.17 MB |
| legacy builder, containerd image store | 3,750 (3,578-4,071, n=3), 15.5 MB | - | 1,778 (1,236-2,369, n=3), 15.5 MB | 86 (70-120, n=3), 0.17 MB |

Large, BuildKit, containerd store: only **one** run finished before I stopped the matrix to free the shared disk
(coordinator request): `kite-base ci --omit=dev` 6,446 ms inside the `RUN` (step 7.5 s), step-2 layer 0.3 MB. The
`kite-all` and `install --omit=dev` large runs were not completed, so for large the Docker comparison rests on the
raw-overlay numbers (ext4: 12.8 s vs 1.41 s vs 0.62 s).

Findings:
- Docker confirms the raw-overlay result for time: hard-linking from the lower-layer store costs 3.8-4.0 s on
  medium, copying 1.2-1.8 s. The absolute gap is smaller than on my ext4 loop device (8.4 vs 1.0 s) because the
  loop device adds a second journal under each fsync.
- **The layer that Docker's containerd store ships is not the upper dir.** Its differ leaves out files identical to
  the lower layer, so `ci --omit=dev` with hard links ships only 15.5 MB (the files Kite gives private copies,
  packages with install scripts, plus `.package-lock.json`), although 290 MB were copied up on disk. My "diff"
  column reproduces that figure exactly (14.9 MB of file data; Docker counts tar headers too).
- **That is why idea 1 alone is wrong for this store**: plain `fs::copy` gives each copy a new mtime, the differ sees
  370 MB of changed files, and the step-2 layer grows 24x. Idea 1b (keep the store file's mtime, as a hard link does)
  brings it back to exactly 15.5 MB.
- **Local disk is still charged for the copy-up.** The snapshot keeps the full upper dir: each step-2 build with hard
  links used about 290 MB of `/var/lib/docker` for a 15.5 MB layer. (This filled the shared disk once during my runs.)
- Not measured: Docker's classic `overlay2` graph driver (`"containerd-snapshotter": false`), which tars the upper
  dir as it is. By the raw-overlay measurements its step-2 layer would be the upper dir: 290 MB with hard links
  (store copies plus `node_modules` names, data once) and 290 MB with copies, so idea 1 would change time, file count
  and directory count there, not bytes.

## 4. Ideas

### Idea 0 (no code): `kite install --omit=dev` for the prune step

- Change: Dockerfile only. `kite install --omit=dev` diffs the installed tree against the lockfile and removes the
  dev-only packages and their bins; production files are not touched, so nothing is copied up.
- Parity: identical to `npm ci --omit=dev` on medium and large (all overlay variants, tmpfs and ext4) and on `pi`
  (`20-verification.md` #6).
- Measured: medium 50 ms (tmpfs), 71 ms (ext4), 88 ms (Docker) against 593 ms / 8,424 ms / 3,951 ms for
  `ci --omit=dev`; large 395 / 616 ms against 885 / 12,809 ms. Layer 0.1-0.2 MB instead of 15.5 MB (containerd) or
  290-442 MB (upper dir).
- Caveats: it is `npm install` semantics, not `npm ci`: stray files inside `node_modules` (a `.cache`, files a
  build step wrote into a package) survive, and install scripts of production packages do not run again (they ran
  in step 1 in the same environment). Pruning in a later layer of a single-stage image only hides the dev packages:
  they remain in the step-1 layer and in the image size. For a smaller image use multi-stage (e1/e3).
- Effort: docs, plus fixing the `0 removed` count. Verdict: **adopt now**.

### Idea 1: link mode control and overlay/cross-filesystem detection (commit `e6c8e52`, `patches/0001-*`)

- What changed: `src/link.rs` (+150): `KITE_LINK_MODE` = `auto` (default) | `hardlink` | `copy` | `clone`, validated
  before anything is touched (also in `resolve::run`). `Policy::decide` runs once per install: if the store and
  `node_modules` have different `st_dev`, copy everything; else if the store is on overlayfs (`statfs` magic
  `0x794c7630`), hard-link entries **downloaded by this run** (they are in the current layer, so linking is free and
  the layer keeps one copy of the data) and copy entries that already existed (they may be in a lower layer); else
  hard-link as today. A one-line notice is printed once when copying for one of these reasons (not with `--quiet`),
  and also when a hard link fails with `EXDEV`. `clone` tries `FICLONE` and falls back to copy with a notice.
  Copies skip `mark_linked`, so a copied entry is never written. `src/install.rs` (+5) passes the policy to
  `materialize`.
- Parity: `harness/parity.sh` on chief identical in auto mode, `KITE_LINK_MODE=copy`, and `--omit=dev`
  (27,853 / 26,695 entries; scripts on). All overlay runs snapshot-identical to npm. `cargo test`: 57 passed.
- Measured (step 2 a, `kite ci --omit=dev`, auto vs baseline):
  - tmpfs overlay: medium 684 vs 700 ms, large 864 vs 917 ms: **not distinguishable** (noise ±15%).
  - ext4 overlay: medium **1,040 vs 8,424 ms (8.1x)**, large **1,414 vs 12,809 ms (9.1x)**.
  - XFS overlay: medium 1,313 vs 3,165 ms (2.4x); `clone` 1,290 ms, the same as `copy`, because `copy_file_range`
    already shares extents on XFS.
  - Docker BuildKit: 1,487 vs 3,951 ms; legacy builder 1,778 vs 3,750 ms.
  - Step 1 from a fetch layer (store below, no markers), ext4: medium **507 vs 8,453 ms**, large **1,225 vs 16,008 ms**.
  - Upper dir: same bytes, half the directories (2,475 vs 5,172), no second names, nothing under `store/`.
- **Does copy really beat hard-link with the store in a lower layer?** Yes on every real filesystem, by 2.4x (XFS) to
  9x (ext4 loop) and 2.7x in Docker; equal on tmpfs. The reason is the per-file fsync of overlayfs copy-up, which a
  userspace copy does not do. For layer size it is a tie in bytes (both put one copy of each production file in the
  layer), copy halves the directory entries, and with the containerd store both ship 15.5 MB **only if the copy keeps
  the mtime** (idea 1b).
- Cost when the detection is wrong: on a non-overlay filesystem nothing changes (warm install, tmpfs, interleaved:
  auto 109 vs base 112 ms medium, 208 vs 186 ms large). If the store and project share one overlay *upper* layer
  (a dev container whose store was filled in the same container), auto copies where a link would have been free:
  forced copy costs 2x on a warm install (213 vs 109 ms medium, 415 vs 208 ms large) and doubles disk use.
  `KITE_LINK_MODE=hardlink` restores today's behaviour. I found no cheap, reliable way to tell a lower-layer file
  from an upper-layer one from inside the container.
- Effort to do properly: S-M (tests for the policy, the per-file fallback for `EMLINK`/`EPERM` from `15-uv.md` #2,
  docs). Risks: the false positive above; filesystems that refuse `FICLONE` noisily. Verdict: **adopt, with 1b**.

### Idea 1b: copies keep the store file's mtime (commit `e333a01`, `patches/0004-*`)

- What changed: `copy_file` now opens the source, creates the target with the final mode, copies with `io::copy`
  (`copy_file_range`), `fchmod`s, and sets the target's mtime to the source's (`File::set_times`). One extra
  `futimens` per copied file.
- Parity: snapshots compare content and mode, not times; identical. Hard links already give `node_modules` files the
  store's mtime, so the copied tree now looks like the linked one.
- Measured: Docker BuildKit step-2 layer 370 MB (idea 1 alone) -> **15.5 MB**, the same as today's hard links; time
  unchanged within noise (emulated diff on tmpfs: 289.8 MB -> 14.9 MB).
- Verdict: **adopt; it is part of idea 1**. Risk: none known.

### Idea 2: no writes into lower-layer store entries (commit `b40c2b9`, `patches/0003-*`)

- Every write Kite makes to the store during a warm install (strace of `openat/mkdir/rename/unlink/linkat/chmod/
  utimensat` on store paths, medium, overlay):
  - From a step-1 layer (markers present): **24,086 `linkat` with a store file as source**, each an implicit
    copy-up of the store file and its folders. Nothing else: no index rewrites, no tmp folders, no packument writes.
  - From a fetch layer (no markers): 25,173 `linkat` plus **299 `openat(O_CREAT)` of `linked` markers**, one per
    entry, each copying up the entry folder.
  - `kite install --omit=dev`: no store writes at all.
- What changed: on overlayfs, `Store` verifies every reused entry (one `statx` per file, as it does today for
  linked entries) and never writes the marker. The integrity guarantee is kept because the marker only exists to let
  never-linked entries skip verification; verifying all of them is strictly more checking.
- Measured: forced hard links from a marker-less lower store, ext4: 8,510 ms (idea 2) vs 8,504 ms (idea 1 forced
  hard links) vs 8,453 ms (base): **no difference**; 299 fewer files in the layer.
- Verdict: **not worth it.** In auto mode (idea 1) lower-layer entries are copied, copies never write the marker,
  and entries downloaded in the current layer are written there anyway, so the store is already never written on a
  warm install. Idea 2 only helps `KITE_LINK_MODE=hardlink` on overlayfs, where the copy-up of every linked file
  dwarfs the marker.

### Idea 3: `kite fetch` (commit `0b7c954`, `patches/0002-*`)

- What changed: `src/install.rs` (+42), `src/main.rs` (+23). `kite fetch [--omit=dev|optional|peer]` reads only
  `package-lock.json`, runs the existing `plan()` (omit flags from the lockfile, os/cpu/engines skipping), and calls
  `Store::ensure` for each unique integrity on the download pool. It writes nothing in the project. A later
  `kite ci` or `install` finds every entry and downloads nothing (verified: `fetch` then `ci` -> `(0 downloaded)`;
  `fetch --omit=dev` stores 295 of 303 tarballs on medium).
- Parity: an end-to-end overlay flow (fetch layer -> `kite ci` -> `kite install --omit=dev`) gives npm's
  production tree exactly.
- Rebuild cost, Dockerfile with `COPY package-lock.json` -> `RUN kite fetch` -> `COPY package.json` ->
  `RUN kite ci` -> `COPY . .` -> build -> `RUN kite install --omit=dev`, against today's
  `COPY package*.json` -> `RUN kite ci` -> ... (step costs measured above, ext4 overlay unless noted):

  | change | today | fetch flow, baseline linking | fetch flow + idea 1 |
  |---|---|---|---|
  | application source only | build + prune (71 / 616 ms) | same | same |
  | `package.json` only (scripts, version) | cold `kite ci`: 12.6 s / 33.5 s here (throttled DNS); ~1.35 s medium on GitHub's runners (README) | **8.45 s / 16.0 s** | **0.51 s / 1.23 s** |
  | `package-lock.json` | cold `kite ci` | cold fetch + 8.45 s / 16.0 s | cold fetch + 0.51 s / 1.23 s |

- The fetch layer only pays off with idea 1: with today's hard links the "warm" `kite ci` from a lower-layer store
  is slower than a cold download on a fast network. The builder stage also holds the store (fetch layer) plus a copy
  of `node_modules` (348 MB + 347 MB on medium) where today one hard-linked layer holds both (364 MB), so use it in a
  builder stage, not in a single-stage image.
- Effort: S (the prototype is most of it; add `--prefer-offline`-style messaging, tests, docs). Verdict:
  **adopt with caveat** (needs idea 1; recommend for multi-stage builds that use registry or GHA layer caching,
  where `RUN --mount=type=cache` does not survive across runners).

### Idea 4: other things the data suggests

- **4a, skip the tree wipe in `ci --omit=dev` when the tree was written by Kite and matches the lockfile.** Not
  built. npm's `ci` always removes `node_modules`; the only way to justify skipping would be proving the tree is
  byte-for-byte what a wipe would produce (a `statx` per file comparing inodes with the store, plus a walk for stray
  files), and `kite install --omit=dev` already produces npm's `ci --omit=dev` tree in 50-600 ms. Verdict: **not
  worth it**; document idea 0 instead.
- **4b, read-only bind mount of the builder's store** (scenario e3): works with today's Kite, 0.4 s, final layer
  is exactly the production tree. Verdict: **adopt now (docs)**.
- **4c, `kite prune --omit=dev`** as an explicit name for idea 0: only worth it as an alias plus the `0 removed`
  fix; `install --omit=dev` already does the work. Not measured separately.

## 5. Recommended Dockerfiles

### 5.1 Kite as it is today (no code changes)

```dockerfile
# syntax=docker/dockerfile:1
FROM node:22-bookworm-slim AS build
# install kite (copy the release binary)
WORKDIR /app
COPY package.json package-lock.json ./
RUN kite ci                       # store and node_modules in one layer: hard links share the data
COPY . .
RUN kite run build
RUN kite install --omit=dev       # removes dev packages in place; same tree as npm ci --omit=dev

FROM node:22-bookworm-slim
WORKDIR /app
COPY --from=build /app/package.json ./
COPY --from=build /app/node_modules ./node_modules
COPY --from=build /app/dist ./dist
```

If the image must stay single-stage (as Chief's), keep everything up to the prune step and **replace
`kite ci --omit=dev` with `kite install --omit=dev`**. If the final stage should install by itself, use
`RUN --mount=type=bind,from=build,source=/root/.cache/kite,target=/root/.cache/kite kite ci --omit=dev` (e3).

### 5.2 After the winning prototypes (ideas 1 + 1b + 3)

```dockerfile
# syntax=docker/dockerfile:1
FROM node:22-bookworm-slim AS build
WORKDIR /app
COPY package-lock.json ./
RUN kite fetch                    # cached until package-lock.json changes
COPY package.json ./
RUN kite ci                       # no network; copies from the fetch layer (auto link mode)
COPY . .
RUN kite run build
RUN kite install --omit=dev

FROM node:22-bookworm-slim
WORKDIR /app
COPY --from=build /app/package.json ./
COPY --from=build /app/node_modules ./node_modules
COPY --from=build /app/dist ./dist
```

### 5.3 Measured difference

- Prune step (owner's single-stage flow, `ci --omit=dev` -> `install --omit=dev`, available today): medium
  3.95 s -> 0.09 s in Docker (8.4 s -> 0.07 s ext4 overlay); large 12.8 s -> 0.62 s (ext4 overlay); layer
  15.5 MB -> 0.17 MB (containerd) or 290-442 MB -> 0.1 MB (upper dir / `overlay2`).
- `package.json`-only change: 5.1 needs a cold `kite ci` (12.6 s / 33.5 s here; about 1.35 s for medium on a fast
  network); 5.2 needs 0.51 s / 1.23 s (ext4 overlay). Source-only change: identical. Lockfile change: 5.2 costs
  the same cold download plus 0.5-1.2 s, and its builder stage is about twice as large (the final stage is the same).
- For anyone who keeps `kite ci --omit=dev` (or `kite ci`) on top of a store layer, idea 1+1b alone gives 2.4-9x
  on that step, with the same shipped layer.
- Final tree in every flow: identical to `npm ci --omit=dev` (snapshots in `snaps/`).

### 5.4 Wording for the README's Docker section

> **Docker**
>
> Install all dependencies in one step, build, then prune with `kite install --omit=dev`, which removes the
> dev-only packages in place and leaves the same `node_modules` as `npm ci --omit=dev`. Avoid `kite ci --omit=dev`
> in a later step: it re-creates every production file from Kite's store in the layer below, and overlayfs then
> copies (and syncs) each file into the new layer, which takes seconds and grows the layer on Docker's `overlay2`
> driver.
>
> For small images, use a multi-stage build and copy only `node_modules` (and your build output) into the final
> stage, or install there with the builder's store mounted:
> `RUN --mount=type=bind,from=build,source=/root/.cache/kite,target=/root/.cache/kite kite ci --omit=dev`.
>
> With `RUN --mount=type=cache,target=/root/.cache/kite`, the store is on another filesystem and Kite copies files
> instead of hard-linking them. That is expected; `KITE_LINK_MODE=copy` silences the notice.
> *(after ideas 1+3:)* `kite fetch` fills the store from `package-lock.json` alone, so a
> `COPY package-lock.json` + `RUN kite fetch` layer stays cached until the lockfile changes. When the store comes
> from an earlier image layer, Kite copies from it instead of hard-linking (`KITE_LINK_MODE=hardlink` to override).

## 6. What I could not measure, and caveats

- Docker's classic `overlay2` graph driver (containerd store off): not run. It needs a daemon restart and a second
  copy of every image, and the disk was nearly full. Its layer is the upper dir as measured with raw overlays.
- The large-fixture Docker matrix stopped after one run (disk); the large comparison uses raw overlays only.
- Cold numbers use this sandbox's throttled DNS (baseline caveat 2) and are only 2 runs each.
- The ext4 and XFS numbers come from loop images on the VM's ext4, so each fsync costs more than on a host disk; the
  real Docker runs (ext4, no loop) show a smaller but still 2.1-2.7x gap.
- Docker timings ran on a disk shared with other agents (the disk filled up twice from others' and my data; those
  runs were discarded), so they vary up to 2x; only the large ratios are claimed.
- Scripts were off in the timed runs; with scripts on, packages with install scripts are always private copies and
  their scripts run again in a `ci --omit=dev` step, which `install --omit=dev` avoids.
- pnpm was not run (its isolated layout differs from npm's, so its numbers would not compare). Bun was run on
  medium only.
