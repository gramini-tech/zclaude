//! From a session's log to posts.

use super::*;

#[test]
fn a_status_that_was_asked_for_stands_under_the_question_and_what_was_said_on_the_way_does_not() {
    let mut told = Told::new();
    told.says("p1", "How far is the build?");
    assert_eq!(told.head()["title"], "How far is the build?");
    assert!(told.is("p1", Look::Read), "it is in the agent's context");
    assert_eq!(told.replies("I will have a look."), []);
    assert_eq!(told.head()["owed_ms"], 2000, "nobody has answered it yet");
    told.replies("It is half done.");
    let posts = told.ends(&["p1"], TurnEnd::Done);
    assert_eq!(posts.len(), 1);
    assert_eq!(posts[0].thread, Some("p1".into()));
    assert_eq!(told.about("p1").answer, Some(posts[0].id.clone()));
    let head = told.head();
    assert_eq!(
        (&head["unread"], &head["last"]["text"]),
        (&json!(1), &json!("It is half done."))
    );
    assert_eq!(head["owed_ms"], Value::Null);
    let seen = [
        "How far is the build?",
        "How far is the build?",
        "It is half done.",
    ];
    assert_eq!(told.seen(), seen, "it begins with its title");

    // A turn that nobody asked for says nothing here.
    told.replies("Tidied up.");
    assert_eq!(told.ends(&[], TurnEnd::Done), []);
}

#[test]
fn a_turn_that_ends_without_an_answer_says_why() {
    let mut told = Told::new();
    let mut last = |id: &str, how: TurnEnd| {
        told.says(id, "Go on");
        let posts = told.ends(&[id], how);
        (posts[0].what.clone(), posts[0].say())
    };
    let (what, say) = last("p1", TurnEnd::Failed(Fault::new("The disk is full.")));
    assert!(
        matches!(what, What::Error { .. }) && say.contains("The disk is full."),
        "{say}"
    );
    assert!(last("p2", TurnEnd::Refused).1.contains("refused"));
    assert!(last("p3", TurnEnd::Stopped).1.contains("stopped"));
    assert!(last("p4", TurnEnd::Done).1.contains("without a word"));
    let head = told.head();
    assert_eq!(
        (&head["unread"], &head["owed_ms"]),
        (&json!(4), &Value::Null)
    );
    let missed = told.chat.since_then(0, NOW);
    assert_eq!((missed[0].failed, missed[0].said), (2, 2));
}

#[test]
fn a_question_is_open_until_somebody_answers_and_may_be_answered_anew() {
    let mut told = Told::new();
    told.says("p1", "Start the server");
    told.asks("q1");
    let head = told.head();
    let open = &head["open"][0];
    assert_eq!(
        (&open["say"], &open["stops"]),
        (&json!("Which port?"), &json!(true))
    );
    let answered = |value: &str, assumed: bool| Body::Answered {
        ask: "q1".into(),
        by: if assumed { Author::Harness } else { owner() },
        value: json!(value),
        assumed,
    };
    let how = |told: &Told| json!(told.about("ask.q1").question);
    told.logs(answered("8080", true));
    assert_eq!(told.head()["open"], json!([]));
    assert_eq!(how(&told)["is"], "assumed");
    // It comes too late for the session, which is told of it as a message.
    let resume = What::Resume {
        interrupt_id: "q1".into(),
        payload: json!("9090"),
        say: "9090".into(),
        assumed: false,
    };
    told.writes("late", resume);
    let now = how(&told);
    assert_eq!(
        (&now["is"], &now["was"], &now["say"]),
        (&json!("changed"), &json!("8080"), &json!("9090"))
    );
}

#[test]
fn a_child_speaks_only_where_it_asks_and_does_it_in_the_conversation_of_its_lead() {
    let child = Opened {
        root: "s1".into(),
        parent: Some("s1".into()),
        ..opened("c1")
    };
    let mut told = Told::of(child, Some("tests"));
    told.says("p1", "Write them");
    told.replies("Done.");
    assert_eq!(told.ends(&["p1"], TurnEnd::Done), []);
    told.asks("q1");
    let shown = told.chat.shown(&"s1".into(), 0, NOW).unwrap();
    let by = By::Agent {
        session: "s1".into(),
        child: Some("tests".into()),
    };
    assert_eq!((shown.len(), &shown[0].post.by), (1, &by));
}

#[test]
fn an_aside_is_answered_beside_the_work_and_a_command_leaves_one_line() {
    let mut told = Told::new();
    let shown = |id: &str, asked: &str, said: &str| Body::Shown {
        id: id.into(),
        asked: asked.into(),
        blocks: vec![Block::text(said)],
    };
    told.says("p1", "Build it");
    let aside = told.logs(shown("p2", "/btw how far?", "Half."));
    assert_eq!(aside[0].say(), "how far?");
    assert_eq!(
        (&aside[1].thread, aside[1].say()),
        (&Some("p2".into()), "Half.".into())
    );
    let command = told.logs(shown("p3", "/model", "Set."));
    assert_eq!((command.len(), command[0].say()), (1, "/model".into()));
    assert!(
        told.about("p1").answer.is_none(),
        "the work still owes an answer"
    );
}

#[test]
fn what_a_session_unlearned_stays_and_is_marked_as_that() {
    let mut told = Told::new();
    told.says("p1", "One");
    told.says("p2", "Two");
    told.replies("Yes.");
    let answer = told.ends(&["p2"], TurnEnd::Done)[0].id.0.clone();
    told.logs(Body::Rewound {
        to: 3,
        touched: Vec::new(),
        left: Vec::new(),
    });
    let is = |id: &str| told.is(id, Look::Unlearned);
    assert_eq!([is("p1"), is("p2"), is(&answer)], [false, true, true]);
    assert_eq!(told.seen().len(), 4);
}
