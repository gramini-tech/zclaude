use std::convert::Infallible;

use hyper::service::service_fn;
use hyper_util::rt::TokioIo;
use tokio::net::TcpListener;
use tokio::sync::oneshot;
use tokio::task::JoinHandle;

use super::*;
use crate::terminal::testkit::{spawn_here, sudo_in};
use crate::wire::made::deck_client::DeckClient;
use crate::wire::made::{Keys, Size, View, typed};
use crate::wire::over::{self, reached};

const SOON: Duration = Duration::from_secs(10);

/// A daemon that knows nothing but terminals: who looks is let in at `/{id}`.
struct Daemon {
    all: Arc<Terminals>,
    at: String,
    ends: oneshot::Sender<()>,
    serves: JoinHandle<()>,
}

async fn answers(
    all: Arc<Terminals>,
    request: http::Request<Incoming>,
) -> Result<http::Response<Body>, Infallible> {
    let given = request.headers().get(http::header::AUTHORIZATION);
    let given = given.map(|given| {
        given
            .to_str()
            .unwrap()
            .trim_start_matches("Bearer ")
            .to_owned()
    });
    if request.uri().path().starts_with(HOLDERS) {
        let answer = answers_a_holder(&all, &given.unwrap(), request).await;
        return Ok(answer.unwrap());
    }
    // The test's client names its terminal in place of a ticket.
    Ok(looked_at(&all, &given.unwrap(), request).await)
}

fn terminals(spawn: Box<Spawn>) -> Arc<Terminals> {
    let tells: Box<Tells> = Box::new(|_| Box::pin(async {}));
    Terminals::new("key".to_owned(), spawn, Box::new(|_| ()), tells)
}

/// A daemon at `listener`, whose terminals have the `sudo` of `dir`.
fn daemon(listener: TcpListener, dir: &std::path::Path) -> Daemon {
    let at = format!("http://{}", listener.local_addr().unwrap());
    let spawn = spawn_here(at.clone(), sudo_in(dir));
    let all = terminals(spawn);
    let of = Arc::clone(&all);
    let (ends, mut ended) = oneshot::channel();
    let serves = tokio::spawn(async move {
        let mut lines = tokio::task::JoinSet::new();
        loop {
            let (stream, _) = tokio::select! {
                new = listener.accept() => new.unwrap(),
                _ = &mut ended => break,
            };
            let of = Arc::clone(&of);
            lines.spawn(async move {
                let service = service_fn(|request| answers(Arc::clone(&of), request));
                let line = over::server().serve_connection(TokioIo::new(stream), service);
                let _ = line.await;
            });
        }
        // While one of them is open, macOS gives the address to nobody else.
        lines.shutdown().await;
    });
    Daemon {
        all,
        at,
        ends,
        serves,
    }
}

async fn opens(all: &Arc<Terminals>) -> String {
    let given = Given {
        folder: "/".to_owned(),
        by: "a test".to_owned(),
        cols: 80,
        rows: 24,
        ..Given::default()
    };
    let row = all.open(given, None).await.unwrap();
    row["id"].as_str().unwrap().to_owned()
}

impl Daemon {
    /// It goes, with every line to it. Where it was.
    async fn stops(self) -> String {
        self.ends.send(()).unwrap();
        self.serves.await.unwrap();
        self.at.trim_start_matches("http://").to_owned()
    }

    /// Look at `id` from byte `after` on, and type `keys`, of which `at` bytes were typed before.
    async fn looks(&self, id: &str, after: u64, (at, keys): (u64, &str)) -> Streaming<Drawn> {
        let (says, said) = mpsc::unbounded_channel();
        let view = View {
            viewer: "p".to_owned(),
            after,
            size: Some(Size { cols: 80, rows: 24 }),
        };
        says.send(typed::Is::View(view)).unwrap();
        let typed = keys.to_owned().into();
        says.send(typed::Is::Keys(Keys { at, typed })).unwrap();
        let said = stream::unfold((said, says), |(mut said, says)| async {
            let is = said.recv().await;
            Some((Typed { is }, (said, says)))
        });
        let mut request = Request::new(said);
        let who = format!("Bearer {id}").parse().unwrap();
        request.metadata_mut().insert("authorization", who);
        let mut client = DeckClient::new(reached(&self.at).await.unwrap());
        client.terminal(request).await.unwrap().into_inner()
    }
}

/// Hear until `wanted` was drawn; the number of the byte after it.
async fn until(drawn: &mut Streaming<Drawn>, wanted: &str) -> u64 {
    let mut all = String::new();
    loop {
        let next = tokio::time::timeout(SOON, drawn.message()).await;
        let next = next
            .unwrap_or_else(|_| panic!("only {all}"))
            .unwrap()
            .unwrap();
        all.push_str(&String::from_utf8_lossy(&next.drawn));
        if all.contains(wanted) {
            return next.end;
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn what_runs_goes_on_while_the_daemon_is_replaced() {
    let dir = tempfile::tempdir().unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let first = daemon(listener, dir.path());
    let id = opens(&first.all).await;
    let script = "for n in 1 2 3 4; do sleep 0.3; echo \"step-$n\"; done; echo \"end-$?\"\n";
    let mut drawn = first.looks(&id, 0, (0, script)).await;
    let at = until(&mut drawn, "step-1").await;
    let at_the_same = first.stops().await;

    let listener = TcpListener::bind(at_the_same).await.unwrap();
    let second = daemon(listener, dir.path());
    let mut held = second.all.lines.held.subscribe();
    let back = held.wait_for(|held| held.contains_key(&id));
    drop(
        tokio::time::timeout(SOON, back)
            .await
            .expect("its holder dials again"),
    );
    // It has what it has, and what it typed is not typed again.
    let mut drawn = second.looks(&id, at, (0, script)).await;
    until(&mut drawn, "end-0").await;
    let typed = script.len() as u64;
    let mut drawn = second.looks(&id, 0, (typed, "exit 6\n")).await;
    let ended = async {
        loop {
            if let Some(code) = drawn.message().await.unwrap().unwrap().ended {
                return code;
            }
        }
    };
    assert_eq!(tokio::time::timeout(SOON, ended).await.unwrap(), 6);
    let gone = held.wait_for(std::collections::BTreeMap::is_empty);
    drop(
        tokio::time::timeout(SOON, gone)
            .await
            .expect("nothing is left of it"),
    );
    assert!(second.all.unlock(&id, "").await.is_err());
}

#[test]
fn a_ticket_is_for_one_terminal() {
    let all = terminals(spawn_here(String::new(), "/".into()));
    let right = ticket("key", "t1");
    assert_eq!(all.of_ticket(&right).as_deref(), Some("t1"));
    let others = [
        ticket("other key", "t1"),
        right.replace("t1", "t2"),
        right.replace("cdt_", "cdw_"),
        crate::session::worker::ticket("key", &"t1".into()),
        "cdt_t1.".to_owned(),
        String::new(),
    ];
    assert!(others.iter().all(|other| all.of_ticket(other).is_none()));
}
