use serde_json::json;

use super::*;

#[test]
fn the_side_that_changed_counts_and_an_edit_is_kept_over_a_deletion() {
    let agreed = |here: u8, there: u8| {
        let (here, there) = (json!(here), json!(there));
        Some(Agreed { here, there })
    };
    let none = Value::Null;
    for (here, there, agreed, wanted) in [
        // Never agreed: what the store has, or had, counts; what it never heard of goes in.
        (json!(1), None, None, Step::Give),
        (none.clone(), Some(json!(1)), None, Step::Take),
        (json!(1), Some(json!(2)), None, Step::Take),
        (json!(1), Some(none.clone()), None, Step::Take),
        (json!(1), Some(json!(1)), None, Step::Same),
        (none.clone(), Some(none.clone()), None, Step::Same),
        (none.clone(), None, None, Step::Same),
        // One side changed.
        (json!(1), Some(json!(2)), agreed(1, 1), Step::Take),
        (json!(2), Some(json!(1)), agreed(1, 1), Step::Give),
        (none.clone(), Some(json!(1)), agreed(1, 1), Step::Give),
        (json!(1), Some(none.clone()), agreed(1, 1), Step::Take),
        // Both did.
        (json!(3), Some(json!(2)), agreed(1, 1), Step::Give),
        (json!(3), Some(none.clone()), agreed(1, 1), Step::Give),
        (none, Some(json!(2)), agreed(1, 1), Step::Take),
        // This machine does not know all of what the store has, and says nothing against it.
        (json!(1), Some(json!(9)), agreed(1, 9), Step::Same),
        (json!(1), Some(json!(8)), agreed(1, 9), Step::Take),
        // The store lost it.
        (json!(1), None, agreed(1, 1), Step::Give),
    ] {
        let is = step(&here, there.as_ref(), agreed.as_ref());
        assert_eq!(is, wanted, "{here} and {there:?}, once {agreed:?}");
    }
}

fn all(names: &[(&str, &str)]) -> BTreeMap<String, Option<String>> {
    let who = |who: &str| (!who.is_empty()).then(|| who.to_owned());
    let all = names.iter();
    all.map(|(name, is)| ((*name).to_owned(), who(is)))
        .collect()
}

const NONE: [&str; 0] = [];

#[test]
fn an_account_gets_the_name_it_has_in_the_store_also_when_two_change_theirs() {
    let called = |here: &[(&str, &str)], there: &[(&str, &str)]| {
        let names = names(&all(here), &all(there));
        let names = names.iter().map(|(from, to)| format!("{from}>{to}"));
        names.collect::<Vec<_>>()
    };
    assert_eq!(called(&[("job", "1")], &[("work", "1")]), ["job>work"]);
    assert_eq!(
        called(&[("job", "1")], &[("job", "1"), ("work", "1")]),
        NONE
    );
    assert_eq!(called(&[("job", "")], &[("work", "")]), NONE);
    let (two, turned) = ([("a", "1"), ("b", "2")], [("a", "2"), ("b", "1")]);
    assert_eq!(called(&two, &turned), ["a>b", "b>a"]);
    // `b` keeps its name, and so does whoever would have needed it.
    assert_eq!(called(&two, &[("b", "1")]), NONE);
    let three = [("a", "1"), ("b", "2"), ("c", "3")];
    assert_eq!(called(&three, &[("b", "1"), ("c", "2")]), NONE);
}
