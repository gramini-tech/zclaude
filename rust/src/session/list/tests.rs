use std::collections::BTreeMap;

use serde_json::json;

use super::change::tests::each;
use super::*;
use crate::model::effort::Effort;
use crate::model::kinds::Kind;
use crate::session::block::Block;
use crate::session::event::{Author, Body, Event, Level};
use crate::session::event::{Listed, TurnEnd};
use crate::session::ids::CallId;
use crate::session::log::testkit::opened;
use crate::session::reading::Glance;

const MIN: u64 = 60_000;
const START: u64 = 1_000_000;

/// A session's log as it is told, with the time of each event.
struct Story {
    events: Vec<Event>,
    now: u64,
}

fn me() -> Author {
    Author::Owner { at: "deck".into() }
}

fn child(name: &str) -> Author {
    Author::Session {
        session: name.into(),
    }
}

impl Story {
    /// A session that a person has just said something to; `parent`: one that another has started.
    fn new(parent: Option<&str>) -> Self {
        let mut opened = opened("s");
        opened.parent = parent.map(Into::into);
        let mut story = Self {
            events: vec![],
            now: START,
        };
        story.push(Body::Opened(opened));
        let by = parent.map_or_else(me, child);
        story.said("s1", by);
        story
    }

    fn push(&mut self, body: Body) {
        self.events.push(Event {
            seq: self.events.len() as u64 + 1,
            at_ms: self.now,
            ms: None,
            body,
        });
    }

    fn said(&mut self, id: &str, by: Author) {
        let content = vec![Block::text("go")];
        self.push(Body::Said {
            id: id.into(),
            by,
            content,
        });
    }

    fn ends(&mut self, said: &str) {
        self.push(Body::Ended {
            said: vec![said.into()],
            how: TurnEnd::Done,
        });
    }

    fn say(&mut self, item: &str, change: ListChange) {
        self.push(Body::listed(item, change));
    }

    fn say_by(&mut self, by: Author, item: &str, change: ListChange) {
        self.push(Body::Listed(Listed {
            item: item.into(),
            change,
            by: Some(by),
            heard: None,
        }));
    }

    /// The child `id` has said this of its own, as its log had it at `heard`.
    fn hears(&mut self, id: &str, heard: u64, item: &str, change: ListChange) {
        self.push(Body::Listed(Listed {
            item: item.into(),
            change,
            by: Some(child(id)),
            heard: Some(heard),
        }));
    }

    fn starts(&mut self, id: &str) {
        self.push(Body::Told {
            key: format!("child.{id}"),
            value: json!({ "outcome": "a part", "paths": ["src"] }),
            text: String::new(),
            quoted: None,
        });
    }

    fn see<T>(&self, look: impl FnOnce(&Moment<'_>, &List) -> T) -> T {
        let glance = Glance::of(&self.events);
        look(&glance.list().at(self.now), glance.list())
    }

    fn word(&self, item: &str) -> &'static str {
        self.see(|moment, list| moment.state(list.get(&item.into()).unwrap()).word())
    }

    fn queue(&self) -> Vec<String> {
        self.see(|moment, _| {
            moment
                .queue()
                .iter()
                .map(|item| item.id.0.clone())
                .collect()
        })
    }

    fn rank(&self, item: &str) -> u8 {
        self.see(|moment, list| moment.rank(list.get(&item.into()).unwrap()).number())
    }

    fn decides(&self) -> Vec<(String, &'static str)> {
        self.see(|moment, _| {
            let all = moment.to_decide().into_iter();
            all.map(|(item, state)| (item.id.0.clone(), state.word()))
                .collect()
        })
    }
}

fn ranked(rank: u64) -> Added {
    Added {
        rank: Rank::of(rank).unwrap(),
        ..Added::new(format!("rank {rank}"))
    }
}

fn needing(rank: u64, needs: &[&str]) -> Added {
    Added {
        needs: needs.iter().map(|id| (*id).into()).collect(),
        ..ranked(rank)
    }
}

fn add(added: Added) -> ListChange {
    ListChange::Add(added)
}

fn done() -> ListChange {
    ListChange::done(CallId("c".into()), Level::Checked)
}

fn verified() -> ListChange {
    ListChange::Verify {
        ok: true,
        by: How::Look,
        shown: "seen".into(),
    }
}

fn within(min: u32) -> ListChange {
    ListChange::Set(Changed {
        within_min: Some(min),
        ..Changed::default()
    })
}

