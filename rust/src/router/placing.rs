//! Which model a child of a session starts on, and how far up it may go. The router decides it from
//! how work of the kind has ended here, so that a session need not guess, and cannot give out work
//! on a dearer model than its own.
//!
//! A child whose brief names a check may start low: a failure is seen at once and it goes on in the
//! same session with a stronger model. Of the models it may start on, the one is taken whose
//! expected cost to a passed check is lowest, retries on stronger models and the time of each try
//! included. Without a check nobody learns of a failure, so it starts at its role's own tier.

use std::collections::{BTreeMap, HashSet};
use std::io::{self, Write as _};
use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::model::effort::Effort;
use crate::model::kinds::Kind;
use crate::model::paths::Home;
use crate::model::roles::{self, Role};
use crate::model::tiers::{Tier, Tiers};
use crate::model::time::now_ms;
use crate::native::team::CHECKED;
use crate::native::team::places::{Place, Places};
use crate::router::ledger::{make_private_dir, open_append};
use crate::session::event::{Body, Event};
use crate::session::ids::{ItemId, SessionId};
use crate::session::list::{Failure, How, ListChange};
use crate::session::options::Chosen;
use crate::session::reading::{Glance, Reading as _};

/// What the time of a try is worth, in tries on T3: somebody waits for it, on whatever model.
const TIME: f64 = 1.5;
/// What it costs when the strongest model it may go to fails too: the session does it itself.
const FAILURE: f64 = 4.0;
/// How often a try is taken to pass at its role's own tier, by tiers above (0.95, 0.9) and below.
const AT_HOME: f64 = 0.8;
/// How many tries that belief counts for, against those that were seen.
const BELIEF: f64 = 6.0;
/// Tries of a kind on a model that are looked at, the last ones: models and projects change.
const RECENT: usize = 30;
/// With fewer on record nothing is said of the usual time.
const ENOUGH: usize = 10;
/// The file is cut in half beyond this.
const MOST_BYTES: usize = 1 << 20;

/// How the work on one item ended.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Outcome {
    /// Its session and the event, so that it counts once.
    pub id: String,
    /// When, in epoch ms.
    pub at: i64,
    pub role: String,
    /// What the work was for; unknown in an older record.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<Kind>,
    /// The working time that went into it; 0 where that is not known.
    #[serde(default)]
    pub ms: u64,
    /// How hard it was thought about in the end, where that was said.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<Effort>,
    /// Which attempt it was that ended it; 0 in an older record.
    #[serde(default)]
    pub attempt: u32,
    /// Each tier it was tried at, and whether its check passed there in the end. Empty where no
    /// command says so.
    pub tries: Vec<(String, bool)>,
}

/// How often tries at each tier passed, and how many there were.
pub type Seen = BTreeMap<Tier, (usize, usize)>;

/// What is asked for a child.
#[derive(Debug, Clone, Copy)]
pub struct Wanted<'a> {
    /// What roles.json knows it by: its kind of work, or a role that the person wrote.
    pub agent: &'a str,
    pub kind: Option<Kind>,
    /// The tier its parent named, where it named one.
    pub tier: Option<Tier>,
    pub has_check: bool,
    /// That of its parent: no child starts or goes above it.
    pub parent: Tier,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Placed {
    pub tier: String,
    /// How far up it goes when its check fails; `None` where it stays.
    pub up_to: Option<String>,
    /// Why there, for its parent and for whoever reads the log.
    pub why: String,
}

#[must_use]
pub fn file(home: &Home) -> PathBuf {
    home.root().join("router/outcomes.jsonl")
}

/// The outcomes on record, oldest first, each once.
#[must_use]
pub fn outcomes(home: &Home) -> Vec<Outcome> {
    let text = std::fs::read_to_string(file(home)).unwrap_or_default();
    let mut seen = HashSet::new();
    text.lines()
        .filter_map(|line| serde_json::from_str::<Outcome>(line).ok())
        .filter(|one| seen.insert(one.id.clone()))
        .collect()
}

