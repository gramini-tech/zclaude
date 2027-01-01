//! The end of a line that answers: each call goes to a service as the HTTP request that it is, and what
//! comes of it goes back piece by piece. So an answer that streams and a gRPC call, which speaks
//! both ways at once, cross a line as they are.

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use bytes::Bytes;
use futures_util::stream;
use http::{HeaderMap, HeaderName, HeaderValue, Method, Request, Response};
use http_body_util::{BodyExt as _, Empty, StreamBody};
use hyper::body::Incoming;
use hyper::client::conn::http2::SendRequest;
use tokio::sync::{Semaphore, mpsc};
use tokio::task::AbortHandle;

use super::frames::{Answer, Ask, Frame, Heads, PIECE, WINDOW, What};
use super::noise::{Line, Way};
use crate::wire::over::Body;

/// So many calls of one line at once. A page has a handful.
const MOST: usize = 256;
/// So many pieces wait to be said. A call that has more to say waits with them.
const WAITING: usize = 4;

/// Where frames go out. What lets the other end go on is said before any body.
#[derive(Clone)]
struct Says {
    first: mpsc::UnboundedSender<Frame>,
    then: mpsc::Sender<Frame>,
}

/// One call under way, as frames about it find it.
struct Open {
    /// Where its body goes, until that is over.
    body: Option<mpsc::UnboundedSender<Bytes>>,
    /// How much of the body came and was not used yet.
    unused: Arc<AtomicUsize>,
    /// How much of the answer may be said before the other end has used some.
    room: Arc<Semaphore>,
    task: AbortHandle,
}

type All = Arc<Mutex<HashMap<u32, Open>>>;

fn held(all: &All) -> MutexGuard<'_, HashMap<u32, Open>> {
    all.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The calls of one line. They end with it.
struct Calls {
    to: SendRequest<Body>,
    says: Says,
    open: All,
    last: u32,
}

impl Drop for Calls {
    fn drop(&mut self) {
        let mut open = held(&self.open);
        open.drain().for_each(|(_, call)| call.task.abort());
    }
}

fn heads_of(map: &HeaderMap) -> Heads {
    let said = map.iter().filter_map(|(name, value)| {
        let value = value.to_str().ok()?;
        Some((name.as_str().to_owned(), value.to_owned()))
    });
    said.collect()
}

fn as_request(ask: &Ask, body: Body) -> Option<Request<Body>> {
    let mut request = Request::new(body);
    *request.method_mut() = ask.method.parse::<Method>().ok()?;
    *request.uri_mut() = format!("http://cdeck{}", ask.path).parse().ok()?;
    for (name, value) in &ask.heads {
        let name: HeaderName = name.parse().ok()?;
        request
            .headers_mut()
            .insert(name, HeaderValue::from_str(value).ok()?);
    }
    Some(request)
}

fn no_body() -> Body {
    Empty::new().map_err(|never| match never {}).boxed_unsync()
}

/// What comes of a body, as the service reads it. Each piece that it takes makes room for more.
fn read_as_it_comes(
    pieces: mpsc::UnboundedReceiver<Bytes>,
    unused: Arc<AtomicUsize>,
    used: impl Fn(u32) + Send + 'static,
) -> Body {
    let pieces = stream::unfold((pieces, unused, used), |(mut pieces, unused, used)| async {
        let piece = pieces.recv().await?;
        unused.fetch_sub(piece.len(), Ordering::SeqCst);
        used(u32::try_from(piece.len()).unwrap_or(u32::MAX));
        let frame = Ok::<_, std::io::Error>(hyper::body::Frame::data(piece));
        Some((frame, (pieces, unused, used)))
    });
    StreamBody::new(pieces).boxed_unsync()
}

/// The answer to one call, said on the line.
struct Saying {
    stream: u32,
    says: Says,
    room: Arc<Semaphore>,
}

impl Saying {
    async fn say(&self, what: What) -> Option<()> {
        let stream = self.stream;
        self.says.then.send(Frame { stream, what }).await.ok()
    }

    async fn say_body(&self, mut body: Bytes) -> Option<()> {
        while !body.is_empty() {
            let piece = body.split_to(body.len().min(PIECE));
            let size = u32::try_from(piece.len()).ok()?;
            self.room.acquire_many(size).await.ok()?.forget();
            self.say(What::Body(piece)).await?;
        }
        Some(())
    }

    async fn say_all(&self, answer: Response<Incoming>) -> Option<()> {
        let (head, mut body) = answer.into_parts();
        let (status, heads) = (head.status.as_u16(), heads_of(&head.headers));
        self.say(What::Answer(Answer { status, heads })).await?;
        let mut after = Heads::new();
        while let Some(frame) = body.frame().await {
            match frame.ok()?.into_data() {
                Ok(data) => self.say_body(data).await?,
                Err(other) => after = heads_of(&other.into_trailers().unwrap_or_default()),
            }
        }
        self.say(What::End(after)).await
    }

    async fn answers(&self, mut to: SendRequest<Body>, request: Request<Body>) {
        let answer = to.send_request(request).await.ok();
        let said = match answer {
            Some(answer) => self.say_all(answer).await,
            None => None,
        };
        if said.is_none() {
            self.say(What::Cancel).await;
        }
    }
}

