//! The list on the disk, beside the log: small, and read without the log. The log stays the one
//! place where a change is written before it holds; this is what it came to, up to a named event.
//! What came after is read from the log's end, so a copy that is behind is as good as a new one,
//! and one that is gone, damaged or of another version is made again.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::List;
use crate::model::paths::Home;
use crate::session::event::{Body, Event};
use crate::session::ids::{ItemId, SessionId};
use crate::session::log::{self, LogError};
use crate::session::reading::{Glance, live};

/// Raised with every change of what the file holds.
const VERSION: u32 = 2;

#[must_use]
pub fn file(dir: &Path) -> PathBuf {
    dir.join("list.json")
}

/// A session's list, and as much of its state as says whether somebody is to go on with it.
#[derive(Debug, Default, Serialize, Deserialize)]
pub struct Saved {
    version: u32,
    /// The last event that is in it.
    pub upto: u64,
    /// What was said and is not part of a turn that ended: while there is something, a turn is
    /// open.
    pub said: Vec<ItemId>,
    pub list: List,
}

/// The same, to be written without a copy.
#[derive(Serialize)]
struct Now<'a> {
    version: u32,
    upto: u64,
    said: &'a [ItemId],
    list: &'a List,
}

/// The bytes of the file, as `glance` is after event `upto`.
pub fn bytes(glance: &Glance, upto: u64) -> serde_json::Result<Vec<u8>> {
    serde_json::to_vec(&Now {
        version: VERSION,
        upto,
        said: glance.unanswered(),
        list: glance.list(),
    })
}

impl List {
    /// Find the items by their names again.
    fn index(&mut self) {
        let mut index = super::Index::default();
        for (at, item) in self.items.iter().enumerate() {
            index.add(at, item);
        }
        self.index = index;
    }
}

impl Saved {
    /// What the copy in `dir` holds, if it is of use.
    fn read(dir: &Path) -> Option<Self> {
        let text = std::fs::read(file(dir)).ok()?;
        let mut saved: Self = serde_json::from_slice(&text).ok()?;
        saved.list.index();
        (saved.version == VERSION).then_some(saved)
    }

    /// `false`: it goes back behind this copy.
    fn take(&mut self, event: &Event) -> bool {
        self.upto = event.seq;
        match &event.body {
            Body::Rewound { .. } => return false,
            Body::Said { id, .. } => self.said.push(id.clone()),
            Body::Ended { said, .. } => self.said.retain(|id| !said.contains(id)),
            _ => {}
        }
        self.list.take(event, !self.said.is_empty());
        true
    }

    fn of(events: &[Event]) -> Self {
        let glance = Glance::of(live(events));
        Self {
            version: VERSION,
            upto: events.last().map_or(0, |event| event.seq),
            said: glance.unanswered().to_vec(),
            list: glance.into_list(),
        }
    }
}

/// The list of session `id` as it is now.
pub fn load(home: &Home, id: &SessionId) -> Result<Saved, LogError> {
    let dir = log::dir_of(home, id)?;
    if let Some(mut saved) = Saved::read(&dir) {
        let later = log::read(home, id, saved.upto)?;
        if later.iter().all(|event| saved.take(event)) {
            return Ok(saved);
        }
    }
    Ok(Saved::of(&log::read(home, id, 0)?))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::block::Block;
    use crate::session::event::{Author, TurnEnd};
    use crate::session::list::{Added, ListChange};
    use crate::session::log::{Writer, testkit::opened};

    fn said(id: &str) -> Body {
        Body::Said {
            id: id.into(),
            by: Author::Owner { at: "t".into() },
            content: vec![Block::text("go")],
        }
    }

    #[test]
    fn a_copy_and_the_end_of_the_log_give_what_the_whole_log_gives() {
        let folder = tempfile::tempdir().unwrap();
        let home = Home::at(folder.path());
        let mut log = Writer::open(&home, opened("k")).unwrap();
        let dir = log::dir_of(&home, &"k".into()).unwrap();
        let all = [
            said("s1"),
            Body::listed("i1", ListChange::Add(Added::new("one"))),
            Body::listed(
                "i2",
                ListChange::Add(Added {
                    needs: vec!["i1".into()],
                    ..Added::new("two")
                }),
            ),
            Body::listed("i1", ListChange::Start),
            Body::Ended {
                said: vec!["s1".into()],
                how: TurnEnd::Done,
            },
        ];
        for body in all {
            log.append(body).unwrap();
            let whole = Saved::of(&log::read(&home, &"k".into(), 0).unwrap());
            let loaded = load(&home, &"k".into()).unwrap();
            let bytes = |saved: &Saved| serde_json::to_string(saved).unwrap();
            assert_eq!(bytes(&loaded), bytes(&whole));
            // The names are found again.
            let items = loaded.list.items().iter();
            assert!(items.clone().all(|i| loaded.list.get(&i.id) == Some(i)));
            // The next one starts from a copy that is one event behind.
            std::fs::write(file(&dir), serde_json::to_vec(&whole).unwrap()).unwrap();
        }
        std::fs::write(file(&dir), "{\"version\":").unwrap();
        assert_eq!(load(&home, &"k".into()).unwrap().list.items().len(), 2);
        log.append(Body::Rewound {
            to: 3,
            touched: vec![],
            left: vec![],
        })
        .unwrap();
        assert_eq!(load(&home, &"k".into()).unwrap().list.items(), []);
    }
}
