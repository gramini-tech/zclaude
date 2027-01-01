//! gRPC on a line of hyper's: a client on a [`SendRequest`], and a service's answer as one of the
//! daemon's own.

use std::task::{Context, Poll};
use std::time::Duration;

use bytes::Bytes;
use futures_util::future::BoxFuture;
use http::{Request, Response};
use http_body_util::BodyExt as _;
use http_body_util::combinators::UnsyncBoxBody;
use hyper::body::Incoming;
use hyper::client::conn::http2::SendRequest;
use hyper::{client, server};
use hyper_util::rt::{TokioExecutor, TokioIo, TokioTimer};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpStream;
use tonic::codegen::Service;

/// The body of an answer, and of a request that is sent.
pub type Body = UnsyncBoxBody<Bytes, std::io::Error>;

/// The largest message; what is larger comes in pieces.
pub const MOST: usize = 16 << 20;

/// Pings show within seconds that whoever was at the other end is gone.
pub const PING: Duration = Duration::from_secs(15);
const PING_ANSWER: Duration = Duration::from_secs(10);

/// The side of a line that asks.
#[must_use]
pub fn client() -> client::conn::http2::Builder<TokioExecutor> {
    let mut line = client::conn::http2::Builder::new(TokioExecutor::new());
    line.timer(TokioTimer::new())
        .keep_alive_interval(PING)
        .keep_alive_timeout(PING_ANSWER)
        .keep_alive_while_idle(true);
    line
}

/// The side of a line that answers.
#[must_use]
pub fn server() -> server::conn::http2::Builder<TokioExecutor> {
    let mut line = server::conn::http2::Builder::new(TokioExecutor::new());
    line.timer(TokioTimer::new())
        .keep_alive_interval(PING)
        .keep_alive_timeout(PING_ANSWER);
    line
}

/// A line on which calls are made.
#[derive(Clone)]
pub struct Over(pub SendRequest<Body>);

/// The asking end of a line over `stream`.
pub async fn shaken<S>(stream: S) -> Result<Over, String>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let shaken = client().handshake(TokioIo::new(stream)).await;
    let (send, connection) = shaken.map_err(|error| error.to_string())?;
    // It ends with the last who asks on it.
    tokio::spawn(connection);
    Ok(Over(send))
}

/// The same to the daemon at `base`, an address of this machine.
pub async fn reached(base: &str) -> Result<Over, String> {
    let base: http::Uri = base.parse().map_err(|_| "that is no address")?;
    let (host, port) = base.host().zip(base.port_u16()).ok_or("it has no port")?;
    let stream = TcpStream::connect((host, port)).await;
    let stream = stream.map_err(|error| error.to_string())?;
    let _ = stream.set_nodelay(true);
    shaken(stream).await
}

impl Service<Request<tonic::body::Body>> for Over {
    type Response = Response<Incoming>;
    type Error = hyper::Error;
    type Future = BoxFuture<'static, Result<Self::Response, hyper::Error>>;

    fn poll_ready(&mut self, cx: &mut Context<'_>) -> Poll<Result<(), hyper::Error>> {
        self.0.poll_ready(cx)
    }

    fn call(&mut self, mut request: Request<tonic::body::Body>) -> Self::Future {
        // HTTP/2 names a host in every request; on a line there is only one.
        let path = request.uri().path_and_query().cloned();
        let named = path.and_then(|path| {
            let uri = http::Uri::builder().scheme("http").authority("cdeck");
            uri.path_and_query(path).build().ok()
        });
        if let Some(uri) = named {
            *request.uri_mut() = uri;
        }
        let request = request.map(|body| body.map_err(std::io::Error::other).boxed_unsync());
        Box::pin(self.0.send_request(request))
    }
}

/// Whether a request is a gRPC call.
#[must_use]
pub fn is_call(request: &Request<Incoming>) -> bool {
    let kind = request.headers().get(http::header::CONTENT_TYPE);
    kind.is_some_and(|kind| kind.as_bytes().starts_with(b"application/grpc"))
}

/// What `service` answers to a call.
pub async fn answered<S>(mut service: S, request: Request<Incoming>) -> Response<Body>
where
    S: Service<
            Request<Incoming>,
            Response = Response<tonic::body::Body>,
            Error = std::convert::Infallible,
        >,
{
    let Ok(answer) = service.call(request).await;
    answer.map(|body| body.map_err(std::io::Error::other).boxed_unsync())
}