/// Put one more on record, unless it is. Only the daemon does.
pub fn record(home: &Home, outcome: &Outcome) -> io::Result<()> {
    if outcomes(home).iter().any(|one| one.id == outcome.id) {
        return Ok(());
    }
    let at = file(home);
    if let Some(folder) = at.parent() {
        make_private_dir(folder)?;
    }
    let old = std::fs::read_to_string(&at).unwrap_or_default();
    if old.len() > MOST_BYTES {
        let half = old.lines().skip(old.lines().count() / 2);
        let half: String = half.flat_map(|line| [line, "\n"]).collect();
        crate::model::store::write_text_atomic(&at, &half, 0o600)?;
    }
    open_append(&at)?.write_all(format!("{}\n", serde_json::to_string(outcome)?).as_bytes())
}

/// The tiers that an item was worked on at, each with whether its check passed there last.
type Tries = Vec<(String, bool)>;

/// How the work on a session's items went, by its log.
#[derive(Default)]
struct Work {
    chosen: Chosen,
    /// Of each item that is not over yet.
    tries: BTreeMap<ItemId, Tries>,
    /// Of each that is, with the event that ended it last.
    over: BTreeMap<ItemId, (u64, Tries)>,
}

impl Work {
    fn note(&mut self, item: &ItemId, ok: bool) {
        let tier = self.chosen.tier.clone();
        let tier = tier.unwrap_or_else(|| Tier::T2.to_string());
        let tries = self.tries.entry(item.clone()).or_default();
        tries.retain(|(at, _)| *at != tier);
        tries.push((tier, ok));
    }

    fn take(&mut self, event: &Event) {
        self.chosen.take(event);
        match &event.body {
            Body::Told { key, value, .. } if key == CHECKED => {
                let item = value.get("item").and_then(Value::as_str);
                let ok = value.get("ok") == Some(&Value::Bool(true));
                self.note(&item.unwrap_or_default().into(), ok);
            }
            Body::Listed(listed) if listed.heard.is_none() => {
                if let Some(judged) = result_of(&listed.change) {
                    self.ends(event.seq, &listed.item, judged);
                }
            }
            _ => {}
        }
    }

    fn ends(&mut self, seq: u64, item: &ItemId, judged: Judged) {
        match judged {
            Judged::Good => self.note(item, true),
            Judged::Bad => self.note(item, false),
            Judged::Unsaid => {}
        }
        let tries = self.tries.remove(item).unwrap_or_default();
        self.over.insert(item.clone(), (seq, tries));
    }
}

/// What the end of an item says of the model that worked on it.
#[derive(Clone, Copy)]
enum Judged {
    Good,
    Bad,
    /// No command has judged it.
    Unsaid,
}

/// Whether `change` ends the work on an item, and what it says of the model then.
const fn result_of(change: &ListChange) -> Option<Judged> {
    match change {
        ListChange::Verify {
            ok: true,
            by: How::Run(_),
            ..
        } => Some(Judged::Good),
        ListChange::Verify { ok: true, .. } => Some(Judged::Unsaid),
        // Where a worker or an account failed, that says nothing of the model.
        ListChange::Fail {
            why: Failure::Check(_) | Failure::Cannot(_),
        } => Some(Judged::Bad),
        _ => None,
    }
}

/// How the items of a session ended after event `since`: what was verified, and what its owner or its
/// check gave up.
#[must_use]
pub fn ended(home: &Home, id: &SessionId, events: &[&Event], since: u64) -> Vec<Outcome> {
    let settings = roles::Settings::read(&roles::file(home));
    let mut work = Work::default();
    for event in events {
        work.take(event);
    }
    let glance = Glance::of(events.iter().copied());
    let list = glance.list();
    let moment = list.at(events.last().map_or(0, |event| event.at_ms));
    let new = work.over.into_iter().filter(|(_, (seq, _))| *seq > since);
    let known = new.filter_map(|(item, (seq, tries))| {
        let item = list.get(&item)?;
        let kind = item.add.kind?;
        Some(Outcome {
            id: format!("{id}#{seq}"),
            at: now_ms(),
            role: settings.role_of_agent(kind.as_str()).to_string(),
            kind: Some(kind),
            ms: moment.spent_ms(item),
            effort: item.add.effort,
            attempt: item.attempt,
            tries,
        })
    });
    known.collect()
}

