//! What an agent says of its own accord, and plans that go back and forth.

use super::*;
use crate::inbox::handed::{self, Handed, short};
use crate::inbox::post::{How, Quote, Source};
use crate::inbox::room::asks::Settled;
use crate::session::word::{Answers, Became, Draft, Word};

fn plan(text: &str) -> Word {
    let plan = Draft {
        kind: crate::inbox::post::PaperKind::Plan,
        title: "Faster start".into(),
        path: "plans/start.md".into(),
        pile: "h00".into(),
    };
    Word {
        paper: Some(plan),
        ..Word::new(text)
    }
}

/// A comment on a passage of the post `of`.
fn comment(id: &str, of: &PostId, words: &str) -> Post {
    let id = PostId::from(id);
    let message = message(&id, Role::User, &[Block::text(words)]);
    let quote = Quote {
        of: Source::Draft { post: of.clone() },
        lines: Some((3, 3)),
        text: "Load all of it".into(),
    };
    Post {
        quotes: vec![quote],
        thread: Some(of.clone()),
        ..written(&id.0.clone(), What::Message { message })
    }
}

fn version(post: &Post) -> (u32, Option<PostId>) {
    match &post.what {
        What::Paper {
            version, before, ..
        } => (*version, before.clone()),
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_status_told_in_the_middle_of_work_is_the_answer_and_a_milestone_is_not() {
    let mut told = Told::new();
    told.says("p1", "How far is it?");
    told.replies("I will look.");
    let milestone = told.logs(Body::Rang(Word::new("The parser is done.")));
    assert_eq!((milestone.len(), &milestone[0].thread), (1, &None));
    assert_eq!(told.head()["owed_ms"], 2000, "that was no answer");
    let status = Word {
        answers: Answers::Read,
        ..Word::new("Half of it.")
    };
    let posts = told.logs(Body::Rang(status));
    assert_eq!(posts[0].thread, Some("p1".into()));
    assert_eq!(told.about("p1").answer, Some(posts[0].id.clone()));
    told.says("p2", "And the tests?");
    told.replies("Now those.");
    let status = Word {
        answers: Answers::Read,
        ..Word::new("Two are left.")
    };
    let posts = told.logs(Body::Rang(status));
    assert_eq!(posts[0].answers, ["p2".into()]);
    told.replies("All done.");
    let last = told.ends(&["p1", "p2"], TurnEnd::Done).remove(0);
    let last = (last.say(), last.answers);
    let end = ("All done.".to_owned(), vec!["p1".into()]);
    assert_eq!(last, end, "what it was set to work with has its end");
}

#[test]
fn a_question_that_nobody_needs_answered_any_more_is_withdrawn_with_the_reason() {
    let mut told = Told::new();
    told.says("p1", "Start the server");
    told.asks("q1");
    told.logs(Body::Answered {
        ask: "q1".into(),
        by: Author::Harness,
        value: json!({ "deny": "The config names it." }),
        assumed: false,
    });
    let why = "The config names it.".to_owned();
    assert_eq!(
        told.about("ask.q1").question,
        Some(Settled::Withdrawn { why })
    );
    assert_eq!(told.head()["open"], json!([]));
}

#[test]
fn a_session_that_ends_leaves_no_question_of_its_own_open() {
    let mut told = Told::new();
    told.says("p1", "Start the server");
    told.asks("q1");
    told.asks("q2");
    let child = Opened {
        root: "s1".into(),
        parent: Some("s1".into()),
        ..opened("c1")
    };
    let of_child = Scribe::of(child, Some("tests".into()), String::new());
    let lead = std::mem::replace(&mut told.scribe, of_child);
    told.asks("q3");
    told.scribe = lead;
    assert_eq!(told.logs(Body::Closed).len(), 2);
    let why = "The session has ended.".to_owned();
    for id in ["ask.q1", "ask.q2"] {
        let settled = Some(Settled::Withdrawn { why: why.clone() });
        assert_eq!(told.about(id).question, settled);
    }
    let open = told.head()["open"].clone();
    assert_eq!(
        (open.as_array().unwrap().len(), &open[0]["id"]),
        (1, &json!("q3"))
    );
}

#[test]
fn a_plan_is_commented_on_goes_back_as_a_whole_and_its_next_version_stands_under_it() {
    let mut told = Told::new();
    told.says("p1", "Plan it");
    let first = told.logs(Body::Rang(plan("Ready."))).remove(0);
    assert_eq!(version(&first), (1, None));
    let of = first.id.clone();
    let one = comment("ab12cd34ef", &of, "Only what is used");
    told.chat
        .post(vec![one, comment("ff12cd34ef", &of, "Why?")])
        .unwrap();
    assert_eq!(told.chat.waiting(), [], "a comment alone wakes nobody");
    let unsent = |told: &Told| {
        let unsent = |room: &crate::inbox::room::Room| room.unsent(&of);
        told.chat.room(&"s1".into(), unsent).unwrap()
    };
    assert_eq!(unsent(&told).len(), 2);
    let sent_back = What::Became {
        of: of.clone(),
        version: 1,
        how: How::Not("too much".into()),
    };
    let looked = Post {
        at_ms: NOW,
        ..written("r1", sent_back)
    };
    told.chat.post(vec![looked]).unwrap();
    assert_eq!(unsent(&told).len(), 0);

    let became = |comment: &PostId, how| Became {
        comment: short(comment),
        how,
    };
    let next = Word {
        became: vec![
            became(&"ab12cd34ef".into(), How::Done),
            became(&"ff12cd34ef".into(), How::Not("it is measured".into())),
            became(&"0000000000".into(), How::Done),
        ],
        ..plan("Second.")
    };
    let posts = told.logs(Body::Rang(next));
    assert_eq!(posts.len(), 3, "nobody has made the last comment");
    assert_eq!(version(&posts[0]), (2, Some(of.clone())));
    assert_eq!(posts[0].thread, Some(of.clone()));
    assert_eq!(told.about(&of.0).next, Some(posts[0].id.clone()));
    assert_eq!(told.about("ab12cd34ef").became, Some((2, How::Done)));
    let left = Some((2, How::Not("it is measured".into())));
    assert_eq!(told.about("ff12cd34ef").became, left);
}

#[test]
fn a_plan_waits_until_it_is_looked_through_or_its_conversation_is_put_away() {
    let mut told = Told::new();
    told.says("p1", "Plan it");
    let waits = |told: &Told| {
        let open = told.head()["open"].as_array().unwrap().clone();
        let one = |open: &Value| (open["is"].clone(), open["post"].clone());
        open.iter().map(one).collect::<Vec<_>>()
    };
    let one = |post: &Post| (json!("paper"), json!(post.id));
    let first = told.logs(Body::Rang(plan("Ready."))).remove(0);
    assert_eq!(waits(&told), [one(&first)]);
    let next = told.logs(Body::Rang(plan("Second."))).remove(0);
    assert_eq!(waits(&told), [one(&next)], "the newest stands for it");
    let mut report = plan("Found out.");
    let paper = report.paper.as_mut().unwrap();
    paper.kind = crate::inbox::post::PaperKind::Report;
    paper.path = "report.md".into();
    told.logs(Body::Rang(report));
    assert_eq!(waits(&told).len(), 1, "a report asks for nothing");

    let put = |id: &str, archived: bool, at_ms: u64| {
        let room = crate::inbox::post::Kept {
            archived,
            ..Default::default()
        };
        Post {
            at_ms,
            ..written(id, What::Room { room })
        }
    };
    told.chat.post(vec![put("k1", true, NOW)]).unwrap();
    assert_eq!(waits(&told), []);
    told.chat.post(vec![put("k2", false, NOW + 1)]).unwrap();
    let went = What::Became {
        of: next.id.clone(),
        version: 2,
        how: How::Done,
    };
    assert_eq!(waits(&told), [one(&next)]);
    told.chat.post(vec![written("r1", went)]).unwrap();
    assert_eq!(waits(&told), []);
}

#[test]
fn what_is_said_of_a_plan_tells_its_agent_how_to_come_back_to_it() {
    let mut told = Told::new();
    told.says("p1", "Plan it");
    let plan = told.logs(Body::Rang(plan("Ready."))).remove(0);
    let id = PostId::from("r1");
    let message = message(&id, Role::User, &[Block::text("Not yet.")]);
    let review = Post {
        thread: Some(plan.id),
        ..written("r1", What::Message { message })
    };
    told.chat.post(vec![review]).unwrap();
    let (_, handed) = handed::of(&told.chat, &id).unwrap().unwrap();
    let [Handed::Words { content, .. }] = handed.as_slice() else {
        panic!("{handed:?}");
    };
    let said = crate::session::block::say_all(content);
    assert!(
        said.contains("In reply to \"Faster start\"") && said.contains("`became`"),
        "{said}"
    );
    assert!(said.ends_with("Not yet."), "{said}");
}
