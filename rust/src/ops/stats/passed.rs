//! How often work passed its check, by its kind and the model that did it.

use super::{column, group, number};
use crate::model::kinds::Kind;
use crate::model::roles::Role;
use crate::router::placing::{self, Outcome};
use crate::session::block::{Block, Cell};

/// How often the check of a piece of work passed, by which the router places the next. What is on
/// record from before work had a kind stands under its role.
pub(super) fn passed(outcomes: &[Outcome]) -> Option<Block> {
    let (known, old): (Vec<Outcome>, Vec<Outcome>) =
        outcomes.iter().cloned().partition(|one| one.kind.is_some());
    let by_kind = Kind::ALL.map(|kind| {
        let usual = placing::usual_min(kind, &known).map(|min| format!("{min} min"));
        let seen = placing::record_of_kind(kind, &known);
        let first = placing::at_once(kind, &known);
        let first = first.map(|(good, all)| format!("{good} of {all}"));
        let more = [usual, first].map(Option::unwrap_or_default);
        (kind.to_string(), more, seen)
    });
    let by_role = Role::ALL.map(|role| {
        let seen = placing::record_of(role, &old);
        (role.to_string(), Default::default(), seen)
    });
    let mut rows = Vec::new();
    for (work, more, seen) in by_kind.into_iter().chain(by_role) {
        for (tier, (good, all)) in seen {
            let counts = [good, all].map(|count| number(count as u64));
            let mut row = vec![Cell::Words(work.clone()), Cell::Words(tier.to_string())];
            row.extend(counts);
            row.extend(more.iter().cloned().map(Cell::Words));
            rows.push(row);
        }
    }
    (!outcomes.is_empty()).then(|| table(rows))
}

fn table(rows: Vec<Vec<Cell>>) -> Block {
    let names = [
        "work",
        "model",
        "passed",
        "of the last",
        "usual time",
        "at once",
    ];
    let table = Block::Table {
        columns: names.map(|name| column(name, None)).into(),
        rows,
    };
    let title = "Checks of work on this machine, by which the next is placed";
    group(title, vec![table])
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn the_checks_of_children_are_counted_by_the_work_and_its_model() {
        let ended = |id: &str, kind: Option<Kind>, tries: &[(&str, bool)]| Outcome {
            id: id.into(),
            at: 0,
            role: "coding".into(),
            kind,
            ms: 60_000,
            effort: None,
            attempt: u32::from(kind.is_some()),
            tries: tries
                .iter()
                .map(|(tier, ok)| ((*tier).into(), *ok))
                .collect(),
        };
        let outcomes = [
            ended("a", None, &[("T4", false), ("T3", true)]),
            ended("b", None, &[("T4", true)]),
            ended("c", Some(Kind::Debugging), &[("T3", true)]),
        ];
        let said = passed(&outcomes).unwrap().say();
        for line in [
            "coding | T3 | 1 | 1",
            "coding | T4 | 1 | 2",
            "debugging | T3 | 1 | 1 |  | 1 of 1",
        ] {
            assert!(said.contains(line), "{line} in\n{said}");
        }
        assert_eq!(passed(&[]), None);
    }
}