#[test]
fn the_most_urgent_is_first_and_what_was_begun_is_finished_before_another() {
    let mut story = Story::new(None);
    for (id, rank) in [("i1", 5), ("i2", 3), ("i3", 3), ("i10", 3)] {
        story.now += 1;
        story.say(id, add(ranked(rank)));
    }
    assert_eq!(story.queue(), ["i2", "i3", "i10", "i1"]);
    story.say("i1", ListChange::Start);
    assert_eq!(story.queue()[0], "i1");
    story.say("i11", add(ranked(0)));
    assert_eq!(story.queue(), ["i11"], "everything else waits for it");
    assert_eq!(story.word("i1"), "blocked");
    story.say("i11", ListChange::Start);
    story.say("i11", done());
    assert_eq!(
        story.queue(),
        Vec::<String>::new(),
        "it is not verified yet"
    );
    story.say("i11", verified());
    assert_eq!(story.queue()[0], "i1");
}

#[test]
fn waiting_moves_an_item_up_only_while_it_could_be_begun_and_somebody_works() {
    let mut story = Story::new(None);
    story.say("i1", add(ranked(9)));
    story.say("i2", add(ranked(4)));
    story.say("i3", add(needing(9, &["i2"])));
    story.now += 45 * MIN;
    assert_eq!(
        (story.rank("i1"), story.rank("i2"), story.rank("i3")),
        (6, 1, 9)
    );
    story.ends("s1");
    story.now += 10 * 60 * MIN;
    assert_eq!(story.rank("i1"), 6, "a night is no working time");
    story.said("s2", me());
    story.now += 200 * MIN;
    assert_eq!(story.rank("i1"), 1, "and it is never urgent by that");
}

#[test]
fn what_something_urgent_needs_is_as_urgent() {
    let mut story = Story::new(None);
    story.say("i1", add(ranked(9)));
    story.say("i2", add(needing(7, &["i1"])));
    story.say("i3", add(ranked(2)));
    story.say("i4", add(needing(1, &["i2"])));
    assert_eq!((story.rank("i1"), story.queue()[0].as_str()), (1, "i1"));
    let urgent = Changed {
        rank: Some(Rank::URGENT),
        ..Changed::default()
    };
    story.say("i4", ListChange::Set(urgent));
    assert_eq!(
        story.queue(),
        ["i1"],
        "it does not wait for what it stopped"
    );
}

#[test]
fn nothing_may_wait_for_itself() {
    let mut story = Story::new(None);
    story.say("i1", add(ranked(5)));
    story.say("i2", add(needing(5, &["i1"])));
    story.say("i3", add(needing(5, &["i2"])));
    let needs = |ids: &[&str]| {
        ListChange::Set(Changed {
            needs: Some(ids.iter().map(|id| (*id).into()).collect()),
            ..Changed::default()
        })
    };
    let why = |story: &Story, item: &str, change: &ListChange| {
        let why = story.see(|_, list| list.may(&item.into(), change, None));
        why.map_err(|why| why.to_string())
    };
    for (item, other) in [("i1", "i1"), ("i1", "i3")] {
        let said = why(&story, item, &needs(&[other])).unwrap_err();
        assert!(said.contains("nobody could begin"), "{said}");
    }
    let said = why(&story, "i1", &needs(&["i3"])).unwrap_err();
    assert_eq!(
        said,
        "i1 needs i3, which needs i2, which needs i1: nobody could begin"
    );
    assert_eq!(why(&story, "i3", &needs(&["i1"])), Ok(()));
    assert_eq!(
        why(&story, "i3", &needs(&["i9"])),
        Err("there is no i9".into())
    );
    // Also over two children.
    story.starts("k");
    story.starts("l");
    story.hears("k", 3, "a/i1", add(needing(5, &["b/i1"])));
    story.hears("l", 3, "b/i1", add(ranked(5)));
    assert!(why(&story, "b/i1", &needs(&["a/i1"])).is_err());
}

