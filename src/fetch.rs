//! HTTP access to the npm registry.

use std::io::Read;
use std::sync::OnceLock;
use std::thread;
use std::time::Duration;

use ureq::Agent;
use ureq::unversioned::resolver::DefaultResolver;
use ureq::unversioned::transport::DefaultConnector;

use crate::dns::CachingResolver;

pub const REGISTRY: &str = "https://registry.npmjs.org/";
const MAX_BODY: u64 = 1 << 30;
pub const ATTEMPTS: u32 = 3;

static AGENT: OnceLock<Agent> = OnceLock::new();
static SETUP: OnceLock<Setup> = OnceLock::new();

/// What `configure` decided; the agent is built from it on first use.
struct Setup {
    cafile: Option<crate::tls::Roots>,
    proxy: Option<ureq::Proxy>,
    quiet: bool,
}

fn warn(notices: Vec<String>, quiet: bool) {
    if !quiet {
        for notice in notices {
            eprintln!("kite: warning: {notice}");
        }
    }
}

/// Reads the `cafile` and proxy settings, so a bad one fails before
/// anything is downloaded or written. Call once, before any request.
/// `NODE_EXTRA_CA_CERTS` and `SSL_CERT_FILE` are read only when the first
/// request is made: they can only add trust, a bad one is only a warning,
/// and an install that downloads nothing should not pay for reading them.
pub fn configure(net: &crate::config::Net, quiet: bool) -> Result<(), String> {
    let mut notices = Vec::new();
    let cafile = crate::tls::cafile_roots(net.cafile.as_ref(), &mut notices)?;
    warn(notices, quiet);
    let host = REGISTRY.trim_start_matches("https://").trim_end_matches('/');
    let proxy = match crate::proxy::choose(&net.proxy, &|k| std::env::var(k).ok(), host)? {
        Some(p) => Some(ureq::Proxy::new(&p.value).map_err(|e| format!("proxy {} ({}): {e}", p.value, p.source))?),
        None => None,
    };
    SETUP
        .set(Setup { cafile, proxy, quiet })
        .map_err(|_| "internal error: registry connections were configured twice".to_string())
}

fn agent() -> &'static Agent {
    AGENT.get_or_init(|| {
        // Every command that downloads calls `configure` first; without it
        // only the built-in roots are trusted and no proxy is used.
        let Some(setup) = SETUP.get() else {
            return build_agent(ureq::tls::RootCerts::WebPki, None);
        };
        let roots = match &setup.cafile {
            Some(roots) => roots.to_root_certs(),
            None => {
                let mut notices = Vec::new();
                let roots = crate::tls::env_roots(&|k| std::env::var_os(k), &mut notices);
                warn(notices, setup.quiet);
                roots.to_root_certs()
            }
        };
        build_agent(roots, setup.proxy.clone())
    })
}

fn build_agent(roots: ureq::tls::RootCerts, proxy: Option<ureq::Proxy>) -> Agent {
    let config = Agent::config_builder()
        .http_status_as_error(false)
        .timeout_connect(Some(Duration::from_secs(30)))
        .timeout_recv_body(Some(Duration::from_secs(300)))
        .user_agent(concat!("kite/", env!("CARGO_PKG_VERSION")))
        .proxy(proxy)
        .tls_config(ureq::tls::TlsConfig::builder().root_certs(roots).build())
        // Keep one warm connection per download worker.
        .max_idle_connections(256)
        .max_idle_connections_per_host(128)
        .build();
    // The process has one agent, so its cache is the process's cache.
    Agent::with_parts(
        config,
        DefaultConnector::default(),
        CachingResolver::new(DefaultResolver::default()),
    )
}

#[derive(Debug)]
pub struct HttpError {
    pub message: String,
    pub status: Option<u16>,
}

impl std::fmt::Display for HttpError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

pub enum Revalidated {
    NotModified,
    Fresh { body: Vec<u8>, etag: Option<String> },
}

/// GETs `url`, sending `If-None-Match` when an ETag is known, with up to
/// `attempts` tries (`ATTEMPTS` gives the same retries as `get`).
pub fn get_revalidate(url: &str, accept: &str, etag: Option<&str>, attempts: u32) -> Result<Revalidated, HttpError> {
    let mut last = None;
    for attempt in 0..attempts.max(1) {
        if attempt > 0 {
            thread::sleep(Duration::from_millis(500 * 4u64.pow(attempt - 1)));
        }
        let mut request = agent().get(url).header("accept", accept);
        if let Some(tag) = etag {
            request = request.header("if-none-match", tag);
        }
        let response = match request.call() {
            Ok(r) => r,
            Err(e) => {
                last = Some(HttpError {
                    message: format!("GET {url}: {e}"),
                    status: None,
                });
                continue;
            }
        };
        let status = response.status().as_u16();
        if status == 304 {
            return Ok(Revalidated::NotModified);
        }
        if status != 200 {
            let error = HttpError {
                message: format!("GET {url}: HTTP {status}"),
                status: Some(status),
            };
            if status == 408 || status == 429 || status >= 500 {
                last = Some(error);
                continue;
            }
            return Err(error);
        }
        let etag = response
            .headers()
            .get("etag")
            .and_then(|v| v.to_str().ok())
            .map(str::to_string);
        let mut body = Vec::new();
        match response.into_body().into_reader().take(MAX_BODY).read_to_end(&mut body) {
            Ok(_) => return Ok(Revalidated::Fresh { body, etag }),
            Err(e) => {
                last = Some(HttpError {
                    message: format!("GET {url}: reading body: {e}"),
                    status: None,
                })
            }
        }
    }
    Err(last.expect("at least one attempt"))
}

/// Opens `url` and returns its body as a stream once the response is 200,
/// retrying connection failures, 429 and 5xx like `get`.
pub fn open(url: &str) -> Result<Box<dyn Read + Send>, HttpError> {
    let mut last = None;
    for attempt in 0..ATTEMPTS {
        if attempt > 0 {
            thread::sleep(Duration::from_millis(500 * 4u64.pow(attempt - 1)));
        }
        let response = match agent().get(url).call() {
            Ok(r) => r,
            Err(e) => {
                last = Some(HttpError {
                    message: format!("GET {url}: {e}"),
                    status: None,
                });
                continue;
            }
        };
        let status = response.status().as_u16();
        if status == 200 {
            return Ok(Box::new(response.into_body().into_reader().take(MAX_BODY)));
        }
        let error = HttpError {
            message: format!("GET {url}: HTTP {status}"),
            status: Some(status),
        };
        if !(status == 408 || status == 429 || status >= 500) {
            return Err(error);
        }
        last = Some(error);
    }
    Err(last.expect("at least one attempt"))
}

/// Only tarballs from the public npm registry are supported.
pub fn check_registry_url(url: &str) -> Result<(), String> {
    if url.starts_with(REGISTRY) && !url[REGISTRY.len()..].contains("..") {
        Ok(())
    } else {
        Err(format!(
            "unsupported package source {url:?}: only {REGISTRY} tarballs are supported"
        ))
    }
}
