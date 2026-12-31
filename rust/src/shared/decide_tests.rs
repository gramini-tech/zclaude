use std::collections::BTreeMap;

use super::*;

fn at(ms: i64) -> At {
    At {
        ms,
        by: "b".to_owned(),
    }
}

fn written(ms: i64, sha: Option<&str>) -> Written {
    Written {
        at: at(ms),
        sha: sha.map(ToOwned::to_owned),
        was: sha.is_none().then(|| "old".to_owned()),
        size: 0,
        mode: 0o644,
        is_link: false,
        edited_ms: 0,
        over: None,
        knows: BTreeMap::new(),
    }
}

#[test]
fn each_way_a_file_can_differ_has_one_answer() {
    use Step::{Agree, Give, Merge, Nothing};
    const TAKE: Step = Step::Take { lost: false };
    let agreed = |sha: &str| {
        let sha = Some(sha.to_owned()).filter(|sha| !sha.is_empty());
        Some(Agreed {
            at: at(1),
            sha,
            before: Vec::new(),
        })
    };
    let (same, new, gone) = (
        written(1, Some("x")),
        written(2, Some("y")),
        written(2, None),
    );
    for (here, there, agreed, wanted) in [
        // Nobody wrote it down yet.
        (Some("x"), None, None, Give),
        (None, None, None, Nothing),
        // The two meet.
        (None, Some(&new), None, TAKE),
        (Some("y"), Some(&new), None, Agree),
        (Some("x"), Some(&new), None, Merge),
        (Some("old"), Some(&gone), None, TAKE),
        (Some("x"), Some(&gone), None, Give),
        (None, Some(&gone), None, Agree),
        // Changed on no side, on one, and on both.
        (Some("x"), Some(&same), agreed("x"), Nothing),
        (Some("z"), Some(&same), agreed("x"), Give),
        (None, Some(&same), agreed("x"), Give),
        (Some("x"), Some(&new), agreed("x"), TAKE),
        (Some("x"), Some(&gone), agreed("x"), TAKE),
        (Some("z"), Some(&new), agreed("x"), Merge),
        (Some("z"), Some(&gone), agreed("x"), Give),
        (None, Some(&new), agreed("x"), TAKE),
        // It was deleted, and there is one again.
        (Some("x"), Some(&written(1, None)), agreed(""), Give),
        (None, Some(&new), agreed(""), TAKE),
    ] {
        let next = step("a", here, there, agreed.as_ref());
        assert_eq!(next, wanted, "{here:?} {there:?} {agreed:?}");
    }
    let over = Written {
        over: Some(at(1)),
        ..new.clone()
    };
    let next = step("a", Some("x"), Some(&over), agreed("x").as_ref());
    assert_eq!(next, Step::Take { lost: true });
    // Two machines changed it before either heard of the other.
    let mine = Agreed {
        at: At {
            ms: 1,
            by: "a".to_owned(),
        },
        ..agreed("x").unwrap()
    };
    let is = |here: &str, there: &Written| step("a", Some(here), Some(there), Some(&mine));
    assert_eq!(is("x", &gone), Give);
    assert_eq!(is("x", &new), Merge);
    for (ms, wanted) in [(0, Merge), (1, TAKE)] {
        let knows = Written {
            knows: BTreeMap::from([("a".to_owned(), ms)]),
            ..new.clone()
        };
        assert_eq!(is("x", &knows), wanted);
    }
}

#[test]
fn what_both_began_from_is_kept_while_only_one_goes_on() {
    let mut agreed = Agreed {
        at: at(1),
        sha: Some("0".to_owned()),
        before: Vec::new(),
    };
    for version in 1..20 {
        let sha = Some(version.to_string());
        let before = agreed.and_before();
        agreed = Agreed {
            at: at(version),
            sha,
            before,
        };
    }
    assert_eq!(agreed.before.len(), KEPT);
    let base = |was: Option<&str>| {
        let there = Written {
            was: was.map(ToOwned::to_owned),
            ..written(30, Some("theirs"))
        };
        agreed.base(&there).cloned().unwrap()
    };
    assert_eq!(base(Some("17")), "17", "it began from this one");
    assert_eq!(base(Some("elsewhere")), "0");
    assert_eq!(base(None), "0");
}
