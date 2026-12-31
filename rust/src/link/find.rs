//! Finding the fleet of a name: at the address that was given, else by a call on the local network,
//! else among the neighbours on Tailscale. Whoever answers is asked over a line that is encrypted
//! ([`super::gate`]); the call itself says nothing but the name.

use std::collections::BTreeMap;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use futures_util::future::join_all;
use tokio::net::UdpSocket;
use tokio::time::Instant;

use super::Links;
use super::tailscale::Tailscale;
use crate::model::pool;
use crate::model::runner::SystemRun;
use crate::router::server::Router;
use crate::wire::made::{Host, Named};

const CALL: &str = "cdeck-find/1 ";
const HERE: &str = "cdeck-here/1 ";
/// How long answers to the call are waited for, and how often it goes out meanwhile: it may be lost.
const LISTEN: Duration = Duration::from_millis(1_500);
const CALLS: u32 = 3;
/// A neighbour that is asleep does not hold up the others.
const ANSWER: Duration = Duration::from_secs(5);

/// A machine of the fleet that is looked for.
#[derive(Debug, Clone)]
pub(super) struct Place {
    pub address: String,
    pub port: u16,
    pub host: Host,
    /// Somebody named it, and Tailscale says that it is the one: no other can answer there.
    pub is_known: bool,
}

/// `host`, `host:port` or `[v6]:port`.
fn address_of(at: &str, usual: u16) -> (String, u16) {
    if let Ok(address) = at.parse::<SocketAddr>() {
        return (address.ip().to_string(), address.port());
    }
    let named = at.rsplit_once(':').filter(|(host, _)| !host.contains(':'));
    let named = named.and_then(|(host, port)| Some((host.to_owned(), port.parse().ok()?)));
    named.unwrap_or_else(|| (at.trim_matches(['[', ']']).to_owned(), usual))
}

/// Where a call reaches everybody, on each network that this machine is on.
fn everybody() -> Vec<Ipv4Addr> {
    let all = if_addrs::get_if_addrs().unwrap_or_default().into_iter();
    all.filter_map(|one| match one.addr {
        if_addrs::IfAddr::V4(v4) if !v4.ip.is_loopback() => v4.broadcast,
        _ => None,
    })
    .collect()
}

/// The machines that answered a call for the fleet `name`.
async fn called(name: &str, port: u16) -> std::io::Result<Vec<(String, u16)>> {
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).await?;
    socket.set_broadcast(true)?;
    let call = format!("{CALL}{name}");
    let mut found = BTreeMap::new();
    for _ in 0..CALLS {
        for to in everybody() {
            // A network that lets no call through is one of several.
            let _ = socket.send_to(call.as_bytes(), (to, port)).await;
        }
        let until = Instant::now() + LISTEN / CALLS;
        let mut answer = [0; 64];
        while let Ok(heard) = tokio::time::timeout_at(until, socket.recv_from(&mut answer)).await {
            let (size, from) = heard?;
            let said = answer.get(..size).map(String::from_utf8_lossy);
            let port = said.and_then(|said| said.strip_prefix(HERE)?.trim().parse().ok());
            found.extend(port.map(|port| (from.ip().to_string(), port)));
        }
    }
    Ok(found.into_iter().collect())
}

/// The neighbours that Tailscale knows and that are awake, and all of its addresses.
async fn neighbours() -> Vec<Vec<IpAddr>> {
    let asked = pool::blocking(|| Some(Tailscale::find(&SystemRun)?.neighbours()));
    asked.await.unwrap_or_default()
}

async fn is_a_neighbour(host: &str) -> bool {
    let of = tokio::net::lookup_host((host, 0)).await;
    let ips: Vec<IpAddr> = of.into_iter().flatten().map(|a| a.ip()).collect();
    let known = neighbours().await;
    !ips.is_empty()
        && ips
            .iter()
            .all(|ip| known.iter().flatten().any(|one| one == ip))
}

