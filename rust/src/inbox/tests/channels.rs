//! What stands in the channels, who is given what from there, and what is found.

use super::*;
use crate::inbox::channels::Channel;
use crate::inbox::handed;
use crate::inbox::post::{How, PaperKind};

fn agent(session: &str) -> By {
    By::Agent {
        session: session.into(),
        child: None,
    }
}

/// `what` in the channel, `at_ms` after the beginning.
fn left(chat: &Chat, channel: Channel, (id, at_ms, by): (&str, u64, By), what: What) -> PostId {
    let post = Post::new(id.into(), channel.room(), at_ms, by, what);
    let id = post.id.clone();
    chat.post(vec![post]).unwrap();
    id
}

fn note(title: &str, replaces: Option<&str>) -> What {
    What::Note {
        title: title.into(),
        replaces: replaces.map(PostId::from),
        message: message(&"x".into(), Role::Assistant, &[Block::text("All of it.")]),
    }
}

fn paper(version: u32, before: Option<&str>) -> What {
    What::Paper {
        kind: PaperKind::Report,
        title: "Where the time goes".into(),
        summary: "Two causes.".into(),
        path: "report.md".into(),
        version,
        pile: "h00".into(),
        before: before.map(PostId::from),
    }
}

fn shown(chat: &Chat, channel: Channel) -> Vec<String> {
    let shown = chat
        .shown(&channel.room(), &Stretch::default(), NOW)
        .unwrap()
        .0;
    shown.iter().map(|one| one.post.id.0.clone()).collect()
}

fn unread(chat: &Chat, channel: Channel) -> usize {
    let (head, _) = chat.head(&channel.room(), NOW).unwrap();
    head.unread
}

#[test]
fn what_was_decided_written_and_went_wrong_stands_in_a_channel_and_in_its_conversation() {
    let mut told = Told::new();
    told.says("p1", "Start it");
    told.asks("q1");
    told.asks("q2");
    let resume = |say: &str, id: &str| What::Resume {
        interrupt_id: id.into(),
        payload: json!(say),
        say: say.into(),
        assumed: false,
    };
    told.writes("a1", resume("8080", "q1"));
    for (id, what) in [("v1", paper(1, None)), ("v2", paper(2, Some("v1")))] {
        let post = Post::new(id.into(), "s1".into(), NOW - 50, agent("s1"), what);
        told.chat.post(vec![post]).unwrap();
    }
    told.writes(
        "b1",
        What::Became {
            of: "v1".into(),
            version: 1,
            how: How::Not("Too long.".into()),
        },
    );
    told.ends(&["p1"], TurnEnd::Failed(Fault::new("The line was cut.")));
    assert_eq!(shown(&told.chat, Channel::Decisions), ["ask.q1", "v1"]);
    assert_eq!(shown(&told.chat, Channel::Papers), ["v2"]);
    assert_eq!(shown(&told.chat, Channel::Trouble).len(), 1);
    assert_eq!(unread(&told.chat, Channel::Papers), 1);

    // Seen in the channel it is not new there any more; the conversation goes by its own marks.
    let upto = told.chat.upto(&Channel::Papers.room()).unwrap();
    left(
        &told.chat,
        Channel::Papers,
        ("r1", NOW, you()),
        What::Read { upto },
    );
    assert_eq!(unread(&told.chat, Channel::Papers), 0);
    assert!(told.is("v2", Look::Unread));

    let heads = told.chat.heads(NOW);
    let names: Vec<&str> = heads.iter().map(|(id, _)| id.0.as_str()).collect();
    let every = Channel::EVERY.map(Channel::name);
    assert_eq!(names, [&every[..], &["s1"]].concat());

    let found = told.chat.recall("port 8080 nowhere", None).unwrap();
    let said = found[0].told("den/s1", NOW);
    for part in [
        "#decisions, den/s1",
        "Which port?",
        "The user answered: 8080",
    ] {
        assert!(said.contains(part), "{part:?} is not in {said}");
    }
    let of_papers = told.chat.recall("", Some(Channel::Papers)).unwrap();
    assert!(of_papers[0].told("x", NOW).contains("Two causes."));
}

