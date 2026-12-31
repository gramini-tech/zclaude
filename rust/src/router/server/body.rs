//! The JSON that a call of the API carries.

use http::{Request, Response, StatusCode};
use http_body_util::{BodyExt as _, Limited};
use hyper::body::Incoming;
use serde_json::{Value, json};

use super::Body;
use crate::router::control::send;

/// The most that the daemon reads of one call.
const CAP: usize = 1 << 20;

/// The JSON a call carries (`Null` for none), or the response that refuses it.
pub(crate) async fn json_body(request: Request<Incoming>) -> Result<Value, Response<Body>> {
    json_within(request, CAP).await
}

/// The same for a body of up to `cap` bytes.
pub(crate) async fn json_within(
    request: Request<Incoming>,
    cap: usize,
) -> Result<Value, Response<Body>> {
    let refuse = |status, why: String| send(status, &json!({ "error": why }));
    let bytes = Limited::new(request.into_body(), cap).collect().await;
    let bytes = bytes.map_err(|_| {
        let why = "that is more than the daemon accepts in one call";
        refuse(StatusCode::PAYLOAD_TOO_LARGE, why.to_owned())
    })?;
    let bytes = bytes.to_bytes();
    if bytes.is_empty() {
        return Ok(Value::Null);
    }
    serde_json::from_slice(&bytes).map_err(|error| {
        let why = format!("the body is not JSON: {error}");
        refuse(StatusCode::BAD_REQUEST, why)
    })
}
