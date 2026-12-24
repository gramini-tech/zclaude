//! A translated provider's reply, made an Anthropic one: a streamed reply goes through the
//! driver's [`StreamTranslator`] chunk by chunk and closes with its `finish`; a whole reply goes
//! through [`Translator::response`] (or [`Translator::gathered`], where a provider streams to a
//! client that did not ask for it); an error body becomes the translator's Anthropic-shaped
//! error, the upstream's reason kept in its message.
//!
//! The attempt loop has already judged the reply (the driver's `classify` read the provider's
//! own error); this only reshapes what is going to the client. A stream that breaks or ends
//! without the provider's own end becomes an `error` event, since bytes have gone out and
//! nothing can be handed off.

use std::collections::VecDeque;

use bytes::Bytes;
use futures_util::{Stream, StreamExt};
use serde_json::Value;

use crate::providers::translate::stream_error;
use crate::providers::{Driver, StreamTranslator, Unsupported};
use crate::router::attempt::{EventStream, Upstream};

/// The reply as Anthropic's, or why it cannot be (a blocked or malformed answer: no byte has
/// gone to the client, so the next target may answer).
pub fn into_anthropic(
    driver: &dyn Driver,
    upstream: Upstream,
    session: &str,
) -> Result<Upstream, String> {
    let Some(translator) = driver.translator() else {
        return Ok(upstream);
    };
    match upstream {
        Upstream::Stream(response) => {
            let (status, headers) = (response.status(), response.headers().clone());
            Ok(Upstream::Events {
                status,
                headers,
                body: translating(response.bytes_stream(), translator.stream(session)),
            })
        }
        Upstream::Whole {
            status,
            headers,
            body,
        } if status.is_success() => {
            let events = is_event_stream(&headers);
            let gathered = events.then(|| translator.gathered(&body)).flatten();
            let message = if let Some(message) = gathered {
                message
            } else {
                let reply: Value = serde_json::from_slice(&body)
                    .map_err(|e| format!("the reply is not JSON: {e}"))?;
                translator.response(&reply, session)
            }
            .map_err(|Unsupported(why)| why)?;
            let mut headers = headers;
            headers.insert(
                http::header::CONTENT_TYPE,
                http::HeaderValue::from_static("application/json"),
            );
            Ok(Upstream::Whole {
                status,
                headers,
                body: Bytes::from(message.to_string()),
            })
        }
        Upstream::Whole {
            status,
            headers,
            body,
        } => Ok(Upstream::Whole {
            status,
            headers,
            body: Bytes::from(translator.error(status.as_u16(), &body).to_string()),
        }),
        events @ Upstream::Events { .. } => Ok(events),
    }
}

/// Whether a reply says it is an event stream.
pub(crate) fn is_event_stream(headers: &http::HeaderMap) -> bool {
    headers
        .get(http::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.contains("event-stream"))
}

struct State<S> {
    inner: S,
    translator: Box<dyn StreamTranslator>,
    queue: VecDeque<Bytes>,
    over: bool,
}

/// The provider's byte stream as Anthropic SSE events, never buffered beyond one chunk's
/// events.
fn translating<S>(inner: S, translator: Box<dyn StreamTranslator>) -> EventStream
where
    S: Stream<Item = reqwest::Result<Bytes>> + Send + Unpin + 'static,
{
    let state = State {
        inner,
        translator,
        queue: VecDeque::new(),
        over: false,
    };
    Box::pin(futures_util::stream::unfold(state, |mut st| async move {
        loop {
            if let Some(event) = st.queue.pop_front() {
                return Some((Ok(event), st));
            }
            if st.over {
                return None;
            }
            match st.inner.next().await {
                Some(Ok(chunk)) => st.queue.extend(st.translator.feed(&chunk)),
                Some(Err(error)) => {
                    st.over = true;
                    st.queue.push_back(stream_error(&Unsupported(format!(
                        "the provider's stream broke: {error}"
                    ))));
                }
                None => {
                    st.over = true;
                    match st.translator.finish() {
                        Ok(events) => st.queue.extend(events),
                        Err(failure) => st.queue.push_back(stream_error(&failure)),
                    }
                }
            }
        }
    }))
}
