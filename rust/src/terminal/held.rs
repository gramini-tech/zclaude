//! A terminal as its holder has it: the program in it, what it has drawn, and what was typed.

use std::collections::HashMap;
use std::io::{Read, Write as _};
use std::sync::{Arc, Mutex};
use std::thread::{sleep, spawn};
use std::time::Duration;

use portable_pty::Child;
use tokio::sync::{mpsc, watch};
use tokio::time::Instant;

use super::drawing::{Drawing, fit};
use super::front::{Front, name_of};
use super::locked;
use super::page::Beside;
use crate::native::keep::pty::{Keyboard, Opened};
use crate::wire::made::{Drawn, Facts, Keys, Size};

/// So many pieces wait for a program that does not read.
const TYPED: usize = 64;
/// How much of it is told once the program has ended.
const LAST: usize = 16 << 10;
/// How long the last of the output may take to come once the program has ended.
const REST: Duration = Duration::from_millis(500);
const LOOK: Duration = Duration::from_millis(20);
/// How often it is looked whether anybody still needs it.
const SELDOM: Duration = Duration::from_mins(1);
/// How soon it is looked again what runs in front.
const OFTEN: Duration = Duration::from_secs(1);

pub(super) struct Terminal {
    /// What the daemon is told of it.
    pub facts: watch::Sender<Facts>,
    shown: Mutex<Shown>,
    moved: watch::Sender<u64>,
    keys: mpsc::Sender<Vec<u8>>,
    pub front: Front,
}

/// What a terminal shows, and to whom it belongs.
struct Shown {
    drawing: Drawing,
    size: Size,
    /// How many bytes each page has typed.
    typed: HashMap<String, u64>,
    /// Who typed last: the size is theirs.
    typist: String,
    /// When somebody last looked or typed, or something was drawn.
    used: Instant,
}

/// Somebody looks for as long as this lives.
pub(super) struct Looks<'a>(&'a Terminal);

impl Drop for Looks<'_> {
    fn drop(&mut self) {
        self.0.facts.send_modify(|facts| facts.viewers -= 1);
        locked(&self.0.shown).used = Instant::now();
    }
}

fn types(mut keyboard: Keyboard, mut typed: mpsc::Receiver<Vec<u8>>) {
    while let Some(keys) = typed.blocking_recv() {
        if keyboard.write_all(&keys).is_err() {
            return;
        }
    }
}

/// Take in all that is drawn.
fn reads(terminal: &Terminal, mut drawn: Box<dyn Read + Send>) {
    let mut piece = [0u8; 16 * 1024];
    // On Linux the end of the program is an error here.
    while let Ok(n @ 1..) = drawn.read(&mut piece) {
        let answers = locked(&terminal.shown).draws(piece.get(..n).unwrap_or_default());
        if !answers.is_empty() {
            // A program that does not read does not hear them either.
            let _ = terminal.keys.try_send(answers);
        }
        terminal.moves();
    }
}

/// Wait for the end of the program, and for the last of what it drew.
fn minds(terminal: &Terminal, mut child: Box<dyn Child + Send + Sync>, has_all: impl Fn() -> bool) {
    let status = child.wait();
    let looks = REST.as_millis() / LOOK.as_millis();
    let _ = (0..looks).find(|_| {
        sleep(LOOK);
        has_all()
    });
    let last = locked(&terminal.shown).drawing.last(LAST).into();
    terminal.facts.send_modify(|facts| {
        facts.ended = Some(status.map_or(-1, |status| status.exit_code().cast_signed()));
        facts.last = last;
        facts.runs.clear();
    });
    terminal.moves();
}

/// Say what runs in front, as often as that changes.
pub(super) async fn names_the_front(terminal: &Terminal) {
    let (mut moved, mut last) = (terminal.moved(), None);
    while moved.changed().await.is_ok() {
        let now = terminal.front.pid();
        if let Some(pid) = now.filter(|_| now != last) {
            let name = name_of(pid).await;
            terminal.facts.send_if_modified(|facts| {
                let is_new = facts.ended.is_none() && facts.runs != name;
                is_new.then(|| facts.runs = name).is_some()
            });
        }
        last = now;
        tokio::time::sleep(OFTEN).await;
    }
}

impl Shown {
    fn new(size: Size) -> Self {
        Self {
            drawing: Drawing::new(size),
            size,
            typed: HashMap::new(),
            typist: String::new(),
            used: Instant::now(),
        }
    }

    /// What the program hears of what it drew.
    fn draws(&mut self, piece: &[u8]) -> Vec<u8> {
        self.used = Instant::now();
        self.drawing.draws(piece)
    }

    /// Whether the terminal has another size from now on.
    fn has_size(&mut self, size: Size) -> bool {
        let is_new = self.size != size && size.cols > 0 && size.rows > 0;
        if is_new {
            self.size = size;
            self.drawing.is_now(size);
        }
        is_new
    }

