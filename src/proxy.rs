//! The HTTPS proxy for registry requests, chosen as npm 10.9 chooses it
//! (`npm-registry-fetch` and `@npmcli/agent`): the `https-proxy` setting,
//! else `proxy`, else the `https_proxy` environment variable, unless the
//! host matches `noproxy` (else `no_proxy`). Kite also keeps honouring
//! `ALL_PROXY` and `HTTP_PROXY`, which it read before it read npm's
//! settings, so a setup that worked keeps working.

use crate::tls::Setting;

#[derive(Clone, Debug, Default)]
pub struct ProxyConfig {
    pub https_proxy: Option<Setting<String>>,
    pub proxy: Option<Setting<String>>,
    pub noproxy: Option<Setting<String>>,
}

/// npm's url-typed settings read `false`, `null` and an empty value as unset.
fn is_set(value: &str) -> bool {
    !matches!(value.trim(), "" | "false" | "null" | "undefined")
}

/// Reads an environment variable in either case, as npm folds them.
fn env_any(env: &dyn Fn(&str) -> Option<String>, name: &str) -> Option<Setting<String>> {
    [name.to_ascii_lowercase(), name.to_ascii_uppercase()]
        .into_iter()
        .find_map(|k| env(&k).filter(|v| is_set(v)).map(|v| (k, v)))
        .map(|(k, v)| Setting {
            value: v,
            source: format!("environment variable {k}"),
        })
}

/// `@npmcli/agent`'s `isNoProxy`: an entry matches a host when its
/// dot-separated labels equal the host's last labels.
pub fn is_no_proxy(host: &str, no_proxy: &str) -> bool {
    let host: Vec<&str> = host.split('.').rev().collect();
    no_proxy
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .any(|entry| {
            let labels: Vec<&str> = entry.split('.').filter(|s| !s.is_empty()).rev().collect();
            !labels.is_empty() && labels.iter().enumerate().all(|(i, l)| host.get(i) == Some(l))
        })
}

/// The proxy URL to use for `host`, or None to connect directly.
pub fn choose(
    cfg: &ProxyConfig,
    env: &dyn Fn(&str) -> Option<String>,
    host: &str,
) -> Result<Option<Setting<String>>, String> {
    let configured = |s: &Option<Setting<String>>| s.clone().filter(|s| is_set(&s.value));
    let Some(proxy) = configured(&cfg.https_proxy)
        .or_else(|| configured(&cfg.proxy))
        .or_else(|| env_any(env, "https_proxy"))
        .or_else(|| env_any(env, "all_proxy"))
        .or_else(|| env_any(env, "http_proxy"))
    else {
        return Ok(None);
    };
    let no_proxy = configured(&cfg.noproxy).or_else(|| env_any(env, "no_proxy"));
    if no_proxy.is_some_and(|n| is_no_proxy(host, &n.value)) {
        return Ok(None);
    }
    let scheme = proxy.value.split_once("://").map(|(s, _)| s.to_ascii_lowercase());
    match scheme.as_deref() {
        None | Some("http") | Some("https") => Ok(Some(proxy)),
        Some(other) => Err(format!(
            "proxy {} ({}): {other} proxies are not supported; use an http:// or https:// proxy",
            proxy.value, proxy.source
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(v: &str, src: &str) -> Option<Setting<String>> {
        Some(Setting {
            value: v.into(),
            source: src.into(),
        })
    }

    fn env_of(pairs: &'static [(&'static str, &'static str)]) -> impl Fn(&str) -> Option<String> {
        move |k| pairs.iter().find(|(n, _)| *n == k).map(|(_, v)| v.to_string())
    }

    const HOST: &str = "registry.npmjs.org";

    #[test]
    fn no_proxy_matches_by_trailing_labels() {
        assert!(is_no_proxy(HOST, "registry.npmjs.org"));
        assert!(is_no_proxy(HOST, "localhost, npmjs.org"));
        assert!(is_no_proxy(HOST, ".npmjs.org"));
        assert!(is_no_proxy(HOST, "org"));
        assert!(!is_no_proxy(HOST, "jsr.io,10.0.0.0/8"));
        assert!(!is_no_proxy(HOST, "pmjs.org"));
        assert!(!is_no_proxy(HOST, "other.registry.npmjs.org"));
        // npm has no wildcard entries.
        assert!(!is_no_proxy(HOST, "*"));
        assert!(!is_no_proxy(HOST, ""));
    }

    #[test]
    fn settings_take_precedence_over_the_environment() {
        let env = env_of(&[("HTTPS_PROXY", "http://env:1")]);
        let cfg = ProxyConfig {
            https_proxy: s("http://a:1", "project .npmrc"),
            proxy: s("http://b:1", "user .npmrc"),
            noproxy: None,
        };
        assert_eq!(choose(&cfg, &env, HOST).unwrap().unwrap().value, "http://a:1");
        let cfg = ProxyConfig {
            https_proxy: s("false", "x"),
            proxy: s("http://b:1", "user .npmrc"),
            noproxy: None,
        };
        let p = choose(&cfg, &env, HOST).unwrap().unwrap();
        assert_eq!((p.value.as_str(), p.source.as_str()), ("http://b:1", "user .npmrc"));
        let p = choose(&ProxyConfig::default(), &env, HOST).unwrap().unwrap();
        assert_eq!(p.source, "environment variable HTTPS_PROXY");
    }

    #[test]
    fn noproxy_setting_or_environment_bypasses_the_proxy() {
        let env = env_of(&[("https_proxy", "http://env:1"), ("NO_PROXY", "localhost,.npmjs.org")]);
        assert!(choose(&ProxyConfig::default(), &env, HOST).unwrap().is_none());
        let cfg = ProxyConfig {
            https_proxy: s("http://a:1", "project .npmrc"),
            proxy: None,
            // The setting replaces the environment's list.
            noproxy: s("example.com", "project .npmrc"),
        };
        assert!(choose(&cfg, &env, HOST).unwrap().is_some());
        let cfg = ProxyConfig {
            noproxy: s("registry.npmjs.org", "project .npmrc"),
            ..cfg
        };
        assert!(choose(&cfg, &env, HOST).unwrap().is_none());
    }

    #[test]
    fn keeps_reading_all_proxy_and_http_proxy() {
        let env = env_of(&[("http_proxy", "http://h:1")]);
        assert_eq!(
            choose(&ProxyConfig::default(), &env, HOST).unwrap().unwrap().value,
            "http://h:1"
        );
        let env = env_of(&[]);
        assert!(choose(&ProxyConfig::default(), &env, HOST).unwrap().is_none());
    }

    #[test]
    fn refuses_socks_proxies() {
        let cfg = ProxyConfig {
            https_proxy: s("socks5://p:1080", "project .npmrc"),
            ..Default::default()
        };
        let e = choose(&cfg, &env_of(&[]), HOST).unwrap_err();
        assert!(
            e.contains("socks5 proxies are not supported") && e.contains("project .npmrc"),
            "{e}"
        );
    }
}
