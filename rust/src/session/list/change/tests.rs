use serde_json::{Value, json};

use super::*;

/// One of each kind of change, by the word that the log has for it.
pub(in crate::session::list) fn each() -> Vec<(&'static str, ListChange)> {
    let done = || (CallId("c".into()), Level::Checked);
    let verify = |ok| ListChange::Verify {
        ok,
        by: How::Look,
        shown: "seen".into(),
    };
    let (evidence, level) = done();
    let old = done();
    vec![
        ("start", ListChange::Start),
        ("done", ListChange::Done { evidence, level }),
        ("verify ok", verify(true)),
        ("verify not ok", verify(false)),
        (
            "fail",
            ListChange::Fail {
                why: Failure::Crashed,
            },
        ),
        ("cancel", ListChange::Cancel { why: "no".into() }),
        ("give", ListChange::Give { to: "b".into() }),
        (
            "set",
            ListChange::Set(Changed {
                check: Some(How::Look),
                ..Changed::default()
            }),
        ),
        (
            "set rank",
            ListChange::Set(Changed {
                rank: Some(Rank::FIRST),
                ..Changed::default()
            }),
        ),
        (
            "set status",
            ListChange::Set(Changed {
                status: Some("half of it".into()),
                ..Changed::default()
            }),
        ),
        (
            "close",
            ListChange::Close {
                evidence: old.0,
                level: old.1,
            },
        ),
    ]
}

#[test]
fn a_change_is_read_as_it_was_written() {
    for (_, change) in each() {
        let written = serde_json::to_value(&change).unwrap();
        assert_eq!(
            serde_json::from_value::<ListChange>(written).unwrap(),
            change
        );
    }
    let add = ListChange::Add(Added {
        rank: Rank::FIRST,
        needs: vec!["i1".into()],
        ..Added::new("x")
            .of(Kind::Review)
            .shown_by(How::Run("make".into()))
    });
    let written = serde_json::to_value(&add).unwrap();
    assert_eq!(
        written,
        json!({"do": "add", "text": "x", "kind": "review", "rank": 1, "check": {"run": "make"}, "needs": ["i1"]})
    );
}

#[test]
fn what_an_older_log_says_is_understood_and_what_a_newer_one_says_is_kept() {
    let read = |value: Value| serde_json::from_value::<ListChange>(value).unwrap();
    let add = read(json!({"do": "add", "text": "why?", "question": true}));
    let ListChange::Add(added) = add else {
        panic!()
    };
    assert_eq!((added.rank, added.is_question()), (Rank::default(), true));
    let drop = read(json!({"do": "drop", "owner_words": "leave it"}));
    assert_eq!(
        drop,
        ListChange::Cancel {
            why: "leave it".into()
        }
    );
    let close = read(json!({"do": "close", "evidence": "c", "level": "ran"}));
    assert_eq!(close.brings(), Some(Stage::Verified));
    let newer = json!({"do": "praise", "how": "much"});
    let kept = read(newer.clone());
    assert!(matches!(kept, ListChange::Other(_)));
    assert_eq!(serde_json::to_value(kept).unwrap(), newer);
}

#[test]
fn waiting_never_makes_an_item_urgent() {
    let last = Rank::of(9).unwrap();
    assert_eq!(last.risen(3).number(), 6);
    assert_eq!(last.risen(u64::MAX), Rank::FIRST);
    assert_eq!(Rank::URGENT.risen(4), Rank::URGENT);
    assert_eq!(Rank::of(10), None);
}
