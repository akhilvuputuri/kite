//! Install lifecycle scripts, following arborist's rebuild.js and npm ci.
//!
//! Dependencies: `preinstall` for all, then bin links, then `install`, then
//! `postinstall`. Packages start in depth-then-path order with at most
//! `cpus - 1` running at once; their output is captured and shown only if
//! the script fails. Only lockfile entries marked `hasInstallScript` have
//! their package.json scripts read. A package with a `binding.gyp` and no
//! install/preinstall script gets the implicit `node-gyp rebuild`, the root
//! too (@npmcli/run-script), but a linked one only where arborist adds it
//! (`ScriptNode::implicit_gyp`).

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde_json::{Map, Value};

use crate::pool;
use crate::run;

#[derive(Clone)]
pub struct ScriptNode {
    pub index: usize,
    pub location: String,
    pub cwd: PathBuf,
    pub package: Map<String, Value>,
    pub extra_env: Vec<(String, String)>,
    pub optional: bool,
    /// Whether npm gives this package the `node-gyp rebuild` it adds for a
    /// `binding.gyp`. rebuild.js stores that script in the package's
    /// `scripts` object, which a link loaded from package-lock.json only
    /// shares with its target when the target's package.json has one.
    pub implicit_gyp: bool,
}

const NO_NODE_GYP_HELP: &str =
    "kite uses the node-gyp bundled with the npm next to `node`, or a node-gyp on PATH; install one of them";

/// The script `event` runs for a package in `cwd`: its own, or for
/// `install` the `node-gyp rebuild` npm adds for a binding.gyp when
/// `implicit_gyp` allows it. The flag says which it is.
fn script_for(package: &Map<String, Value>, cwd: &Path, event: &str, implicit_gyp: bool) -> Option<(String, bool)> {
    let scripts = package.get("scripts").and_then(Value::as_object);
    if let Some(s) = scripts.and_then(|s| s.get(event)).and_then(Value::as_str) {
        return Some((s.to_string(), false));
    }
    if event == "install" && implicit_gyp {
        let has = |k: &str| scripts.is_some_and(|s| s.contains_key(k));
        let gypfile_off = package.get("gypfile") == Some(&Value::Bool(false));
        if !has("install") && !has("preinstall") && !gypfile_off && cwd.join("binding.gyp").is_file() {
            return Some(("node-gyp rebuild".to_string(), true));
        }
    }
    None
}

fn no_node_gyp(location: &str, event: &str) -> String {
    format!(
        "{location} {event}: it has a binding.gyp, so npm builds it with `node-gyp rebuild`, \
         but no node-gyp was found. {NO_NODE_GYP_HELP}"
    )
}

impl ScriptNode {
    /// Whether `event` runs the `node-gyp rebuild` npm adds for a binding.gyp.
    fn implicit_gyp(&self, event: &str) -> bool {
        script_for(&self.package, &self.cwd, event, self.implicit_gyp).is_some_and(|(_, implicit)| implicit)
    }

    pub fn script(&self, event: &str) -> Option<String> {
        script_for(&self.package, &self.cwd, event, self.implicit_gyp).map(|(script, _)| script)
    }
}

pub struct Context {
    pub command: &'static str,
    pub node_env_production: bool,
}

/// Runs `event` for every node that has it. Returns the indexes of optional
/// nodes whose script failed; a failing non-optional node is an error.
pub fn run_phase(nodes: &[ScriptNode], event: &str, ctx: &Context) -> Result<Vec<usize>, String> {
    let todo: Vec<(&ScriptNode, String)> = nodes.iter().filter_map(|n| n.script(event).map(|s| (n, s))).collect();
    if todo.is_empty() {
        return Ok(Vec::new());
    }
    let jobs = pool::default_jobs().saturating_sub(1).max(1);
    let results = pool::map(&todo, jobs, |(node, script)| -> Result<Option<usize>, String> {
        let gyp_missing = || run::which("node-gyp", &run::script_path(&node.cwd, &[])).is_none();
        // npm always has its bundled node-gyp for the build it adds itself;
        // without one, say why instead of failing with "not found".
        if node.implicit_gyp(event) && gyp_missing() {
            if node.optional {
                return Ok(Some(node.index));
            }
            return Err(no_node_gyp(&node.location, event));
        }
        let output = spawn_captured(node, event, script, ctx).map_err(|e| format!("{} {event}: {e}", node.location))?;
        if output.status.success() {
            return Ok(None);
        }
        if node.optional {
            return Ok(Some(node.index));
        }
        let mut message = format!(
            "{} {event} script failed ({}): {script}",
            node.location,
            describe(&output.status)
        );
        for stream in [&output.stdout, &output.stderr] {
            let text = String::from_utf8_lossy(stream);
            if !text.trim().is_empty() {
                message.push('\n');
                message.push_str(text.trim_end());
            }
        }
        if output.status.code() == Some(127) && script.contains("node-gyp") && gyp_missing() {
            message.push_str("\nkite: node-gyp was not found. ");
            message.push_str(NO_NODE_GYP_HELP);
        }
        Err(message)
    })?;
    Ok(results.into_iter().flatten().collect())
}

