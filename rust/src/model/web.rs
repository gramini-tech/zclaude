//! The way to the web: every client of cdeck's starts here, so that each knows the web's servers.

use reqwest::{Certificate, Client, ClientBuilder, blocking};

use super::env::Env;

/// Named by the person, or by what started this: these are then used, whatever is in them.
const NAMED: [&str; 2] = ["SSL_CERT_FILE", "SSL_CERT_DIR"];

/// For any address.
pub fn client() -> ClientBuilder {
    plain().tls_certs_merge(lent())
}

/// The same, for a thread that may wait.
#[allow(clippy::disallowed_methods, reason = "their one place")]
pub fn waiting() -> blocking::ClientBuilder {
    blocking::Client::builder().tls_certs_merge(lent())
}

/// For the daemon of this machine, which speaks plain HTTP: no certificate is read, so a system
/// that has none is no obstacle.
pub fn to_the_daemon() -> ClientBuilder {
    plain().no_proxy().tls_certs_only([])
}

#[allow(clippy::disallowed_methods, reason = "their one place")]
fn plain() -> ClientBuilder {
    Client::builder()
}

/// Whether somebody said which certificates to use.
#[must_use]
pub fn are_named(env: &Env) -> bool {
    let is_named = |name| env.get(name).is_some_and(|value| !value.is_empty());
    NAMED.into_iter().any(is_named)
}

/// Whether this system has certificates by which to know a server.
#[must_use]
pub fn has_certificates() -> bool {
    plain().build().is_ok()
}

/// Mozilla's certificates, for a system that has none, such as a small image. One that has its
/// own is left with those: its keeper may have struck some off.
#[cfg(target_os = "linux")]
fn lent() -> Vec<Certificate> {
    static LENT: std::sync::OnceLock<Vec<Certificate>> = std::sync::OnceLock::new();
    let find = || {
        if are_named(&Env::process()) || has_certificates() {
            return vec![];
        }
        mozillas()
    };
    LENT.get_or_init(find).clone()
}

#[cfg(target_os = "linux")]
fn mozillas() -> Vec<Certificate> {
    let all = webpki_root_certs::TLS_SERVER_ROOT_CERTS.iter();
    all.filter_map(|one| Certificate::from_der(one).ok())
        .collect()
}

/// Elsewhere the system always has its own.
#[cfg(not(target_os = "linux"))]
const fn lent() -> [Certificate; 0] {
    []
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    #[test]
    fn what_is_lent_is_enough_for_a_client() {
        let lent = mozillas();
        assert!(lent.len() > 100, "{}", lent.len());
        assert!(plain().tls_certs_only(lent).build().is_ok());
    }
}
