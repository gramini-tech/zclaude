//! Where the daemon listens, and where what it is asked goes on to.

use std::net::SocketAddr;

use tokio::net::TcpListener;

use crate::model::env::Env;

const ANTHROPIC_BASE: &str = "https://api.anthropic.com";

/// Where Anthropic requests go. `CDECK_UPSTREAM_ANTHROPIC` names another endpoint (a test's fake
/// upstream, a recording proxy); unset, the real API.
#[must_use]
pub fn upstream(env: &Env) -> String {
    let named = env.pick("CDECK_UPSTREAM_ANTHROPIC");
    if let Some(named) = named {
        tracing::warn!(upstream = %named, "Anthropic requests go to an override, not the real API");
    }
    named.unwrap_or(ANTHROPIC_BASE).to_owned()
}

/// Where the daemon listens (`CDECK_LISTEN` in ~/.cdeck/settings).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Listen {
    /// Every IPv4 interface, so the LAN and a VPN (Tailscale) reach it: the default.
    All,
    /// 127.0.0.1 only.
    Local,
}

impl Listen {
    /// `local` (or `loopback`) keeps the daemon on this machine; anything else is every interface.
    #[must_use]
    pub fn from_setting(value: Option<&str>) -> Self {
        match value.map(str::trim) {
            Some("local" | "loopback") => Self::Local,
            _ => Self::All,
        }
    }
}

/// How long whoever has a port already may take to answer on it.
const TAKEN: std::time::Duration = std::time::Duration::from_millis(300);

/// Bind as `listen` says (port 0 for an ephemeral one). macOS gives out a port on this machine's
/// own address while another program has it on every address, and the first gets no call from here
/// any more; so a port that somebody answers on is in use.
pub async fn bind(port: u16, listen: Listen) -> std::io::Result<TcpListener> {
    let here = tokio::net::TcpStream::connect(SocketAddr::from(([127, 0, 0, 1], port)));
    if port != 0 && matches!(tokio::time::timeout(TAKEN, here).await, Ok(Ok(_))) {
        return Err(std::io::ErrorKind::AddrInUse.into());
    }
    let ip = match listen {
        Listen::All => [0, 0, 0, 0],
        Listen::Local => [127, 0, 0, 1],
    };
    TcpListener::bind(SocketAddr::from((ip, port))).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_port_that_somebody_answers_on_is_not_taken_from_them() {
        let first = bind(0, Listen::Local).await.unwrap();
        let port = first.local_addr().unwrap().port();
        let second = bind(port, Listen::All).await;
        assert_eq!(second.unwrap_err().kind(), std::io::ErrorKind::AddrInUse);
        drop(first);
        assert!(bind(port, Listen::Local).await.is_ok(), "it is free again");
    }

    #[test]
    fn it_listens_everywhere_unless_told_otherwise() {
        assert_eq!(Listen::from_setting(None), Listen::All);
        assert_eq!(Listen::from_setting(Some("local")), Listen::Local);
    }
}
