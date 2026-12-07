# 19. Running scripts (`run` / `test` / `start` / `exec`) and Turborepo

Lane: script running. Main subject: turborepo (`repos/turborepo`, HEAD `adcc3e4ba`, 2026-12-06, latest stable
v2.11.14). Rivals: bun (`repos/bun`, Rust, v1.4.x), aube (`repos/aube`), pnpm 12 (`repos/pnpm/pnpm`, Rust), npm
(`repos/npm-cli`, branch `latest` = npm 12.2.3, bundled `@npmcli/run-script` 11.0.0), and `node --run` (web only).

Labels: **[src]** verified in source, **[docs]** from release notes, docs or commit messages, **[inf]** inferred,
**[meas]** measured here. Rival paths are relative to each clone root. Kite paths are relative to `/home/user/kite`.

The baseline report `00-kite-baseline.md` did not exist when this was written. All Kite claims below come from
reading the source. The npm 12 run changes (`npm_command=run`, no `server.js` fallback, banner moved to log
lines) are already covered in `13-npm-target.md` (rows 7, 96, 97). They are only referenced here.

---

## 0. Measurements [meas]

Setup: a temp project at `scratchpad/work/run-lane/proj` with `"noop": "true"`. The Kite release binary is
`work/baseline/bin/kite` (glibc, dynamic). This is a 4-CPU machine and another agent was running benchmarks at the
same time (load average 1-3), so absolute numbers are noisy. The ratios held steady across repeats.

Method A: the 20-run median the brief asked for. Each sample includes about 1.3 ms of `date` fork overhead.
Method B: a loop of 50 runs, best of 3 batches, with no per-run `date`. Method B is the more accurate one.

| Command | A: median of 20 | B: ms/run |
|---|---|---|
| `/bin/true` (floor) | 2.7 ms | 1.41 |
| `sh -c true` (dash 0.5.12) | 3.1 ms | 1.76 |
| `kite --version` | – | 1.68 |
| **`kite run noop`** | **4.5 ms** | **4.00** |
| `bun run noop` (bun 1.4.4) | 4.6 ms | 4.61 |
| `node --run noop` (Node 22.23.5) | 6.0 ms | 4.95 |
| `npm run noop` (npm 10.9.9) | 90 ms | – |
| `pnpm run noop` (pnpm 10.28.0, the TS line; pnpm 12 Rust is not installed) | 249 ms | – |

What this shows:
- Kite is already the fastest of the five, about 20x faster than npm. In absolute terms it adds about 2.3 ms
  over a bare `sh -c true`.
- Of that 2.3 ms, about 0.3 ms is Kite's own exec and startup, about 0.35 ms is the extra `sh` process, and
  about 0.6 ms is Kite's per-script work.
- `strace` of `kite run -s noop` shows 140 syscalls. It confirms the spawn is
  `clone3(CLONE_VM|CLONE_VFORK|CLONE_CLEAR_SIGHAND)` followed by `execve("/usr/bin/sh", ["-c","true"])`, i.e.
  Rust std's `posix_spawn` path. That is already the cheapest spawn primitive.
- The per-script work includes **two reads of `/usr/bin/ldd` (5.4 KB each)** and about 40 failed `statx` calls
  while walking `PATH` for `node` and for `sh` (details in §1.6).

Environment diff, npm 10.9.9 vs Kite, captured with a script that runs `env` [meas]:
- **npm sets, Kite does not:**
  - `COLOR`, `EDITOR`
  - `npm_config_cache`, `npm_config_global_prefix`, `npm_config_globalconfig`, `npm_config_init_module`
  - `npm_config_local_prefix`, `npm_config_loglevel`, `npm_config_node_gyp`, `npm_config_npm_version`,
    `npm_config_prefix`
  - npm also puts `.../@npmcli/run-script/lib/node-gyp-bin` on `PATH`, after the ancestor `node_modules/.bin`
    folders and before the inherited `PATH`.
- **Both set, with different values:**
  - `npm_config_user_agent`: npm gives `npm/10.9.9 node/v22.23.5 linux x64 workspaces/false`, Kite gives
    `kite/0.2.0 linux x64`.
  - `npm_execpath`: npm's points to `npm-cli.js`, Kite's to the Kite binary.
- For comparison:
  - `bun run` sets only name, version, `npm_package_json`, `npm_lifecycle_*`, `npm_config_user_agent`,
    `npm_config_local_prefix` and `npm_execpath`. It does not set `npm_package_engines_*`.
  - `node --run` sets no `npm_*` variables at all, only `NODE_RUN_SCRIPT_NAME` and `NODE_RUN_PACKAGE_JSON_PATH`.

---

## 1. Startup overhead: what each tool does between the command and the user's process

### 1.1 npm 10.9 / 12 (the parity target)
1. **Node startup and npm's module graph** take about 60-80 ms of the 90 ms [inf from timing].
2. **Config:** `@npmcli/config` loads builtin, global, user and project `.npmrc` files plus environment and CLI
   settings. It then exports every non-default value as `npm_config_*`, and always exports `INIT_CWD`, `HOME`,
   `npm_config_global_prefix`, `npm_config_local_prefix`, `npm_config_node_gyp`, `npm_config_npm_version`,
   `npm_execpath`, `NODE` and `npm_node_execpath` (`workspaces/config/lib/set-envs.js`) [src].
   `lib/npm.js:112` sets `COLOR`, and `lib/npm.js:212` sets `npm_command` [src].
3. **Manifest:** `pkgJson.normalize(path)`, which parses and normalises `package.json` (`lib/commands/run.js`).
   There is no lockfile or install-state check [src].
