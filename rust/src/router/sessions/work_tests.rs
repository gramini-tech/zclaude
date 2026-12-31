use std::time::Duration;

use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};

use super::*;
use crate::model::env::Env;
use crate::model::paths::Home;
use crate::session::ids::OrderId;
use crate::session::log::{Writer, testkit::opened};
use crate::session::wired::{asked, outcome, outcome_of};
use crate::wire::made::Fed;

/// A lead and its child, each at the end of a stream.
struct Two {
    _dir: tempfile::TempDir,
    log: Writer,
    lead: End,
    child: End,
}

struct End {
    says: UnboundedSender<Result<Up, Status>>,
    hears: Pin<Box<dyn Stream<Item = Down> + Send>>,
}

impl End {
    fn of(sessions: &Arc<Sessions>, id: &str) -> Self {
        let (says, ups) = unbounded_channel();
        let ups: UnboundedReceiver<Result<Up, Status>> = ups;
        let ups = stream::unfold(ups, |mut ups| async { Some((ups.recv().await?, ups)) });
        let hears = sessions.attend(&id.into(), Box::pin(ups));
        Self {
            says,
            hears: Box::pin(hears),
        }
    }

    fn say(&self, is: up::Is) {
        self.says.send(Ok(Up { is: Some(is) })).unwrap();
    }

    async fn hear(&mut self) -> down::Is {
        let next = tokio::time::timeout(Duration::from_secs(5), self.hears.next());
        next.await.expect("it comes").unwrap().is.unwrap()
    }

    fn is_busy(&self, busy: bool) {
        self.say(up::Is::Fed(Fed {
            busy: Some(busy),
            ..Fed::default()
        }));
    }
}

impl Two {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::at(dir.path());
        drop(Writer::open(&home, opened("p")).unwrap());
        let mut child = opened("k");
        child.parent = Some("p".into());
        // As its worker has it.
        let log = Writer::open(&home, child).unwrap();
        let sessions = Arc::new(Sessions::new(
            home,
            Env::from_pairs([]),
            "key".into(),
            Box::new(|_, _| Box::pin(std::future::pending())),
            Box::new(|_| {}),
        ));
        Self {
            _dir: dir,
            log,
            lead: End::of(&sessions, "p"),
            child: End::of(&sessions, "k"),
        }
    }

    /// The lead orders it, and the child's worker takes it with `is_busy`.
    async fn takes(&mut self, what: &What, is_busy: bool) {
        let id = OrderId::from("o1");
        self.lead.say(up::Is::Order(asked(&"k".into(), &id, what)));
        let down::Is::Order(order) = self.child.hear().await else {
            panic!("an order")
        };
        let by = serde_json::to_value(wired::order_of(&order).unwrap().by).unwrap();
        assert_eq!(by["session"], "p", "the daemon says whose it is");
        self.child.is_busy(is_busy);
        let done = Done {
            since: self.log.last(),
            shown: vec![],
        };
        self.child.say(up::Is::Outcome(outcome("o1", &Ok(done))));
    }

    async fn came(&mut self) -> Result<Vec<Block>, Refused> {
        let down::Is::Outcome(outcome) = self.lead.hear().await else {
            panic!("an outcome")
        };
        outcome_of(&outcome).map(|done| done.shown)
    }
}

fn run() -> What {
    What::Run {
        command: "./build".into(),
    }
}

#[tokio::test]
async fn a_lead_hears_what_came_of_a_command_once_it_is_in_the_childs_log() {
    let mut two = Two::new();
    two.takes(&run(), true).await;
    let early = tokio::time::timeout(Duration::from_millis(100), two.came());
    assert!(early.await.is_err(), "it runs");
    let blocks = vec![Block::text("3 files")];
    let shown = Event::Shown {
        id: ItemId(format!("{LED}o1")),
        asked: "! ./build".into(),
        blocks: blocks.clone(),
    };
    two.log.append(shown).unwrap();
    two.child.say(up::Is::Fed(Fed {
        seq: two.log.last(),
        ..Fed::default()
    }));
    assert_eq!(two.came().await, Ok(blocks));
}

#[tokio::test]
async fn nobody_waits_for_a_command_whose_process_is_gone() {
    // The next worker of it says that it has nothing to do, or none comes.
    for is_back in [true, false] {
        let mut two = Two::new();
        two.takes(&run(), !is_back).await;
        if !is_back {
            two.child.says = unbounded_channel().0;
        }
        let why = two.came().await.unwrap_err().to_string();
        assert!(why.contains("not known"), "{why}");
    }
}

#[tokio::test]
async fn a_session_orders_its_own_children_and_no_other() {
    let mut two = Two::new();
    let stop = asked(&"p".into(), &OrderId::from("o1"), &What::Stop);
    two.child.say(up::Is::Order(stop));
    let down::Is::Outcome(refused) = two.child.hear().await else {
        panic!("an outcome")
    };
    let why = outcome_of(&refused).unwrap_err().to_string();
    assert!(why.contains("no child p"), "{why}");
}

#[test]
fn what_came_of_folding_is_a_new_window_or_that_it_stays() {
    let event = |seq, off| crate::session::event::Event {
        seq,
        at_ms: 0,
        ms: None,
        body: Event::Folding { off },
    };
    let came = |events: &[_]| came_of(events, ("o", &What::compact()), 1);
    assert_eq!(came(&[event(1, true)]), None, "one before it");
    assert_eq!(came(&[event(2, false)]), None);
    let stays = came(&[event(2, false), event(3, true)]);
    assert_eq!(stays.map(|shown| shown.len()), Some(1));
}