impl Calls {
    fn cancels(&self, stream: u32) -> Option<()> {
        let what = What::Cancel;
        self.says.first.send(Frame { stream, what }).ok()
    }

    /// The body of a call as the service reads it, and where its pieces go.
    fn body_that_comes(
        &self,
        stream: u32,
        unused: &Arc<AtomicUsize>,
    ) -> (Body, mpsc::UnboundedSender<Bytes>) {
        let (body, pieces) = mpsc::unbounded_channel();
        let first = self.says.first.clone();
        let used = move |count| {
            let what = What::More(count);
            // The line may have ended meanwhile.
            let _ = first.send(Frame { stream, what });
        };
        (read_as_it_comes(pieces, Arc::clone(unused), used), body)
    }

    /// A call begins. `None`: its number was used before, or the line is over.
    fn begins(&mut self, stream: u32, ask: &Ask) -> Option<()> {
        if stream <= self.last {
            return None;
        }
        self.last = stream;
        let unused = Arc::default();
        let (read, body) = ask
            .body
            .then(|| self.body_that_comes(stream, &unused))
            .unzip();
        let request = as_request(ask, read.unwrap_or_else(no_body));
        match request.filter(|_| held(&self.open).len() < MOST) {
            Some(request) => self.goes(stream, request, body, unused),
            None => self.cancels(stream)?,
        }
        Some(())
    }

    fn goes(
        &self,
        stream: u32,
        request: Request<Body>,
        body: Option<mpsc::UnboundedSender<Bytes>>,
        unused: Arc<AtomicUsize>,
    ) {
        let room = Arc::new(Semaphore::new(WINDOW));
        let saying = Saying {
            stream,
            says: self.says.clone(),
            room: Arc::clone(&room),
        };
        let (to, all) = (self.to.clone(), Arc::clone(&self.open));
        // It finds itself in the list however soon it is done.
        let mut open = held(&self.open);
        let task = tokio::spawn(async move {
            saying.answers(to, request).await;
            held(&all).remove(&stream);
        });
        let call = Open {
            body,
            unused,
            room,
            task: task.abort_handle(),
        };
        open.insert(stream, call);
        drop(open);
    }

    /// `None`: that is not said by an end that keeps to the rules, and the line ends.
    fn takes(&mut self, Frame { stream, what }: Frame) -> Option<()> {
        if let What::Ask(ask) = &what {
            return self.begins(stream, ask);
        }
        let mut open = held(&self.open);
        // What is said of a call that is over was on its way when it ended.
        let Some(call) = open.get_mut(&stream) else {
            return (stream <= self.last).then_some(());
        };
        match what {
            What::Body(piece) => {
                let unused = call.unused.fetch_add(piece.len(), Ordering::SeqCst) + piece.len();
                if let Some(body) = &call.body {
                    // Whoever answers may have read enough.
                    let _ = body.send(piece);
                }
                (unused <= WINDOW).then_some(())
            }
            What::End(_) => {
                call.body = None;
                Some(())
            }
            What::More(count) => {
                let count = usize::try_from(count).ok()?;
                let is_right = call.room.available_permits().checked_add(count)? <= WINDOW;
                is_right.then(|| call.room.add_permits(count))
            }
            What::Cancel => {
                let call = open.remove(&stream);
                call.inspect(|call| call.task.abort()).map(|_| ())
            }
            What::Ask(_) | What::Answer(_) => None,
        }
    }
}

/// Seal and say one frame after the other, the urgent ones first.
async fn say<F: Future<Output = bool>>(
    mut way: Way,
    mut first: mpsc::UnboundedReceiver<Frame>,
    mut then: mpsc::Receiver<Frame>,
    says: impl Fn(Bytes) -> F,
) {
    loop {
        let frame = tokio::select! {
            biased;
            Some(frame) = first.recv() => frame,
            Some(frame) = then.recv() => frame,
            else => return,
        };
        let Some(sealed) = way.seal(&frame.to_bytes()) else {
            return;
        };
        if !says(sealed.into()).await {
            return;
        }
    }
}

/// Answer what comes on `line` with what `to` answers, until the line ends or something comes that its
/// other end did not say. `hears`: the sealed messages that come; `says` sends one, and tells
/// whether anybody is there for it.
pub async fn answer<F: Future<Output = bool>>(
    line: Line,
    mut hears: mpsc::Receiver<Bytes>,
    says: impl Fn(Bytes) -> F,
    to: SendRequest<Body>,
) {
    let (first, firsts) = mpsc::unbounded_channel();
    let (then, thens) = mpsc::channel(WAITING);
    let Line {
        says: way,
        hears: mut from,
        ..
    } = line;
    let mut calls = Calls {
        to,
        says: Says { first, then },
        open: All::default(),
        last: 0,
    };
    let takes = async {
        while let Some(sealed) = hears.recv().await {
            let plain = from.open(sealed.into());
            let taken = plain.and_then(|plain| calls.takes(Frame::of(plain.into())?));
            if taken.is_none() {
                return;
            }
        }
    };
    tokio::select! {
        () = takes => {}
        () = say(way, firsts, thens, says) => {}
    }
}

#[cfg(test)]
#[path = "calls_tests.rs"]
mod tests;
