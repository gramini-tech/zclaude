use super::*;
use crate::shared::list::{At, Written};

fn there(named: &[(&str, u64)], packs: &[(&str, &[(&str, u64)])]) -> There {
    let part = |(sha, size): &(&str, u64)| ((*sha).to_owned(), *size);
    let written = |(sha, size): &(&str, u64)| {
        let at = At {
            ms: 1,
            by: "a".to_owned(),
        };
        let written = Written {
            at,
            sha: Some((*sha).to_owned()),
            was: None,
            size: *size,
            mode: 0o644,
            is_link: false,
            edited_ms: 0,
            over: None,
            knows: BTreeMap::new(),
        };
        (format!("rules/{sha}.md"), written)
    };
    let packs = packs.iter();
    There {
        list: List(named.iter().map(written).collect()),
        packs: packs
            .map(|(file, parts)| ((*file).to_owned(), parts.iter().map(part).collect()))
            .collect(),
    }
}

fn names(groups: &[Vec<Part>]) -> Vec<Vec<&str>> {
    fn names(group: &[Part]) -> Vec<&str> {
        group.iter().map(|(sha, _)| sha.as_str()).collect()
    }
    groups.iter().map(|group| names(group)).collect()
}

#[test]
fn what_no_pack_has_is_put_into_full_ones() {
    let is = there(
        &[("a", 1), ("b", FULL), ("c", 5), ("d", FULL * 3)],
        &[("1", &[("a", 1)])],
    );
    assert_eq!(names(&is.missing()), [vec!["b"], vec!["c"], vec!["d"]]);
    let small = there(&[("a", 1), ("b", 2), ("c", FULL - 3)], &[]);
    assert_eq!(names(&small.missing()), [["a", "b", "c"]]);
}

#[test]
fn a_pack_that_is_mostly_waste_goes_and_what_is_of_use_in_it_is_packed_again() {
    let mut is = there(
        &[("a", 1), ("b", 6)],
        &[
            ("mostly", &[("a", 1), ("old", 9)]),
            ("useful", &[("b", 6), ("older", 5)]),
            ("none", &[("oldest", 1)]),
        ],
    );
    let waste: Vec<String> = is.waste().into_keys().collect();
    assert_eq!(waste, ["mostly", "none"]);
    assert_eq!(names(&is.missing()), [["a"]]);
}