    /// What of `keys` was not typed yet. `None`: something before them never came.
    fn types(&mut self, viewer: &str, keys: &Keys) -> Option<Vec<u8>> {
        self.used = Instant::now();
        let typed = self.typed.entry(viewer.to_owned()).or_default();
        let known = usize::try_from(typed.checked_sub(keys.at)?).ok()?;
        let fresh = keys.typed.get(known..).unwrap_or_default();
        *typed += fresh.len() as u64;
        Some(fresh.to_vec())
    }

    /// The next for a page that has everything before byte `at` and was `told` the rest. `ended`: the
    /// code that the program has ended with.
    fn next(
        &self,
        viewer: &str,
        (at, told): (u64, Beside),
        ended: Option<i32>,
    ) -> Option<(Drawn, Beside)> {
        let next = self.drawing.after(at);
        let end = next.as_ref().map_or(at, |next| next.end);
        let now = Beside {
            taken: self.typed.get(viewer).copied().unwrap_or_default(),
            ended: ended.filter(|_| end == self.drawing.end()),
            size: Some(self.size),
        };
        if next.is_none() && now == told {
            return None;
        }
        let drawn = Drawn {
            end,
            anew: next.as_ref().is_some_and(|next| next.anew),
            drawn: next.map(|next| next.drawn).unwrap_or_default().into(),
            taken: now.taken,
            ended: now.ended,
            size: now.size.filter(|_| now.size != told.size),
        };
        Some((drawn, now))
    }
}

impl Terminal {
    /// Hold what was `opened`, until its program ends and for as long afterwards as it is asked for.
    pub(super) fn of(opened: Opened, facts: Facts, size: Size) -> Arc<Self> {
        let leader = opened.leader();
        let front = Front::of(opened.master, leader);
        let (keys, typed) = mpsc::channel(TYPED);
        let held = Arc::new(Self {
            facts: watch::Sender::new(facts),
            shown: Mutex::new(Shown::new(size)),
            moved: watch::Sender::new(0),
            keys,
            front,
        });
        let (of, drawn) = (Arc::clone(&held), opened.drawn);
        let has_read = spawn(move || reads(&of, drawn));
        let keyboard = opened.keyboard;
        spawn(move || types(keyboard, typed));
        let (of, child) = (Arc::clone(&held), opened.child);
        spawn(move || minds(&of, child, || has_read.is_finished()));
        held
    }

    fn moves(&self) {
        self.moved.send_modify(|n| *n += 1);
    }

    pub(super) fn moved(&self) -> watch::Receiver<u64> {
        self.moved.subscribe()
    }

    /// The next that a page is shown which has everything before byte `at` and was `told` the rest.
    pub(super) fn next(&self, viewer: &str, at: u64, told: Beside) -> Option<(Drawn, Beside)> {
        let ended = self.facts.borrow().ended;
        locked(&self.shown).next(viewer, (at, told), ended)
    }

    /// Somebody looks. The size is theirs where nobody else does.
    pub(super) fn looked_at(&self, size: Size) -> Looks<'_> {
        self.facts.send_modify(|facts| facts.viewers += 1);
        self.is_resized(None, size);
        Looks(self)
    }

    fn has_size(&self, size: Size) {
        if locked(&self.shown).has_size(size) {
            let (cols, rows) = fit(size);
            self.front.has_size(cols.get(), rows.get());
            self.moves();
        }
    }

    /// The window of a page has another size. It counts for whoever typed last, or looks alone.
    pub(super) fn is_resized(&self, viewer: Option<&str>, size: Size) {
        let is_alone = self.facts.borrow().viewers < 2;
        let is_theirs = is_alone || viewer == Some(&*locked(&self.shown).typist);
        is_theirs.then(|| self.has_size(size));
    }

    /// Type what was not typed yet. `None`: something before it never came.
    pub(super) async fn types(&self, viewer: &str, keys: Keys, size: Size) -> Option<()> {
        viewer.clone_into(&mut locked(&self.shown).typist);
        self.has_size(size);
        let turn = self.keys.reserve().await;
        // What counts is settled while it goes to the keyboard, so that nothing is swapped.
        let mut shown = locked(&self.shown);
        let fresh = shown.types(viewer, &keys)?;
        // A program that has ended hears nothing.
        let _ = turn.map(|turn| turn.send(fresh));
        drop(shown);
        self.moves();
        Some(())
    }

    /// Until nobody has looked or typed and nothing was drawn for as long as `patience`.
    pub(super) async fn is_forgotten(&self, patience: Duration) {
        let is_used = || {
            let is_looked_at = self.facts.borrow().viewers > 0;
            is_looked_at || locked(&self.shown).used.elapsed() < patience
        };
        while is_used() {
            tokio::time::sleep(SELDOM.min(patience)).await;
        }
    }

    /// Until it has ended and nobody looks any more.
    pub(super) async fn is_done_with(&self) {
        let mut facts = self.facts.subscribe();
        let is_done = |facts: &Facts| facts.ended.is_some() && facts.viewers == 0;
        let _ = facts.wait_for(is_done).await;
    }
}

#[cfg(test)]
#[cfg(unix)]
#[path = "held_tests.rs"]
mod tests;
