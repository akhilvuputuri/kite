//! Host name lookups, once per host per process.
//!
//! ureq asks its resolver before every request, even when it then reuses a
//! pooled connection, so a cold install made one `getaddrinfo` call per
//! tarball. On a slow or rate-limited resolver that was most of the install
//! time. The cache keeps every address the resolver returned, so connection
//! attempts still fall back from one address to the next. Concurrent first
//! lookups of a host wait for one resolution. Failures are not cached, and
//! nothing expires: an install lasts seconds, not a DNS TTL.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};

use ureq::config::Config;
use ureq::http::Uri;
use ureq::unversioned::resolver::{ResolvedSocketAddrs, Resolver};
use ureq::unversioned::transport::NextTimeout;

type Slot = Arc<Mutex<Option<ResolvedSocketAddrs>>>;

#[derive(Debug)]
pub struct CachingResolver<R> {
    inner: R,
    hosts: Mutex<HashMap<String, Slot>>,
}

impl<R: Resolver> CachingResolver<R> {
    pub fn new(inner: R) -> Self {
        CachingResolver {
            inner,
            hosts: Mutex::new(HashMap::new()),
        }
    }
}

impl<R: Resolver> Resolver for CachingResolver<R> {
    fn resolve(&self, uri: &Uri, config: &Config, timeout: NextTimeout) -> Result<ResolvedSocketAddrs, ureq::Error> {
        let key = format!(
            "{}://{}",
            uri.scheme_str().unwrap_or(""),
            uri.authority().map(|a| a.as_str()).unwrap_or("")
        );
        let slot = self
            .hosts
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .entry(key)
            .or_default()
            .clone();
        // Held across the lookup, so other threads asking for this host wait
        // for its result instead of querying the resolver too.
        let mut cached = slot.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(addrs) = cached.as_ref() {
            return Ok(addrs.clone());
        }
        let addrs = self.inner.resolve(uri, config, timeout)?;
        *cached = Some(addrs.clone());
        Ok(addrs)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::SocketAddr;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[derive(Debug, Default)]
    struct Counting {
        calls: AtomicUsize,
        fail_first: bool,
    }

    impl Resolver for Counting {
        fn resolve(&self, uri: &Uri, _: &Config, _: NextTimeout) -> Result<ResolvedSocketAddrs, ureq::Error> {
            let n = self.calls.fetch_add(1, Ordering::SeqCst);
            // Slow enough that concurrent callers overlap.
            std::thread::sleep(std::time::Duration::from_millis(20));
            if self.fail_first && n == 0 {
                return Err(ureq::Error::HostNotFound);
            }
            let mut out = self.empty();
            let last = if uri.host() == Some("a.example") { 1 } else { 2 };
            for ip in ["192.0.2.1", "192.0.2.2", "2001:db8::1"] {
                out.push(SocketAddr::new(ip.parse().unwrap(), 443 + last - 1));
            }
            Ok(out)
        }
    }

    fn uri(s: &str) -> Uri {
        s.parse().unwrap()
    }

    #[test]
    fn resolves_each_host_once_and_keeps_every_address() {
        let r = Arc::new(CachingResolver::new(Counting::default()));
        let config = Config::default();
        let threads: Vec<_> = (0..16)
            .map(|i| {
                let r = r.clone();
                let config = config.clone();
                std::thread::spawn(move || {
                    let u = uri(&format!("https://a.example/pkg-{i}"));
                    r.resolve(&u, &config, NextTimeout::default()).unwrap()
                })
            })
            .collect();
        for t in threads {
            let addrs = t.join().unwrap();
            assert_eq!(addrs.len(), 3);
            assert_eq!(addrs[2], "[2001:db8::1]:443".parse::<SocketAddr>().unwrap());
        }
        assert_eq!(r.inner.calls.load(Ordering::SeqCst), 1);
        // Another host, or another port of the same host, is its own lookup.
        r.resolve(&uri("https://b.example/x"), &config, NextTimeout::default())
            .unwrap();
        r.resolve(&uri("https://a.example:8443/x"), &config, NextTimeout::default())
            .unwrap();
        assert_eq!(r.inner.calls.load(Ordering::SeqCst), 3);
    }

    #[test]
    fn a_failed_lookup_is_tried_again() {
        let r = CachingResolver::new(Counting {
            fail_first: true,
            ..Default::default()
        });
        let config = Config::default();
        let u = uri("https://a.example/");
        assert!(r.resolve(&u, &config, NextTimeout::default()).is_err());
        assert_eq!(r.resolve(&u, &config, NextTimeout::default()).unwrap().len(), 3);
        r.resolve(&u, &config, NextTimeout::default()).unwrap();
        assert_eq!(r.inner.calls.load(Ordering::SeqCst), 2);
    }
}