#[test]
fn an_item_is_late_by_its_own_working_time() {
    let mut story = Story::new(None);
    story.say("i1", add(ranked(5)));
    story.say("i1", within(10));
    story.now += 60 * MIN;
    story.say("i1", ListChange::Start);
    story.now += 9 * MIN;
    assert_eq!(story.word("i1"), "in progress");
    assert_eq!(
        story.see(|moment, _| moment.due_ms()),
        Some(story.now + MIN)
    );
    // The machine was away for all but a minute of that.
    story.now += 101 * MIN;
    story.push(Body::Told {
        key: AWAY.to_owned(),
        value: json!(100 * MIN),
        text: String::new(),
        quoted: None,
    });
    assert_eq!(story.word("i1"), "timed out");
    let late = |story: &Story| story.see(|moment, _| moment.late().map(|(_, spent)| spent / MIN));
    assert_eq!(late(&story), Some(10));
    let spent_ms = 10 * MIN;
    let notice = ListChange::Noticed(Notice::Late { spent_ms });
    story.say_by(Author::Harness, "i1", notice);
    assert_eq!(late(&story), None, "said once");
    story.now += 10 * MIN;
    assert_eq!(late(&story), Some(20), "and again when it has doubled");
    story.say("i1", within(60));
    assert_eq!(story.word("i1"), "in progress");
    // What was given up and begun again starts with a new clock, and keeps the sum.
    story.say(
        "i1",
        ListChange::Fail {
            why: Failure::Crashed,
        },
    );
    story.say("i1", ListChange::Start);
    story.now += MIN;
    let (tried, spent) = story.see(|moment, list| {
        let item = list.get(&"i1".into()).unwrap();
        (moment.tried_ms(item) / MIN, moment.spent_ms(item) / MIN)
    });
    assert_eq!((tried, spent), (1, 21));
}

#[test]
fn a_blocked_item_takes_no_time_and_a_clock_that_was_put_back_neither() {
    let mut story = Story::new(None);
    story.say("i1", add(ranked(5)));
    story.say("i1", ListChange::Start);
    let hold = |why: &str, until_ms| {
        ListChange::Set(Changed {
            hold: Some(Hold {
                why: why.into(),
                until_ms,
            }),
            ..Changed::default()
        })
    };
    story.now += MIN;
    let until = story.now + 50 * MIN;
    story.say("i1", hold("no account has room", Some(until)));
    assert_eq!(story.word("i1"), "blocked");
    assert_eq!(
        story.see(|moment, _| (moment.due_ms(), moment.waits())),
        (Some(until), true)
    );
    story.now = until;
    assert_eq!(story.word("i1"), "in progress", "by the time alone");
    story.say("i1", hold("", None));
    let spent = |story: &Story| {
        story.see(|moment, list| moment.spent_ms(list.get(&"i1".into()).unwrap()) / MIN)
    };
    assert_eq!(spent(&story), 1);
    story.now -= 30 * MIN;
    story.say("i2", add(ranked(5)));
    assert_eq!(spent(&story), 1);
}

#[test]
fn a_question_stops_its_item_and_nothing_else() {
    let mut story = Story::new(None);
    story.say("i1", add(ranked(1)));
    story.say("i2", add(ranked(5)));
    let ask = json!({
        "id": "a1", "from": "s", "title": "Which key?", "want": { "kind": "text" },
        "undoable": false, "stops": { "item": "i1" }
    });
    story.push(Body::Asked(serde_json::from_value(ask).unwrap()));
    assert_eq!(
        (story.word("i1"), story.queue()),
        ("blocked", vec!["i2".to_owned()])
    );
    story.push(Body::Answered {
        ask: "a1".into(),
        by: me(),
        value: json!("yes"),
        assumed: false,
    });
    assert_eq!(story.queue()[0], "i1");
}

#[test]
fn something_urgent_of_the_lead_stops_everybody_and_of_a_child_only_itself() {
    let mut story = Story::new(None);
    story.starts("k");
    story.starts("l");
    for (id, item) in [("k", "a/i1"), ("l", "b/i1")] {
        story.hears(id, 3, item, add(ranked(5)));
        story.hears(id, 4, item, ListChange::Start);
    }
    story.hears("k", 5, "a/i2", add(ranked(0)));
    assert_eq!(
        (story.word("a/i1"), story.word("b/i1")),
        ("blocked", "in progress")
    );
    assert_eq!(
        story.decides(),
        [("a/i2".to_owned(), "new")],
        "does it hold for all?"
    );
    story.say("i1", add(ranked(0)));
    assert_eq!(
        (story.word("b/i1"), story.queue()),
        ("blocked", vec!["i1".to_owned()])
    );
    story.say(
        "i1",
        ListChange::Cancel {
            why: "not so".into(),
        },
    );
    assert_eq!(story.word("b/i1"), "in progress");
}

