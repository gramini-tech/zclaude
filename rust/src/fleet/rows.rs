//! The news: rows that each machine writes of itself alone and every other one passes on. Of two
//! rows of one name the newer counts, by when that machine's daemon started and its count since. So
//! any order of arrival gives the same table, and one number for each machine says what is missing.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Mutex, MutexGuard, PoisonError};

use bytes::Bytes;
use serde_json::Value;
use tokio::sync::watch;

pub use crate::wire::made::{Row, Seen};

/// The most that goes in one message; the rest follows in the next.
const MOST: usize = 1 << 20;

/// How far somebody has a machine's rows: its start, and the count of the last one.
pub type Upto = (u64, u64);

/// What one machine said.
#[derive(Debug, Default)]
struct Told {
    upto: Upto,
    /// By their names, each with its count. An empty value: it is no more.
    rows: BTreeMap<String, (u64, Bytes)>,
}

#[derive(Debug)]
struct Table {
    me: String,
    of: BTreeMap<String, Told>,
}

/// The table, and word of every change of it.
#[derive(Debug)]
pub struct News {
    table: Mutex<Table>,
    changed: watch::Sender<()>,
}

impl News {
    /// `born`: when this daemon started, in milliseconds.
    #[must_use]
    pub fn new(me: &str, born: u64) -> Self {
        let mine = Told {
            upto: (born, 0),
            rows: BTreeMap::new(),
        };
        let table = Table {
            me: me.to_owned(),
            of: BTreeMap::from([(me.to_owned(), mine)]),
        };
        Self {
            table: Mutex::new(table),
            changed: watch::channel(()).0,
        }
    }

    fn table(&self) -> MutexGuard<'_, Table> {
        self.table.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Wakes whenever anything here changed.
    #[must_use]
    pub fn changes(&self) -> watch::Receiver<()> {
        self.changed.subscribe()
    }

    /// Say something of this machine; `None`: it is no more. What was said already is no news.
    pub fn say(&self, what: &str, value: Option<&Value>) {
        let value = value.map(ToString::to_string).unwrap_or_default();
        let is_new = self.table().say(what, value.into());
        if is_new {
            self.changed.send_replace(());
        }
    }

    /// Take what another machine passed on. The machines of which that was news.
    pub fn take(&self, rows: Vec<Row>) -> BTreeSet<String> {
        let mut table = self.table();
        let news = rows.into_iter().filter_map(|row| table.take(row));
        let news: BTreeSet<String> = news.collect();
        drop(table);
        if !news.is_empty() {
            self.changed.send_replace(());
        }
        news
    }

    /// Another machine holds rows of this one from a later start: the clock was set back since.
    /// This start counts as later still, or nobody would take its news.
    pub fn outlive(&self, seen: &Seen) {
        let mut table = self.table();
        let me = table.me.clone();
        if seen.machine == me
            && let Some(mine) = table.of.get_mut(&me)
            && seen.born > mine.upto.0
        {
            mine.upto.0 = seen.born + 1;
            drop(table);
            self.changed.send_replace(());
        }
    }

    /// How far each of `machines` is known here.
    #[must_use]
    pub fn have(&self, machines: &[String]) -> Vec<Seen> {
        let table = self.table();
        let seen = |machine: &String| {
            let (born, n) = table.of.get(machine).map_or((0, 0), |told| told.upto);
            Seen {
                machine: machine.clone(),
                born,
                n,
            }
        };
        machines.iter().map(seen).collect()
    }

    /// What is newer than `upto` of each machine named there, as much as fits a message; `upto`
    /// moves on with it.
    pub fn newer(&self, upto: &mut BTreeMap<String, Upto>) -> Vec<Row> {
        let table = self.table();
        let mut left = MOST;
        let mut out = Vec::new();
        for (machine, upto) in upto {
            if let Some(told) = table.of.get(machine) {
                out.extend(told.newer(machine, upto, &mut left));
            }
        }
        out
    }

