//! What becomes of a file that two machines changed since they last had the same.
//!
//! The index of a memory goes by its lines and a setting by its keys: what one side added stays,
//! and what one side removed goes. Where both changed the same thing, and in every other file, the
//! later one counts, and the earlier is laid beside it.

use serde_json::{Map, Value};

use super::travel::text_of;
use super::which::{is_index, setting};

/// Lists whose order says nothing: what either side added is in both.
const SETS: [&str; 6] = [
    "permissions.allow",
    "permissions.deny",
    "permissions.ask",
    "permissions.additionalDirectories",
    "enabledMcpjsonServers",
    "disabledMcpjsonServers",
];

/// The versions of one thing. `base`: what both had last, where that is known.
#[derive(Debug)]
pub struct Sides<'a, T: ?Sized> {
    pub base: Option<&'a T>,
    pub ours: &'a T,
    pub theirs: &'a T,
    pub theirs_is_later: bool,
}

impl<'a, T: ?Sized> Sides<'a, T> {
    const fn later(&self) -> &'a T {
        if self.theirs_is_later {
            self.theirs
        } else {
            self.ours
        }
    }

    const fn earlier(&self) -> &'a T {
        if self.theirs_is_later {
            self.ours
        } else {
            self.theirs
        }
    }

    fn read<'b, U: ?Sized>(&self, read: impl Fn(&'a T) -> Option<&'b U>) -> Option<Sides<'b, U>> {
        Some(Sides {
            base: self.base.and_then(&read),
            ours: read(self.ours)?,
            theirs: read(self.theirs)?,
            theirs_is_later: self.theirs_is_later,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Merged {
    pub content: Vec<u8>,
    /// Something of the earlier version is not in it.
    pub is_lossy: bool,
}

/// One version of the file `name` made of two.
#[must_use]
pub fn merged(name: &str, sides: &Sides<'_, [u8]>) -> Merged {
    let put_together = match setting(name) {
        Some(key) => settings(key, sides),
        None => sides
            .read(text_of)
            .filter(|_| is_index(name))
            .map(|sides| index(&sides)),
    };
    put_together.unwrap_or_else(|| Merged {
        content: sides.later().to_vec(),
        is_lossy: true,
    })
}

/// The later one's order, without what the earlier side removed, then what that one added.
fn together<T: PartialEq + Clone>(base: &[T], later: &[T], earlier: &[T]) -> Vec<T> {
    let stays = |one: &&T| !base.contains(one) || earlier.contains(one);
    let mut all: Vec<T> = later.iter().filter(stays).cloned().collect();
    for one in earlier {
        if !base.contains(one) && !all.contains(one) {
            all.push(one.clone());
        }
    }
    all
}

fn index(sides: &Sides<'_, str>) -> Merged {
    let lines = |text: &'_ str| text.lines().map(ToOwned::to_owned).collect::<Vec<String>>();
    let base = sides.base.map(lines).unwrap_or_default();
    let all = together(&base, &lines(sides.later()), &lines(sides.earlier()));
    let mut text = all.join("\n");
    if sides.ours.ends_with('\n') || sides.theirs.ends_with('\n') {
        text.push('\n');
    }
    Merged {
        content: text.into_bytes(),
        is_lossy: false,
    }
}

fn settings(key: &str, sides: &Sides<'_, [u8]>) -> Option<Merged> {
    let read = |bytes: &[u8]| serde_json::from_slice::<Value>(bytes).ok();
    let (ours, theirs) = (read(sides.ours)?, read(sides.theirs)?);
    let base = sides.base.and_then(read);
    let mut merging = Merging {
        theirs_is_later: sides.theirs_is_later,
        contested: Vec::new(),
    };
    // Written down the way they have it, if it is the same.
    let value = match merging.one(key, [base.as_ref(), Some(&ours), Some(&theirs)]) {
        Some(value) if value != theirs => value.to_string().into_bytes(),
        _ => sides.theirs.to_vec(),
    };
    Some(Merged {
        content: value,
        is_lossy: !merging.contested.is_empty(),
    })
}

struct Merging {
    theirs_is_later: bool,
    /// Where both sides changed the same.
    contested: Vec<String>,
}

impl Merging {
    /// `base`, `ours` and `theirs` of what stands at `path`; `None`: nothing.
    fn one(&mut self, path: &str, all: [Option<&Value>; 3]) -> Option<Value> {
        let [base, ours, theirs] = all;
        if ours == theirs || base == theirs {
            return ours.cloned();
        }
        if base == ours {
            return theirs.cloned();
        }
        match (ours, theirs) {
            (Some(ours), Some(theirs)) => Some(self.both(path, base, ours, theirs)),
            // One side changed what the other removed: the change stays.
            _ => ours.or(theirs).cloned(),
        }
    }

    fn both(&mut self, path: &str, base: Option<&Value>, ours: &Value, theirs: &Value) -> Value {
        let sides = Sides {
            base,
            ours,
            theirs,
            theirs_is_later: self.theirs_is_later,
        };
        if let Some(maps) = sides.read(Value::as_object) {
            return Value::Object(self.maps(path, &maps));
        }
        let lists = sides.read(|value| value.as_array().map(Vec::as_slice));
        if let Some(lists) = lists.filter(|_| SETS.contains(&path)) {
            let base = lists.base.unwrap_or_default();
            return Value::Array(together(base, lists.later(), lists.earlier()));
        }
        self.contested.push(path.to_owned());
        sides.later().clone()
    }

    fn maps(&mut self, path: &str, sides: &Sides<'_, Map<String, Value>>) -> Map<String, Value> {
        let (ours, theirs) = (sides.ours, sides.theirs);
        let new = theirs.keys().filter(|key| !ours.contains_key(*key));
        let mut all = Map::new();
        for key in ours.keys().chain(new) {
            let base = sides.base.and_then(|base| base.get(key));
            let at = format!("{path}.{key}");
            let one = self.one(&at, [base, ours.get(key), theirs.get(key)]);
            all.extend(one.map(|one| (key.clone(), one)));
        }
        all
    }
}

#[cfg(test)]
#[path = "merge_tests.rs"]
mod tests;