#[test]
fn a_note_holds_until_a_newer_one_or_the_person_ends_it() {
    let told = Told::new();
    let chat = &told.chat;
    let keeps = |id: &str, at: u64, title: &str, replaces: Option<&str>| {
        let of = (id, at, agent("s1"));
        left(chat, Channel::Memory, of, note(title, replaces))
    };
    let titles = |near: &[String]| -> Vec<String> { chat.titles(near).into_values().collect() };
    keeps("one", 1, "The lab has no curl", None);
    keeps("two", 2, "The hall sleeps at night", None);
    assert_eq!(titles(&[]).len(), 2);
    keeps("three", 3, "The lab has curl now", Some("one"));
    assert_eq!(
        titles(&[]),
        ["The lab has curl now", "The hall sleeps at night"]
    );
    assert_eq!(chat.note(Channel::Memory, "[two]"), Some("two".into()));
    let done = What::Sign {
        of: "two".into(),
        sign: "done".into(),
    };
    left(chat, Channel::Memory, ("s", 4, you()), done);
    assert_eq!(titles(&[]), ["The lab has curl now"]);
    let found = chat.recall("lab curl", None).unwrap();
    assert_eq!(found.len(), 1, "the older one is not found: {found:?}");

    // However many there are, an agent is told no more than it can use, the near ones first.
    for n in 0..1000 {
        keeps(
            &format!("n{n:04}"),
            10 + n,
            &format!("Something about {n}"),
            None,
        );
    }
    let all = titles(&["LAB".to_owned()]);
    assert!(all.contains(&"The lab has curl now".to_owned()));
    assert!(all.iter().map(String::len).sum::<usize>() <= 2000);
}

#[test]
fn a_word_to_all_wakes_only_whom_it_names_and_goes_along_with_the_rest() {
    let told = Told::new();
    let chat = &told.chat;
    left(
        chat,
        Channel::All,
        ("m1", 1, you()),
        words("m1", "Leave the lab alone today."),
    );
    let calls = Post {
        to: vec!["s1".into(), "s2".into()],
        ..Post::new(
            "m2".into(),
            Channel::All.room(),
            2,
            you(),
            words("m2", "@all stop"),
        )
    };
    chat.post(vec![calls]).unwrap();
    assert_eq!(
        chat.waiting(),
        [PostId::from("m2")],
        "the first wakes nobody"
    );
    let (_, all) = handed::of(chat, &"m2".into()).unwrap().unwrap();
    let to: Vec<&str> = all.iter().map(|one| one.session().as_str()).collect();
    assert_eq!(to, ["s1", "s2"]);
    let said: Vec<String> = chat.said_to_all().unwrap().into_values().collect();
    assert_eq!(said, ["Leave the lab alone today."]);

    // It waits until each of them has it, and is read where it was written.
    let taken = |id: &str, session: &str| {
        let mut post = Post::new(
            id.into(),
            Channel::All.room(),
            3,
            By::Harness,
            What::Taken { of: "m2".into() },
        );
        post.stands = Some(crate::inbox::post::Stands {
            session: session.into(),
            seq: 1,
        });
        chat.post(vec![post]).unwrap();
    };
    taken("t1", "s1");
    assert_eq!(chat.waiting(), [PostId::from("m2")]);
    taken("t2", "s2");
    assert_eq!(chat.waiting(), Vec::<PostId>::new());
    left(
        chat,
        Channel::All,
        ("x", 9, you()),
        What::Removed { of: "m1".into() },
    );
    assert!(chat.said_to_all().unwrap().is_empty());
}

#[test]
fn a_group_sees_that_its_message_was_read() {
    let mut told = Told::new();
    told.says("p1", "Begin");
    let group = RoomId::of_group("g");
    let post = Post::new("g1".into(), group.clone(), 5, you(), words("g1", "Go on"));
    told.chat.post(vec![post]).unwrap();
    told.says("g1", "Go on");
    let is_read = told.chat.room(&group, |room| room.is_taken(&"g1".into()));
    assert_eq!(is_read, Some(true));
}

#[test]
fn a_plan_of_before_is_a_paper_now() {
    let old = json!({
        "agui": "1", "id": "p", "room": "s1", "at_ms": 1, "by": { "by": "harness" },
        "what": "plan", "title": "Start", "path": "a.md", "version": 1, "pile": "h00",
    });
    let post: Post = serde_json::from_value(old).unwrap();
    assert!(matches!(
        post.what,
        What::Paper {
            kind: PaperKind::Plan,
            ..
        }
    ));
}
