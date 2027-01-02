//! The copies of several machines, and what is kept of them.

use std::collections::BTreeMap;

use super::*;
use crate::inbox::search::Wanted;
use crate::model::time::{in_files, now_ms};
use crate::wire::made::Row;

fn chat(dir: &tempfile::TempDir, me: &str, fleet: &str) -> Chat {
    Chat::open(dir.path().join("inbox"), me, fleet).unwrap()
}

/// All lines that `chat` has.
fn rows(chat: &Chat) -> Vec<Row> {
    chat.beyond(&mut BTreeMap::new(), &[]).unwrap()
}

fn whole(chat: &Chat, room: &str) -> Value {
    json!([
        head(chat, room),
        chat.shown(&room.into(), &Stretch::default(), NOW)
            .unwrap()
            .0
    ])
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
        let shown = chat
            .shown(&"s1".into(), &Stretch::default(), NOW)
            .unwrap()
            .0;
        (head(chat, "s1"), json!(shown))
    });
    assert_eq!(seen[0].0, seen[1].0);
    assert_eq!(std::mem::take(&mut seen[0].1), seen[1].1);
}

#[test]
fn a_long_conversation_is_given_from_its_end_and_further_back_as_it_is_asked_for() {
    let told = Told::new();
    for n in 1..=5 {
        let id = format!("m{n}");
        told.writes(&id, words(&id, "More"));
    }
    let ids = |before: Option<&str>, most: usize, with: Option<&str>| {
        let of = Stretch {
            before: before.map(PostId::from),
            most: Some(most),
            with: with.map(PostId::from),
            ..Stretch::default()
        };
        let (shown, is_more) = told.chat.shown(&"s1".into(), &of, NOW).unwrap();
        let ids: Vec<String> = shown.into_iter().map(|one| one.post.id.0).collect();
        (ids.join(" "), is_more)
    };
    let all = [
        (ids(None, 2, None), "m4 m5", true),
        (ids(Some("m4"), 2, None), "m2 m3", true),
        (ids(Some("m2"), 9, None), "m1", false),
        (ids(Some("m1"), 9, None), "", false),
        // One that is looked for is among them, however far back it is.
        (ids(Some("m5"), 1, Some("m2")), "m2 m3 m4", true),
        (ids(None, 2, Some("m5")), "m4 m5", true),
        (ids(None, 2, Some("gone")), "m4 m5", true),
    ];
    for (found, ids, is_more) in all {
        assert_eq!(found, (ids.to_owned(), is_more));
    }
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
        assert_eq!(
            chat.shown(&"s1".into(), &Stretch::default(), NOW)
                .unwrap()
                .0,
            []
        );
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
    let shown = moved
        .shown(&"s1".into(), &Stretch::default(), NOW)
        .unwrap()
        .0;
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
    let read = Post {
        at_ms: until_ms + 1,
        ..written("r2", What::Read { upto: vec![] })
    };
    told.chat.post(vec![read]).unwrap();
    assert_eq!(unread(until_ms + 2), 0, "it was looked at after that time");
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

#[test]
fn of_many_that_are_found_the_newest_hundred_come_in_whatever_order_they_were_written() {
    let told = Told::new();
    let post = |at: u64| {
        let id = format!("p{at:03}");
        let what = words(&id, "Seen from the Lighthouse");
        Post {
            at_ms: NOW + at,
            ..written(&id, what)
        }
    };
    // Each number below 151 once, far from its neighbours.
    let mixed = (0..151).map(|n| post(n * 58 % 151));
    told.chat.post(mixed.collect()).unwrap();
    let wanted = Wanted {
        words: "LIGHT".into(),
        ..Wanted::default()
    };
    let found = told.chat.search(&wanted).unwrap();
    let found: Vec<u64> = found.iter().map(|post| post.at_ms - NOW).collect();
    assert_eq!(found, (51..151).rev().collect::<Vec<_>>());
}

/// Make the file at `path` look `days` old.
fn ages(path: &std::path::Path, days: i64) {
    let then = in_files(now_ms() - days * 24 * 60 * 60 * 1000);
    let file = std::fs::File::options().write(true).open(path).unwrap();
    file.set_modified(then).unwrap();
}

fn shows(told: &Told, id: &str, pile: &crate::session::ids::PileId) {
    let picture = Block::Image {
        pile: pile.clone(),
        alt: "a sign".into(),
    };
    let message = message(&id.into(), Role::User, &[picture]);
    told.writes(id, What::Message { message });
}

#[test]
fn a_file_that_no_post_shows_any_more_goes_and_the_oldest_ones_only_if_they_lie_elsewhere() {
    let told = Told::new();
    let piles = told.chat.piles();
    let kept = ["one", "two", "three", "sent soon", "never sent"];
    let kept = kept.map(|text| piles.keep(text.as_bytes()).unwrap());
    for (n, pile) in kept.iter().enumerate().take(3) {
        shows(&told, &format!("m{n}"), pile);
        ages(&piles.path(pile).unwrap(), 9 - i64::try_from(n).unwrap());
    }
    shows(&told, "m1b", &kept[1]);
    ages(&piles.path(&kept[4]).unwrap(), 2);
    let there = || {
        kept.each_ref()
            .map(|pile| piles.path(pile).unwrap().exists())
    };
    let bytes = told.chat.tidies().unwrap();
    assert_eq!(there(), [true, true, true, true, false]);
    assert_eq!(bytes, told.chat.bytes() + 3 + 3 + 5 + 9);

    // The second is still shown by another post.
    told.writes("r1", What::Removed { of: "m1".into() });
    told.writes("r2", What::Removed { of: "m2".into() });
    assert_eq!(there(), [true, true, false, true, false]);
    told.chat.lets_go(3, |pile| *pile != kept[0]).unwrap();
    assert_eq!(there(), [true, false, false, true, false]);
}

#[test]
fn what_was_removed_before_it_came_from_a_third_machine_is_not_kept_either() {
    let (told, dir) = (Told::new(), tempfile::tempdir().unwrap());
    told.writes("m1", words("m1", "The code is 4711"));
    let first = rows(&told.chat);
    let other = chat(&dir, "hall", "home");
    other
        .post(vec![written("r1", What::Removed { of: "m1".into() })])
        .unwrap();
    other.take(first).unwrap();
    assert_eq!(other.have().len(), 2);
    for path in other.paths() {
        assert!(!std::fs::read_to_string(path).unwrap().contains("4711"));
    }
}

#[test]
fn of_the_cards_of_a_month_that_is_over_only_the_last_is_kept() {
    let told = Told::new();
    for n in 1..=4 {
        let blocks = vec![Block::text(format!("{n} of 4"))];
        let key = "progress".to_owned();
        told.writes(&"c".repeat(n), What::Card { key, blocks });
    }
    let before = told.seen();
    told.chat.tidies().unwrap();
    assert_eq!(told.seen(), before);
    let books = told.chat.paths().into_iter();
    let books: String = books
        .map(|path| std::fs::read_to_string(path).unwrap())
        .collect();
    assert!(
        books.contains("4 of 4") && !books.contains("1 of 4"),
        "{books}"
    );
}
