//! From what the person writes to the sessions that are to hear of it.

use super::*;
use crate::inbox::handed::{self, Handed};
use crate::inbox::post::{Kept, Quote, Source, Stands};

/// What is handed on of the post `id`, each as (session, order, words).
fn handed(chat: &Chat, id: &str) -> Vec<(String, String, String)> {
    let Some((_, all)) = handed::of(chat, &id.into()).unwrap() else {
        return Vec::new();
    };
    let told = |one: Handed| match one {
        Handed::Words {
            session,
            order,
            content,
        } => (session.0, order, crate::session::block::say_all(&content)),
        Handed::Aside {
            session,
            order,
            text,
        } => (session.0, order, format!("aside: {text}")),
        Handed::Answer {
            session,
            value,
            otherwise,
            ..
        } => (
            session.0,
            value.to_string(),
            crate::session::block::say_all(&otherwise),
        ),
    };
    all.into_iter().map(told).collect()
}

#[test]
fn a_reply_goes_with_what_it_answers_and_the_passage_it_is_about() {
    let mut told = Told::new();
    told.says("p1", "Count them");
    told.replies("There are seven.");
    let answer = told.ends(&["p1"], TurnEnd::Done)[0].id.clone();
    let post = Post {
        thread: Some(answer),
        quotes: vec![Quote {
            of: Source::File {
                path: "a.txt".into(),
            },
            lines: Some((3, 4)),
            text: "one\ntwo".into(),
        }],
        ..written("r1", words("r1", "Why seven?"))
    };
    told.chat.post(vec![post]).unwrap();
    let (session, order, say) = handed(&told.chat, "r1").remove(0);
    assert_eq!((session.as_str(), order.as_str()), ("s1", "r1"));
    let parts = [
        "In reply to \"There are seven.\":",
        "About `a.txt`, lines 3 to 4:\n> one\n> two",
        "Why seven?",
    ];
    let mut at = 0;
    for part in parts {
        at += say
            .get(at..)
            .unwrap()
            .find(part)
            .unwrap_or_else(|| panic!("{part} in {say}"));
    }
    let waiting = told.chat.waiting();
    assert_eq!(waiting, [PostId::from("r1")]);
    // Once the session has it, there is nothing more to hand on.
    told.says("r1", "Why seven?");
    assert_eq!(
        (told.chat.waiting(), handed(&told.chat, "r1")),
        (vec![], vec![])
    );
}

#[test]
fn other_words_take_the_place_of_the_first_ones_or_are_told_as_a_change() {
    let mut told = Told::new();
    told.says("p0", "Hello");
    told.writes("e1", words("e1", "Use port 80"));
    let edit = |to: &str| What::Edited {
        of: "e1".into(),
        message: message(&"e1".into(), Role::User, &[Block::text(to)]),
    };
    told.writes("e2x", edit("Use port 81"));
    let all = |told: &Told| (handed(&told.chat, "e1"), handed(&told.chat, "e2x"));
    let first = ("s1".to_owned(), "e1".to_owned(), "Use port 81".to_owned());
    assert_eq!(all(&told), (vec![first], vec![]), "it has none of them yet");
    assert_eq!(told.chat.waiting(), [PostId::from("e1")]);
    told.says("e1", "Use port 81");
    told.ends(&["e1"], TurnEnd::Done);
    told.writes("e3xx", edit("Use port 82"));
    let change = handed(&told.chat, "e3xx").remove(0);
    assert_eq!(change.1, "e3xx~");
    assert!(
        change.2.contains("I have changed") && change.2.contains("Use port 82"),
        "{change:?}"
    );
    // The log says that it has heard of it, and under which post its answer belongs.
    told.says("e3xx~", "I have changed what I wrote");
    assert_eq!(handed(&told.chat, "e3xx"), []);
    told.replies("Port 82 it is.");
    let answer = told.ends(&["e3xx~"], TurnEnd::Done).remove(0);
    assert_eq!(answer.thread, Some("e1".into()));
    assert!(told.is("e1", Look::Edited));
    assert!(
        told.seen().contains(&"Use port 82".to_owned()),
        "{:?}",
        told.seen()
    );
}