    /// Every row of `machine` whose name begins with `kind`, without that beginning.
    #[must_use]
    pub fn all(&self, machine: &str, kind: &str) -> Vec<(String, Value)> {
        let table = self.table();
        let told = table.of.get(machine);
        told.map_or_else(Vec::new, |told| told.of_kind(kind).collect())
    }

    /// The same of all machines but this one.
    #[must_use]
    pub fn of_others(&self, kind: &str) -> Vec<(String, Value)> {
        let table = self.table();
        let others = table.of.iter().filter(|(machine, _)| **machine != table.me);
        others.flat_map(|(_, told)| told.of_kind(kind)).collect()
    }

    #[must_use]
    pub fn one(&self, machine: &str, what: &str) -> Option<Value> {
        let table = self.table();
        let (_, value) = table.of.get(machine)?.rows.get(what)?;
        serde_json::from_slice(value).ok()
    }

    /// Forget every machine but these and this one.
    pub fn keep(&self, machines: &[String]) {
        let mut table = self.table();
        let me = table.me.clone();
        table
            .of
            .retain(|machine, _| *machine == me || machines.contains(machine));
    }

    /// This machine is known by another name now.
    pub fn call_me(&self, name: &str) {
        let mut table = self.table();
        let was = std::mem::replace(&mut table.me, name.to_owned());
        if was != name
            && let Some(mine) = table.of.remove(&was)
        {
            table.of.insert(name.to_owned(), mine);
            drop(table);
            self.changed.send_replace(());
        }
    }
}

impl Table {
    fn say(&mut self, what: &str, value: Bytes) -> bool {
        let Some(mine) = self.of.get_mut(&self.me) else {
            return false;
        };
        let was = mine.rows.get(what).map(|(_, value)| value);
        if was.map_or(value.is_empty(), |was| *was == value) {
            return false;
        }
        mine.upto.1 += 1;
        mine.rows.insert(what.to_owned(), (mine.upto.1, value));
        true
    }

    /// The machine whose row this is, where the row is news.
    fn take(&mut self, row: Row) -> Option<String> {
        if row.machine == self.me {
            return None;
        }
        let told = self.of.entry(row.machine.clone()).or_default();
        if (row.born, row.n) <= told.upto {
            return None;
        }
        if row.born > told.upto.0 {
            // Another start of that daemon: what the last one said is over.
            told.rows.clear();
        }
        told.upto = (row.born, row.n);
        told.rows.insert(row.what, (row.n, row.value));
        Some(row.machine)
    }
}

impl Told {
    fn of_kind<'a>(&'a self, kind: &'a str) -> impl Iterator<Item = (String, Value)> + 'a {
        let rows = self.rows.range(kind.to_owned()..);
        let rows =
            rows.map_while(move |(what, (_, value))| Some((what.strip_prefix(kind)?, value)));
        rows.filter_map(|(name, value)| {
            Some((name.to_owned(), serde_json::from_slice(value).ok()?))
        })
    }

    fn newer(&self, machine: &str, upto: &mut Upto, left: &mut usize) -> Vec<Row> {
        let (born, _) = self.upto;
        let after = if upto.0 == born { upto.1 } else { 0 };
        let rows = self.rows.iter().filter(|(_, (n, _))| *n > after);
        let mut rows: Vec<_> = rows.collect();
        // In the order they were written: whoever has one has all before it.
        rows.sort_by_key(|(_, (n, _))| *n);
        if upto.0 > born {
            rows.clear();
        }
        let fits = |(_, (_, value)): &(&String, &(u64, Bytes))| {
            let has_room = *left > 0;
            *left = left.saturating_sub(value.len() + 1);
            has_room
        };
        let rows: Vec<Row> = rows
            .into_iter()
            .take_while(fits)
            .map(|(what, (n, value))| Row {
                machine: machine.to_owned(),
                born,
                n: *n,
                what: what.clone(),
                value: value.clone(),
            })
            .collect();
        if let Some(last) = rows.last() {
            *upto = (born, last.n);
        }
        rows
    }
}

#[cfg(test)]
#[path = "rows_tests.rs"]
mod tests;
