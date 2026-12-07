//! Which certificate authorities HTTPS connections trust, chosen the way
//! npm on Node chooses them:
//!
//! - `cafile` (npm config) replaces every other root, built-in ones
//!   included, as npm's `ca` option does in Node's TLS. npm skips a cafile
//!   that does not exist or is empty, and so does kite.
//! - Otherwise the built-in Mozilla roots are trusted, plus the
//!   certificates in `NODE_EXTRA_CA_CERTS` (what Node adds for npm) and in
//!   `SSL_CERT_FILE` (what OpenSSL- and rustls-based tools read; Node reads
//!   it too when run with `--use-openssl-ca`). Both only add trust, so a
//!   file that cannot be used is skipped with a warning, as Node does.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use ureq::tls::{Certificate, PemItem, RootCerts, parse_pem};

/// A configured value and where it came from, for error messages.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Setting<T> {
    pub value: T,
    pub source: String,
}

#[derive(Debug)]
pub enum Roots {
    BuiltIn,
    /// The built-in roots plus these.
    Extended(Vec<Certificate<'static>>),
    /// Only these (from `cafile`).
    Only(Vec<Certificate<'static>>),
}

impl Roots {
    pub fn to_root_certs(&self) -> RootCerts {
        match self {
            Roots::BuiltIn => RootCerts::WebPki,
            // ureq takes either its built-in anchors or a certificate list,
            // so the same Mozilla roots come in as certificates here.
            Roots::Extended(extra) => webpki_root_certs::TLS_SERVER_ROOT_CERTS
                .iter()
                .map(|c| Certificate::from_der(c.as_ref()))
                .chain(extra.iter().cloned())
                .into(),
            Roots::Only(certs) => certs.iter().cloned().into(),
        }
    }
}

#[derive(Debug)]
enum Pem {
    Missing,
    Empty,
    Certs(Vec<Certificate<'static>>),
}

/// Reads the certificates in a PEM file. Other PEM sections (keys) and
/// text between sections are skipped, as OpenSSL does with bundles.
fn read_pem(path: &Path) -> Result<Pem, String> {
    let bytes = match std::fs::read(path) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Pem::Missing),
        Err(e) => return Err(format!("cannot read {}: {e}", path.display())),
    };
    if bytes.is_empty() {
        return Ok(Pem::Empty);
    }
    let mut certs = Vec::new();
    for item in parse_pem(&bytes) {
        match item {
            Ok(PemItem::Certificate(c)) => certs.push(c.to_owned()),
            Ok(_) => {}
            Err(e) => return Err(format!("{} is not a valid PEM file: {e}", path.display())),
        }
    }
    if certs.is_empty() {
        return Err(format!("{} holds no PEM certificate", path.display()));
    }
    Ok(Pem::Certs(certs))
}

/// Chooses the trusted roots. `env` reads an environment variable;
/// warnings for skipped files go to `notices`.
#[cfg(test)]
fn roots(
    cafile: Option<&Setting<PathBuf>>,
    env: &dyn Fn(&str) -> Option<OsString>,
    notices: &mut Vec<String>,
) -> Result<Roots, String> {
    match cafile_roots(cafile, notices)? {
        Some(roots) => Ok(roots),
        None => Ok(env_roots(env, notices)),
    }
}

/// The roots from `cafile`, or None when it is unset or npm would skip it.
pub fn cafile_roots(cafile: Option<&Setting<PathBuf>>, notices: &mut Vec<String>) -> Result<Option<Roots>, String> {
    if let Some(cafile) = cafile {
        let path = &cafile.value;
        match read_pem(path).map_err(|e| format!("cafile ({}): {e}", cafile.source))? {
            Pem::Certs(certs) => return Ok(Some(Roots::Only(certs))),
            Pem::Missing => notices.push(format!(
                "cafile {} ({}) does not exist; ignoring it, as npm does",
                path.display(),
                cafile.source
            )),
            Pem::Empty => notices.push(format!(
                "cafile {} ({}) is empty; ignoring it, as npm does",
                path.display(),
                cafile.source
            )),
        }
    }
    Ok(None)
}

/// The built-in roots plus those in `NODE_EXTRA_CA_CERTS` and
/// `SSL_CERT_FILE`.
pub fn env_roots(env: &dyn Fn(&str) -> Option<OsString>, notices: &mut Vec<String>) -> Roots {
    let mut extra = Vec::new();
    for var in ["NODE_EXTRA_CA_CERTS", "SSL_CERT_FILE"] {
        let Some(value) = env(var).filter(|v| !v.is_empty()) else {
            continue;
        };
        let path = PathBuf::from(value);
        match read_pem(&path) {
            Ok(Pem::Certs(certs)) => extra.extend(certs),
            Ok(Pem::Missing) => notices.push(format!(
                "ignoring {var}: {} does not exist; trusting the built-in roots",
                path.display()
            )),
            Ok(Pem::Empty) => notices.push(format!(
                "ignoring {var}: {} is empty; trusting the built-in roots",
                path.display()
            )),
            Err(e) => notices.push(format!("ignoring {var}: {e}; trusting the built-in roots")),
        }
    }
    if extra.is_empty() {
        Roots::BuiltIn
    } else {
        Roots::Extended(extra)
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// A self-signed certificate (CN=kite-test-ca, made with openssl req -x509).
    pub const CERT: &str = "-----BEGIN CERTIFICATE-----
MIIBgzCCASmgAwIBAgIUAYkGn969D/AJCcTOFftvcAMntxMwCgYIKoZIzj0EAwIw
FzEVMBMGA1UEAwwMa2l0ZS10ZXN0LWNhMB4XDTI2MTIwNzE3MDgzM1oXDTM2MTIw
NDE3MDgzM1owFzEVMBMGA1UEAwwMa2l0ZS10ZXN0LWNhMFkwEwYHKoZIzj0CAQYI
KoZIzj0DAQcDQgAEgAz1/iAy7tXeh0oaGDhrFxgJ95C2kHDDdWVzFYU5DC+5tUxh
z4QWAdMFf13pqVNjzdbRchNwl8x1zPXDR6a5U6NTMFEwHQYDVR0OBBYEFLDBfOZs
BPpbgBiP1DYZ2NVrRg4+MB8GA1UdIwQYMBaAFLDBfOZsBPpbgBiP1DYZ2NVrRg4+
MA8GA1UdEwEB/wQFMAMBAf8wCgYIKoZIzj0EAwIDSAAwRQIhAPbAiIDc1ri5PrG/
oGZux1oS0KxTqtQlZ03qx7wfLEd+AiAbSxv236CxgWm42tqDuz7gMOUNIB06EVgd
gfGmZe0YIQ==
-----END CERTIFICATE-----
";

    pub fn tmp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("kite-tls-test-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn setting(path: &Path) -> Setting<PathBuf> {
        Setting {
            value: path.to_path_buf(),
            source: "project .npmrc".into(),
        }
    }

    fn no_env(_: &str) -> Option<OsString> {
        None
    }

    #[test]
    fn reads_certificates_and_skips_other_text() {
        let dir = tmp("bundle");
        let f = dir.join("bundle.pem");
        let key = "-----BEGIN PRIVATE KEY-----\nAAAA\n-----END PRIVATE KEY-----\n";
        std::fs::write(&f, format!("# a comment\n{CERT}\n{key}{CERT}")).unwrap();
        match read_pem(&f).unwrap() {
            Pem::Certs(c) => assert_eq!(c.len(), 2),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn cafile_replaces_every_other_root() {
        let dir = tmp("only");
        let f = dir.join("ca.pem");
        std::fs::write(&f, CERT).unwrap();
        let extra = dir.join("extra.pem");
        std::fs::write(&extra, format!("{CERT}{CERT}")).unwrap();
        let env = |k: &str| (k == "NODE_EXTRA_CA_CERTS").then(|| extra.clone().into_os_string());
        let mut notices = Vec::new();
        match roots(Some(&setting(&f)), &env, &mut notices).unwrap() {
            Roots::Only(c) => assert_eq!(c.len(), 1),
            other => panic!("{other:?}"),
        }
        assert!(notices.is_empty());
    }

    #[test]
    fn missing_or_empty_cafile_is_ignored_as_npm_does() {
        let dir = tmp("missing");
        let mut notices = Vec::new();
        let r = roots(Some(&setting(&dir.join("nope.pem"))), &no_env, &mut notices).unwrap();
        assert!(matches!(r, Roots::BuiltIn));
        assert!(notices[0].contains("does not exist"), "{notices:?}");
        let empty = dir.join("empty.pem");
        std::fs::write(&empty, "").unwrap();
        let r = roots(Some(&setting(&empty)), &no_env, &mut notices).unwrap();
        assert!(matches!(r, Roots::BuiltIn));
        assert!(notices[1].contains("is empty"), "{notices:?}");
    }

    #[test]
    fn unusable_cafile_is_an_error_naming_the_file_and_setting() {
        let dir = tmp("bad");
        let f = dir.join("ca.pem");
        std::fs::write(&f, "not a certificate\n").unwrap();
        let e = roots(Some(&setting(&f)), &no_env, &mut Vec::new()).unwrap_err();
        assert!(e.contains("holds no PEM certificate") && e.contains("ca.pem"), "{e}");
        assert!(e.contains("project .npmrc"), "{e}");
        std::fs::write(&f, "-----BEGIN CERTIFICATE-----\n!!!\n-----END CERTIFICATE-----\n").unwrap();
        let e = roots(Some(&setting(&f)), &no_env, &mut Vec::new()).unwrap_err();
        assert!(e.contains("not a valid PEM file"), "{e}");
        // A folder cannot be read; npm fails on it too (only ENOENT is skipped).
        let e = roots(Some(&setting(&dir)), &no_env, &mut Vec::new()).unwrap_err();
        assert!(e.contains("cannot read"), "{e}");
    }

    #[test]
    fn environment_files_extend_the_built_in_roots() {
        let dir = tmp("extend");
        let a = dir.join("a.pem");
        std::fs::write(&a, CERT).unwrap();
        let b = dir.join("b.pem");
        std::fs::write(&b, format!("{CERT}{CERT}")).unwrap();
        let env = |k: &str| match k {
            "NODE_EXTRA_CA_CERTS" => Some(a.clone().into_os_string()),
            "SSL_CERT_FILE" => Some(b.clone().into_os_string()),
            _ => None,
        };
        let mut notices = Vec::new();
        let r = roots(None, &env, &mut notices).unwrap();
        match &r {
            Roots::Extended(c) => assert_eq!(c.len(), 3),
            other => panic!("{other:?}"),
        }
        match r.to_root_certs() {
            RootCerts::Specific(all) => {
                assert_eq!(all.len(), webpki_root_certs::TLS_SERVER_ROOT_CERTS.len() + 3)
            }
            _ => panic!("expected a certificate list"),
        }
    }

    #[test]
    fn unusable_environment_files_warn_and_keep_the_built_in_roots() {
        let dir = tmp("envbad");
        let bad = dir.join("bad.pem");
        std::fs::write(&bad, "garbage").unwrap();
        let env = |k: &str| match k {
            "NODE_EXTRA_CA_CERTS" => Some(bad.clone().into_os_string()),
            "SSL_CERT_FILE" => Some(dir.join("missing.pem").into_os_string()),
            _ => None,
        };
        let mut notices = Vec::new();
        assert!(matches!(roots(None, &env, &mut notices).unwrap(), Roots::BuiltIn));
        assert_eq!(notices.len(), 2, "{notices:?}");
        assert!(notices[0].starts_with("ignoring NODE_EXTRA_CA_CERTS") && notices[0].contains("bad.pem"));
        assert!(notices[1].starts_with("ignoring SSL_CERT_FILE") && notices[1].contains("missing.pem"));
    }
}
