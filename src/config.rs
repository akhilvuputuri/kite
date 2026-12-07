//! npm configuration that changes what gets installed: `npm_config_*`
//! environment variables, the project and user `.npmrc`, and `NODE_ENV`.
//!
//! Settings kite implements are applied. Settings that only affect
//! npm's own output, caching or credentials are ignored. Anything else that
//! would make npm behave differently is refused, so kite never quietly
//! produces a different result.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::proxy::ProxyConfig;
use crate::tls::Setting;

#[derive(Clone, Debug, Default)]
pub struct Config {
    pub omit_dev: bool,
    pub omit_optional: bool,
    pub omit_peer: bool,
    pub ignore_scripts: bool,
    pub save_exact: bool,
    pub net: Net,
    /// The raw settings by layer, for the environment scripts get (`npmenv`).
    pub layers: Layers,
}

/// Raw setting values: the npmrc files merged (global, user, project) and
/// the `npm_config_*` environment layer.
#[derive(Clone, Debug, Default)]
pub struct Layers {
    pub files: BTreeMap<String, String>,
    pub env: BTreeMap<String, String>,
}

/// Settings for registry connections; see `tls` and `proxy`.
#[derive(Clone, Debug, Default)]
pub struct Net {
    pub cafile: Option<Setting<PathBuf>>,
    pub proxy: ProxyConfig,
}

/// Command-line settings, the highest configuration layer.
#[derive(Clone, Debug, Default)]
pub struct Cli {
    pub omit: Vec<String>,
    pub include: Vec<String>,
    pub production: bool,
    /// Only read the layers, refusing nothing: for commands such as `run`,
    /// which judge the settings that matter to them.
    pub read_only: bool,
}

/// Keys with no effect on what is resolved or installed.
const HARMLESS: &[&str] = &[
    "audit",
    "audit-level",
    "cache",
    "cache-max",
    "cache-min",
    "color",
    "editor",
    "fetch-retries",
    "fetch-retry-factor",
    "fetch-retry-maxtimeout",
    "fetch-retry-mintimeout",
    "fetch-timeout",
    "fund",
    "global-prefix",
    "globalconfig",
    "heading",
    "init-author-email",
    "init-author-name",
    "init-author-url",
    "init-license",
    "init-module",
    "init-version",
    "local-prefix",
    "loglevel",
    "logs-dir",
    "logs-max",
    "maxsockets",
    "npm-version",
    "prefer-offline",
    "prefer-online",
    "prefix",
    "progress",
    "sign-git-commit",
    "sign-git-tag",
    "unicode",
    "update-notifier",
    "user-agent",
    "userconfig",
    "usage",
    "user",
    "always-auth",
    "email",
    "git-tag-version",
    "message",
    "tag-version-prefix",
    "version-git-tag",
    "foreground-scripts",
];

fn parse_bool(key: &str, value: &str) -> Result<bool, String> {
    match value.trim().to_ascii_lowercase().as_str() {
        "true" | "1" | "" => Ok(true),
        "false" | "0" => Ok(false),
        other => Err(format!("npm config {key}={other:?} is not a boolean")),
    }
}

/// @npmcli/config env-replace: `${NAME}` becomes the variable's value, or
/// stays as written when the variable is unset. A run of backslashes
/// before it is halved; an odd run also keeps the expression as written.
fn env_replace(text: &str, env: &dyn Fn(&str) -> Option<String>) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find("${") {
        let before = &rest[..at];
        let after = &rest[at + 2..];
        let name_len = after
            .find(['$', '{', '}'])
            .filter(|&e| e > 0 && after.as_bytes()[e] == b'}');
        let Some(name_len) = name_len else {
            out.push_str(&rest[..at + 1]);
            rest = &rest[at + 1..];
            continue;
        };
        let name = &after[..name_len];
        let escapes = before.len() - before.trim_end_matches('\\').len();
        out.push_str(&before[..before.len() - escapes]);
        out.push_str(&"\\".repeat(escapes / 2));
        match env(name).filter(|_| escapes.is_multiple_of(2)) {
            Some(value) => out.push_str(&value),
            None => {
                out.push_str("${");
                out.push_str(name);
                out.push('}');
            }
        }
        rest = &after[name_len + 1..];
    }
    out.push_str(rest);
    out
}

fn process_env(name: &str) -> Option<String> {
    std::env::var(name).ok()
}

