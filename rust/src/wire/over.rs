//! gRPC on a line of hyper's: a client on a [`SendRequest`], and a service's answer as one of the
//! daemon's own.

use std::task::{Context, Poll};

use bytes::Bytes;
use futures_util::future::BoxFuture;
use http::{Request, Response};
use http_body_util::BodyExt as _;
use http_body_util::combinators::UnsyncBoxBody;
use hyper::body::Incoming;
use hyper::client::conn::http2::SendRequest;
use tonic::codegen::Service;

/// The body of an answer, and of a request that is sent.
pub type Body = UnsyncBoxBody<Bytes, std::io::Error>;

/// The largest message; what is larger comes in pieces.
pub const MOST: usize = 16 << 20;

/// A line on which calls are made.
#[derive(Clone)]
pub struct Over(pub SendRequest<Body>);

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
