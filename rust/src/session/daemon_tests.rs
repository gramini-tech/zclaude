use std::convert::Infallible;
use std::pin::Pin;

use futures_util::StreamExt as _;
use hyper::service::service_fn;
use hyper_util::rt::TokioIo;
use serde_json::json;
use tokio::net::TcpListener;
use tonic::{Request, Response, Status, Streaming};

use super::*;
use crate::model::paths::Home;
use crate::session::block::Block;
use crate::session::event::{Author, Body};
use crate::session::ids::SessionId;
use crate::session::log::{Writer, testkit::opened};
use crate::session::order::What;
use crate::wire::made::team_server::{Team, TeamServer};
use crate::wire::made::{Children, Look};
use crate::wire::over::answered;

fn journal(home: &Home) -> Arc<Journal> {
    drop(Writer::open(home, opened("s")).unwrap());
    Arc::new(Journal::resume(home, &"s".into()).unwrap())
}

fn stop(id: &str) -> down::Is {
    let order = Order {
        id: id.into(),
        by: Author::Session {
            session: "p".into(),
        },
        what: What::Stop,
    };
    down::Is::Order(wired::order(&SessionId::from("s"), &order))
}

fn look(id: &str) -> up::Is {
    up::Is::Look(Look { id: id.into() })
}

async fn next(ups: &mut (impl Stream<Item = Up> + Unpin)) -> Option<up::Is> {
    let next = tokio::time::timeout(Duration::from_millis(200), ups.next());
    next.await.ok().flatten()?.is
}

#[tokio::test]
async fn an_order_that_comes_twice_is_done_once_and_answered_twice() {
    let dir = tempfile::tempdir().unwrap();
    let (daemon, mut orders) = Daemon::of(journal(&Home::at(dir.path())));
    let mut ups = Box::pin(daemon.heard_by_a_test().await);
    assert!(matches!(next(&mut ups).await, Some(up::Is::Fed(_))));

    daemon.told_by_a_test(stop("o1"));
    daemon.told_by_a_test(stop("o1"));
    assert_eq!(orders.try_recv().unwrap().id.as_str(), "o1");
    assert!(orders.try_recv().is_err(), "it is being done");
    let done = Ok(Done {
        since: 4,
        shown: vec![Block::text("ok")],
    });
    daemon.settled("o1", &done);
    daemon.told_by_a_test(stop("o1"));
    for time in ["done", "asked again"] {
        let Some(up::Is::Outcome(outcome)) = next(&mut ups).await else {
            panic!("{time}")
        };
        assert_eq!(wired::outcome_of(&outcome), done, "{time}");
    }
    assert!(orders.try_recv().is_err(), "it was done");

    // One that had no effect is tried anew.
    daemon.told_by_a_test(stop("o2"));
    assert!(orders.try_recv().is_ok());
    daemon.settled("o2", &Err(Refused::Over));
    daemon.told_by_a_test(stop("o2"));
    assert!(orders.try_recv().is_ok());
}

#[tokio::test]
async fn what_has_no_answer_is_asked_again_on_the_next_stream() {
    let dir = tempfile::tempdir().unwrap();
    let (daemon, _orders) = Daemon::of(journal(&Home::at(dir.path())));
    let mut asking = daemon.ask("l1".into(), look("l1"));
    drop(daemon.ask("l2".into(), look("l2")));
    for _ in 0..2 {
        let mut ups = Box::pin(daemon.heard_by_a_test().await);
        assert!(matches!(next(&mut ups).await, Some(up::Is::Fed(_))));
        assert_eq!(next(&mut ups).await, Some(look("l1")));
        assert_eq!(next(&mut ups).await, None, "nobody waits for the other");
    }
    let answer = down::Is::Children(Children {
        id: "l1".into(),
        children: vec![],
    });
    daemon.told_by_a_test(answer.clone());
    assert_eq!(asking.answer().await, Some(answer));
    let mut ups = Box::pin(daemon.heard_by_a_test().await);
    assert!(matches!(next(&mut ups).await, Some(up::Is::Fed(_))));
    assert_eq!(next(&mut ups).await, None);
}

/// A daemon that passes on what it hears, with who said it.
struct Fake(mpsc::UnboundedSender<(String, up::Is)>);

#[tonic::async_trait]
impl Team for Fake {
    type WorkStream = Pin<Box<dyn Stream<Item = Result<Down, Status>> + Send>>;

    async fn work(
        &self,
        request: Request<Streaming<Up>>,
    ) -> Result<Response<Self::WorkStream>, Status> {
        let ticket = request.metadata().get("authorization").unwrap();
        let ticket = ticket.to_str().unwrap().to_owned();
        let (mut ups, heard) = (request.into_inner(), self.0.clone());
        let downs = stream::once(async move {
            while let Some(Ok(up)) = ups.next().await {
                let _ = heard.send((ticket.clone(), up.is.unwrap()));
            }
            Err(Status::ok("it has left"))
        });
        // The answer begins at once, with an order.
        let first = Down {
            is: Some(stop("o1")),
        };
        let downs = stream::once(async { Ok(first) }).chain(downs);
        Ok(Response::new(Box::pin(downs)))
    }
}

/// Be the daemon at `listener` for one connection.
async fn is_there(listener: &TcpListener, to: &mpsc::UnboundedSender<(String, up::Is)>) {
    let (stream, _) = listener.accept().await.unwrap();
    let service = service_fn(|request| {
        let fake = Fake(to.clone());
        async move { Ok::<_, Infallible>(answered(TeamServer::new(fake), request).await) }
    });
    let _ = over::server()
        .serve_connection(TokioIo::new(stream), service)
        .await;
}

#[tokio::test]
async fn the_daemon_goes_and_comes_back_and_hears_how_things_stand() {
    let dir = tempfile::tempdir().unwrap();
    let journal = journal(&Home::at(dir.path()));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let at = format!("http://{}", listener.local_addr().unwrap());
    let dial = json!({ "daemon": at, "ticket": "cdw_s.x", "place": "headless" });
    let dial: Dial = serde_json::from_value(dial).unwrap();
    let (daemon, mut orders) = Daemon::of(Arc::clone(&journal));
    let staying = tokio::spawn(daemon.clone().stay(dial));
    let (to, mut heard) = mpsc::unbounded_channel();
    daemon.is_busy(true);
    for round in 1..=2 {
        let first = async {
            let (who, first) = heard.recv().await.unwrap();
            assert_eq!(who, "Bearer cdw_s.x");
            first
        };
        // It is gone as soon as it has heard the first word and its order has come.
        let first = tokio::select! {
            () = is_there(&listener, &to) => panic!("it stays"),
            first = async { let first = first.await; if round == 1 { orders.recv().await.unwrap(); } first } => first,
        };
        let up::Is::Fed(fed) = first else {
            panic!("round {round}")
        };
        assert_eq!((fed.busy, fed.seq), (Some(true), journal.now().seq));
        let told = json!({ "round": round });
        journal
            .append(Body::Told {
                key: "k".into(),
                value: told,
                text: String::new(),
                quoted: None,
            })
            .unwrap();
        while heard.try_recv().is_ok() {}
    }
    assert!(orders.try_recv().is_err(), "the same order again");
    // The line stays open until it has left.
    tokio::join!(is_there(&listener, &to), daemon.leave());
    staying.await.unwrap();
    let mut last = None;
    while let Ok((_, up::Is::Fed(fed))) = heard.try_recv() {
        last = Some(fed.seq);
    }
    assert_eq!(last, Some(journal.now().seq), "the last word reaches it");
}