/// npm's path-typed settings: `~/` is the home folder, anything else is
/// resolved against the current folder.
fn config_path(value: &str) -> PathBuf {
    if let Some(rest) = value.strip_prefix("~/")
        && let Some(home) = std::env::var_os("HOME")
    {
        return PathBuf::from(home).join(rest);
    }
    std::path::absolute(value).unwrap_or_else(|_| PathBuf::from(value))
}

/// `.npmrc` lines are `key = value`; `;` and `#` start comments.
fn parse_npmrc(text: &str, source: &str, out: &mut BTreeMap<String, (String, String)>) {
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with(';') || line.starts_with('#') {
            continue;
        }
        let (key, value) = match line.split_once('=') {
            Some((k, v)) => (k.trim(), v.trim()),
            None => (line, "true"),
        };
        let key = env_replace(key.trim_end_matches("[]"), &process_env).to_ascii_lowercase();
        let value = env_replace(value.trim_matches('"'), &process_env);
        // Later sources override earlier ones, except list keys accumulate.
        match out.get_mut(&key) {
            // npm keeps an array, which scripts see joined by blank lines.
            Some(existing) if key == "omit" || key == "include" => {
                existing.0.push_str("\n\n");
                existing.0.push_str(&value);
            }
            Some(existing) if key == "noproxy" => {
                existing.0.push(',');
                existing.0.push_str(&value);
            }
            _ => {
                out.insert(key, (value, source.to_string()));
            }
        }
    }
}

/// The global npmrc: `<node prefix>/etc/npmrc`, where the prefix is the
/// folder above the `bin` holding `node`.
fn global_npmrc() -> Option<std::path::PathBuf> {
    let path = std::env::var_os("PATH")?;
    let node = std::env::split_paths(&path)
        .map(|d| d.join("node"))
        .find(|p| p.is_file())?;
    Some(node.parent()?.parent()?.join("etc").join("npmrc"))
}

/// The node-gyp npm bundles: `<prefix>/lib/node_modules/npm/node_modules/
/// node-gyp/bin/node-gyp.js`, next to the `node` on PATH.
fn bundled_node_gyp() -> Option<std::path::PathBuf> {
    let path = std::env::var_os("PATH")?;
    let node = std::env::split_paths(&path)
        .map(|d| d.join("node"))
        .find(|p| p.is_file())?;
    Some(
        node.parent()?
            .parent()?
            .join("lib/node_modules/npm/node_modules/node-gyp/bin/node-gyp.js"),
    )
}

fn read_layer(path: Option<std::path::PathBuf>, label: &str) -> BTreeMap<String, (String, String)> {
    let mut layer = BTreeMap::new();
    if let Some(path) = path
        && let Ok(text) = std::fs::read_to_string(&path)
    {
        parse_npmrc(&text, &format!("{label} ({})", path.display()), &mut layer);
    }
    layer
}

impl Config {
    /// Reads npm's configuration layers (global, user, project npmrc and the
    /// environment; the command line is applied by `omit`) and refuses
    /// settings kite does not implement.
    pub fn load(project: &Path, cli: &Cli) -> Result<Config, String> {
        // @npmcli/config: the environment and the project .npmrc can name
        // the user config, and they plus the user config can name the
        // global config or the prefix it lives under.
        let env = |k: &str| {
            std::env::var(format!("npm_config_{k}"))
                .or_else(|_| std::env::var(format!("NPM_CONFIG_{}", k.to_ascii_uppercase())))
                .ok()
                .filter(|v| !v.is_empty())
        };
        let project_layer = read_layer(Some(project.join(".npmrc")), "project .npmrc");
        let user = env("userconfig")
            .or_else(|| project_layer.get("userconfig").map(|v| v.0.clone()))
            .map(std::path::PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| std::path::PathBuf::from(h).join(".npmrc")));
        let user_layer = read_layer(user, "user .npmrc");
        let from_layers = |k: &str| {
            env(k)
                .or_else(|| project_layer.get(k).map(|v| v.0.clone()))
                .or_else(|| user_layer.get(k).map(|v| v.0.clone()))
        };
        let global = from_layers("globalconfig").map(std::path::PathBuf::from).or_else(|| {
            from_layers("prefix")
                .map(|p| std::path::PathBuf::from(p).join("etc").join("npmrc"))
                .or_else(global_npmrc)
        });
        // Each key takes its value from the highest layer that sets it.
        let mut settings: BTreeMap<String, (String, String)> = BTreeMap::new();
        settings.extend(read_layer(global, "global npmrc"));
        settings.extend(user_layer);
        settings.extend(project_layer);
        let files = settings.iter().map(|(k, v)| (k.clone(), v.0.clone())).collect();
        let mut env_layer: BTreeMap<String, (String, String)> = BTreeMap::new();
        for (key, value) in std::env::vars() {
            let lower = key.to_ascii_lowercase();
            if let Some(name) = lower.strip_prefix("npm_config_") {
                // npm ignores empty environment values, and turns every `_`
                // but a leading one into `-` (`_auth` stays a credential).
                if name.is_empty() || value.is_empty() {
                    continue;
                }
                let name = match name.strip_prefix('_') {
                    Some(rest) => format!("_{}", rest.replace('_', "-")),
                    None => name.replace('_', "-"),
                };
                let value = env_replace(&value, &process_env);
                env_layer.insert(name, (value, format!("environment variable {key}")));
            }
        }
        let layers = Layers {
            files,
            env: env_layer.iter().map(|(k, v)| (k.clone(), v.0.clone())).collect(),
        };
        settings.extend(env_layer);
        if cli.read_only {
            return Ok(Config {
                layers,
                ..Config::default()
            });
        }

