//! Opening a line: this machine dials another one, or is dialled.

use std::sync::Arc;
use std::time::Duration;

use futures_util::StreamExt as _;
use futures_util::stream::FuturesUnordered;
use hyper_util::rt::{TokioExecutor, TokioIo, TokioTimer};
use rustls::ClientConfig;
use rustls::pki_types::ServerName;
use rustls::server::Acceptor;
use tokio::net::TcpStream;
use tokio_rustls::{LazyConfigAcceptor, TlsConnector, client, server};

use super::Links;
use super::keeper::PING;
use super::key::Public;
use super::line::Line;
use super::tls::{self, Way};
use crate::router::server::{Body, Router};
use crate::wire::made::gate_client::GateClient;
use crate::wire::over::{MOST, Over};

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

/// The key that the other side proved to have.
fn key_of(session: &rustls::CommonState) -> Option<Public> {
    let keys = session.peer_certificates()?;
    keys.first().map(|key| Public::of(key))
}

impl Links {
    /// A line to it, over whichever of its addresses answers first with its key.
    pub(super) async fn dial(
        &self,
        line: &Line,
        way: Way,
    ) -> Result<client::TlsStream<TcpStream>, String> {
        let peer = line.peer();
        if peer.is.addresses.is_empty() {
            return Err("it listens to itself alone, so it has to dial this machine".to_owned());
        }
        let theirs = Some(peer.key().clone());
        self.first_of(&peer.is.addresses, peer.is.port, theirs, way)
            .await
    }

    async fn first_of(
        &self,
        addresses: &[String],
        port: u16,
        theirs: Option<Public>,
        way: Way,
    ) -> Result<client::TlsStream<TcpStream>, String> {
        let kept = self.kept().ok_or("this machine has no key")?;
        let config = tls::dialling(&kept.own, theirs, way).map_err(|e| e.to_string())?;
        let to = |address: &String| reach((address.clone(), port), Arc::clone(&config), way);
        let mut tries: FuturesUnordered<_> = addresses.iter().map(to).collect();
        let mut why = String::new();
        while let Some(tried) = tries.next().await {
            match tried {
                Ok(stream) => return Ok(stream),
                Err(error) => why = error,
            }
        }
        Err(why)
    }

    /// Ask a machine what any may ask; `theirs`: its key, where it is known. With the answer comes
    /// the key that it has.
    pub(super) async fn knock_at(
        &self,
        addresses: &[String],
        port: u16,
        theirs: Option<Public>,
    ) -> Result<(GateClient<Over>, Public), String> {
        let stream = self.first_of(addresses, port, theirs, Way::Knock).await?;
        let key = key_of(stream.get_ref().1).ok_or("it showed no key")?;
        let shaken = hyper::client::conn::http2::Builder::new(TokioExecutor::new())
            .timer(TokioTimer::new())
            .keep_alive_interval(PING)
            .handshake::<_, Body>(TokioIo::new(stream))
            .await;
        let (send, connection) = shaken.map_err(|error| error.to_string())?;
        // It ends with the last who asks on it.
        tokio::spawn(connection);
        let client = GateClient::new(Over(send)).max_decoding_message_size(MOST);
        Ok((client, key))
    }

    /// Another machine dialled this one.
    pub async fn accept(self: &Arc<Self>, stream: TcpStream, router: &Arc<Router>) {
        match tokio::time::timeout(HANDSHAKE, self.greeted(stream)).await {
            Ok(Ok(Some((stream, way, key)))) => self.lets_in(stream, way, key, router).await,
            Ok(Err(error)) => tracing::info!(%error, "a line was refused"),
            Ok(Ok(None)) | Err(_) => {}
        }
    }

    /// The handshake: a machine that knocks may have any key, every other one has to be known.
    async fn greeted(
        &self,
        stream: TcpStream,
    ) -> std::io::Result<Option<(server::TlsStream<TcpStream>, Way, Public)>> {
        let Some(kept) = self.kept() else {
            return Ok(None);
        };
        let hello = LazyConfigAcceptor::new(Acceptor::default(), stream).await?;
        let knocks = {
            let hello = hello.client_hello();
            let mut ways = hello.alpn().into_iter().flatten();
            ways.any(|way| Way::of(Some(way)) == Some(Way::Knock))
        };
        let [of_fleet, of_any] = &kept.dialled;
        let config = if knocks { of_any } else { of_fleet };
        let stream = hello.into_stream(Arc::clone(config)).await?;
        let (_, session) = stream.get_ref();
        let both = Way::of(session.alpn_protocol()).zip(key_of(session));
        Ok(both.map(|(way, key)| (stream, way, key)))
    }

    async fn lets_in(
        self: &Arc<Self>,
        stream: server::TlsStream<TcpStream>,
        way: Way,
        key: Public,
        router: &Arc<Router>,
    ) {
        if way == Way::Knock {
            return self.at_the_gate(stream, key, router).await;
        }
        let line = {
            let state = self.state();
            let mut lines = state.lines.values();
            lines.find(|line| *line.peer().key() == key).map(Arc::clone)
        };
        match line {
            Some(line) if way == Way::Ask => self.serving(&line, router, stream),
            Some(line) => self.asking(&line, router, stream).await,
            None => {}
        }
    }
}