4. **Built-in defaults:**
   - In npm 10.9, `restart` defaults to `npm stop --if-present && npm start` and `env` defaults to `env`
     (`git show v10.9.11:lib/commands/run-script.js:90-94`) [src].
   - `start` falls back to `node server.js` in 10.9 but not in 12.
   - A missing script prints "Did you mean" suggestions.
5. **Environment** (`@npmcli/run-script`):
   - `package-envs.js` exports name, version, config, engines and bin [src].
   - `make-spawn-args.js` merges `process.env`, the package variables, `npm_package_json`,
     `npm_lifecycle_event`, `npm_lifecycle_script` and `npm_config_node_gyp` [src].
   - `set-path.js` builds `PATH` from the binPaths, then every ancestor `node_modules/.bin`, then
     **`node-gyp-bin`**, then the old `PATH` with duplicates removed [src].
6. **Shell and spawn:** `promise-spawn` with `shell: true` runs `sh -c <cmd>`. `sh` is looked up on the child's
   `PATH` (`node_modules/@npmcli/promise-spawn/lib/index.js:67-76`) [src]. libuv does the spawn.
7. **Signals:** `signal-manager.js` forwards SIGINT and SIGTERM to the child. When the child dies from a signal,
   `run-script-pkg.js` re-sends that signal to npm itself, so npm dies the same way [src].

### 1.2 Kite (`src/run.rs`, `src/main.rs`)
1. **Argument parsing.** There is **no config load** for `run`, `test` or `start`: `main.rs:263-316` never calls
   `config::Config::load`, while `ci` (`main.rs:172`) and `install` (`main.rs:238`) do [src].
2. **Package root.** `find_package_root` walks up looking for `package.json` or `node_modules`
   (`run.rs:17-26`, called at `main.rs:301`).
3. **Manifest.** `read_manifest` parses the whole `package.json` with serde_json (`install.rs:66-74`). There is
   no lockfile or install-state check, which matches npm.
4. **Script selection and pre/post.**
   - Scripts are looked up at `run.rs:238-263`.
   - `server.js` fallback: `run.rs:240`.
   - `--if-present`: `run.rs:241`.
   - Missing script: `run.rs:242-250`. There is no `env` or `restart` default and no "did you mean"
     [meas, see §4].
5. **Environment, built per script** (`run.rs:123-154`):
   - `PATH` from `script_path` (`run.rs:81-106`).
   - Package variables from `package_envs` (`run.rs:54-77`).
   - `npm_package_json`, `npm_lifecycle_event`, `npm_lifecycle_script`, `npm_command`, `INIT_CWD` and
     `npm_execpath`.
   - `NODE` from `which("node", &path)` (`run.rs:140`). This walks `node_modules/.bin` first, so a `node` bin
     installed in `node_modules/.bin` would win, whereas npm uses `process.execPath`.
   - `npm_config_user_agent` from `Platform::current()`, **called twice** (`run.rs:149-150`). Each call reads
     `/usr/bin/ldd` to detect libc (`platform.rs:51`), and the user agent only needs os and cpu.
6. **Shell.** `which("sh", &env.path)`, falling back to `/bin/sh` (`run.rs:307`). This matches npm's lookup of
   `sh` on the child `PATH`.
7. **Spawn.** `Command::new(sh).arg("-c").arg(full)` (`run.rs:308-313`), which goes through `posix_spawn`
   (verified with strace above).
8. **Wait and signals.** `run_foreground` forwards SIGINT and SIGTERM to the child pid (`run.rs:156-189`).
   `exit_like` re-raises the child's signal or returns its exit code (`run.rs:193-207`).
9. **`kite exec`.** It resolves `node_modules/.bin/<bin>` walking up, then spawns the binary **directly, without a
   shell** (README Notes), and **waits** (`run.rs:332-366`). The parent Kite stays alive although nothing runs
   after the binary.
10. **Install scripts** (`scripts.rs:92-107`) use the same environment and `sh -c` path. Dependency scripts are
    captured and run on the pool; root scripts run in the foreground (`scripts.rs:124-145`).

### 1.3 bun (`bun run`, Rust since v1.4.0)
1. **Config.** `bunfig.toml`. `.env` files are **loaded automatically** into the script environment
   (`DotEnvBehavior::LoadAll` in `configure_env_for_run_impl`, `src/runtime/cli/run_command.rs:580-600`) [src].
   This is a deliberate difference from npm.
2. **Discovery.** `package.json` comes from the resolver's directory cache (`read_dir_info`, around
   `run_command.rs:615`) [src].
3. **Rewriting.** **Bun rewrites `npm run` / `yarn` / `pnpm run` / `npx` inside script text to `bun run` /
   `bun x`** (`replace_package_manager_run`, `run_command.rs:197-203, 300`) [src].
4. **Shell.** The system shell is the default on POSIX (`use_system_shell: !cfg!(windows)`,
   `src/options_types/context.rs:296`) [src]. Bun looks for `bash`, then `sh`, then `zsh` on `PATH`, and caches the
   result (`run_command.rs:142-190`). `--shell=bun` runs the script in Bun's built-in shell interpreter in-process,
   with no extra process (`run_command.rs:329-367`) [src].
5. **Spawn.**
   - `posix_spawn` with `POSIX_SPAWN_SETSIGDEF|SETSIGMASK`; on macOS also `POSIX_SPAWN_CLOEXEC_DEFAULT`
     (`src/spawn_sys/spawn_process.rs:570-620`) [src].
   - **On macOS with `--silent`, a bin run uses `POSIX_SPAWN_SETEXEC`**, which replaces Bun's own process image
     (`use_execve_on_macos: silent`, `run_command.rs:2055`; `spawn_process.rs:598-610`) [src].
   - A bin run (`bun run <bin>`) executes the binary directly, without a shell
     (`run_binary_without_bunx_path`, `run_command.rs:2005-2057`) [src].
