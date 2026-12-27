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

use crate::model::paths::Home;
use crate::model::roles::{self, Role};
use crate::model::tiers::{Tier, Tiers};
use crate::router::ledger::{make_private_dir, open_append};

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
/// The file is cut in half beyond this.
const MOST_BYTES: usize = 1 << 20;

/// One end of a child's work whose check was run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Outcome {
    /// That of the answer, so that it counts once.
    pub id: String,
    /// When, in epoch ms.
    pub at: i64,
    pub role: String,
    /// Each tier it worked at, and whether the check passed there in the end.
    pub tries: Vec<(String, bool)>,
}

/// What is asked for a child.
#[derive(Debug, Clone, Copy)]
pub struct Wanted<'a> {
    /// The kind of session it is, as roles.json names kinds.
    pub kind: &'a str,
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

/// Put one more on record. Only the daemon does.
pub fn record(home: &Home, outcome: &Outcome) -> io::Result<()> {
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

/// How many of the last tries at each tier passed, and how many there were.
#[must_use]
pub fn record_of(role: Role, outcomes: &[Outcome]) -> BTreeMap<Tier, (usize, usize)> {
    let mut out: BTreeMap<Tier, (usize, usize)> = BTreeMap::new();
    let ours = outcomes
        .iter()
        .rev()
        .filter(|one| one.role == role.as_str());
    for (tier, passed) in ours.flat_map(|one| &one.tries) {
        let Some(tier) = Tier::parse(tier) else {
            continue;
        };
        let (good, all) = out.entry(tier).or_default();
        if *all < RECENT {
            *good += usize::from(*passed);
            *all += 1;
        }
    }
    out
}

/// How often a try at `tier` passes, by what was seen and what is believed of a role at home.
fn passes(tier: Tier, home: Tier, seen: &BTreeMap<Tier, (usize, usize)>) -> f64 {
    let believed = match (tier as i8) - (home as i8) {
        ..=-2 => 0.95,
        -1 => 0.9,
        0 => AT_HOME,
        1 => AT_HOME / 2.0,
        _ => 0.1,
    };
    let (good, all) = seen.get(&tier).copied().unwrap_or_default();
    #[allow(clippy::cast_precision_loss)] // at most RECENT
    let (good, all) = (good as f64, all as f64);
    (good + believed * BELIEF) / (all + BELIEF)
}

/// Where a child begins, of the tiers up to its parent's.
fn cheapest(
    parent: Tier,
    home: Tier,
    seen: &BTreeMap<Tier, (usize, usize)>,
    tiers: &Tiers,
) -> Tier {
    let (mut best, mut least, mut above) = (parent, f64::INFINITY, FAILURE);
    // From the strongest down: what a try costs that fails is what the next one up costs.
    for tier in Tier::ALL.into_iter().filter(|tier| *tier >= parent) {
        let cost = tiers.costs.of(tier) + TIME + (1.0 - passes(tier, home, seen)) * above;
        if cost < least {
            (best, least) = (tier, cost);
        }
        above = cost;
    }
    best
}

/// The model of a child, by its role's tier `home` and what is on record.
#[must_use]
pub fn place(
    wanted: &Wanted<'_>,
    role: Role,
    home: Tier,
    outcomes: &[Outcome],
    tiers: &Tiers,
) -> Placed {
    let own = home.max(wanted.parent);
    let seen = record_of(role, outcomes);
    let (tier, why) = match wanted.tier {
        Some(named) if named < wanted.parent => (
            wanted.parent,
            format!("{named} is above your own, which is the most there is for a child"),
        ),
        Some(named) => (named, "as you named it".to_owned()),
        None if !wanted.has_check => (own, format!("{role} work without a check")),
        None => {
            let tier = cheapest(wanted.parent, home, &seen, tiers);
            let (good, all) = seen.get(&tier).copied().unwrap_or_default();
            let why = match all {
                0 => format!("{role} work"),
                _ => format!("{good} of the last {all} tries of {role} work passed there"),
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

/// The same by this machine's own settings and record.
#[must_use]
pub fn place_here(home: &Home, wanted: &Wanted<'_>) -> Placed {
    let settings = roles::Settings::read(&roles::file(home));
    let tiers = Tiers::load(home);
    let role = settings.role_of_agent(wanted.kind);
    let own = role.tier_in(&settings, tiers.of_role(role.as_str()));
    place(wanted, role, own, &outcomes(home), &tiers)
}

/// The role that a kind of child works in here.
#[must_use]
pub fn role_here(home: &Home, kind: &str) -> Role {
    roles::Settings::read(&roles::file(home)).role_of_agent(kind)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wanted(tier: Option<Tier>, has_check: bool) -> Wanted<'static> {
        Wanted {
            kind: "coding",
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
            tries: vec![(tier.into(), at < passed)],
        };
        (0..passed + failed).map(one).collect()
    }

    fn at(wanted: &Wanted<'_>, seen: &[Outcome]) -> (String, Option<String>) {
        let tiers = Tiers::built_in();
        let placed = place(wanted, Role::Coding, Tier::T3, seen, &tiers);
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
