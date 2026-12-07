//! What npm 10.9 adds to the environment of every script it runs, on top of
//! the package and lifecycle variables (`run::script_env`):
//!
//! - its configuration as `npm_config_*` (@npmcli/config set-envs.js): every
//!   setting whose value differs from npm's default, unless the environment
//!   already set it;
//! - `npm_config_global_prefix`, `npm_config_local_prefix`, `HOME`, `EDITOR`,
//!   `NODE_OPTIONS`, `NODE` and `npm_node_execpath` (set-envs.js), `COLOR`
//!   (lib/npm.js), and the user agent the `user-agent` setting renders
//!   (definitions.js);
//! - node-gyp (@npmcli/run-script): `npm_config_node_gyp`, and npm's
//!   `node-gyp-bin` folder on `PATH`, whose `node-gyp` runs that file.
//!
//! The configuration is read once per process, as npm does.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Component, Path, PathBuf};
use std::sync::OnceLock;

use crate::config::Layers;

// The npm whose behaviour kite follows is the version scripts see.
use crate::resolve::NPM_VERSION;

pub struct NpmEnv {
    /// Variables every script gets.
    pub vars: Vec<(String, String)>,
    /// npm's `node-gyp-bin` folder, put on `PATH` after the `node_modules/.bin`
    /// folders.
    pub node_gyp_bin: Option<PathBuf>,
    /// The `script-shell` setting: the shell scripts run in instead of `sh`.
    pub script_shell: Option<String>,
}

/// What `npm run` takes from the configuration (run-script.js params and
/// lib/npm.js).
#[derive(Debug, PartialEq)]
pub struct RunConfig {
    /// Skip the pre and post scripts; the named script still runs.
    pub ignore_scripts: bool,
    pub if_present: bool,
    /// `loglevel=silent`: no banners and no listing.
    pub silent: bool,
}