/// The record of a role, whatever the work was for.
#[must_use]
pub fn record_of(role: Role, outcomes: &[Outcome]) -> Seen {
    seen_in(outcomes, |one| one.role == role.as_str())
}

#[must_use]
pub fn record_of_kind(kind: Kind, outcomes: &[Outcome]) -> Seen {
    seen_in(outcomes, |one| one.kind == Some(kind))
}

/// No item is given less time than this unasked: a record of trifles says nothing of real work.
const LEAST_MIN: u32 = 5;

/// In so many minutes nine of ten of the last items of the kind were done; `None` while there are
/// too few to say.
#[must_use]
pub fn usual_min(kind: Kind, outcomes: &[Outcome]) -> Option<u32> {
    let all = outcomes.iter().rev();
    let all = all.filter(|one| one.kind == Some(kind) && one.ms > 0);
    let mut took: Vec<u64> = all.take(RECENT).map(|one| one.ms).collect();
    if took.len() < ENOUGH {
        return None;
    }
    took.sort_unstable();
    let ninth = *took.get(took.len() * 9 / 10)?;
    u32::try_from(ninth.div_ceil(60_000)).ok()
}

/// Of the last items of a kind that somebody or something verified or gave up, how many were done with
/// the first attempt; `None` where no record says so.
#[must_use]
pub fn at_once(kind: Kind, outcomes: &[Outcome]) -> Option<(usize, usize)> {
    let known = outcomes.iter().rev();
    let known =
        known.filter(|one| one.kind == Some(kind) && one.attempt > 0 && !one.tries.is_empty());
    let known: Vec<&Outcome> = known.take(RECENT).collect();
    let is_done = |one: &&&Outcome| one.attempt == 1 && one.tries.last().is_some_and(|(_, ok)| *ok);
    let good = known.iter().filter(is_done).count();
    (!known.is_empty()).then_some((good, known.len()))
}

/// How many of the last tries at each tier passed, and how many there were.
fn seen_in(outcomes: &[Outcome], is_ours: impl Fn(&Outcome) -> bool) -> Seen {
    let mut out = Seen::new();
    let ours = outcomes.iter().rev().filter(|one| is_ours(one));
    let tries = ours.flat_map(|one| &one.tries);
    let known = tries.filter_map(|(tier, passed)| Some((Tier::parse(tier)?, *passed)));
    known.for_each(|(tier, passed)| {
        let (good, all) = out.entry(tier).or_default();
        let counts = usize::from(*all < RECENT);
        *good += counts * usize::from(passed);
        *all += counts;
    });
    out
}

/// What is known of work of one sort: where it starts by itself, and how it went.
#[derive(Debug, Clone)]
pub struct Known {
    /// What it is called where a reason is given.
    pub name: String,
    pub home: Tier,
    /// Of all the work of its role.
    pub of_role: Seen,
    /// Of its kind.
    pub of_kind: Seen,
}

/// `believed`, and what was seen: that counts for more with every try.
fn rate(believed: f64, seen: &Seen, tier: Tier) -> f64 {
    let (good, all) = seen.get(&tier).copied().unwrap_or_default();
    #[allow(clippy::cast_precision_loss)] // at most RECENT
    let (good, all) = (good as f64, all as f64);
    (good + believed * BELIEF) / (all + BELIEF)
}

impl Known {
    /// How often a try at `tier` passes. A kind with few tries is taken to go as its role does.
    fn passes(&self, tier: Tier) -> f64 {
        let believed = match (tier as i8) - (self.home as i8) {
            ..=-2 => 0.95,
            -1 => 0.9,
            0 => AT_HOME,
            1 => AT_HOME / 2.0,
            _ => 0.1,
        };
        rate(rate(believed, &self.of_role, tier), &self.of_kind, tier)
    }