        let mut refused: Vec<String> = Vec::new();
        let mut omit: Vec<String> = if std::env::var("NODE_ENV").as_deref() == Ok("production") {
            vec!["dev".into()]
        } else {
            Vec::new()
        };
        let mut include: Vec<String> = Vec::new();
        let mut production: Option<bool> = None;
        let mut only: Option<String> = None;
        let mut also: Option<String> = None;
        let mut dev = false;
        let mut optional: Option<bool> = None;
        let mut c = Config {
            layers,
            ..Config::default()
        };
        let list = |value: &str| -> Vec<String> {
            value
                .split([',', ' ', '\n'])
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .collect()
        };
        for (key, (value, source)) in &settings {
            // Credentials and per-registry settings are scoped `//host/:key`.
            if key.starts_with("//") || key.starts_with('_') || HARMLESS.contains(&key.as_str()) {
                continue;
            }
            match key.as_str() {
                "omit" => omit = list(value),
                "include" => include = list(value),
                "production" => production = Some(parse_bool(key, value)?),
                "only" => only = Some(value.clone()),
                "also" => also = Some(value.clone()),
                "dev" => dev = parse_bool(key, value)?,
                "optional" => optional = Some(parse_bool(key, value)?),
                "ignore-scripts" => c.ignore_scripts = parse_bool(key, value)?,
                "save-exact" => c.save_exact = parse_bool(key, value)?,
                "cafile" => {
                    c.net.cafile = Some(value.trim())
                        .filter(|v| !v.is_empty() && *v != "null")
                        .map(|v| Setting {
                            value: config_path(v),
                            source: source.clone(),
                        })
                }
                "https-proxy" | "proxy" | "noproxy" => {
                    let setting = Some(Setting {
                        value: value.trim().to_string(),
                        source: source.clone(),
                    });
                    match key.as_str() {
                        "https-proxy" => c.net.proxy.https_proxy = setting,
                        "proxy" => c.net.proxy.proxy = setting,
                        _ => c.net.proxy.noproxy = setting,
                    }
                }
                "strict-ssl" if parse_bool(key, value)? => {}
                "save" | "package-lock" | "bin-links" if parse_bool(key, value)? => {}
                "engine-strict" | "legacy-bundling" | "global-style" if !parse_bool(key, value)? => {}
                "save-prefix" if value == "^" => {}
                "registry" if value.trim_end_matches('/') == "https://registry.npmjs.org" => {}
                "install-strategy" if value == "hoisted" => {}
                // Scripts run in it (npmenv, run::shell).
                "script-shell" => {}
                // npm passes its own bundled node-gyp to scripts it runs.
                "node-gyp" if bundled_node_gyp().is_some_and(|p| p == std::path::Path::new(value)) => {}
                "legacy-peer-deps" | "strict-peer-deps" | "force" | "prefer-dedupe" if !parse_bool(key, value)? => {}
                _ => refused.push(format!("{key}={value} ({source})")),
            }
        }
        // The command line replaces lower layers for list settings.
        if !cli.omit.is_empty() {
            omit = cli.omit.clone();
        }
        if !cli.include.is_empty() {
            include = cli.include.clone();
        }
        if cli.production {
            production = Some(true);
        }
        // @npmcli/config buildOmitList.
        if only.as_deref().is_some_and(|o| o == "prod" || o == "production") || production == Some(true) {
            omit.push("dev".into());
        } else if production == Some(false) {
            include.push("dev".into());
        }
        if also.as_deref().is_some_and(|a| a.starts_with("dev")) || dev {
            include.push("dev".into());
        }
        match optional {
            Some(false) => omit.push("optional".into()),
            Some(true) => include.push("optional".into()),
            None => {}
        }
        for item in omit.iter().chain(include.iter()) {
            if !matches!(item.as_str(), "dev" | "optional" | "peer" | "prod") {
                refused.push(format!("omit/include value {item:?}"));
            }
        }
        let omitted = |t: &str| omit.iter().any(|o| o == t) && !include.iter().any(|i| i == t);
        c.omit_dev = omitted("dev");
        c.omit_optional = omitted("optional");
        c.omit_peer = omitted("peer");
        if !refused.is_empty() {
            return Err(format!(
                "these npm settings would change npm's result, and kite does not support them yet:\n  {}",
                refused.join("\n  ")
            ));
        }
        Ok(c)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_npmrc() {
        let mut m = BTreeMap::new();
        parse_npmrc(
            "; comment\nomit=dev\n//registry.npmjs.org/:_authToken=x\nfund = false\nomit[]=optional\n",
            "t",
            &mut m,
        );
        assert_eq!(m["omit"].0, "dev\n\noptional");
        assert_eq!(m["fund"].0, "false");
        assert!(m.contains_key("//registry.npmjs.org/:_authtoken"));
    }