fn describe(status: &std::process::ExitStatus) -> String {
    use std::os::unix::process::ExitStatusExt;
    match (status.code(), status.signal()) {
        (Some(c), _) => format!("exit code {c}"),
        (None, Some(s)) => format!("signal {s}"),
        _ => "unknown status".into(),
    }
}

fn base_command(cwd: &Path, package: &Map<String, Value>, event: &str, script: &str, ctx: &Context) -> Command {
    let env = run::script_env(cwd, package, event, script, ctx.command);
    let mut cmd = Command::new(run::shell(&env.path, cwd));
    cmd.arg("-c").arg(script).current_dir(cwd).env("PATH", &env.path);
    for (k, v) in &env.vars {
        cmd.env(k, v);
    }
    if ctx.node_env_production {
        cmd.env("NODE_ENV", "production");
    }
    cmd
}

fn spawn_captured(
    node: &ScriptNode,
    event: &str,
    script: &str,
    ctx: &Context,
) -> std::io::Result<std::process::Output> {
    let mut cmd = base_command(&node.cwd, &node.package, event, script, ctx);
    for (k, v) in &node.extra_env {
        cmd.env(k, v);
    }
    cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    cmd.output()
}

/// Root package scripts during ci run in the foreground with a banner.
pub fn run_root(root: &Path, package: &Map<String, Value>, events: &[&str], ctx: &Context) -> Result<(), String> {
    for event in events {
        let Some((script, implicit)) = script_for(package, root, event, true) else {
            continue;
        };
        if implicit && run::which("node-gyp", &run::script_path(root, &[])).is_none() {
            return Err(no_node_gyp("the root package", event));
        }
        let id = match (
            package.get("name").and_then(Value::as_str),
            package.get("version").and_then(Value::as_str),
        ) {
            (Some(n), Some(v)) => format!("{n}@{v} {event}"),
            _ => event.to_string(),
        };
        println!("\n> {id}\n> {}\n", script.trim().replace('\n', "\n> "));
        let cmd = base_command(root, package, event, &script, ctx);
        let status = run::run_foreground(cmd).map_err(|e| format!("{event}: {e}"))?;
        if !status.success() {
            return Err(format!("root {event} script failed ({})", describe(&status)));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn npm_adds_node_gyp_rebuild_only_where_allowed() {
        let dir = std::env::temp_dir().join(format!("kite-gyp-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("binding.gyp"), "{}").unwrap();
        let node = |package: Value, implicit_gyp: bool| ScriptNode {
            index: 0,
            location: "native".into(),
            cwd: dir.clone(),
            package: package.as_object().unwrap().clone(),
            extra_env: Vec::new(),
            optional: false,
            implicit_gyp,
        };
        let rebuild = Some("node-gyp rebuild".to_string());
        let plain = serde_json::json!({"name": "native"});
        assert_eq!(node(plain.clone(), true).script("install"), rebuild);
        assert!(node(plain.clone(), true).implicit_gyp("install"));
        // A link whose target's package.json has no `scripts`, from a lockfile.
        assert_eq!(node(plain.clone(), false).script("install"), None);
        assert_eq!(node(plain, true).script("postinstall"), None);
        let own = serde_json::json!({"scripts": {"install": "make"}});
        assert_eq!(node(own.clone(), true).script("install").as_deref(), Some("make"));
        assert!(!node(own.clone(), false).implicit_gyp("install"));
        assert_eq!(node(own, false).script("install").as_deref(), Some("make"));
        let pre = serde_json::json!({"scripts": {"preinstall": "x"}});
        assert_eq!(node(pre, true).script("install"), None);
        let off = serde_json::json!({"gypfile": false});
        assert_eq!(node(off, true).script("install"), None);
        // The root package always gets it (run-script-pkg.js).
        let root = serde_json::json!({"name": "root"});
        let found = script_for(root.as_object().unwrap(), &dir, "install", true);
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(found, Some(("node-gyp rebuild".to_string(), true)));
    }
}
