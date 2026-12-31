use super::index::Gap;
use super::index::Part;
use super::*;
use crate::fleet::sealed::FULL;
use crate::inbox::chat::Chat;
use crate::inbox::room::Writer;
use crate::session::ids::PileId;

fn part(machine: &str, from: u64, upto: u64, bytes: u64) -> Part {
    Part {
        machine: machine.into(),
        born: 1,
        from,
        upto,
        bytes,
        out: 0,
    }
}

fn writer(machine: &str) -> Writer {
    part(machine, 1, 1, 0).writer()
}

/// What is there: each file with what is in it.
fn there(parts: &[(&str, Part)]) -> Index {
    let mut index = Index::default();
    for (file, part) in parts {
        index.puts((*file).to_owned(), part.clone(), &[]);
    }
    index
}

#[test]
fn what_no_file_has_is_found_also_between_two_and_never_what_is_not_here() {
    let index = there(&[
        ("1", part("den", 1, 3, 9)),
        ("2", part("den", 6, 7, 9)),
        ("3", part("lab", 1, 9, 9)),
    ]);
    let have = [("den", 10), ("hall", 2), ("lab", 4)];
    let have = have.map(|(machine, n)| (writer(machine), n)).into();
    let gaps: [Gap; 3] = [
        (writer("den"), 4, 5),
        (writer("den"), 8, 10),
        (writer("hall"), 1, 2),
    ];
    assert_eq!(index.gaps(&have), gaps);
    assert_eq!(
        index.gaps(&[(writer("den"), 4)].into()),
        [(writer("den"), 4, 4)]
    );
}

#[test]
fn small_files_become_one_and_a_full_one_is_left_alone() {
    let index = there(&[
        ("full", part("den", 1, 100, FULL)),
        ("a", part("den", 101, 110, 500)),
        ("b", part("den", 111, 112, 200)),
        ("other", part("lab", 1, 112, 100)),
    ]);
    let joined = |bytes| index.joined(&part("den", 113, 113, bytes));
    assert_eq!(joined(100), (101, vec!["b".into(), "a".into()]));
    assert_eq!(joined(50), (113, vec![]));
    assert_eq!(joined(FULL), (113, vec![]));
}

#[test]
fn two_leaders_that_both_began_a_month_make_one_of_it_and_a_lost_file_is_brought_again() {
    let volume = |file: &str, part: Part| {
        let mut volume = there(&[(file, part)]).volumes.pop_first().unwrap().1;
        volume.file = Some(format!("list-{file}"));
        volume
    };
    let mut index = Index::default();
    index.takes(volume("1", part("den", 1, 3, 9)));
    assert_eq!(index.changed, BTreeSet::new());
    index.takes(volume("2", part("lab", 1, 3, 9)));
    assert_eq!(index.volumes.len(), 1);
    assert_eq!(
        (index.changed.len(), &index.out),
        (1, &vec!["list-2".to_owned()])
    );
    let pile = PileId("h1".into());
    index.puts_pile("2026-01".into(), pile.clone(), vec!["3".into(), "4".into()]);
    index.loses(&"3".into());
    assert_eq!(index.pile(&pile), None);
    assert_eq!(index.out[1..], ["3", "4"]);
    index.loses(&"1".into());
    assert_eq!(
        index.gaps(&[(writer("den"), 3)].into()),
        [(writer("den"), 1, 3)]
    );
}

impl Index {
    /// Whether all of `chat` is there, and nothing that was taken out of it.
    pub fn has_all_of(&self, chat: &Chat) -> bool {
        let shown = chat.shown_files();
        self.gaps(&chat.lengths()).is_empty()
            && shown.iter().all(|pile| self.pile(pile).is_some())
            && !self
                .in_order()
                .iter()
                .any(|(_, part)| part.out != chat.part(&part.writer(), part.from, part.upto).out)
    }
}