#[test]
fn what_was_taken_away_or_stands_in_a_log_already_is_handed_to_nobody() {
    let told = Told::new();
    told.writes("m1", words("m1", "Delete it"));
    told.writes("m2x", words("m2x", "Keep it"));
    told.writes("r1", What::Removed { of: "m1".into() });
    let stands = Some(Stands {
        session: "s1".into(),
        seq: 7,
    });
    let typed = Post {
        stands,
        ..written("m3xx", words("m3xx", "Typed in the terminal"))
    };
    told.chat.post(vec![typed]).unwrap();
    assert_eq!(told.chat.waiting(), [PostId::from("m2x")]);
}

#[test]
fn in_a_group_the_named_are_asked_and_the_others_learn_of_it() {
    let mut told = Told::new();
    told.says("p1", "Hello");
    let room = RoomId::of_group("g1");
    let in_group = |id: &str, to: &[&str], what: What| Post {
        room: room.clone(),
        to: to.iter().map(|one| (*one).into()).collect(),
        ..written(id, what)
    };
    let kept = Kept {
        title: Some("Parser".into()),
        members: vec!["s1".into(), "s2".into()],
        ..Kept::default()
    };
    let posts = vec![
        in_group("g0", &[], What::Room { room: kept }),
        in_group("g1x", &[], words("g1x", "Who is free?")),
        in_group("g2xx", &["s2"], words("g2xx", "Take the lexer")),
    ];
    told.chat.post(posts).unwrap();
    let who = |id: &str| {
        let all = handed(&told.chat, id);
        let is_aside = |say: &str| say.starts_with("aside: ");
        all.into_iter()
            .map(|(who, _, say)| (who, is_aside(&say)))
            .collect::<Vec<_>>()
    };
    let one = |id: &str, is_aside: bool| (id.to_owned(), is_aside);
    assert_eq!(
        who("g1x"),
        [one("s1", false), one("s2", true)],
        "the first one answers"
    );
    assert_eq!(who("g2xx"), [one("s2", false), one("s1", true)]);
    assert!(handed(&told.chat, "g2xx")[0].2.starts_with("In \"Parser\""));
}

#[test]
fn a_sign_is_known_and_an_answer_goes_to_who_asked() {
    let mut told = Told::new();
    told.says("p1", "Go");
    told.replies("Started.");
    let said = told.ends(&["p1"], TurnEnd::Done)[0].id.clone();
    told.asks("q1");
    let sign = |sign: &str| What::Sign {
        of: said.clone(),
        sign: sign.into(),
    };
    told.writes("s1x", sign("thanks"));
    let aside = handed(&told.chat, "s1x").remove(0);
    assert_eq!(aside.1, "s1x~");
    assert!(aside.2.starts_with("aside: ") && aside.2.contains("\"Started.\" with: thanks"));
    told.writes("s2xx", sign(""));
    assert_eq!(handed(&told.chat, "s2xx"), [], "it was taken back");
    let resume = What::Resume {
        interrupt_id: "q1".into(),
        payload: json!("80"),
        say: "80".into(),
        assumed: false,
    };
    told.writes("a1", resume);
    let answer = handed(&told.chat, "a1").remove(0);
    assert_eq!((answer.0.as_str(), answer.1.as_str()), ("s1", "\"80\""));
    assert!(
        answer.2.contains("closed already: I choose \"80\""),
        "{answer:?}"
    );
    // What a machine wrote for an agent is no order of the person's.
    let by_agent = Post {
        by: By::Harness,
        ..written("h1", words("h1", "Do it"))
    };
    assert!(!handed::is_to_hand_on(&by_agent));
}