type Input = (PathBuf, Layers, Vec<(&'static str, String)>);

static INPUT: OnceLock<Input> = OnceLock::new();
static SETTINGS: OnceLock<Settings> = OnceLock::new();
static ENV: OnceLock<NpmEnv> = OnceLock::new();

/// Gives this process's scripts the environment for these settings, with
/// `local_prefix` as the project root. Only the first call counts. Nothing
/// is computed until a script runs, so an install with no scripts pays
/// nothing.
pub fn init(local_prefix: &Path, layers: &Layers, cli: &[(&'static str, String)]) {
    let _ = INPUT.set((local_prefix.to_path_buf(), layers.clone(), cli.to_vec()));
}

fn settings() -> &'static Settings {
    SETTINGS.get_or_init(|| match INPUT.get() {
        Some((_, layers, cli)) => Settings::new(layers, cli),
        None => Settings::new(&Layers::default(), &[]),
    })
}

/// The environment for the settings given to `init`, or for none.
pub fn get() -> &'static NpmEnv {
    ENV.get_or_init(|| match INPUT.get() {
        Some((prefix, _, _)) => settings().npm_env(prefix),
        None => settings().npm_env(&std::env::current_dir().unwrap_or_default()),
    })
}

/// `npm run`'s settings, given to `init`; `listing` when no script is named.
pub fn run_config(listing: bool) -> Result<RunConfig, String> {
    settings().run_config(listing)
}

/// A value as npm holds it after @npmcli/config's parse-field.js.
#[derive(Clone, Debug, PartialEq)]
pub enum Js {
    Undefined,
    Null,
    Bool(bool),
    Num(f64),
    Str(String),
    List(Vec<Js>),
    /// A Date (`before`): never exported.
    Object,
}

impl Js {
    /// JavaScript truthiness.
    pub fn truthy(&self) -> bool {
        match self {
            Js::Undefined | Js::Null | Js::Bool(false) => false,
            Js::Num(n) => *n != 0.0 && !n.is_nan(),
            Js::Str(s) => !s.is_empty(),
            Js::Bool(true) | Js::List(_) | Js::Object => true,
        }
    }

    /// set-envs.js `envVal`: lists joined by blank lines, nullish and false
    /// as the empty string; None for objects.
    fn env_val(&self) -> Option<String> {
        Some(match self {
            Js::List(items) => items
                .iter()
                .map(|v| v.env_val().unwrap_or_default())
                .collect::<Vec<_>>()
                .join("\n\n"),
            Js::Undefined | Js::Null | Js::Bool(false) => String::new(),
            Js::Bool(true) => "true".into(),
            Js::Num(n) => js_number_string(*n),
            Js::Str(s) => s.clone(),
            Js::Object => return None,
        })
    }
}

/// set-envs.js `sameConfigValue`: `===`, element by element for two lists.
fn same(def: &Js, val: &Js) -> bool {
    match (def, val) {
        (Js::List(a), Js::List(b)) => a == b,
        (Js::List(_), _) | (_, Js::List(_)) | (Js::Object, _) | (_, Js::Object) => false,
        _ => def == val,
    }
}

fn js_number_string(n: f64) -> String {
    if n == 0.0 {
        "0".into()
    } else if n.is_infinite() {
        if n > 0.0 { "Infinity".into() } else { "-Infinity".into() }
    } else {
        n.to_string()
    }
}

/// `Number(text)` for a trimmed string, or None where JavaScript gives NaN.
fn js_number(text: &str) -> Option<f64> {
    if text.is_empty() {
        return Some(0.0);
    }
    for (prefix, radix) in [("0x", 16), ("0X", 16), ("0o", 8), ("0O", 8), ("0b", 2), ("0B", 2)] {
        if let Some(digits) = text.strip_prefix(prefix) {
            return u64::from_str_radix(digits, radix).ok().map(|n| n as f64);
        }
    }
    let unsigned = text.trim_start_matches(['+', '-']);
    if unsigned == "Infinity" && text.len() - unsigned.len() <= 1 {
        return Some(if text.starts_with('-') {
            f64::NEG_INFINITY
        } else {
            f64::INFINITY
        });
    }
    // Rust also reads "inf" and "nan", which JavaScript does not.
    if !text.chars().all(|c| c.is_ascii_digit() || "+-.eE".contains(c)) {
        return None;
    }
    text.parse().ok()
}

// Type flags of npm's config definitions.
const PATH: u8 = 1;
const STR: u8 = 2;
const BOOL: u8 = 4;
const NUM: u8 = 8;
const LIST: u8 = 16;
const UMASK: u8 = 32;
const DATE: u8 = 64;
/// Deprecated, or `envExport: false`: never exported.
const NO_EXPORT: u8 = 128;

/// A definition's default as written in definitions.js.
enum D {
    Null,
    Bool(bool),
    Num(f64),
    Str(&'static str),
    List(&'static [&'static str]),
}

/// npm 10.9.9's config definitions (@npmcli/config lib/definitions): type
/// flags and default, sorted by key. Generated from npm's own source. Defaults
/// that depend on the environment are in `Settings::raw_default`.
#[rustfmt::skip]
const DEFS: &[(&str, u8, D)] = &[
    ("_auth", STR, D::Null),
    ("access", 0, D::Null),
    ("all", BOOL, D::Bool(false)),
    ("allow-same-version", BOOL, D::Bool(false)),
    ("also", NO_EXPORT, D::Null),
    ("audit", BOOL, D::Bool(true)),
    ("audit-level", 0, D::Null),
    ("auth-type", 0, D::Str("web")),
    ("before", DATE, D::Null),
    ("bin-links", BOOL, D::Bool(true)),
    ("browser", STR | BOOL, D::Null),
    ("ca", STR | LIST, D::Null),
    ("cache", PATH, D::Str("~/.npm")),
    ("cache-max", NUM | NO_EXPORT, D::Num(f64::INFINITY)),
    ("cache-min", NUM | NO_EXPORT, D::Num(0.0)),
    ("cafile", PATH, D::Null),
    ("call", STR, D::Str("")),
    ("cert", STR | NO_EXPORT, D::Null),
    ("cidr", STR | LIST, D::Null),
    ("color", BOOL, D::Bool(true)),
    ("commit-hooks", BOOL, D::Bool(true)),
    ("cpu", STR, D::Null),
    ("depth", NUM, D::Null),
    ("description", BOOL, D::Bool(true)),
    ("dev", BOOL | NO_EXPORT, D::Bool(false)),
    ("diff", STR | LIST, D::List(&[])),
    ("diff-dst-prefix", STR, D::Str("b/")),
    ("diff-ignore-all-space", BOOL, D::Bool(false)),
    ("diff-name-only", BOOL, D::Bool(false)),
    ("diff-no-prefix", BOOL, D::Bool(false)),
    ("diff-src-prefix", STR, D::Str("a/")),
    ("diff-text", BOOL, D::Bool(false)),
    ("diff-unified", NUM, D::Num(3.0)),
    ("dry-run", BOOL, D::Bool(false)),
    ("editor", STR, D::Str("vi")),
    ("engine-strict", BOOL, D::Bool(false)),
    ("expect-result-count", NUM, D::Null),
    ("expect-results", BOOL, D::Null),
    ("fetch-retries", NUM, D::Num(2.0)),
    ("fetch-retry-factor", NUM, D::Num(10.0)),
    ("fetch-retry-maxtimeout", NUM, D::Num(60000.0)),
    ("fetch-retry-mintimeout", NUM, D::Num(10000.0)),
    ("fetch-timeout", NUM, D::Num(300000.0)),
    ("force", BOOL, D::Bool(false)),
    ("foreground-scripts", BOOL, D::Bool(false)),
    ("format-package-lock", BOOL, D::Bool(true)),
    ("fund", BOOL, D::Bool(true)),
    ("git", STR, D::Str("git")),
    ("git-tag-version", BOOL, D::Bool(true)),
    ("global", BOOL, D::Bool(false)),
    ("global-style", BOOL | NO_EXPORT, D::Bool(false)),
    ("globalconfig", PATH, D::Str("")),
    ("heading", STR, D::Str("npm")),
    ("https-proxy", 0, D::Null),
    ("if-present", BOOL | NO_EXPORT, D::Bool(false)),
    ("ignore-scripts", BOOL, D::Bool(false)),
    ("include", LIST, D::List(&[])),
    ("include-staged", BOOL, D::Bool(false)),
    ("include-workspace-root", BOOL | NO_EXPORT, D::Bool(false)),
    ("init-author-email", STR, D::Str("")),
    ("init-author-name", STR, D::Str("")),
    ("init-author-url", 0, D::Str("")),
    ("init-license", STR, D::Str("ISC")),
    ("init-module", PATH, D::Str("~/.npm-init.js")),
    ("init-version", 0, D::Str("1.0.0")),
    ("init.author.email", STR | NO_EXPORT, D::Str("")),
    ("init.author.name", STR | NO_EXPORT, D::Str("")),
    ("init.author.url", NO_EXPORT, D::Str("")),
    ("init.license", STR | NO_EXPORT, D::Str("ISC")),
    ("init.module", PATH | NO_EXPORT, D::Str("~/.npm-init.js")),
    ("init.version", NO_EXPORT, D::Str("1.0.0")),
    ("install-links", BOOL, D::Bool(false)),
    ("install-strategy", 0, D::Str("hoisted")),
    ("json", BOOL, D::Bool(false)),
    ("key", STR | NO_EXPORT, D::Null),
    ("legacy-bundling", BOOL | NO_EXPORT, D::Bool(false)),
    ("legacy-peer-deps", BOOL, D::Bool(false)),
    ("libc", STR, D::Null),
    ("link", BOOL, D::Bool(false)),
    ("local-address", 0, D::Null),
    ("location", 0, D::Str("user")),
    ("lockfile-version", 0, D::Null),
    ("loglevel", 0, D::Str("notice")),
    ("logs-dir", PATH, D::Null),
    ("logs-max", NUM, D::Num(10.0)),
    ("long", BOOL, D::Bool(false)),
    ("maxsockets", NUM, D::Num(15.0)),
    ("message", STR, D::Str("%s")),
    ("node-options", STR, D::Null),
    ("noproxy", STR | LIST, D::Str("")),
    ("offline", BOOL, D::Bool(false)),
    ("omit", LIST, D::List(&[])),
    ("omit-lockfile-registry-resolved", BOOL, D::Bool(false)),
    ("only", NO_EXPORT, D::Null),
    ("optional", BOOL | NO_EXPORT, D::Null),
    ("os", STR, D::Null),
    ("otp", STR, D::Null),
    ("pack-destination", STR, D::Str(".")),
    ("package", STR | LIST, D::List(&[])),
    ("package-lock", BOOL, D::Bool(true)),
    ("package-lock-only", BOOL, D::Bool(false)),
    ("parseable", BOOL, D::Bool(false)),
    ("prefer-dedupe", BOOL, D::Bool(false)),
    ("prefer-offline", BOOL, D::Bool(false)),
    ("prefer-online", BOOL, D::Bool(false)),
    ("prefix", PATH, D::Str("")),
    ("preid", STR, D::Str("")),
    ("production", BOOL | NO_EXPORT, D::Null),
    ("progress", BOOL, D::Bool(true)),
    ("provenance", BOOL, D::Bool(false)),
    ("provenance-file", PATH, D::Null),
    ("proxy", 0, D::Null),
    ("read-only", BOOL, D::Bool(false)),
    ("rebuild-bundle", BOOL, D::Bool(true)),
    ("registry", 0, D::Str("https://registry.npmjs.org/")),
    ("replace-registry-host", STR, D::Str("npmjs")),
    ("save", BOOL, D::Bool(true)),
    ("save-bundle", BOOL, D::Bool(false)),
    ("save-dev", BOOL, D::Bool(false)),
    ("save-exact", BOOL, D::Bool(false)),
    ("save-optional", BOOL, D::Bool(false)),
    ("save-peer", BOOL, D::Bool(false)),
    ("save-prefix", STR, D::Str("^")),
    ("save-prod", BOOL, D::Bool(false)),
    ("sbom-format", 0, D::Null),
    ("sbom-type", 0, D::Str("library")),
    ("scope", STR, D::Str("")),
    ("script-shell", STR, D::Null),
    ("searchexclude", STR, D::Str("")),
    ("searchlimit", NUM, D::Num(20.0)),
    ("searchopts", STR, D::Str("")),
    ("searchstaleness", NUM, D::Num(900.0)),
    ("shell", STR, D::Str("sh")),
    ("shrinkwrap", BOOL | NO_EXPORT, D::Bool(true)),
    ("sign-git-commit", BOOL, D::Bool(false)),
    ("sign-git-tag", BOOL, D::Bool(false)),
    ("strict-peer-deps", BOOL, D::Bool(false)),
    ("strict-ssl", BOOL, D::Bool(true)),
    ("tag", STR, D::Str("latest")),
    ("tag-version-prefix", STR, D::Str("v")),
    ("timing", BOOL, D::Bool(false)),
    ("umask", UMASK, D::Num(0.0)),
    ("unicode", BOOL, D::Bool(false)),
    ("update-notifier", BOOL, D::Bool(true)),
    ("usage", BOOL, D::Bool(false)),
    ("user-agent", STR, D::Str("npm/{npm-version} node/{node-version} {platform} {arch} workspaces/{workspaces} {ci}")),
    ("userconfig", PATH, D::Str("~/.npmrc")),
    ("version", BOOL, D::Bool(false)),
    ("versions", BOOL, D::Bool(false)),
    ("viewer", STR, D::Str("man")),
    ("which", NUM, D::Null),
    ("workspace", STR | LIST | NO_EXPORT, D::List(&[])),
    ("workspaces", BOOL | NO_EXPORT, D::Null),
    ("workspaces-update", BOOL, D::Bool(true)),
    ("yes", BOOL, D::Null),
];

/// ci-info's vendors (4.4.0, which npm 10.9.9 bundles), in its order: the
/// last match names the CI system in the user agent.
enum Check {
    Set(&'static str),
    Equals(&'static str, &'static str),
    Includes(&'static str, &'static str),
    Any(&'static [&'static str]),
}
use Check::{Any, Equals, Includes, Set};

#[rustfmt::skip]
const CI_VENDORS: &[(&str, &[Check])] = &[
    ("Agola CI", &[Set("AGOLA_GIT_REF")]),
    ("Alpic", &[Set("ALPIC_HOST")]),
    ("Appcircle", &[Set("AC_APPCIRCLE")]),
    ("AppVeyor", &[Set("APPVEYOR")]),
    ("AWS CodeBuild", &[Set("CODEBUILD_BUILD_ARN")]),
    ("Azure Pipelines", &[Set("TF_BUILD")]),
    ("Bamboo", &[Set("bamboo_planKey")]),
    ("Bitbucket Pipelines", &[Set("BITBUCKET_COMMIT")]),
    ("Bitrise", &[Set("BITRISE_IO")]),
    ("Buddy", &[Set("BUDDY_WORKSPACE_ID")]),
    ("Buildkite", &[Set("BUILDKITE")]),
    ("CircleCI", &[Set("CIRCLECI")]),
    ("Cirrus CI", &[Set("CIRRUS_CI")]),
    ("Cloudflare Pages", &[Set("CF_PAGES")]),
    ("Cloudflare Workers", &[Set("WORKERS_CI")]),
    ("Codefresh", &[Set("CF_BUILD_ID")]),
    ("Codemagic", &[Set("CM_BUILD_ID")]),
    ("Codeship", &[Equals("CI_NAME", "codeship")]),
    ("Drone", &[Set("DRONE")]),
    ("dsari", &[Set("DSARI")]),
    ("Earthly", &[Set("EARTHLY_CI")]),
    ("Expo Application Services", &[Set("EAS_BUILD")]),
    ("Gerrit", &[Set("GERRIT_PROJECT")]),
    ("Gitea Actions", &[Set("GITEA_ACTIONS")]),
    ("GitHub Actions", &[Set("GITHUB_ACTIONS")]),
    ("GitLab CI", &[Set("GITLAB_CI")]),
    ("GoCD", &[Set("GO_PIPELINE_LABEL")]),
    ("Google Cloud Build", &[Set("BUILDER_OUTPUT")]),
    ("Harness CI", &[Set("HARNESS_BUILD_ID")]),
    ("Heroku", &[Includes("NODE", "/app/.heroku/node/bin/node")]),
    ("Hudson", &[Set("HUDSON_URL")]),
    ("Jenkins", &[Set("JENKINS_URL"), Set("BUILD_ID")]),
    ("LayerCI", &[Set("LAYERCI")]),
    ("Magnum CI", &[Set("MAGNUM")]),
    ("Netlify CI", &[Set("NETLIFY")]),
    ("Nevercode", &[Set("NEVERCODE")]),
    ("Prow", &[Set("PROW_JOB_ID")]),
    ("ReleaseHub", &[Set("RELEASE_BUILD_ID")]),
    ("Render", &[Set("RENDER")]),
    ("Sail CI", &[Set("SAILCI")]),
    ("Screwdriver", &[Set("SCREWDRIVER")]),
    ("Semaphore", &[Set("SEMAPHORE")]),
    ("Sourcehut", &[Equals("CI_NAME", "sourcehut")]),
    ("Strider CD", &[Set("STRIDER")]),
    ("TaskCluster", &[Set("TASK_ID"), Set("RUN_ID")]),
    ("TeamCity", &[Set("TEAMCITY_VERSION")]),
    ("Travis CI", &[Set("TRAVIS")]),
    ("Vela", &[Set("VELA")]),
    ("Vercel", &[Any(&["NOW_BUILDER", "VERCEL"])]),
    ("Visual Studio App Center", &[Set("APPCENTER_BUILD_ID")]),
    ("Woodpecker", &[Equals("CI", "woodpecker")]),
    ("Xcode Cloud", &[Set("CI_XCODE_PROJECT")]),
    ("Xcode Server", &[Set("XCS")]),
];

fn definition(key: &str) -> Option<&'static (&'static str, u8, D)> {
    DEFS.binary_search_by(|(k, _, _)| (*k).cmp(key)).ok().map(|i| &DEFS[i])
}

/// What npm reads from the machine it runs on.
pub struct Host {
    pub env: BTreeMap<String, String>,
    pub cwd: PathBuf,
    pub home: PathBuf,
    /// The `node` on PATH, as `process.execPath` names it (symlinks resolved).
    pub node: Option<PathBuf>,
    /// `process.version`; read from `node --version` when not given.
    pub node_version: Option<String>,
    /// The folder of the npm on PATH, symlinks resolved, as npm's own modules
    /// see it.
    pub npm_root: Option<PathBuf>,
    pub stdout_tty: bool,
}

impl Host {
    pub fn current() -> Host {
        let env: BTreeMap<String, String> = std::env::vars().collect();
        let path = env.get("PATH").cloned().unwrap_or_default();
        let node = which("node", &path).and_then(|p| std::fs::canonicalize(p).ok());
        let npm_root = which("npm", &path)
            .and_then(|p| std::fs::canonicalize(p).ok())
            .filter(|p| p.file_name().is_some_and(|n| n == "npm-cli.js"))
            .and_then(|p| Some(p.parent()?.parent()?.to_path_buf()))
            .or_else(|| Some(node.as_ref()?.parent()?.parent()?.join("lib/node_modules/npm")))
            .filter(|root| root.join("package.json").is_file());
        let home = env
            .get("HOME")
            .filter(|h| !h.is_empty())
            .map(PathBuf::from)
            .or_else(std::env::home_dir)
            .unwrap_or_default();
        Host {
            cwd: std::env::current_dir().unwrap_or_default(),
            home,
            node,
            node_version: None,
            npm_root,
            // SAFETY: isatty only inspects the descriptor.
            stdout_tty: unsafe { libc::isatty(1) } == 1,
            env,
        }
    }

    fn var(&self, name: &str) -> Option<&str> {
        self.env.get(name).map(String::as_str).filter(|v| !v.is_empty())
    }
}

fn which(name: &str, path: &str) -> Option<PathBuf> {
    std::env::split_paths(path).map(|d| d.join(name)).find(|p| p.is_file())
}

/// `path.resolve(base, p)`: absolute, with `.` and `..` folded.
fn resolve(base: &Path, p: &str) -> PathBuf {
    let mut out = PathBuf::from("/");
    for part in base.join(p).components() {
        match part {
            Component::ParentDir => {
                out.pop();
            }
            Component::Normal(name) => out.push(name),
            Component::RootDir | Component::CurDir | Component::Prefix(_) => {}
        }
    }
    out
}

/// npm's configuration layers, highest first: the command line, the
/// environment, then the npmrc files.
pub struct Settings {
    cli: BTreeMap<String, String>,
    env: BTreeMap<String, String>,
    files: BTreeMap<String, String>,
    host: Host,
}

impl Settings {
    /// `cli` holds command-line settings as npm names them, list values
    /// separated by blank lines.
    pub fn new(layers: &Layers, cli: &[(&str, String)]) -> Settings {
        Settings::with_host(layers, cli, Host::current())
    }

    fn with_host(layers: &Layers, cli: &[(&str, String)], host: Host) -> Settings {
        Settings {
            cli: cli.iter().map(|(k, v)| (k.to_string(), v.clone())).collect(),
            env: layers.env.clone(),
            files: layers.files.clone(),
            host,
        }
    }

    fn flags(key: &str) -> u8 {
        definition(key).map_or(0, |d| d.1)
    }

    /// parse-field.js for a string value.
    fn parse(&self, raw: &str, flags: u8, list_element: bool) -> Js {
        let f = raw.trim();
        if flags & LIST != 0 && !list_element {
            return Js::List(f.split("\n\n").map(|p| self.parse(p, flags, true)).collect());
        }
        let is_string = flags & (STR | PATH) != 0;
        if flags & BOOL != 0 && !is_string && f.is_empty() {
            return Js::Bool(true);
        }
        if !is_string && flags & NUM == 0 {
            match f {
                "true" => return Js::Bool(true),
                "false" => return Js::Bool(false),
                "null" => return Js::Null,
                "undefined" => return Js::Undefined,
                _ => {}
            }
        }
        // `${VAR}` references were expanded when the layers were read.
        if flags & DATE != 0 {
            return Js::Object;
        }
        if flags & PATH != 0 {
            let path = match f.strip_prefix("~/") {
                Some(rest) if !self.host.home.as_os_str().is_empty() => resolve(&self.host.home, rest),
                _ => resolve(&self.host.cwd, f),
            };
            return Js::Str(path.display().to_string());
        }
        if flags & UMASK != 0 {
            let octal = f.strip_prefix("0o").or_else(|| f.strip_prefix('0'));
            let parsed = match octal {
                Some(digits) if !digits.is_empty() => u32::from_str_radix(digits, 8).ok(),
                _ if f.starts_with(|c: char| ('1'..='9').contains(&c)) => f.parse().ok(),
                _ => None,
            };
            return parsed.map_or_else(|| Js::Str(f.to_string()), |n| Js::Num(n as f64));
        }
        if flags & NUM != 0
            && let Some(n) = js_number(f)
        {
            return Js::Num(n);
        }
        Js::Str(f.to_string())
    }

    /// The default as definitions.js computes it when npm starts.
    fn raw_default(&self, key: &str) -> Js {
        let env = |name: &str| self.host.var(name);
        match key {
            "color" => Js::Bool(env("NO_COLOR").is_none_or(|v| v == "0")),
            "editor" => Js::Str(env("EDITOR").or(env("VISUAL")).unwrap_or("vi").into()),
            "omit" if env("NODE_ENV") == Some("production") => Js::List(vec![Js::Str("dev".into())]),
            "progress" => Js::Bool(!self.is_ci()),
            "shell" => Js::Str(env("SHELL").unwrap_or("sh").into()),
            "unicode" => {
                let locale = env("LC_ALL").or(env("LC_CTYPE")).or(env("LANG")).unwrap_or("");
                let upper = locale.to_ascii_uppercase();
                Js::Bool(upper.ends_with("UTF8") || upper.ends_with("UTF-8"))
            }
            _ => match definition(key) {
                None => Js::Undefined,
                Some((_, _, d)) => match d {
                    D::Null => Js::Null,
                    D::Bool(b) => Js::Bool(*b),
                    D::Num(n) => Js::Num(*n),
                    D::Str(s) => Js::Str(s.to_string()),
                    D::List(items) => Js::List(items.iter().map(|s| Js::Str(s.to_string())).collect()),
                },
            },
        }
    }

    /// The default layer, whose values npm parses like any other layer and
    /// fills in with the global prefix and its own version (Config.loadDefaults).
    fn default_layer(&self, key: &str) -> Js {
        match key {
            "prefix" => match self.host.var("PREFIX") {
                Some(prefix) => self.parse(prefix, PATH, false),
                None => match self.host.node.as_ref().and_then(|n| n.parent()?.parent()) {
                    Some(prefix) => Js::Str(prefix.display().to_string()),
                    None => Js::Undefined,
                },
            },
            "globalconfig" => match self.get("prefix") {
                Js::Str(prefix) => Js::Str(resolve(Path::new(&prefix), "etc/npmrc").display().to_string()),
                _ => Js::Undefined,
            },
            "npm-version" => Js::Str(NPM_VERSION.into()),
            _ => match self.raw_default(key) {
                Js::Str(s) => self.parse(&s, Settings::flags(key), false),
                other => other,
            },
        }
    }

    /// The value npm uses: the highest layer that sets the key.
    pub fn get(&self, key: &str) -> Js {
        let raw = self.cli.get(key).or(self.env.get(key)).or(self.files.get(key));
        match raw {
            Some(raw) => self.parse(raw, Settings::flags(key), false),
            None => self.default_layer(key),
        }
    }

    /// The value below the command line.
    fn get_below_cli(&self, key: &str) -> Js {
        match self.env.get(key).or(self.files.get(key)) {
            Some(raw) => self.parse(raw, Settings::flags(key), false),
            None => self.default_layer(key),
        }
    }

    /// set-envs.js: the `npm_config_*` variables npm exports.
    fn exports(&self) -> BTreeMap<String, String> {
        let mut keys: BTreeSet<&str> = DEFS.iter().map(|d| d.0).collect();
        keys.insert("npm-version");
        keys.extend(self.cli.keys().map(String::as_str));
        keys.extend(self.env.keys().map(String::as_str));
        keys.extend(self.files.keys().map(String::as_str));
        let mut out = BTreeMap::new();
        for key in keys {
            // user-agent is exported rendered, by its flatten function.
            if key.starts_with(['/', '@', '_']) || key == "user-agent" || Settings::flags(key) & NO_EXPORT != 0 {
                continue;
            }
            let value = self.get(key);
            let export = if same(&self.raw_default(key), &value) {
                // A command-line value that puts back the default.
                !same(&self.get_below_cli(key), &value)
            } else {
                // The environment already holds what it set.
                !(self.env.contains_key(key) && !self.cli.contains_key(key))
            };
            if export && let Some(v) = value.env_val() {
                out.insert(format!("npm_config_{}", key.replace('-', "_").to_lowercase()), v);
            }
        }
        out
    }

    /// definitions.js `buildOmitList`, which sets NODE_ENV=production when
    /// dev dependencies are omitted.
    fn omits_dev(&self) -> bool {
        let list = |key: &str| match self.get(key) {
            Js::List(items) => items.iter().filter_map(Js::env_val).collect(),
            _ => Vec::new(),
        };
        let (mut omit, mut include): (Vec<String>, Vec<String>) = (list("omit"), list("include"));
        let only = self.get("only").env_val().unwrap_or_default();
        let production = self.get("production");
        if only == "prod" || only == "production" || production.truthy() {
            omit.push("dev".into());
        } else if production == Js::Bool(false) {
            include.push("dev".into());
        }
        if self.get("also").env_val().is_some_and(|a| a.starts_with("dev")) || self.get("dev").truthy() {
            include.push("dev".into());
        }
        omit.iter().any(|o| o == "dev") && !include.iter().any(|i| i == "dev")
    }

    /// ci-info's `isCI`.
    fn is_ci(&self) -> bool {
        let env = |k: &str| self.host.var(k).is_some();
        self.host.env.get("CI").map(String::as_str) != Some("false")
            && ([
                "BUILD_ID",
                "BUILD_NUMBER",
                "CI",
                "CI_APP_ID",
                "CI_BUILD_ID",
                "CI_BUILD_NUMBER",
                "CI_NAME",
                "CONTINUOUS_INTEGRATION",
                "RUN_ID",
            ]
            .iter()
            .any(|k| env(k))
                || self.ci_name().is_some())
    }

    /// ci-info's `name`: the last vendor whose checks all pass.
    fn ci_name(&self) -> Option<&'static str> {
        if self.host.env.get("CI").map(String::as_str) == Some("false") {
            return None;
        }
        let pass = |check: &Check| match check {
            Set(k) => self.host.var(k).is_some(),
            Equals(k, v) => self.host.env.get(*k).is_some_and(|x| x == v),
            Includes(k, s) => self.host.var(k).is_some_and(|x| x.contains(s)),
            Any(ks) => ks.iter().any(|k| self.host.var(k).is_some()),
        };
        CI_VENDORS
            .iter()
            .rev()
            .find(|(_, checks)| checks.iter().all(pass))
            .map(|(name, _)| *name)
    }

    /// The `user-agent` template rendered as its flatten function does.
    fn user_agent(&self) -> String {
        let template = self.get("user-agent").env_val().unwrap_or_default();
        let node_version = self.host.node_version.clone().or_else(|| {
            let out = std::process::Command::new(self.host.node.as_ref()?)
                .arg("--version")
                .output()
                .ok()?;
            Some(String::from_utf8_lossy(&out.stdout).trim().to_string())
        });
        let ci = self
            .ci_name()
            .map(|n| format!("ci/{}", n.to_lowercase().replace(' ', "-")));
        let mut text = template;
        for (placeholder, value) in [
            ("{node-version}", node_version.unwrap_or_default()),
            ("{npm-version}", self.get("npm-version").env_val().unwrap_or_default()),
            ("{platform}", crate::platform::node_os().to_string()),
            ("{arch}", crate::platform::node_cpu().to_string()),
            // kite has no workspaces.
            ("{workspaces}", "false".to_string()),
            ("{ci}", ci.unwrap_or_default()),
        ] {
            text = replace_ignore_case(&text, placeholder, &value);
        }
        text.trim().to_string()
    }

    /// `npm run`'s settings, or the settings that would make it do what
    /// kite does not.
    fn run_config(&self, listing: bool) -> Result<RunConfig, String> {
        let mut refused = Vec::new();
        let mut refuse = |key: &str, why: &str| {
            let value = self.get(key).env_val().unwrap_or_default().replace("\n\n", ",");
            refused.push(format!("{key}={value} ({why})"));
        };
        // lib/npm.js runs the command in each workspace instead.
        if self.get("workspaces").truthy() {
            refuse("workspaces", "kite has no workspaces");
        }
        if matches!(self.get("workspace"), Js::List(w) if !w.is_empty()) {
            refuse("workspace", "kite has no workspaces");
        }
        if self.get("usage").truthy() {
            refuse("usage", "npm would print its usage instead");
        }
        if listing {
            for key in ["json", "parseable"] {
                if self.get(key).truthy() {
                    refuse(key, "npm would list the scripts in another format");
                }
            }
        }
        if !refused.is_empty() {
            return Err(format!(
                "these npm settings would change what `npm run` does, and kite does not support them yet:\n  {}",
                refused.join("\n  ")
            ));
        }
        Ok(RunConfig {
            ignore_scripts: self.get("ignore-scripts").truthy(),
            if_present: self.get("if-present").truthy(),
            silent: self.get("loglevel") == Js::Str("silent".into()),
        })
    }

    /// Everything npm adds to a script's environment, for a project whose
    /// root (npm's local prefix) is `local_prefix`.
    fn npm_env(&self, local_prefix: &Path) -> NpmEnv {
        let mut vars = self.exports();
        let mut set = |k: &str, v: String| {
            vars.insert(k.to_string(), v);
        };
        set(
            "npm_config_global_prefix",
            self.get("prefix").env_val().unwrap_or_default(),
        );
        set("npm_config_local_prefix", local_prefix.display().to_string());
        set("npm_config_user_agent", self.user_agent());
        if self.host.var("HOME").is_none() {
            set("HOME", self.host.home.display().to_string());
        }
        let editor = self.get("editor");
        if editor.truthy() {
            set("EDITOR", editor.env_val().unwrap_or_default());
        }
        let node_options = self.get("node-options");
        if node_options.truthy() {
            set("NODE_OPTIONS", node_options.env_val().unwrap_or_default());
        }
        if let Some(node) = &self.host.node {
            set("NODE", node.display().to_string());
            set("npm_node_execpath", node.display().to_string());
        }
        if self.omits_dev() {
            set("NODE_ENV", "production".to_string());
        }
        let color = match self.get("color") {
            Js::Str(s) if s == "always" => true,
            c if !c.truthy() => false,
            _ => self.host.stdout_tty,
        };
        set("COLOR", if color { "1" } else { "0" }.to_string());
        // make-spawn-args.js: a node-gyp setting, else npm's own.
        if !vars.contains_key("npm_config_node_gyp") && !self.host.env.contains_key("npm_config_node_gyp") {
            let bundled = self
                .host
                .npm_root
                .as_ref()
                .map(|root| root.join("node_modules/node-gyp/bin/node-gyp.js"))
                .filter(|p| p.is_file());
            // Without npm, a node-gyp installed globally serves the same way.
            let global = || {
                let path = self.host.env.get("PATH")?;
                std::fs::canonicalize(which("node-gyp", path)?)
                    .ok()
                    .filter(|p| p.extension().is_some_and(|e| e == "js"))
            };
            if let Some(gyp) = bundled.or_else(global) {
                vars.insert("npm_config_node_gyp".into(), gyp.display().to_string());
            }
        }
        let node_gyp_bin = self
            .host
            .npm_root
            .as_ref()
            .map(|root| root.join("node_modules/@npmcli/run-script/lib/node-gyp-bin"))
            .filter(|dir| dir.join("node-gyp").is_file());
        let script_shell = match self.get("script-shell") {
            Js::Str(shell) if !shell.is_empty() => Some(shell),
            _ => None,
        };
        NpmEnv {
            vars: vars.into_iter().collect(),
            node_gyp_bin,
            script_shell,
        }
    }
}