    /// The record that a reason names: its own, where it has one.
    fn at(&self, tier: Tier) -> (usize, usize) {
        let all = [&self.of_kind, &self.of_role].into_iter();
        let mut all = all.filter_map(|seen| seen.get(&tier).copied());
        all.next().unwrap_or_default()
    }
}

/// Where a child begins, of the tiers up to its parent's.
fn cheapest(parent: Tier, known: &Known, tiers: &Tiers) -> Tier {
    let (mut best, mut least, mut above) = (parent, f64::INFINITY, FAILURE);
    // From the strongest down: what a try costs that fails is what the next one up costs.
    for tier in Tier::ALL.into_iter().filter(|tier| *tier >= parent) {
        let cost = tiers.costs.of(tier) + TIME + (1.0 - known.passes(tier)) * above;
        if cost < least {
            (best, least) = (tier, cost);
        }
        above = cost;
    }
    best
}

/// The model of a child, by what is known of such work.
#[must_use]
pub fn place(wanted: &Wanted<'_>, known: &Known, tiers: &Tiers) -> Placed {
    let own = known.home.max(wanted.parent);
    let name = &known.name;
    let (tier, why) = match wanted.tier {
        Some(named) if named < wanted.parent => (
            wanted.parent,
            format!("{named} is above your own, which is the most there is for a child"),
        ),
        Some(named) => (named, "as you named it".to_owned()),
        None if !wanted.has_check => (own, format!("{name} work without a check")),
        None => {
            let tier = cheapest(wanted.parent, known, tiers);
            let (good, all) = known.at(tier);
            let why = match all {
                0 => format!("{name} work"),
                _ => format!("{good} of the last {all} tries of {name} work passed there"),
            };
            (tier, why)
        }
    };
    let goes_up = wanted.has_check && tier > wanted.parent;
    Placed {
        tier: tier.to_string(),
        up_to: goes_up.then(|| wanted.parent.to_string()),
        why,
    }
}

/// What this machine knows: the person's settings, the tier table and the record.
struct Here {
    settings: roles::Settings,
    tiers: Tiers,
    outcomes: Vec<Outcome>,
}

impl Here {
    fn read(home: &Home) -> Self {
        Self {
            settings: roles::Settings::read(&roles::file(home)),
            tiers: Tiers::load(home),
            outcomes: outcomes(home),
        }
    }

    fn known(&self, agent: &str, kind: Option<Kind>) -> Known {
        let role = self.settings.role_of_agent(agent);
        let of_role = |role: Role| role.tier_in(&self.settings, self.tiers.of_role(role.as_str()));
        // A role that the person wrote says itself where it belongs.
        let own = kind.filter(|kind| agent == kind.as_str());
        Known {
            name: own.map_or(role.as_str(), Kind::as_str).to_owned(),
            home: own.map_or_else(
                || of_role(role),
                |kind| self.settings.tier_of_kind(kind, of_role),
            ),
            of_role: record_of(role, &self.outcomes),
            of_kind: kind.map_or_else(Seen::new, |kind| record_of_kind(kind, &self.outcomes)),
        }
    }

    fn place(&self, wanted: &Wanted<'_>) -> Placed {
        place(wanted, &self.known(wanted.agent, wanted.kind), &self.tiers)
    }
}

/// The model of a child by this machine's own settings and record.
#[must_use]
pub fn place_here(home: &Home, wanted: &Wanted<'_>) -> Placed {
    Here::read(home).place(wanted)
}

/// `T4 1 of 8, T3 7 of 9`
#[must_use]
pub fn said_of(seen: &Seen) -> String {
    let all = seen.iter().rev();
    let all: Vec<String> = all
        .map(|(tier, (good, all))| format!("{tier} {good} of {all}"))
        .collect();
    all.join(", ")
}

