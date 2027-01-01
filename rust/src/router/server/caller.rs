//! Who asks: over which connection, by which name of this machine, and with what right.

use std::net::SocketAddr;

use http::header::HOST;

use super::Router;
use crate::router::sessions::http::ticket_of;
use crate::session::ids::SessionId;
use crate::terminal::kept::HOLDERS;

/// Who is at the other end of a connection.
#[derive(Debug, Clone, Copy)]
pub(super) enum Peer {
    Address(SocketAddr),
    /// Whoever was given the daemon's socket: workers in containers, and nobody else is served.
    #[cfg_attr(not(unix), expect(dead_code, reason = "no such socket there"))]
    Socket,
}

/// Who sent a request.
pub(super) struct Caller {
    /// Through the address with `https`: a proxy on this machine or another passes it on, so the
    /// peer says nothing about who asks. It leads to the page and to nothing else.
    pub is_front: bool,
    pub is_local: bool,
    /// The session whose worker it is, by its ticket.
    pub worker: Option<SessionId>,
}

impl Caller {
    /// `None` for whoever calls this machine by a name that is not its own. A page that rebinds a
    /// name has no ticket, so a worker in a container may use the name that it has there.
    pub(super) fn of(
        router: &Router,
        headers: &http::HeaderMap,
        peer: Peer,
        path: &str,
    ) -> Option<Self> {
        let host = headers.get(HOST);
        let front = host.and_then(|host| host.to_str().ok());
        let is_front = front.is_some_and(|host| router.control.devices.is_front(host));
        let from = match peer {
            Peer::Address(peer) => Some(peer.ip().is_loopback()),
            Peer::Socket => None,
        };
        let is_named = match from {
            _ if is_front => path.starts_with("/__cdeck/app") || path.starts_with("/__cdeck/api/"),
            Some(true) => loopback_host(host, router.port()),
            Some(false) => network_host(host, router.port(), &router.names),
            None => false,
        };
        let sessions = router.sessions.as_ref();
        let worker = sessions.and_then(|sessions| sessions.holder(ticket_of(headers)?));
        // So has a page no ticket of a terminal's holder, which is looked at where it is answered.
        let is_a_holder = path.starts_with(HOLDERS);
        (is_named || worker.is_some() || is_a_holder).then_some(Self {
            is_front,
            is_local: from == Some(true),
            worker,
        })
    }
}

/// A `Host` header's name and port (the port empty when not given).
fn split_host(host: &str) -> (&str, &str) {
    let (name, given) = if host.ends_with(']') {
        (host, "")
    } else {
        host.rsplit_once(':').map_or((host, ""), |(n, p)| (n, p))
    };
    let name = if name == "::1" && !given.is_empty() && !host.starts_with('[') {
        host
    } else {
        name
    };
    (name, given)
}

/// A loopback name, and no port or the router's own.
fn loopback_host(host: Option<&http::HeaderValue>, port: u16) -> bool {
    let Some(host) = host.and_then(|h| h.to_str().ok()) else {
        return false;
    };
    let (name, given) = split_host(host);
    ["127.0.0.1", "localhost", "[::1]", "::1"].contains(&name)
        && (given.is_empty() || given == port.to_string())
}

/// From the network: an IP literal (a rebinding page can only use a domain
/// name), or one of this machine's own names.
fn network_host(host: Option<&http::HeaderValue>, port: u16, names: &[String]) -> bool {
    let Some(host) = host.and_then(|h| h.to_str().ok()) else {
        return false;
    };
    let (name, given) = split_host(host);
    let bare = name.trim_start_matches('[').trim_end_matches(']');
    let ours = bare.parse::<std::net::IpAddr>().is_ok()
        || names.iter().any(|n| n.eq_ignore_ascii_case(bare));
    ours && (given.is_empty() || given == port.to_string())
}

/// The token compared in constant time (its length is not secret).
pub(super) fn admitted(router: &Router, headers: &http::HeaderMap) -> bool {
    let given = headers
        .get("x-cdeck-token")
        .and_then(|v| v.to_str().ok())
        .map_or("", str::trim);
    let want = router.token.as_bytes();
    let given = given.as_bytes();
    given.len() == want.len()
        && given
            .iter()
            .zip(want)
            .fold(0u8, |acc, (a, b)| acc | (a ^ b))
            == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn answers_only_on_loopback_names() {
        let host = |h: &str| http::HeaderValue::from_str(h).unwrap();
        assert!(loopback_host(Some(&host("127.0.0.1:34317")), 34317));
        assert!(loopback_host(Some(&host("localhost")), 34317));
        assert!(loopback_host(Some(&host("[::1]:34317")), 34317));
        assert!(
            !loopback_host(Some(&host("127.0.0.1:9999")), 34317),
            "another port"
        );
        assert!(
            !loopback_host(Some(&host("evil.example:34317")), 34317),
            "a rebinding name"
        );
        assert!(!loopback_host(None, 34317));
    }

    #[test]
    fn answers_the_network_by_ip_or_its_own_names_only() {
        let host = |h: &str| http::HeaderValue::from_str(h).unwrap();
        let names = vec!["studio".to_owned(), "studio.local".to_owned()];
        let ok = |h: &str| network_host(Some(&host(h)), 34317, &names);
        assert!(ok("10.0.0.20:34317") && ok("100.101.102.103:34317") && ok("[fd7a::1]:34317"));
        assert!(ok("studio.local:34317") && ok("STUDIO:34317"));
        assert!(!ok("evil.example:34317"), "a rebinding name");
        assert!(!ok("10.0.0.20:9999"), "another port");
    }
}