#[test]
fn an_item_that_a_child_left_is_nobodys_until_somebody_goes_on_with_it() {
    let mut story = Story::new(None);
    story.starts("k");
    story.hears("k", 3, "a/i1", add(ranked(5)));
    story.hears("k", 4, "a/i1", ListChange::Start);
    story.say("i1", add(needing(5, &["a/i1"])));
    assert!(story.see(|moment, _| moment.waits()));
    story.said("k#9", child("k"));
    assert_eq!(story.word("a/i1"), "orphaned");
    assert_eq!(story.decides(), [("a/i1".to_owned(), "orphaned")]);
    let next = Added {
        from: Some("a/i1".into()),
        ..ranked(5)
    };
    story.say("i2", add(next));
    story.hears("k", 5, "a/i1", ListChange::Give { to: LEAD.into() });
    assert_eq!(
        (story.word("a/i1"), story.queue()),
        ("reassigned", vec!["i2".to_owned()])
    );
    assert_eq!(story.see(|_, list| list.hands(&"i2".into())), 1);
    // What the one before says of it now changes nothing.
    story.say("i2", ListChange::Start);
    story.say("i2", done());
    assert_eq!(story.word("i1"), "blocked");
    story.say("i2", verified());
    assert_eq!(
        story.word("i1"),
        "new",
        "whoever went on with it stands for it"
    );
}

#[test]
fn a_child_that_has_answered_waits_for_the_lead_and_not_the_other_way_round() {
    let mut story = Story::new(None);
    story.starts("k");
    let look = |check| Added::new("read it").of(Kind::Research).shown_by(check);
    story.hears("k", 3, "a/i1", add(look(How::Look)));
    story.hears("k", 4, "a/i1", done());
    story.hears("k", 5, "a/i2", add(look(How::Run("make".into()))));
    story.hears("k", 6, "a/i2", done());
    assert_eq!(
        story.decides(),
        [("a/i1".to_owned(), "complete")],
        "its command is no look"
    );
    story.hears("k", 7, "a/i3", add(needing(5, &["i7"])));
    story.hears("k", 8, "a/i4", add(ranked(5)));
    story.hears(
        "k",
        9,
        "a/i4",
        ListChange::Fail {
            why: Failure::Cannot("no key".into()),
        },
    );
    let all = story.decides();
    assert!(all.contains(&("a/i4".to_owned(), "errored")), "{all:?}");
    // A child decides none of that: whoever leads is told.
    let mut story = Story::new(Some("p"));
    story.say("i1", add(ranked(5)));
    story.say(
        "i1",
        ListChange::Fail {
            why: Failure::Crashed,
        },
    );
    assert_eq!(story.decides(), []);
}

#[test]
fn what_needs_a_cancelled_item_is_told_and_not_cancelled_too() {
    let mut story = Story::new(None);
    story.say("i1", add(ranked(5)));
    story.say("i2", add(needing(5, &["i1"])));
    story.say("i1", ListChange::Cancel { why: "no".into() });
    assert_eq!(story.word("i2"), "blocked");
    assert_eq!(story.decides(), [("i2".to_owned(), "blocked")]);
    assert!(!story.see(|moment, _| moment.waits()));
}

#[test]
fn a_silent_child_is_idle_until_it_moves() {
    let mut story = Story::new(None);
    story.starts("k");
    story.hears("k", 3, "a/i1", add(ranked(5)));
    story.hears("k", 4, "a/i1", ListChange::Start);
    let since_ms = story.now;
    story.now += 12 * MIN;
    let idle = ListChange::Noticed(Notice::Idle { since_ms });
    story.say_by(Author::Harness, "a/i1", idle);
    let since = story.see(|moment, list| moment.since_ms(list.get(&"a/i1".into()).unwrap()));
    assert_eq!((story.word("a/i1"), since), ("idle", since_ms));
    story.hears("k", 5, "a/i2", add(ranked(5)));
    assert_eq!(story.word("a/i1"), "in progress");
}

#[test]
fn a_child_that_never_began_is_idle_too() {
    let mut story = Story::new(None);
    story.starts("k");
    story.hears("k", 3, "a/i1", add(ranked(5)));
    let since_ms = story.now;
    story.now += 12 * MIN;
    let idle = ListChange::Noticed(Notice::Idle { since_ms });
    story.say_by(Author::Harness, "a/i1", idle);
    assert_eq!(story.word("a/i1"), "idle");
    assert_eq!(story.decides(), [("a/i1".to_owned(), "idle")]);
    story.hears("k", 4, "a/i1", ListChange::Start);
    assert_eq!(story.word("a/i1"), "in progress");
}

/// Which item of the child `k` is named when it has been silent.
fn idles_at(story: &Story) -> Option<String> {
    let owner = Owner::Child("k".into());
    story.see(|moment, _| moment.idles_at(&owner).map(|item| item.id.0.clone()))
}