6. **`--no-orphans`** (Arguments `AUTO_OR_RUN_PARAMS`): when Bun's parent dies, Bun exits and kills every
   descendant. On Linux this uses `PR_SET_PDEATHSIG` per child (`spawn_process.rs` around line 630) [src].

### 1.4 aube (`aube run` / `aubr`)
Aube ran a dedicated run-startup push on 2026-08-23, in commits `82ea69e`, `8b25c5a`, `1f29a65`, `a5da547` and
`a944686` [docs: commit titles].

1. **Auto-install check.** `ensure_installed_in` runs before the script (`crates/aube/src/commands/run.rs:638,664`;
   `commands/auto_install.rs:70-140`) [src].
   - The check is a cheap hash or mtime comparison of the lockfile and manifest against a saved state file
     (`state::check_needs_install`, `crates/aube/src/state.rs:337-376`).
   - The full install runtime is built only on a miss (`LazyInstallRuntime`, `auto_install.rs`; commit
     `a5da547` "defer aubr install runtime startup").
   - The check is skipped inside lifecycle scripts, detected through `npm_lifecycle_event`
     (`auto_install.rs:~85`).
2. **Direct exec without a shell** (`crates/aube-scripts/src/direct.rs`, commit `82ea69e`) [src]:
   - The body must be a single plain command made only of `[A-Za-z0-9 ._-+/@:,=]`.
   - It must not start with an assignment, a path or a flag, and the first word must not be a shell builtin or
     keyword (`SHELL_WORDS`).
   - The program must resolve on the **child** `PATH` to a file that `access(X_OK)` accepts **and** that starts
     with `#!` or a native executable header (an executable without a shebang falls back to `sh`).
   - `script-shell` must be unset, and `BASH_ENV` / `ENV` must be absent.
   - Anything else falls back to `sh -c`.
   - The module comment states the motivation: "`/bin/sh` does not exec in place — dash stays resident as the
     script's parent". **I verified this on this machine** [meas]: under dash 0.5.12, `sh -c 'sleep 0.3'` keeps
     `sh` as the parent of `sleep`. Bash, which is `/bin/sh` on macOS and Fedora, does exec a single simple command.
3. **Process replacement.**
   - For `aubr`, the last step of the chain `execve`s instead of spawning when there is no `post` script
     (`exec_script_chain`, `run.rs:1389-1400`; `exec_script_replacing_process` uses
     `CommandExt::exec()`, `run.rs:1416-1440`) [src].
   - `aube exec` and `dlx` replace the process image for a terminal single-tool run (commit `e7adb3f`). The
     commit's doc comment gives the reason: "any signal — including an uncatchable SIGKILL — reaches the tool
     directly, so no supervisor or PR_SET_PDEATHSIG is needed" [src: diff].
4. Manifest and settings contexts are reused between the check and the run (`1f29a65`) [docs].

### 1.5 pnpm 12 (Rust) and `node --run`
- **pnpm 12, `crates/executor`:**
  - Builds the environment in `make_env.rs`. It stamps `pnpm_config_verify_deps_before_run=false` into children
    so a nested `pnpm run` skips the check (`make_env.rs:18-22`) [src].
  - `verifyDepsBeforeRun` can be `install`, `warn`, `error`, `prompt`, `true` or `false`. The default is `false`
    (`crates/config/src/setting_types.rs:257-265`) [src].
  - Optional **shell emulator** based on `deno_task_shell` (`executor/src/shell_emulator.rs`) [src].
  - Windows job objects and process-tree cleanup (`job_control.rs`) [src].
  - `--env-file` is loaded before config resolution (`crates/cli/src/env_file.rs`) [src].
  - I did not time pnpm 12 because it is not installed.
