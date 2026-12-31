//! The copies of several machines, and what is kept of them.

use std::collections::BTreeMap;

use super::*;
use crate::inbox::search::Wanted;
use crate::wire::made::Row;

fn chat(dir: &tempfile::TempDir, me: &str, fleet: &str) -> Chat {
    Chat::open(dir.path().join("inbox"), me, fleet).unwrap()
}

/// All lines that `chat` has.
fn rows(chat: &Chat) -> Vec<Row> {
    chat.beyond(&mut BTreeMap::new(), &[]).unwrap()
}

fn whole(chat: &Chat, room: &str) -> Value {
    json!([head(chat, room), chat.shown(&room.into(), 0, NOW).unwrap()])
}

/// A conversation with something of every kind in it.
fn busy() -> Told {
    let mut told = Told::new();
    told.says("p1", "Start it");
    told.asks("q1");
    told.replies("Started.");
    let answer = told.ends(&["p1"], TurnEnd::Done)[0].id.clone();
    told.writes("m1", words("m1", "And then?"));
    told.writes(
        "e1",
        What::Edited {
            of: "m1".into(),
            message: message(&"m1".into(), Role::User, &[Block::text("And now?")]),
        },
    );
    told.writes(
        "s1",
        What::Sign {
            of: answer.clone(),
            sign: "yes".into(),
        },
    );
    told.writes(
        "l1",
        What::Later {
            of: answer,
            until_ms: NOW + 5,
        },
    );
    let upto = told
        .chat
        .room(&"s1".into(), super::super::room::Room::upto)
        .unwrap();
    told.writes("r1", What::Read { upto });
    told.writes("late", words("late", "One more"));
    told
}

#[test]
fn two_machines_have_the_same_conversation_in_whatever_order_it_reached_them() {
    let (told, dir) = (busy(), tempfile::tempdir().unwrap());
    let other = chat(&dir, "hall", "home");
    let mut rows = rows(&told.chat);
    // Whatever is not the next line of its book is not taken, and comes again.
    let last = rows.pop().unwrap();
    assert_eq!(other.take(vec![last.clone()]).unwrap(), 0);
    let count = rows.len() + 1;
    assert_eq!(other.take(rows.clone()).unwrap(), rows.len());
    assert_eq!(other.take([rows, vec![last]].concat()).unwrap(), 1);
    assert_eq!(whole(&other, "s1"), whole(&told.chat, "s1"));
    assert_eq!(other.have(), told.chat.have());
    assert_eq!(count, 11);

    // Written by another machine, in another order, it is the same as well.
    let mut posts: Vec<Post> = super::chats::rows(&told.chat)
        .iter()
        .map(|row| serde_json::from_slice(&row.value).unwrap())
        .filter(|post: &Post| !matches!(post.what, What::Read { .. }))
        .collect();
    let (one, two) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let (one, two) = (chat(&one, "attic", "home"), chat(&two, "attic", "home"));
    one.post(posts.clone()).unwrap();
    posts.reverse();
    two.post(posts).unwrap();
    let mut seen = [&one, &two].map(|chat| {
        let shown = chat.shown(&"s1".into(), 0, NOW).unwrap();
        (head(chat, "s1"), json!(shown))
    });
    assert_eq!(seen[0].0, seen[1].0);
    assert_eq!(std::mem::take(&mut seen[0].1), seen[1].1);
}

#[test]
fn what_is_taken_out_is_gone_from_the_disk_of_every_machine() {
    let (told, dir) = (Told::new(), tempfile::tempdir().unwrap());
    let other = chat(&dir, "hall", "home");
    told.writes("m1", words("m1", "The code is 4711"));
    other.take(rows(&told.chat)).unwrap();
    let mut have = BTreeMap::new();
    let removed = written("r1", What::Removed { of: "m1".into() });
    told.chat.beyond(&mut have, &[]).unwrap();
    told.chat.post(vec![removed]).unwrap();
    assert_eq!(
        other
            .take(told.chat.beyond(&mut have, &[]).unwrap())
            .unwrap(),
        1
    );
    for chat in [&told.chat, &other] {
        assert_eq!(chat.shown(&"s1".into(), 0, NOW).unwrap(), []);
        for path in chat.paths() {
            let text = std::fs::read_to_string(&path).unwrap();
            assert!(!text.contains("4711"), "{} has it", path.display());
        }
    }
    // The numbers of the lines hold, so the next one is taken as before.
    told.writes("m2", words("m2", "Next"));
    assert_eq!(
        other
            .take(told.chat.beyond(&mut have, &[]).unwrap())
            .unwrap(),
        1
    );
}