/// `text.replace(/placeholder/gi, value)` for an ASCII placeholder.
fn replace_ignore_case(text: &str, placeholder: &str, value: &str) -> String {
    let lower = text.to_ascii_lowercase();
    let mut out = String::with_capacity(text.len());
    let mut at = 0;
    while let Some(i) = lower[at..].find(placeholder) {
        out.push_str(&text[at..at + i]);
        out.push_str(value);
        at += i + placeholder.len();
    }
    out.push_str(&text[at..]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn host(env: &[(&str, &str)]) -> Host {
        Host {
            env: env.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect(),
            cwd: PathBuf::from("/work/app"),
            home: PathBuf::from("/home/u"),
            node: Some(PathBuf::from("/opt/node/bin/node")),
            node_version: Some("v22.23.5".into()),
            npm_root: None,
            stdout_tty: false,
        }
    }

    fn settings(
        files: &[(&str, &str)],
        env: &[(&str, &str)],
        cli: &[(&str, &str)],
        host_env: &[(&str, &str)],
    ) -> Settings {
        let layers = Layers {
            files: files.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect(),
            env: env.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect(),
        };
        let cli: Vec<(&str, String)> = cli.iter().map(|(k, v)| (*k, v.to_string())).collect();
        Settings::with_host(&layers, &cli, host(host_env))
    }

    fn env_of(s: &Settings) -> BTreeMap<String, String> {
        s.npm_env(Path::new("/work/app")).vars.into_iter().collect()
    }

    #[test]
    fn run_takes_its_settings_from_npm_config() {
        let s = settings(
            &[("ignore-scripts", "true"), ("loglevel", "silent")],
            &[("if-present", "")],
            &[],
            &[],
        );
        let expected = RunConfig {
            ignore_scripts: true,
            if_present: true,
            silent: true,
        };
        assert_eq!(s.run_config(false), Ok(expected));
        let s = settings(&[("loglevel", "silent")], &[], &[("loglevel", "warn")], &[]);
        assert!(!s.run_config(false).unwrap().silent);
        assert!(!settings(&[], &[], &[], &[]).run_config(true).unwrap().ignore_scripts);

        let s = settings(&[("script-shell", "bash")], &[], &[], &[]);
        assert_eq!(s.npm_env(Path::new("/work/app")).script_shell.as_deref(), Some("bash"));
        assert_eq!(settings(&[], &[], &[], &[]).npm_env(Path::new("/w")).script_shell, None);

        // What would make npm run something else, or elsewhere.
        let e = settings(&[], &[("workspaces", "true")], &[], &[])
            .run_config(false)
            .unwrap_err();
        assert!(e.contains("workspaces=true"), "{e}");
        let e = settings(&[("workspace", "a\n\nb")], &[], &[], &[])
            .run_config(false)
            .unwrap_err();
        assert!(e.contains("workspace=a,b"), "{e}");
        assert!(
            settings(&[("workspaces", "false")], &[], &[], &[])
                .run_config(false)
                .is_ok()
        );
        let json = settings(&[("json", "true")], &[], &[], &[]);
        assert!(json.run_config(false).is_ok());
        assert!(json.run_config(true).unwrap_err().contains("json=true"));
    }

    #[test]
    fn definitions_are_sorted_for_lookup() {
        assert!(DEFS.windows(2).all(|w| w[0].0 < w[1].0));
        assert_eq!(definition("ignore-scripts").map(|d| d.1), Some(BOOL));
    }

    /// The variables npm 10.9.9 gives `npm run` with no npmrc and a clean
    /// environment (captured with `env -i HOME=... PATH=... npm run`).
    #[test]
    fn exports_what_npm_exports_with_no_settings() {
        let vars = env_of(&settings(&[], &[], &[], &[("HOME", "/home/u")]));
        let npm: BTreeMap<String, String> = [
            ("COLOR", "0"),
            ("EDITOR", "vi"),
            ("NODE", "/opt/node/bin/node"),
            ("npm_config_cache", "/home/u/.npm"),
            ("npm_config_global_prefix", "/opt/node"),
            ("npm_config_globalconfig", "/opt/node/etc/npmrc"),
            ("npm_config_init_module", "/home/u/.npm-init.js"),
            ("npm_config_local_prefix", "/work/app"),
            ("npm_config_noproxy", ""),
            ("npm_config_npm_version", "10.9.9"),
            ("npm_config_prefix", "/opt/node"),
            (
                "npm_config_user_agent",
                "npm/10.9.9 node/v22.23.5 linux x64 workspaces/false",
            ),
            ("npm_config_userconfig", "/home/u/.npmrc"),
            ("npm_node_execpath", "/opt/node/bin/node"),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
        if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
            assert_eq!(vars, npm);
        } else {
            assert_eq!(vars.keys().collect::<Vec<_>>(), npm.keys().collect::<Vec<_>>());
        }
    }

    #[test]
    fn exports_settings_that_differ_from_the_default() {
        let s = settings(
            &[
                ("ignore-scripts", "true"),
                ("fund", "true"),
                ("audit", "false"),
                ("fetch-retries", "05"),
                ("omit", "dev"),
                ("cache", "../cache"),
                ("node-gyp", "/x/node-gyp.js"),
                ("//registry.example/:_authtoken", "secret"),
                ("save-exact", "true"),
                ("legacy-bundling", "true"),
            ],
            &[("save-exact", "true"), ("loglevel", "warn")],
            &[("omit", "dev\n\noptional")],
            &[("HOME", "/home/u")],
        );
        let vars = env_of(&s);
        let get = |k: &str| vars.get(k).map(String::as_str);
        assert_eq!(get("npm_config_ignore_scripts"), Some("true"));
        assert_eq!(get("npm_config_fund"), None, "the default is not exported");
        assert_eq!(get("npm_config_audit"), Some(""));
        assert_eq!(get("npm_config_fetch_retries"), Some("5"));
        assert_eq!(get("npm_config_omit"), Some("dev\n\noptional"));
        assert_eq!(get("npm_config_cache"), Some("/work/cache"));
        assert_eq!(get("npm_config_node_gyp"), Some("/x/node-gyp.js"));
        assert!(!vars.keys().any(|k| k.contains("authtoken")));
        // Set by the environment: npm leaves it there.
        assert_eq!(get("npm_config_save_exact"), None);
        assert_eq!(get("npm_config_loglevel"), None);
        // Deprecated settings are never exported.
        assert_eq!(get("npm_config_legacy_bundling"), None);
    }

    #[test]
    fn a_command_line_default_overrides_a_lower_setting() {
        let s = settings(&[("ignore-scripts", "true")], &[], &[("ignore-scripts", "false")], &[]);
        assert_eq!(
            env_of(&s).get("npm_config_ignore_scripts").map(String::as_str),
            Some("")
        );
        let s = settings(&[], &[], &[("ignore-scripts", "false")], &[]);
        assert_eq!(env_of(&s).get("npm_config_ignore_scripts"), None);
    }

    #[test]
    fn defaults_follow_the_environment() {
        // NODE_ENV=production makes omit=dev the default.
        let s = settings(&[], &[], &[("omit", "dev")], &[("NODE_ENV", "production")]);
        assert_eq!(env_of(&s).get("npm_config_omit"), None);
        let s = settings(&[("editor", "nano")], &[], &[], &[("EDITOR", "nano")]);
        let vars = env_of(&s);
        assert_eq!(vars.get("npm_config_editor"), None);
        assert_eq!(vars.get("EDITOR").map(String::as_str), Some("nano"));
        let s = settings(&[], &[], &[], &[("PREFIX", "/usr/local")]);
        assert_eq!(
            env_of(&s).get("npm_config_globalconfig").map(String::as_str),
            Some("/usr/local/etc/npmrc")
        );
    }

    #[test]
    fn omitting_dev_sets_node_env_production() {
        let node_env = |s: Settings| env_of(&s).get("NODE_ENV").cloned();
        assert_eq!(
            node_env(settings(&[("omit", "dev")], &[], &[], &[])).as_deref(),
            Some("production")
        );
        assert_eq!(
            node_env(settings(&[], &[], &[("production", "true")], &[])).as_deref(),
            Some("production")
        );
        assert_eq!(
            node_env(settings(&[("omit", "dev"), ("include", "dev")], &[], &[], &[])),
            None
        );
        assert_eq!(node_env(settings(&[("omit", "optional")], &[], &[], &[])), None);
    }

    #[test]
    fn user_agent_names_the_ci_system() {
        let gha = ("GITHUB_ACTIONS", "true");
        let s = settings(&[], &[], &[], &[gha]);
        let ua = s.user_agent();
        assert!(ua.starts_with("npm/10.9.9 node/v22.23.5 "), "{ua}");
        assert!(ua.ends_with(" workspaces/false ci/github-actions"), "{ua}");
        let s = settings(&[], &[], &[], &[gha, ("CI", "false")]);
        assert!(s.user_agent().ends_with("workspaces/false"));
        let s = settings(
            &[("user-agent", "custom {NPM-VERSION} {ci}")],
            &[],
            &[],
            &[("CI_NAME", "codeship")],
        );
        assert_eq!(s.user_agent(), "custom 10.9.9 ci/codeship");
        assert!(s.is_ci());
    }

    #[test]
    fn parses_values_like_parse_field() {
        let s = settings(&[], &[], &[], &[]);
        assert_eq!(s.parse("", BOOL, false), Js::Bool(true));
        assert_eq!(s.parse("true", STR, false), Js::Str("true".into()));
        assert_eq!(s.parse("null", 0, false), Js::Null);
        assert_eq!(s.parse("", NUM, false), Js::Num(0.0));
        assert_eq!(s.parse("0x10", NUM, false), Js::Num(16.0));
        assert_eq!(s.parse("ten", NUM, false), Js::Str("ten".into()));
        assert_eq!(s.parse("022", UMASK, false), Js::Num(18.0));
        assert_eq!(s.parse("~/a/../b", PATH, false), Js::Str("/home/u/b".into()));
        assert_eq!(s.parse("2024-01-01", DATE, false).env_val(), None);
        assert_eq!(js_number_string(1.5), "1.5");
        assert_eq!(replace_ignore_case("a{X}b{x}", "{x}", "1"), "a1b1");
    }
}