#[test]
fn a_child_that_waits_for_what_nobody_works_at_is_idle() {
    let mut story = Story::new(None);
    story.starts("k");
    story.say("i1", add(ranked(5)));
    story.hears("k", 3, "a/i1", add(needing(5, &["i1"])));
    assert_eq!(idles_at(&story), None, "the lead gets to i1");
    let hold = Some(Hold {
        why: "waits for the user".into(),
        until_ms: None,
    });
    story.say(
        "i1",
        ListChange::Set(Changed {
            hold,
            ..Changed::default()
        }),
    );
    assert_eq!(idles_at(&story).as_deref(), Some("a/i1"));
    let since_ms = story.now;
    let idle = ListChange::Noticed(Notice::Idle { since_ms });
    story.say_by(Author::Harness, "a/i1", idle);
    assert_eq!(story.decides(), [("a/i1".to_owned(), "idle")]);
    let line = story.see(|moment, list| moment.line(list.get(&"a/i1".into()).unwrap()));
    assert!(line.contains("idle") && line.contains("needs i1"), "{line}");
    story.hears("k", 4, "a/i2", add(needing(5, &["i1"])));
    let idle = ListChange::Noticed(Notice::Idle { since_ms });
    story.say_by(Author::Harness, "a/i1", idle);
    assert_eq!(idles_at(&story), None, "one of its items was named");
}

#[test]
fn an_older_log_reads_as_verified_and_cancelled() {
    let mut story = Story::new(None);
    story.say("i1", add(ranked(5)));
    story.say("i2", add(ranked(5)));
    let evidence = CallId("c".into());
    story.say(
        "i1",
        ListChange::Close {
            evidence,
            level: Level::Ran,
        },
    );
    story.say(
        "i2",
        ListChange::Cancel {
            why: "leave it".into(),
        },
    );
    assert_eq!(
        (story.word("i1"), story.word("i2")),
        ("verified", "cancelled")
    );
}

#[test]
fn an_item_is_told_in_a_line_and_its_life_with_who_and_when() {
    let mut story = Story::new(None);
    story.starts("k");
    story.say_by(me(), "i1", add(ranked(3)));
    story.say("i1", within(15));
    story.say("i1", ListChange::Start);
    story.now += 6 * MIN;
    let line = |story: &Story, id: &str| {
        story.see(|moment, list| moment.line(list.get(&id.into()).unwrap()))
    };
    assert_eq!(
        line(&story, "i1"),
        "i1 (3) rank 3: in progress, 6 of 15 min"
    );
    story.say("i1", done());
    story.say_by(Author::Harness, "i1", verified());
    assert_eq!(line(&story, "i1"), "i1 (3) rank 3: verified (seen)");
    story.hears("k", 3, "a/i1", add(needing(5, &["i9"])));
    assert_eq!(line(&story, "a/i1"), "a/i1 (5) rank 5: blocked (needs i9)");
    let events: Vec<&Event> = story.events.iter().collect();
    let steps = history(&events, &"i1".into());
    let steps: Vec<(u64, &str, &str)> = steps
        .iter()
        .map(|step| {
            (
                (step.at_ms - START) / MIN,
                step.by.as_str(),
                step.said.as_str(),
            )
        })
        .collect();
    assert_eq!(
        steps,
        [
            (0, "you", "listed i1: rank 3"),
            (0, "the lead", "i1 has 15 min"),
            (0, "the lead", "begun i1: rank 3"),
            (6, "the lead", "complete i1: rank 3"),
            (6, "cdeck", "verified i1: rank 3 (seen)"),
        ]
    );
    assert_eq!(history(&events, &"a/i1".into())[0].by, "a");
}

/// A generator whose numbers are the same each time.
struct Dice(u64);

impl Dice {
    fn roll(&mut self, sides: usize) -> usize {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        usize::try_from(self.0 >> 33).unwrap() % sides
    }
}

#[test]
fn whatever_is_said_in_whatever_order_only_the_table_moves_an_item() {
    let mut dice = Dice(7);
    for _ in 0..200 {
        let mut story = Story::new(None);
        for id in ["i1", "i2", "i3"] {
            story.say(id, add(ranked(5)));
        }
        for _ in 0..30 {
            let item: ItemId = format!("i{}", dice.roll(3) + 1).as_str().into();
            let mut all = each();
            let (_, change) = all.swap_remove(dice.roll(10));
            let by = [None, Some(me()), Some(Author::Harness)][dice.roll(3)].clone();
            let stage = |story: &Story| story.see(|_, list| list.get(&item).unwrap().stage);
            let (before, may) = (
                stage(&story),
                story.see(|_, list| list.may(&item, &change, by.as_ref())),
            );
            let want = before.after(&change);
            story.push(Body::Listed(Listed {
                item: item.clone(),
                change,
                by,
                heard: None,
            }));
            assert_eq!(stage(&story), want.unwrap_or(before));
            assert!(may.is_err() || want.is_some());
        }
    }
}