/// Where a child for work of each kind would start under a lead at `parent`.
#[must_use]
pub fn places(home: &Home, parent: Tier) -> Places {
    let here = Here::read(home);
    let place = |kind: Kind| {
        let placed = here.place(&Wanted {
            agent: kind.as_str(),
            kind: Some(kind),
            tier: None,
            has_check: true,
            parent,
        });
        let place = Place {
            role: here.settings.role_of_agent(kind.as_str()).to_string(),
            tier: Tier::parse(&placed.tier).unwrap_or(parent),
            usual_min: usual_min(kind, &here.outcomes).map(|min| min.max(LEAST_MIN)),
            record: said_of(&record_of_kind(kind, &here.outcomes)),
        };
        (kind, place)
    };
    Kind::ALL.into_iter().map(place).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wanted(tier: Option<Tier>, has_check: bool) -> Wanted<'static> {
        Wanted {
            agent: "coding",
            kind: None,
            tier,
            has_check,
            parent: Tier::T2,
        }
    }

    fn tried(tier: &str, passed: usize, failed: usize) -> Vec<Outcome> {
        let one = |at: usize| Outcome {
            id: format!("{tier}{at}"),
            at: 0,
            role: "coding".into(),
            kind: None,
            ms: 0,
            effort: None,
            attempt: 1,
            tries: vec![(tier.into(), at < passed)],
        };
        (0..passed + failed).map(one).collect()
    }

    fn at(wanted: &Wanted<'_>, seen: &[Outcome]) -> (String, Option<String>) {
        let tiers = Tiers::built_in();
        let known = Known {
            name: "coding".into(),
            home: Tier::T3,
            of_role: record_of(Role::Coding, seen),
            of_kind: Seen::new(),
        };
        let placed = place(wanted, &known, &tiers);
        (placed.tier, placed.up_to)
    }

    #[test]
    fn work_goes_where_its_check_has_passed_at_the_least_cost() {
        let up = |tier: &str| (tier.to_owned(), Some("T2".to_owned()));
        let free = wanted(None, true);
        assert_eq!(at(&free, &[]), up("T3"), "nothing seen: its role's own");
        assert_eq!(at(&free, &tried("T4", 3, 0)), up("T4"), "it pays below");
        assert_eq!(at(&free, &tried("T4", 1, 4)), up("T3"), "it does not");
        let failed = tried("T3", 0, 6);
        assert_eq!(at(&free, &failed), ("T2".into(), None), "straight up");
        // What was so long ago gives way to what is so now.
        let mut turned = tried("T4", 0, 30);
        turned.extend(tried("T4", 30, 0).into_iter().map(|mut one| {
            one.id.push('n');
            one
        }));
        assert_eq!(at(&free, &turned), up("T4"));
    }

    #[test]
    fn a_failure_that_nobody_would_see_is_not_risked_and_no_child_is_above_its_parent() {
        let own = |tier: &str| (tier.to_owned(), None);
        assert_eq!(at(&wanted(None, false), &tried("T4", 9, 0)), own("T3"));
        assert_eq!(at(&wanted(Some(Tier::T4), false), &[]), own("T4"));
        assert_eq!(at(&wanted(Some(Tier::T1), true), &[]), own("T2"));
        let low = Wanted {
            parent: Tier::T4,
            ..wanted(None, true)
        };
        assert_eq!(at(&low, &[]), own("T4"));
    }

    #[test]
    fn an_outcome_counts_once_and_the_record_stays_small() {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::at(dir.path());
        let all = tried("T4", 1, 1);
        for one in all.iter().chain(&all) {
            record(&home, one).unwrap();
        }
        assert_eq!(outcomes(&home), all);
        let seen = record_of(Role::Coding, &outcomes(&home));
        assert_eq!(seen, BTreeMap::from([(Tier::T4, (1, 2))]));
        let long = format!("{}\n", "x".repeat(MOST_BYTES / 4));
        std::fs::write(file(&home), long.repeat(5)).unwrap();
        record(&home, &all[0]).unwrap();
        assert!(std::fs::metadata(file(&home)).unwrap().len() < MOST_BYTES as u64);
        assert_eq!(outcomes(&home), all[..1]);
    }
}