- **`node --run`** [docs: nodejs.org/api/cli.html `--run`]:
  - Implemented in C++ inside the node binary.
  - Walks up to a `package.json` and prepends every ancestor `node_modules/.bin`.
  - Runs in the `package.json` directory.
  - **Intentionally skips pre/post scripts and package-manager variables.** It sets only
    `NODE_RUN_SCRIPT_NAME` and `NODE_RUN_PACKAGE_JSON_PATH`.
  - Added in v22.0.0; parent-folder walking arrived in v22.3.0.
  - A maintainer's write-up reports that the C++ rewrite cut overhead from about 200 ms to about 20 ms
    ([polar.sh/anonrig](https://polar.sh/anonrig/posts/node-js-task-runner)).
  - Measured here: 4.95 ms, slower than Kite because the node binary itself is large to start [meas].

### 1.6 Which tricks give the lowest overhead, and where Kite stands

| Trick | Who | Kite today | Saving for Kite |
|---|---|---|---|
| Native binary, no JS runtime start | Kite, bun, aube, pnpm 12, node --run | yes | (this is the 20x gap to npm) |
| `posix_spawn` / `CLONE_VFORK` | bun [src], Rust std (Kite, aube) | **yes** (strace) | none left |
| Skip `sh` for plain one-command bodies | aube `direct.rs` [src]; bun only for bins | no: always `sh -c` (`run.rs:307-312`) | ~0.35-1 ms and one process per script; signals reach the real program |
| `execve` into the last step (no parent left) | aube `aubr` / `exec` [src]; bun on macOS with `--silent` [src] | no: Kite waits (`run.rs:171-189`, `run.rs:357-365`) | about 0 ms of wall time; removes one resident process and the forwarding hop |
| In-process shell | bun `--shell=bun`, pnpm shell emulator | no | breaks parity, so not for Kite |
| Avoid repeated detection work | aube reuses contexts | **`/usr/bin/ldd` read twice per script** (`run.rs:149-150` → `platform.rs:51`); `which node` and `which sh` walk ~20 `statx` each, per script (`run.rs:140, 307`) | ~0.1-0.3 ms per script; more for install scripts (per package) |

**Does Kite keep a parent alive where `exec` would do?** Yes, in two places:
- `kite exec`, which has no work after the binary (`run.rs:357-365`).
- The last step of `kite run` / `test` / `start` when there is no `post<event>` script (`run.rs:264-271`).

**Does Kite spawn a shell where none is needed?** Yes, for every script (`run.rs:307-313`). Most real scripts are
plain one-command bodies such as `vitest run`, `tsc -p .` or `node server.js`.

**Would changing these alter what scripts can observe?**
- **`npm_*` variables, `npm_lifecycle_event`, cwd, argv and stdio:** no change, as long as the same environment
  is built before the exec. `npm_lifecycle_script` must stay the original text.
- **Exit codes, for exec-into-last-step:** unchanged.
  - Child exits with code N: same N.
  - Child of `sh` killed by a signal: dash exits with 128+n under npm, under Kite today, and when exec'd alike.
  - `sh` (or a direct program) killed by a signal: the exec'd process dies by that signal, which equals npm
    re-raising it.
- **Exit codes, for skipping the shell:** a program killed by SIGINT now shows as *killed by signal* to Kite.
  `exit_like` re-raises it, so Kite's own parent sees a signal death where npm-on-dash would have reported
  exit 130. npm-on-bash (macOS, Fedora) already behaves like the direct path, so npm's own behaviour varies with
  `/bin/sh`.
- **Signals, the real difference:**
  - With dash, `npm start` → `sh` → `node` means **SIGTERM sent to npm is forwarded to `sh` only**. `sh` dies
    and `node` is orphaned. This is the well-known "npm start does not forward SIGTERM in Docker" issue.
    Direct exec (with Kite still the parent) would make SIGTERM reach `node`, which is better but different.
  - With exec-into-last-step, Ctrl-C delivers SIGINT **once**, not twice (today the terminal sends it to the
    process group and Kite forwards a second copy, `run.rs:158-166`, as npm does too). Some CLIs treat a second
    SIGINT as "force quit".
- **Docker PID 1 caveat** (relevant to the owner's usage) [inf]:
  - **Today**, as PID 1 (`CMD ["kite","start"]`), Kite has its own handler. It forwards SIGTERM to `sh`, `sh` dies,
    and `exit_like` falls back to returning 143, because a re-raised default-action signal is ignored for PID 1
    (`run.rs:200-204`). The container stops promptly.
  - **If Kite `execve`d into `node`** as PID 1, a node program with no SIGTERM handler would *ignore* SIGTERM
    (the kernel's PID 1 rule) and `docker stop` would wait 10 s before SIGKILL.
  - **Do not exec when `getpid() == 1`.** I did not find such a guard in aube's diff.

---

## 2. Turborepo

### 2.1 Task graph and pipeline config
- **Config.** `turbo.json` (or `turbo.jsonc`) defines tasks with `dependsOn` (where `^build` means "build of my
  dependencies"), `inputs`, `outputs`, `env`, `passThroughEnv`, `outputLogs`, `cache` and `persistent`. Package
  Configurations are per-package `turbo.json` files (`crates/turborepo-turbo-json`, docs
  `crafting-your-repository/configuring-tasks.mdx`) [docs].
- **Graphs.** The package graph comes from workspaces and lockfile parsers in `crates/turborepo-lockfiles`, which
  covers npm, pnpm, yarn 1, berry, bun, vlt (added 2.11.x, `#15078`), nub (`#13699`), Cargo and uv. The engine
  (`crates/turborepo-engine`, `turborepo-task-graph`) builds a task DAG and runs it with a concurrency cap.
- **Cycles.** Since 2.9, cyclic *package* graphs are allowed and validated only at task level (`#12327`) [docs].
- **How a task runs.** It calls **the package manager's `run`**: `NativeCommandProgram::PackageManager` resolves
  the package-manager binary (`crates/turborepo-task-executor/src/command.rs:333-336`) [src]. So every turbo task
  pays the package manager's startup, about 90 ms for npm here [meas]. Turbo has no notion of Kite; with
  `"packageManager": "npm@…"` it would spawn npm.
- **Command overrides.** The `command` field (2.10/2.11, `#13313-13316`) lets a task bypass the package manager
  with an explicit argv, which also changes the hash (`crates/turborepo-hash/src/lib.rs:76-80`) [src].

### 2.2 Content hashing of inputs (fast file hashing)
- **Git index as a stat cache** (`crates/turborepo-scm/src/repo_index.rs:64-310`) [src]:
  - Turbo reads `.git/index` in-process with `gix-index`. This replaced subprocess `git ls-tree` and
    `git status` in 2.9 (`#12339` "perf: Replace subprocess repo index with in-process gix-index").
  - Each entry is `stat`ed, in parallel. When size, mtime, inode and so on match **and the entry is not
    "racy"** (mtime ≥ index timestamp), turbo reuses the **blob SHA-1 stored in the index** without reading the
    file (`repo_index.rs:106-111, 189-213`).
  - Only modified, racy or untracked files are hashed. They are hashed with git's blob algorithm
    (`hash_object.rs`), so tracked and untracked hashes are comparable.
  - Untracked files are found with a parallel `ignore`-crate walk, scoped to the package prefixes being hashed
    (`repo_index.rs:787-960`; `#12195`, `#13991`).
- **Overlap.** The filesystem walk is decoupled from index construction and raced against it (`#12201`,
  `#12204`, `#12206`) [docs: commit titles].
- **JIT / deferred hashing.** Since 2.10, input hashes are computed only when a task is about to run
  (`#13043`, `#13125`) [docs].
- **Task hash.** Turbo serialises a `TaskHashable` with Cap'n Proto and hashes it with **xxh64**
  (`turborepo-hash/src/lib.rs:57-100`; `traits.rs:23`) [src]. The `TaskHashable` holds:
  - the global hash and the dependency task hashes;
  - the file hash and the external-dependency hash (the lockfile subset the package needs);
  - the task name, outputs and pass-through arguments;
  - the env list, resolved env values and env mode;
  - command overrides.

  The global hash covers `globalDependencies` files, the root external dependencies, engines and global env
  (`lib.rs:106-119`) [src].
- **Remote cache metadata.** Remote cache entries now carry the git SHA and a dirty hash (`#12288`, `#12427`)
  [docs].

### 2.3 Local and remote cache format
- **Local layout** (`crates/turborepo-cache/src/fs.rs:131-351`) [src]:
  - `.turbo/cache/<hash>.tar.zst`: a tar archive compressed with **zstd level 3, multithreaded**
    (`cache_archive/create.rs:21-40`).
  - `<hash>-meta.json`: duration and SCM metadata, written atomically through a temp file and rename.
  - `<hash>-manifest.json`: a **restore manifest**.
- **Restore manifest** (`cache_archive/restore_manifest.rs:1-40`, `#12209`, `#12213`) [src]. It records size,
  mtime and mode for each output file, plus directories and symlink targets. It is used to:
  - skip rewriting files that already match on restore;
  - skip the whole restore when every entry matches.

  Since 2.9 the manifest is generated at save time, which removes the penalty on the first hit.
- **Remote cache.** An HTTP artifact API (Vercel or self-hosted), with optional HMAC signature
  (`signature_authentication.rs`), an outage breaker, 256 KB upload chunks (`#12568`) and bounded transfer memory
  (`#14011`).
- **Eviction.** `cacheMaxAge` and `cacheMaxSize` evict by archive mtime (`fs.rs:371-450`, `#12487`, 2.10)
  [src/docs].
- **Incremental task caching** (2.9.4, `39c4934`, experimental, behind `futureFlags.incrementalTasks`) [docs:
  commit message]:
  - On a *miss*, turbo restores a tool's own incremental state (for example `.tsbuildinfo` or
    `target/incremental`) from the previous run before the task runs.
  - Keys are SHA-256.
  - Every failure is downgraded to a warning.

### 2.4 Log replay
- A task's combined output is written to `.turbo/turbo-<task>.log` inside the package. That log is an implicit
  cache output (`crates/turborepo-run-cache/src/lib.rs:198-226`).
- On a hit, turbo replays it line by line to stdout (`replay_log_file`, `lib.rs:435-446`) [src].
- `outputLogs` has five modes: `full`, `hash-only`, `new-only`, `errors-only` and `none`. On a dry run the mode is
  forced to `none` (`lib.rs:156-162`) [src].

### 2.5 `--filter` and affected detection
- **Where it lives.** `crates/turborepo-scope` (`filter.rs`, `target_selector.rs`, `change_detector.rs`) parses
  filters [src].
- **Filter syntax** [docs]:
  - package names and globs;
  - `...pkg` / `pkg...` to include dependents or dependencies;
  - `./dir` paths;
  - `[ref]` git ranges;
  - `!` negation.
- **`--affected`** compares against the base branch, using `GITHUB_BASE_REF` on CI.
- **Changes in 2.9-2.10** [docs]:
  - Task-level affected detection: `affectedUsingTaskInputs` (`#12247`) and the `affectedTasks` query (`#12215`).
  - `turbo query affected` replaces `turbo-ignore` (`#12382`).
  - `--affected` combined with `--filter` (`#12543`).
  - `filterUsingTasks` (`#12363`).
- **Changes in 2.11** [docs]: affected detection covers Cargo, uv and Go (`#13737`, `#14090`).

### 2.6 Watch mode and the daemon
- **Daemon** (`crates/turborepo-daemon/src/lib.rs:1-12`) [src]: a per-repository gRPC server with a file watcher,
  glob watcher and package watcher, using cookie files to synchronise file-system events.
- **The daemon is no longer used for `turbo run`.** The `daemon` option is deprecated and slated for removal in
  3.0. It remains in use for `turbo watch` and the LSP (`apps/docs/content/docs/reference/configuration.mdx:265-269`)
  [docs].
- `turbo watch` uses the task graph since 2.9 (`#12275`). 2.11 added a series of watch performance fixes:
  - the package graph is reused across partial reruns (`#14028`);
  - one repository index is shared across rehashes (`#14027`);
  - glob-watcher invalidations are coalesced (`#13996`).
- **Lesson:** the always-on daemon did not pay off for one-shot runs. The win came from making cold hashing fast
  (`gix-index` in-process plus scoped walks) [inf from the deprecation and the 2.9 perf series].

### 2.7 `turbo prune --docker` (the Docker layer-caching tool)
Purpose: in a monorepo, `COPY . .` before `npm ci` invalidates the install layer on every source edit. Prune
splits the inputs so that the install layer depends only on manifests and the lockfile.

`turbo prune <pkg> --docker` writes [src: `crates/turborepo-prune/src/lib.rs:919-1060, 1100-1112`;
docs: `reference/prune.mdx:140-200`]:
- **`out/json/`**: only the `package.json` of the root and of every internal workspace the target needs
  (transitively), plus the workspace config files and patch files. A file goes here when it is copied with
  `CopyDestination::Docker` or `All`.
- **`out/full/`**: the full source of those workspaces, plus the root `package.json`, `turbo.json` (pruned to the
  kept workspaces) and `globalDependencies`.
- **A pruned lockfile.** It is written to `out/`, to `out/json/` and to `out/full/`.
- **The Dockerfile pattern** (docs guide `guides/tools/docker.mdx`):
  1. `COPY out/json/ .`
  2. `RUN <pm> install`. This layer is cached until a manifest or the lockfile changes.
  3. `COPY out/full/ .`
  4. `RUN turbo build`

**How turbo prunes an npm lockfile** (`crates/turborepo-lockfiles/src/npm.rs:227-288`) [src]:
- It keeps the closure of `packages` keys, the root entry, the retained workspaces and their link entries.
- **It re-hoists** a package that is nested under a workspace's `node_modules` when its hoisted copy was dropped
  (`npm.rs:268-276`, issue #10985).
- It drops the legacy `dependencies` tree.
- It serialises with `serde_json::to_vec_pretty`, keys byte-sorted, `lockfileVersion` first and `packages`
  before the other top-level keys (`npm.rs:80-98, 290-292`).

The result is therefore **not the file npm would write** for that subset: the key order differs, the sort is
byte order rather than npm's `localeCompare`, there is no trailing newline [inf: `to_vec_pretty` adds none], and
the tree is re-hoisted. It works because `npm ci` only checks consistency. For Kite, this means:
1. Kite should accept such lockfiles as input if its sync check is as lenient as npm's. I did not test this.
2. A future `kite prune` must not copy this approach if byte-for-byte parity is the promise.

### 2.8 Release themes, last 6-12 months
Tags: v2.6.0 (2025-10-31), v2.7.0 (2025-12-19), v2.8.0 (2026-01-28), v2.9.0 (2026-03-30), v2.10.0 (2026-06-24),
v2.11.0 (2026-09-18), v2.11.14 (2026-12-06). All [docs: `git log` of the tag ranges].

| Theme | When | Examples |
|---|---|---|
| **Performance: hashing and cache** | 2.9-2.11 | in-process `gix-index`; JIT and deferred input hashing; restore manifests at save time; archives built once for local and remote writes (`#14012`); cache archiving moved off Tokio workers (`#14013`); child output read in bounded chunks (`#14026`) |
| **Multi-language** | 2.10-2.11 | native Cargo tasks with sccache backed by the Remote Cache (`#13288`, `#13293`); uv workspaces (`#13609-13613`); Go (`#13953-13961`); prune aware of Cargo and Go |
| **Task-level selection** | 2.9-2.11 | `affectedUsingTaskInputs`, `filterUsingTasks`, `turbo query affected` / `ls` / compact task planning (`#14068`) |
| **Test selection (`turbo trace`)** | 2.11.x | experimental `turbo trace` picks the tests a change affects for jest, vitest, the Node test runner and Go (`#14992`, `#15099`, `#15106`, `#15120`) |
| **Tool management (`turbo setup`, `turbo.lock`)** | 2.11.x | managed tools in a shared content-addressed store; `turbo.lock` creation about 10x faster (`#14921`, `#14958`); multiple registries (`#15131-15136`) |
| **Logging and UX** | 2.9 | structured `--json` / `--log-file` logs (`#12405`); per-task output grouping (`#12334`); `--parallel` deprecated (`#12357`) |
| **Cache security** | 2.10 | symlink-race and path-race fixes on restore (`#12813`, `#12815`, `#12817`) |

Direction: Turborepo is moving into package-manager territory (tool installs, lockfile, content-addressed store)
and into test selection. Meanwhile, **pnpm 12 has moved into Turborepo's territory**: `pnpm pipeline` (v12.4.0,
`39dcf560a`, 2026-09-07) runs affected tasks in graph order with a content-addressed local task cache and a
signed remote tier, keyed on script text, env, tracked files, upstream keys, the lockfile and the runtime
(`crates/cli/src/cli_args/pipeline.rs:1-9`, `pipeline/cache.rs:1-7`, `pipeline/remote_cache.rs:1-8`) [src].

### 2.9 What makes sense for a single-package Kite

| Idea | Now (single package) | Only with workspaces |
|---|---|---|
| Docker manifest/source split (`prune --docker`) | Not needed: a single package already does `COPY package.json package-lock.json` → `kite ci` → `COPY . .` | Yes, but it would need a lockfile npm itself would write for the subset, or `kite ci --workspace=x` against the full lockfile (npm-compatible); a turbo-style re-hoisted lockfile breaks byte parity |
| Script/task result cache (tar.zst + log replay) keyed on inputs | Only opt-in (`kite run --cache build` with declared inputs/outputs). npm has no such thing; a cached script that skips side effects is a behaviour change | More valuable with a task graph |
| Git-index stat cache for hashing | Useful only if Kite adds a build or run cache; `kite build` already transpiles quickly | Yes |
| Restore manifest (skip rewriting identical outputs) | Applicable to `kite build`: skip writing an output file whose bytes are unchanged, so watchers and mtime-based tools are not triggered | – |
| Incremental state restore | n/a (`kite build` has no `.tsbuildinfo`) | – |
| `--affected` / `--filter` | n/a | Yes; npm has `--workspace` only |
| Daemon / watch | No (Turborepo itself stepped back from the daemon) | Maybe a `--watch` for `kite build` |

---

## 3. Features rivals added to `run` / `exec` (last 6-12 months)

| Feature | Rival and evidence | npm equivalent |
|---|---|---|
| **Several scripts at once: `--parallel` / `--sequential`, `*` globs, `--no-exit-on-error`, prefixed output** | bun v1.3.9 (`bb6a9d9d36`, 2026-01-29; `multi_run.rs:506-525` glob; `Arguments.rs:410-419`) [src]; pnpm 12 runs scripts matching a RegExp (`pnpm run "/^build:.*/"`) and restored `--sequential` [docs: `.changeset/changelogs`]; aube `--parallel`, `--workspace-concurrency` [docs: `docs/cli/run.md`] | none (`npm-run-all` / `concurrently` packages) |
| **Workspace selection** | bun `--filter` / `--workspaces`, `--elide-lines`; pnpm `--filter` / `-r` / `--resume-from` / `--reverse`; aube the same set | `--workspace` / `--workspaces` |
| **Auto-install or verify before run** | aube default (`auto_install.rs`) [src]; pnpm `verifyDepsBeforeRun` (default false) [src]; bun auto-installs at runtime for imports when there is no `node_modules` | none |
| **`--if-present`** | everyone, Kite included (`run.rs:241`) | yes |
| **Env-file loading** | pnpm 12 `--env-file` (`cli/src/env_file.rs`) [src]; bun loads `.env` automatically [src]; node has `--env-file`, but `--run` ignores it [docs] | none |
| **Script shell config** | bun `--shell=bun\|system` [src]; pnpm `scriptShell` plus a deno_task_shell emulator [src]; npm `script-shell` | `script-shell` |
| **Remote packages (`npx` / `bunx` / `pnpm dlx` / `aubx`)** | bunx with `--package`, `minimum_release_age`, 24 h cache validity (`bunx_command.rs:137, 258, 350`) [src]; pnpm dlx with `--allow-build` and a catalog-aware cache key (`dlx.rs:128, 257`) [src]; aube dlx replaces the process image [src] | `npm exec` / `npx` |
| **Security around exec and scripts** | npm 12 `exec` takes `allow-scripts`, `strict-allow-scripts` and `dangerously-allow-all-scripts` (`lib/commands/exec.js:14-16`) [src] and escapes inferred executable names (`10ffa9f35`, `6901bb185`) [src]; aube jails dependency scripts with Landlock and seccomp (`aube-scripts/src/linux_jail.rs`) [src]; bun refuses cmd.exe metacharacters in arguments to `.cmd` / `.bat` (`af566a38e5`, Windows only) [src] | allowScripts (npm 12) |
| **Orphan control** | bun `--no-orphans` [src]; pnpm job objects (Windows) [src] | none |
| **Process replacement on exec** | aube (`e7adb3f`, `8b25c5a`) [src] | none (npm stays the parent) |
| **Interactive script picker, completions, `--inspect` forwarding** | aube (`run.rs:321`, `docs/cli/run.md`) [src/docs] | none |
| **Rewriting `npm run` inside scripts** | bun (`replace_package_manager_run`) [src] | – (breaks parity) |

---

## 4. Applicability to Kite

### 4.1 Ranked ideas

"Parity" here means a script sees the same environment, arguments, cwd, stdio and exit status as under npm 10.9.

| # | Idea | Where in the rival | Kite today | Benefit | Effort | Parity risk |
|---|---|---|---|---|---|---|
| 1 | **Fill the missing npm variables:** `npm_config_local_prefix`, `npm_config_global_prefix`, `npm_config_prefix`, `npm_config_cache`, `npm_config_globalconfig`, `npm_config_npm_version`, `npm_config_node_gyp`, `COLOR`, `EDITOR`, plus `node-gyp-bin` on `PATH` | npm `set-envs.js`, `set-path.js` [src] | missing [meas]; `run.rs:123-154`. Kite already finds npm's bundled node-gyp (`config.rs:129-137`) but uses it only to accept `.npmrc` | Correctness. Tools read `npm_config_local_prefix` and `npm_config_node_gyp`, and the **implicit `node-gyp rebuild`** (`scripts.rs:34-39`) fails without a global `node-gyp` where npm would provide one | S-M | none (moves toward parity) |
| 2 | **`npm_config_user_agent` in npm's format**, e.g. `npm/10.9.x node/vX linux x64 workspaces/false`, optionally with ` kite/0.2.0` appended | npm config `user-agent` [src] | `kite/0.2.0 linux x64` (`run.rs:144-152`) | Tools such as `only-allow npm` or `which-pm-runs` in a `preinstall` reject or misdetect Kite [inf] | S | none if npm's format is matched; this is a product decision |
| 3 | **Apply config to `run`:** `ignore-scripts` from `.npmrc` or `npm_config_ignore_scripts` skips pre/post; refuse an unsupported `script-shell` | npm `run.js` reads config [src] | `main.rs:263-316` never loads config | Correctness with `.npmrc` / CI variables | S | none |
| 4 | **Remove repeated per-script work:** compute os/cpu from consts instead of `Platform::current()` twice (`run.rs:149-150` → reads `/usr/bin/ldd` ×2); resolve `sh` and `node` once per `kite run` (`run.rs:140, 307`) | aube "reuse manifest and settings contexts" (`1f29a65`) [docs] | 2 ldd reads and ~40 `statx` per script; for install scripts this repeats per package (`scripts.rs:93`) | ~0.1-0.3 ms per script; more on installs with many scripts | S | none |
| 5 | **Direct exec of plain one-command bodies** (strict allowlist, resolve on child `PATH`, require shebang or ELF/Mach-O, bail on `script-shell` / `BASH_ENV` / `ENV`, keep `npm_lifecycle_script` as written). Only when no extra args, or when all args are allowlist-safe | aube `aube-scripts/src/direct.rs` [src] | always `sh -c` (`run.rs:307-313`, `scripts.rs:94-99`) | −1 process; ~0.35-1 ms per script (~10-25% of `kite run`); in Docker, SIGTERM reaches `node` | M | **low**: the process tree and signal delivery differ from npm-on-dash, but equal npm-on-bash (macOS, Fedora). Could be opt-out via config |
| 6 | **`execve` for `kite exec`**, and for the last step of `run` when there is no `post` script. **Guard: not when PID == 1**; flush stdout first | aube `exec_bin_terminal` (`e7adb3f`), `exec_script_chain` (`run.rs:1389-1440`) [src]; bun macOS `POSIX_SPAWN_SETEXEC` [src] | spawn and wait (`run.rs:357-365`, `run.rs:264-271`) | One less resident process, signals direct, SIGKILL reaches the tool; wall time ~0 | S | **low**: Ctrl-C delivers SIGINT once instead of twice; pid ancestry differs. The PID 1 guard is required, or `docker stop` hangs 10 s for a node program without a SIGTERM handler |
| 7 | **npm 10.9 run defaults:** `env` → `env`, `restart` → `npm stop --if-present && npm start` (in Kite: `kite run stop … && kite run start`); "did you mean"; npm's two-section list format ("Lifecycle scripts included in …") | `v10.9.11:lib/commands/run-script.js:90-94, 107, 175` [src] | missing; `kite run env` exits 1 where npm exits 0 [meas] | Parity on edge commands | S | none |
| 8 | **Opt-in verify before run:** compare `node_modules/.package-lock.json` (the hidden lockfile Kite writes) with `package-lock.json` via mtime or hash; warn, or with `--install` run `kite ci` first | aube `ensure_installed_in` / `state.rs:337` [src]; pnpm `verifyDepsBeforeRun` (default off) [src] | none | Saves "forgot to install" failures; the check costs ~1 stat pair | M | opt-in only (npm never installs on run) |
| 9 | **Several scripts: `kite run --parallel a b` / `--sequential`, `"build:*"` globs** | bun `multi_run.rs` [src]; pnpm regex [docs] | one script (`main.rs:286`) | Removes `npm-run-all` / `concurrently` from devDependencies | M | opt-in only (new flags npm lacks; each script still gets npm's environment) |
| 10 | **`--env-file`** for run/exec | pnpm 12 `env_file.rs` [src]; node `--env-file` | none | Convenience | S | opt-in only. Never auto-load `.env` as bun does (that breaks parity) |
| 11 | **Opt-in script/build cache:** `kite build` writes only changed outputs (turbo restore-manifest idea); later `kite run --cache <script>` with declared inputs/outputs, `tar.zst` + log replay, keyed on xxh64 of script, env and inputs | turbo `turborepo-cache` (`fs.rs`, `restore_manifest.rs`), `turborepo-run-cache/src/lib.rs:435` [src]; pnpm `pipeline/cache.rs` [src] | none | CI / Docker rebuilds of unchanged builds | L | opt-in only |
| 12 | **Workspaces-era: `kite prune --docker`** (json/full split) | turbo `turborepo-prune` [src] | n/a (no workspaces) | Docker layer caching for monorepos | L | must emit an npm-identical lockfile for the subset, or keep the full lockfile and use `ci --workspace`; turbo's re-hoisted, byte-sorted output breaks byte parity |

Not adoptable as defaults: bun's in-process shell, rewriting `npm run` inside script text, auto-loading `.env`, and
npm 12's dropped `server.js` fallback and moved banner (those apply only if Kite retargets to npm 12; see `13-npm-target.md`).

### 4.2 Feature gaps this lane exposes, ranked by likely user impact
1. **Missing `npm_config_*` variables, `node-gyp-bin` on `PATH`, and the user-agent format** (ideas 1-2). These
   are silent behaviour differences that break real scripts and the implicit node-gyp builds.
2. **`kite run` ignores `.npmrc` and `npm_config_*` (`ignore-scripts`, `script-shell`)** (idea 3).
3. **No running several scripts at once** (`--parallel` / `--sequential` / globs). This is now standard in bun,
   pnpm and aube.
4. **No remote `exec`** (`npx` / `bunx` / `dlx` equivalent). This is a deliberate choice (`run.rs:349`). Users who
   rely on `npx create-…` still need npm.
5. **No workspace selection** (`--workspace`, `--filter`). This depends on the workspaces roadmap item.
6. **No `env` / `restart` defaults and no "did you mean"** (idea 7). Minor.
7. **No verify-or-install before run** (idea 8). Minor, opt-in.

---

## 5. Could not verify
- Whether aube guards against PID 1 before `execve`. I found no guard in the `e7adb3f` diff, but did not read the
  whole of `exec.rs`.
- Which shell `node --run` uses and how it spawns (C++ in node). I believe it uses `sh -c` via libuv, but this is
  not confirmed [inf].
- Bun's release notes are not in the repository. Version attributions for bun come from `git tag --contains`
  (`--parallel` / `--sequential` first appear in bun-v1.3.9) and commit dates.
- pnpm 12 timing (not installed) and pnpm 12 per-release notes (the repository has only 13 changelog files; the
  rest are on GitHub Releases).
- Whether Kite's `ci` accepts a turbo-pruned `package-lock.json` (key order, re-hoisting). Not tested.
- All timings were taken while another benchmark was running, so treat them as ±20%.
