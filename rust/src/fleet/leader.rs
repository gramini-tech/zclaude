//! Which machine leads: the one that writes the store and its copy at Google for all. There is no vote, which
//! two machines could not hold: every machine works the same answer out of the same rows. Whoever
//! leads does only what may be done twice, so two leaders for a while do no harm.

use std::cmp::Reverse;
use std::time::Duration;

/// How long a leader may be silent before another takes over: a machine that wakes needs some
/// seconds for its network.
pub const SILENT_S: u64 = 30;
const SILENT: Duration = Duration::from_secs(SILENT_S);

/// A machine that is reached, also by way of another one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reached {
    pub id: String,
    /// It has no battery.
    pub is_always_on: bool,
    pub joined_ms: i64,
    /// It says that it leads, and since which change of leaders.
    pub term: Option<u64>,
}

impl Reached {
    fn rank(&self) -> (bool, Option<u64>, Reverse<i64>, Reverse<&str>) {
        (
            self.is_always_on,
            self.term,
            Reverse(self.joined_ms),
            Reverse(&self.id),
        )
    }
}

/// Whom this machine follows, which may be itself. `None`: nobody yet, it waits for the one that
/// led. `missed`: how long no leader was reached; none after one that said goodbye.
#[must_use]
pub fn leader(reached: &[Reached], missed: Option<Duration>) -> Option<&str> {
    let leads = reached.iter().filter(|one| one.term.is_some());
    if let Some(one) = leads.max_by_key(|one| one.rank()) {
        return Some(&one.id);
    }
    if missed.is_some_and(|missed| missed < SILENT) && reached.len() > 1 {
        return None;
    }
    let best = reached.iter().max_by_key(|one| one.rank());
    best.map(|one| &*one.id)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn one(id: &str, is_always_on: bool, joined_ms: i64, term: Option<u64>) -> Reached {
        Reached {
            id: id.to_owned(),
            is_always_on,
            joined_ms,
            term,
        }
    }

    #[test]
    fn whoever_leads_goes_on_and_the_best_of_those_left_follows() {
        let long = Some(SILENT);
        let short = Some(Duration::from_secs(29));
        let laptop = one("laptop", false, 1, None);
        let old = one("old", true, 2, None);
        let new = one("new", true, 3, None);
        let leads = |one: &Reached, term| Reached {
            term: Some(term),
            ..one.clone()
        };
        let all = [laptop.clone(), old.clone(), leads(&new, 1)];
        assert_eq!(leader(&all, long), Some("new"), "it leads already");
        let all = [laptop.clone(), old.clone(), new.clone()];
        assert_eq!(leader(&all, short), None, "it may be waking up");
        assert_eq!(leader(&all, long), Some("old"), "it joined first");
        assert_eq!(leader(&all, None), Some("old"), "the last one said goodbye");
        assert_eq!(leader(&all[..1], short), Some("laptop"), "it is alone");
        // Two that meet.
        let both = [leads(&laptop, 7), leads(&new, 1)];
        assert_eq!(leader(&both, long), Some("new"), "always on comes first");
        let both = [leads(&old, 2), leads(&new, 3)];
        assert_eq!(leader(&both, long), Some("new"), "then the later term");
        assert_eq!(leader(&[], long), None);
    }
}
