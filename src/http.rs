//! What the two HTTP clients (releases, Milestone) share: the TLS provider and the certificates
//! they trust.

use std::path::Path;
use std::sync::Once;
use ureq::config::ConfigBuilder;
use ureq::tls::{Certificate, PemItem, RootCerts, TlsConfig, parse_pem};
use ureq::typestate::AgentScope;

/// The OpenSSL variable naming a PEM bundle to trust instead of the default one. Networks whose
/// proxy re-signs HTTPS set it, Claude Code cloud among them; curl and git read it too.
const CERT_FILE_ENV: &str = "SSL_CERT_FILE";

/// The start of every client's configuration.
pub fn config() -> ConfigBuilder<AgentScope> {
    static PROVIDER: Once = Once::new();
    // ring, not aws-lc-rs: it builds with a plain C compiler for the static musl Linux
    // release targets (aws-lc-rs wants cmake there). rustls marks it deprecated only for
    // lacking post-quantum key exchange.
    #[allow(deprecated)]
    PROVIDER.call_once(|| {
        let _ = rustls::crypto::ring::default_provider().install_default();
    });
    let roots = std::env::var_os(CERT_FILE_ENV)
        .filter(|f| !f.is_empty())
        .and_then(|f| certs_in(Path::new(&f)))
        .map_or(RootCerts::WebPki, RootCerts::from);
    ureq::Agent::config_builder()
        .tls_config(TlsConfig::builder().root_certs(roots).build())
        .user_agent(format!("librarian/{}", env!("CARGO_PKG_VERSION")))
}

/// The certificates in a PEM file. None when it cannot be read or holds none: the built-in ones
/// are then used, as they would be without the variable.
fn certs_in(file: &Path) -> Option<Vec<Certificate<'static>>> {
    let pem = std::fs::read(file).ok()?;
    let certs: Vec<_> = parse_pem(&pem)
        .filter_map(|item| match item {
            Ok(PemItem::Certificate(c)) => Some(c),
            _ => None,
        })
        .collect();
    (!certs.is_empty()).then_some(certs)
}

#[cfg(test)]
mod tests {
    use super::*;

    const CERT: &str = "-----BEGIN CERTIFICATE-----\n\
MIIBkDCCATWgAwIBAgIUGIXQn7/jnKiDU7x72z0QQXiKq3wwCgYIKoZIzj0EAwIw\n\
HDEaMBgGA1UEAwwRbGlicmFyaWFuIHRlc3QgQ0EwIBcNMjYxMjIxMjAwMTU2WhgP\n\
MjEyNjExMjcyMDAxNTZaMBwxGjAYBgNVBAMMEWxpYnJhcmlhbiB0ZXN0IENBMFkw\n\
EwYHKoZIzj0CAQYIKoZIzj0DAQcDQgAE1yNPmNNW07/ezJKFrzog+627FX5pXGWR\n\
iZV2qHhnNy//PJFi8whazgo3qOUWsfcjHnHiHFI80HurCQUipAOzCKNTMFEwHQYD\n\
VR0OBBYEFIv9KeFn7WiF66zwp13P2AuspbITMB8GA1UdIwQYMBaAFIv9KeFn7WiF\n\
66zwp13P2AuspbITMA8GA1UdEwEB/wQFMAMBAf8wCgYIKoZIzj0EAwIDSQAwRgIh\n\
AKpZUkvnz7wNbiJrMinARyfanU2VLFAwtCTWa8UuhOfnAiEAxVrR1cmcenAn8NiC\n\
bvqRwh892Rs9jKx8opVVgoAqPGs=\n\
-----END CERTIFICATE-----\n";

    #[test]
    fn reads_every_certificate_of_a_bundle() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("ca.pem");
        std::fs::write(&file, format!("# A comment\n{CERT}\n{CERT}")).unwrap();
        assert_eq!(certs_in(&file).map(|c| c.len()), Some(2));
    }

    #[test]
    fn a_missing_or_empty_bundle_keeps_the_built_in_certificates() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("ca.pem");
        assert!(certs_in(&file).is_none());
        std::fs::write(&file, "not a certificate").unwrap();
        assert!(certs_in(&file).is_none());
    }
}