fn rewritten(text: &str) -> ListChange {
    ListChange::Set(Changed {
        text: Some(text.into()),
        ..Changed::default()
    })
}

fn placed(before: &str) -> ListChange {
    ListChange::Set(Changed {
        before: Some(before.to_owned().into()),
        ..Changed::default()
    })
}

#[test]
fn an_item_goes_where_somebody_puts_it_and_waiting_does_not_part_it_from_there() {
    let mut story = Story::new(None);
    for (id, rank) in [("i1", 3), ("i2", 3), ("i3", 5), ("i4", 7)] {
        story.now += 1;
        story.say(id, add(ranked(rank)));
    }
    story.now += 16 * 60_000;
    story.say_by(me(), "i4", placed("i2"));
    assert_eq!(story.queue(), ["i1", "i4", "i2", "i3"]);
    story.say_by(me(), "i3", placed("i2"));
    assert_eq!(story.queue(), ["i1", "i4", "i3", "i2"]);
    story.say_by(me(), "i1", placed("last"));
    assert_eq!(story.queue(), ["i4", "i3", "i2", "i1"]);
    for _ in 0..6 {
        story.now += 7 * 60_000;
        assert_eq!(story.queue(), ["i4", "i3", "i2", "i1"]);
    }
    story.say("i5", add(ranked(0)));
    story.say("i5", ListChange::Cancel { why: "no".into() });
    story.say_by(
        me(),
        "i2",
        ListChange::Set(Changed {
            rank: Rank::of(0),
            ..Changed::default()
        }),
    );
    let refused = |item: &str, before: &str| {
        story.see(|_, list| {
            let refused = list.may(&item.into(), &placed(before), Some(&me()));
            refused.unwrap_err().to_string()
        })
    };
    assert!(refused("i1", "i2").contains("urgent"));
    assert!(refused("i1", "i1").contains("itself"));
    assert!(refused("i1", "i5").contains("over"));
    assert!(refused("i1", "i9").contains("no i9"));
}

#[test]
fn what_others_wait_for_counts_for_the_one_that_is_put_before_it() {
    let mut story = Story::new(None);
    for (id, rank, needs) in [
        ("i1", 4, &[][..]),
        ("i2", 4, &[]),
        ("i3", 2, &["i2"]),
        ("i4", 5, &[]),
    ] {
        story.now += 1;
        story.say(id, add(needing(rank, needs)));
    }
    assert_eq!(story.queue(), ["i2", "i1", "i4"]);
    story.say_by(me(), "i4", placed("i2"));
    assert_eq!(story.queue(), ["i4", "i2", "i1"]);
    assert_eq!(story.rank("i4"), 2);
}

#[test]
fn words_change_until_somebody_works_on_them() {
    let mut story = Story::new(None);
    story.say("i1", add(ranked(5)));
    story.say_by(me(), "i1", rewritten("sort the table"));
    let text = story.see(|moment, _| moment.rows()[0].text.clone());
    assert_eq!(text, "sort the table");
    let last = history(&story.events.iter().collect::<Vec<_>>(), &"i1".into());
    assert_eq!(last.last().unwrap().said, "i1 is now: sort the table");
    story.say("i1", ListChange::Start);
    for change in [rewritten("sort it twice"), rewritten(" ")] {
        let may = story.see(|_, list| list.may(&"i1".into(), &change, Some(&me())));
        assert!(may.is_err(), "{change:?}");
    }
}

#[test]
fn a_thousand_items_are_ordered_at_once() {
    let mut story = Story::new(None);
    for n in 1..=1000_u64 {
        let needs: Vec<String> = (1..=3)
            .filter(|by| n > by * 7)
            .map(|by| format!("i{}", n - by * 7))
            .collect();
        let needs: Vec<&str> = needs.iter().map(String::as_str).collect();
        story.say(&format!("i{n}"), add(needing(n % 9 + 1, &needs)));
    }
    let glance = Glance::of(&story.events);
    let began = std::time::Instant::now();
    let rows = glance.list().at(story.now).rows();
    let took = began.elapsed();
    assert_eq!(rows.len(), 1000);
    // 2 ms in a release build; this one has its checks on, and the machine other work.
    assert!(took < std::time::Duration::from_millis(250), "{took:?}");
}