impl Links {
    /// Answer calls for this machine's fleet, for as long as the daemon runs.
    pub(super) async fn answer_calls(self: Arc<Self>, router: Arc<Router>) {
        while router.port() == 0 {
            tokio::time::sleep(self.pace.gap()).await;
        }
        let port = router.port();
        if let Err(why) = self.answers(port).await {
            tracing::info!(%why, "calls for the fleet on the local network are not answered");
        }
        // The other tasks of the links go on.
        std::future::pending::<()>().await;
    }

    async fn answers(&self, port: u16) -> std::io::Result<()> {
        let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, port)).await?;
        let mut call = [0; 256];
        loop {
            let (size, from) = socket.recv_from(&mut call).await?;
            let said = call.get(..size).map(String::from_utf8_lossy);
            if said.is_some_and(|said| self.is_called(&said)) {
                let here = format!("{HERE}{port}");
                // It calls again.
                let _ = socket.send_to(here.as_bytes(), from).await;
            }
        }
    }

    /// Whether `call` is for this fleet, and this machine can be dialled at all.
    fn is_called(&self, call: &str) -> bool {
        let name = call.strip_prefix(CALL);
        let kept = self.kept();
        kept.zip(name).is_some_and(|(kept, name)| {
            kept.held.head.name.eq_ignore_ascii_case(name) && !kept.book.me.is.addresses.is_empty()
        })
    }

    /// The machines that have the fleet `name`, one of each fleet that is called so.
    pub(super) async fn seek(&self, name: &str, at: Option<&str>) -> Result<Vec<Place>, String> {
        let usual = super::book::port_of(&self.home);
        if let Some(at) = at {
            let (host, port) = address_of(at, usual);
            let place = self.asked(name, host.clone(), port).await?;
            let place = place.ok_or_else(|| format!("{at} is in no fleet called {name}"))?;
            let is_known = is_a_neighbour(&host).await;
            return Ok(vec![Place { is_known, ..place }]);
        }
        let near = called(name, usual).await.unwrap_or_default();
        let found = self.ask_all(name, near).await;
        if !found.is_empty() {
            return Ok(found);
        }
        let far = neighbours().await.into_iter();
        let far = far.filter_map(|ips| Some((ips.first()?.to_string(), usual)));
        Ok(self.ask_all(name, far.collect()).await)
    }

    async fn ask_all(&self, name: &str, places: Vec<(String, u16)>) -> Vec<Place> {
        let asked = places.into_iter().map(|(host, port)| async move {
            let asked = tokio::time::timeout(ANSWER, self.asked(name, host, port)).await;
            asked.ok()?.ok()?
        });
        let found = join_all(asked).await.into_iter().flatten();
        let one_of_each: BTreeMap<String, Place> = found
            .map(|place| (place.host.fleet.clone(), place))
            .collect();
        one_of_each.into_values().collect()
    }

    /// Ask one machine whether it has the fleet `name`. This machine itself does not count.
    async fn asked(&self, name: &str, address: String, port: u16) -> Result<Option<Place>, String> {
        let at = [address.clone()];
        let (mut gate, key) = self.knock_at(&at, port, None).await?;
        let is_itself = self.kept().is_some_and(|kept| kept.store.keys.line == key);
        let fleet = name.to_owned();
        let found = gate.find(Named { fleet }).await;
        let found = found.map_err(|why| why.message().to_owned())?.into_inner();
        let host = found.host.filter(|_| !is_itself);
        Ok(host.map(|host| Place {
            address,
            port,
            host,
            is_known: false,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_address_may_name_a_port() {
        let of = |at| address_of(at, 7);
        assert_eq!(of("lab"), ("lab".to_owned(), 7));
        assert_eq!(of("lab.example:91"), ("lab.example".to_owned(), 91));
        assert_eq!(of("10.0.0.2:91"), ("10.0.0.2".to_owned(), 91));
        assert_eq!(of("[fd00::2]:91"), ("fd00::2".to_owned(), 91));
        assert_eq!(of("fd00::2"), ("fd00::2".to_owned(), 7));
    }
}