#[test]
fn a_daemon_that_starts_again_goes_on_in_a_new_book_and_another_fleet_sees_nothing_of_this_one() {
    let dir = tempfile::tempdir().unwrap();
    let first = chat(&dir, "den", "home");
    first.post(vec![written("m1", words("m1", "One"))]).unwrap();
    let hall = tempfile::tempdir().unwrap();
    let hall = chat(&hall, "hall", "home");
    hall.post(vec![written("h1", words("h1", "Theirs"))])
        .unwrap();
    first.take(rows(&hall)).unwrap();
    let before = first.have();
    drop(first);
    let again = chat(&dir, "den", "home");
    assert_eq!(again.have(), before);
    again
        .post(vec![
            written("m1", words("m1", "One")),
            written("m2", words("m2", "Two")),
        ])
        .unwrap();
    assert_eq!(again.have().len(), 3, "two of its own, one copy");
    drop(again);
    let moved = chat(&dir, "den", "work");
    let shown = moved.shown(&"s1".into(), 0, NOW).unwrap();
    let ids: Vec<&str> = shown.iter().map(|one| one.post.id.0.as_str()).collect();
    assert_eq!(ids, ["m1", "m2"]);
}

#[test]
fn a_card_that_changes_is_one_and_never_unread_and_what_was_read_can_wait_for_later() {
    let told = Told::new();
    let card = |n: u64| Post {
        by: By::Harness,
        ..Post::new(
            PostId(format!("c{n}")),
            "s1".into(),
            n,
            By::Harness,
            What::Card {
                key: "status".into(),
                blocks: vec![Block::text(format!("{n} of 1000"))],
            },
        )
    };
    told.chat.post((1..=1000).map(card).collect()).unwrap();
    assert_eq!(told.seen(), ["1000 of 1000"]);
    assert_eq!(told.head()["unread"], 0);
    let news = Post {
        by: By::Harness,
        ..written("n1", words("n1", "The disk is full"))
    };
    told.chat.post(vec![news]).unwrap();
    assert_eq!(told.head()["unread"], 1);
    let upto = told
        .chat
        .room(&"s1".into(), super::super::room::Room::upto)
        .unwrap();
    told.writes("read", What::Read { upto });
    assert_eq!(told.head()["unread"], 0);
    let until_ms = NOW + 10;
    told.writes(
        "later",
        What::Later {
            of: "n1".into(),
            until_ms,
        },
    );
    let unread = |now: u64| {
        let head = told.chat.room(&"s1".into(), |room| room.head(now)).unwrap();
        head.unread
    };
    assert_eq!((unread(NOW), unread(until_ms)), (0, 1));
}

#[test]
fn what_was_said_is_found_by_its_words_and_by_who_said_it() {
    let told = busy();
    let found = |wanted: Wanted| {
        let found = told.chat.search(&wanted).unwrap();
        found.into_iter().map(|post| post.id.0).collect::<Vec<_>>()
    };
    let words = |words: &str| Wanted {
        words: words.into(),
        ..Wanted::default()
    };
    assert_eq!(found(words("ONE more")), ["late"]);
    let by = Wanted {
        by: Some("s1".into()),
        ..words("start")
    };
    assert_eq!(found(by).len(), 1);
    let question = Wanted {
        has: Some("question".into()),
        ..words("")
    };
    assert_eq!(found(question), ["ask.q1"]);
    assert_eq!(found(words("nowhere")), Vec::<String>::new());
}