    #[test]
    fn replaces_environment_references_as_npm_does() {
        let env = |k: &str| (k == "CERTS").then(|| "/etc/certs".to_string());
        assert_eq!(env_replace("${CERTS}/ca.pem", &env), "/etc/certs/ca.pem");
        assert_eq!(env_replace("a${UNSET}b", &env), "a${UNSET}b");
        assert_eq!(env_replace("\\${CERTS}", &env), "${CERTS}");
        assert_eq!(env_replace("\\\\${CERTS}", &env), "\\/etc/certs");
        assert_eq!(env_replace("\\\\\\${CERTS}", &env), "\\${CERTS}");
        assert_eq!(env_replace("${}${C${CERTS}", &env), "${}${C/etc/certs");
        assert_eq!(env_replace("plain $ { }", &env), "plain $ { }");
    }

    #[test]
    fn accepts_a_script_shell() {
        let dir = std::env::temp_dir().join(format!("kite-config-shell-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(".npmrc"), "script-shell=/bin/bash\n").unwrap();
        let loaded = Config::load(&dir, &Cli::default());
        std::fs::remove_dir_all(&dir).unwrap();
        let c = loaded.unwrap();
        assert_eq!(
            c.layers.files.get("script-shell").map(String::as_str),
            Some("/bin/bash")
        );
    }

    #[test]
    fn reads_cafile_and_proxy_settings() {
        let dir = std::env::temp_dir().join(format!("kite-config-net-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join(".npmrc"),
            "cafile=certs/ca.pem\nproxy=http://proxy.example:3128\nstrict-ssl=true\nnoproxy[]=a.example\n",
        )
        .unwrap();
        // The environment layer may set these keys where the test runs.
        let env_sets = |k: &str| std::env::vars().any(|(n, _)| n.eq_ignore_ascii_case(&format!("npm_config_{k}")));
        let c = Config::load(&dir, &Cli::default()).unwrap();
        if !env_sets("cafile") {
            let cafile = c.net.cafile.unwrap();
            assert_eq!(cafile.value, std::path::absolute("certs/ca.pem").unwrap());
            assert!(cafile.source.starts_with("project .npmrc"), "{}", cafile.source);
        }
        if !env_sets("proxy") {
            assert_eq!(c.net.proxy.proxy.unwrap().value, "http://proxy.example:3128");
        }
        std::fs::write(
            dir.join(".npmrc"),
            "ca=\"-----BEGIN CERTIFICATE-----\"\nstrict-ssl=false\n",
        )
        .unwrap();
        let e = Config::load(&dir, &Cli::default()).unwrap_err();
        assert!(e.contains("ca=") && e.contains("strict-ssl=false"), "{e}");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