/// The rows of the table that follows `heading` in the page about the list, the first left out.
fn table(heading: &str) -> Vec<Vec<String>> {
    let page = include_str!("../../../../docs/tasks.md");
    let (_, rest) = page.split_once(&format!("\n{heading}\n")).unwrap();
    let lines = rest.lines().skip_while(|line| !line.starts_with('|'));
    let rows = lines.take_while(|line| line.starts_with('|')).skip(2);
    rows.map(|row| {
        let cells = row.trim_matches('|').split('|');
        cells
            .map(|cell| cell.trim().trim_matches('`').to_owned())
            .collect()
    })
    .collect()
}

/// Every change, and those that one party may say and another may not.
fn sayable() -> BTreeMap<&'static str, ListChange> {
    let mut changes: BTreeMap<_, _> = each().into_iter().collect();
    let harder = |more: Option<&str>| {
        ListChange::Set(Changed {
            effort: Some(Effort::High),
            more: more.map(str::to_owned),
            ..Changed::default()
        })
    };
    changes.insert("set effort", harder(None));
    changes.insert("more", harder(Some("two grammars")));
    let anew = Changed {
        attempt: Some(2),
        ..Changed::default()
    };
    changes.insert("begin anew", ListChange::Set(anew));
    changes.insert("rewrite", rewritten("another"));
    changes.insert("place", placed("last"));
    changes
}

#[test]
fn the_page_about_the_list_says_what_the_code_does() {
    let yes = |is: bool| if is { "yes" } else { "no" }.to_owned();
    let kinds = Kind::ALL.map(|kind| {
        let row = kind.row();
        vec![
            row.word.to_owned(),
            row.is_for.to_owned(),
            row.role.to_string(),
            row.starts_at.to_string(),
            row.thinks
                .map_or_else(String::new, |effort| effort.to_string()),
            yes(row.changes_files),
            yes(kind.waits_for_product()),
            yes(kind.is_run_again()),
            row.shown_by.to_owned(),
        ]
    });
    assert_eq!(table("## Kinds of work"), kinds);
    let changes: Vec<_> = each()
        .into_iter()
        .filter(|(word, _)| *word != "close")
        .collect();
    let stages = Stage::ALL.map(|stage| {
        let after = changes.iter().map(|(_, change)| stage.after(change));
        let after = after.map(|next| next.map_or_else(String::new, |next| next.word().to_owned()));
        [stage.word().to_owned()]
            .into_iter()
            .chain(after)
            .collect::<Vec<_>>()
    });
    assert_eq!(table("## Stages"), stages);
    let mut who: Vec<Vec<String>> = Vec::new();
    let changes = sayable();
    let item = |words: Option<&str>, check: Option<How>, by: Option<Author>| {
        let mut story = Story::new(None);
        let added = Added {
            words: words.map(str::to_owned),
            check,
            ..ranked(5)
        };
        story.push(Body::Listed(Listed {
            item: "i1".into(),
            change: add(added),
            by,
            heard: None,
        }));
        story.see(|_, list| list.get(&"i1".into()).unwrap().clone())
    };
    let plain = || item(None, None, None);
    for (says, item, change) in [
        ("start", plain(), "start"),
        ("set rank, needs, within, hold", plain(), "set rank"),
        ("say it in other words", plain(), "rewrite"),
        ("put it before another, or last", plain(), "place"),
        ("set a check where there is none", plain(), "set"),
        (
            "set another check than it was given",
            item(None, Some(How::Answer), None),
            "set",
        ),
        (
            "set another check than its own",
            Item {
                is_own_check: true,
                ..item(None, Some(How::Answer), None)
            },
            "set",
        ),
        ("set its effort", plain(), "set effort"),
        ("ask for more, once", plain(), "more"),
        ("begin it anew", plain(), "begin anew"),
        ("say its status", plain(), "set status"),
        ("done", plain(), "done"),
        ("verify ok", plain(), "verify ok"),
        ("verify not ok", plain(), "verify not ok"),
        ("fail", plain(), "fail"),
        ("cancel what it added itself", plain(), "cancel"),
        (
            "cancel what it was given",
            item(None, None, Some(child("p"))),
            "cancel",
        ),
        (
            "cancel what has the person's words",
            item(Some("go"), None, None),
            "cancel",
        ),
        ("give to another", plain(), "give"),
    ] {
        let may = Who::ALL.map(|who| yes(against(&item, &changes[change], who).is_none()));
        who.push([says.to_owned()].into_iter().chain(may).collect());
    }
    assert_eq!(table("## Who may say it"), who);
}

