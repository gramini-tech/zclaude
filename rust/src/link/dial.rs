//! Opening a line: this machine dials another one, or is dialled.

use std::sync::Arc;
use std::time::Duration;

use futures_util::StreamExt as _;
use futures_util::stream::FuturesUnordered;
use rustls::ClientConfig;
use rustls::pki_types::ServerName;
use tokio::net::TcpStream;
use tokio_rustls::{TlsAcceptor, TlsConnector, client};

use super::Links;
use super::key::Public;
use super::line::Line;
use super::tls::{self, Way};
use crate::router::server::Router;

const HANDSHAKE: Duration = Duration::from_secs(8);

/// A line to one address, if who answers there has the right key and speaks this version.
async fn reach(
    to: (String, u16),
    config: Arc<ClientConfig>,
    way: Way,
) -> Result<client::TlsStream<TcpStream>, String> {
    let reached = tokio::time::timeout(HANDSHAKE, async {
        let stream = TcpStream::connect(to).await?;
        stream.set_nodelay(true)?;
        let name = ServerName::try_from("cdeck.invalid").map_err(std::io::Error::other)?;
        TlsConnector::from(config).connect(name, stream).await
    });
    let reached = reached.await.map_err(|_| "no answer in time".to_owned())?;
    let stream = reached.map_err(|error| error.to_string())?;
    let is_ours = Way::of(stream.get_ref().1.alpn_protocol()) == Some(way);
    is_ours
        .then_some(stream)
        .ok_or_else(|| "it speaks another version".to_owned())
}

impl Links {
    /// A line to it, over whichever of its addresses answers first with its key.
    pub(super) async fn dial(
        &self,
        line: &Line,
        way: Way,
    ) -> Result<client::TlsStream<TcpStream>, String> {
        let peer = line.peer();
        if peer.addresses.is_empty() {
            return Err("it listens to itself alone, so it has to dial this machine".to_owned());
        }
        let theirs = Public::from_text(&peer.key).ok_or("its key cannot be read")?;
        let config = {
            let state = self.state();
            let (own, _) = state.own.as_ref().ok_or("this machine has no key")?;
            tls::dialling(own, theirs, way).map_err(|e| e.to_string())?
        };
        let to = |address: &String| reach((address.clone(), peer.port), Arc::clone(&config), way);
        let mut tries: FuturesUnordered<_> = peer.addresses.iter().map(to).collect();
        let mut why = String::new();
        while let Some(tried) = tries.next().await {
            match tried {
                Ok(stream) => return Ok(stream),
                Err(error) => why = error,
            }
        }
        Err(why)
    }

    /// Another machine dialled this one.
    pub async fn accept(self: &Arc<Self>, stream: TcpStream, router: &Arc<Router>) {
        let config = self.state().own.as_ref().map(|(_, c)| Arc::clone(c));
        let Some(config) = config else {
            return;
        };
        let shaken = tokio::time::timeout(HANDSHAKE, TlsAcceptor::from(config).accept(stream));
        let stream = match shaken.await {
            Ok(Ok(stream)) => stream,
            Ok(Err(error)) => {
                tracing::info!(%error, "a line was refused");
                return;
            }
            Err(_) => return,
        };
        let (_, session) = stream.get_ref();
        let key = session
            .peer_certificates()
            .and_then(|keys| keys.first())
            .map(|key| Public::of(key).to_text());
        let way = Way::of(session.alpn_protocol());
        let line = self
            .state()
            .lines
            .values()
            .find(|line| Some(line.peer().key) == key)
            .map(Arc::clone);
        match (line, way) {
            (Some(line), Some(Way::Ask)) => self.serving(&line, router, stream),
            (Some(line), Some(Way::Serve)) => self.asking(&line, router, stream).await,
            _ => {}
        }
    }
}
