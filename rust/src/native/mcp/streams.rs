//! The streams that stay open: over which a server of the oldest kind answers, and what one says
//! by itself.

use std::sync::Arc;
use std::time::{Duration, Instant};

use reqwest::Response;
use serde_json::Value;
use tokio::sync::oneshot;
use tokio::task::JoinSet;

use super::web::{EVENTS, Headers, Web, is_stream};
use super::{McpError, PROBE};

/// A stream that ended is opened again after this.
const AGAIN: Duration = Duration::from_secs(5);
/// One that lasts so long was a good one.
const LASTED: Duration = Duration::from_secs(60);
/// So many short ones in a row, and it is left.
const SHORT_MAX: usize = 3;

/// Open the stream over which a server of the oldest kind answers, and learn where it is
/// spoken to.
pub async fn open_door(web: &Arc<Web>, tasks: &mut JoinSet<()>) -> Result<(), McpError> {
    let response = stream(web, None).await?;
    let (told, door) = oneshot::channel();
    let own = Arc::clone(web);
    tasks.spawn(async move {
        let _ = heard(&own, response, Some(told)).await;
        own.inbox.close();
    });
    let door = tokio::time::timeout(PROBE, door).await;
    let door = door
        .ok()
        .and_then(Result::ok)
        .ok_or(McpError::Silent(PROBE.as_secs()))?;
    web.place.moves(&door)
}

/// Read such a stream to its end.
async fn heard(
    web: &Web,
    response: Response,
    door: Option<oneshot::Sender<String>>,
) -> Result<(), McpError> {
    let ended = web.read(response, None, door).await;
    tracing::debug!(server = web.name, ?ended, "a server's stream is over");
    ended
}

/// A stream that stays open: what the server says by itself, or the answer to `asks`.
async fn stream(web: &Web, asks: Option<&(Value, Headers)>) -> Result<Response, McpError> {
    let none = Headers::new();
    let ask = || match asks {
        Some((message, _)) => web.posts(&web.place.url, message),
        None => web.client.get(&web.place.url).header("accept", EVENTS),
    };
    let response = web
        .sent(&ask, asks.map_or(&none, |(_, headers)| headers))
        .await?;
    if response.status().is_success() && is_stream(&response) {
        return Ok(response);
    }
    Err(McpError::Http {
        status: response.status().as_u16(),
        said: "it has no such stream".to_owned(),
    })
}

/// Listen to what the server says by itself, for as long as this runs.
pub async fn listen(web: Arc<Web>, asks: Option<(Value, Headers)>) {
    let mut short = 0;
    while short < SHORT_MAX {
        let began = Instant::now();
        let ended = match stream(&web, asks.as_ref()).await {
            Ok(response) => heard(&web, response, None).await,
            Err(McpError::Http { .. } | McpError::SignIn) => return,
            Err(error) => Err(error),
        };
        if let Err(error) = ended {
            tracing::debug!(server = web.name, %error, "listening again in a moment");
        }
        short = if began.elapsed() < LASTED {
            short + 1
        } else {
            0
        };
        tokio::time::sleep(AGAIN).await;
        // It may have said something meanwhile.
        web.inbox.changed.notify_one();
    }
}