fn status(text: &str) -> ListChange {
    ListChange::Set(Changed {
        status: Some(text.into()),
        ..Changed::default()
    })
}

#[test]
fn a_status_has_its_time_and_grows_old_with_the_work() {
    let mut story = Story::new(None);
    story.say("i1", add(ranked(5)));
    story.say("i1", ListChange::Start);
    let unsaid = |story: &Story| {
        story.see(|moment, list| moment.unsaid_min(list.get(&"i1".into()).unwrap()))
    };
    let line =
        |story: &Story| story.see(|moment, list| moment.line(list.get(&"i1".into()).unwrap()));
    story.now += 9 * MIN;
    story.said("s2", me());
    assert_eq!(unsaid(&story), None);
    story.now += 3 * MIN;
    story.said("s3", me());
    assert_eq!(unsaid(&story), Some(10));
    story.say("i1", status("half of it"));
    assert_eq!(unsaid(&story), None);
    story.now += 2 * MIN;
    story.said("s4", me());
    assert!(
        line(&story).ends_with("; 2 min ago: half of it"),
        "{}",
        line(&story)
    );
    let done = ListChange::done(CallId("c".into()), Level::Checked);
    story.say("i1", done);
    assert!(!line(&story).contains("half of it"), "{}", line(&story));
}

#[test]
fn another_attempt_has_its_own_time_and_is_seen_in_every_line() {
    let mut story = Story::new(Some("p"));
    story.say_by(child("p"), "i1", add(ranked(5)));
    story.say("i1", ListChange::Start);
    let item = |story: &Story| story.see(|_, list| list.get(&"i1".into()).unwrap().clone());
    let verdict = |ok| ListChange::Verify {
        ok,
        by: How::Look,
        shown: "it is wrong".into(),
    };
    let done = || ListChange::done(CallId("c".into()), Level::Checked);
    story.say("i1", done());
    // That a later change broke it says nothing against what was made.
    story.say_by(Author::Harness, "i1", verdict(false));
    assert!(!item(&story).is_wanting);
    story.say("i1", ListChange::Start);
    story.say("i1", done());
    story.say_by(child("p"), "i1", verdict(false));
    assert!(item(&story).is_wanting);
    let anew = |attempt| {
        ListChange::Set(Changed {
            attempt: Some(attempt),
            effort: Some(Effort::High),
            ..Changed::default()
        })
    };
    story.now += 5 * MIN;
    story.say_by(Author::Harness, "i1", anew(2));
    assert_eq!((item(&story).attempt, item(&story).is_wanting), (2, false));
    let line = story.see(|moment, list| moment.line(list.get(&"i1".into()).unwrap()));
    assert!(line.contains(", attempt 2, high effort"), "{line}");
    let more = |found: &str| {
        ListChange::Set(Changed {
            effort: Some(Effort::Xhigh),
            more: Some(found.into()),
            ..Changed::default()
        })
    };
    let may = |story: &Story| story.see(|_, list| list.may(&"i1".into(), &more("x"), None).is_ok());
    assert!(may(&story));
    story.say("i1", more("two grammars"));
    assert!(!may(&story), "once");
    let why = Failure::Cannot("no".into());
    story.say("i1", ListChange::Fail { why });
    assert_eq!(item(&story).attempt, 2, "the record says how many it took");
    story.say("i1", ListChange::Start);
    assert_eq!(item(&story).attempt, 1);
}

#[test]
fn an_answer_is_all_of_what_a_child_without_paths_brings() {
    let is_answer = |kind: Kind, paths: &[&str]| {
        let mut story = Story::new(None);
        let value = json!({ "outcome": "it", "paths": paths });
        story.push(crate::native::facts::tell(
            "child.c",
            value,
            String::new(),
            None,
        ));
        let add = ListChange::Add(Added::new("it").of(kind));
        story.push(Body::Listed(Listed {
            item: "a/i1".into(),
            change: add,
            by: Some(child("c")),
            heard: Some(1),
        }));
        let glance = Glance::of(&story.events);
        let list = glance.list();
        list.is_an_answer(list.get(&"a/i1".into()).unwrap())
    };
    assert!(is_answer(Kind::Research, &[]));
    assert!(is_answer(Kind::Data, &[]));
    assert!(is_answer(Kind::Operations, &[]));
    assert!(!is_answer(Kind::Operations, &["deploy"]));
    assert!(!is_answer(Kind::Development, &[]));
}
