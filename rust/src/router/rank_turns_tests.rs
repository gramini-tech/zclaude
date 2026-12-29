//! Whether a conversation should leave its account in the middle of a turn, on made-up weeks.

use super::*;

/// Made-up turns, in minutes of work: each step is longer by half, so most are short and most of the
/// work is in the long ones.
const TURNS: [f64; 16] = [
    0.7, 1.0, 1.5, 2.2, 3.3, 5.0, 7.5, 11.0, 17.0, 25.0, 38.0, 57.0, 85.0, 130.0, 190.0, 290.0,
];

/// Minutes of work that storing a conversation again on its new account costs.
const SWITCH_COSTS: f64 = 5.0;

/// When a conversation may leave the account that holds its cache for one whose room lapses sooner.
#[derive(Clone, Copy)]
struct Leaves {
    margin: f64,
    in_a_turn: bool,
}

/// Whether the second account's room lapses sooner than the first one's, by the margin.
fn is_urgent(
    accounts: &[AccountState],
    demand: Demand,
    now: f64,
    names: [&str; 2],
    margin: f64,
) -> bool {
    let [from, to] = names.map(|name| {
        let account = accounts.iter().find(|a| a.name == name)?;
        deadline(account, Tier::T2, demand, now).map(|at| (at - now).max(0.0))
    });
    to.is_some_and(|to| from.is_none_or(|from| to * margin < from))
}

/// A session that is always at work on one conversation, turn after turn.
struct Session {
    rng: Rng,
    on: Option<String>,
    /// Minutes of work until its turn ends.
    left: f64,
}

impl Session {
    /// Works for a minute on a turn: whether it is a new one.
    fn starts(&mut self) -> bool {
        self.left -= 1.0;
        let is_over = self.left <= 0.0;
        if is_over {
            self.left = TURNS[usize::try_from(self.rng.next() % 16).unwrap()];
        }
        is_over
    }

    /// Goes on with `to`: whether that is another account than before.
    fn moves(&mut self, to: &str) -> bool {
        let before = self.on.replace(to.to_owned());
        before.is_some_and(|held| held != to)
    }
}

/// `week` as one conversation at a time: (outcome, weekly room spent on storing it again).
fn conversation(week: &BenchWeek, seed: u64, leaves: Leaves) -> (Outcome, f64) {
    let (mut accounts, demand) = learned(week, 1.0, 1.0);
    let mut session = Session {
        rng: Rng(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1),
        on: None,
        left: 0.0,
    };
    let mut stored = 0.0;
    let outcome = play(
        week,
        0,
        WEEK_MINUTES,
        &mut accounts,
        &mut |accounts, now, _| {
            let may_leave = session.starts() || leaves.in_a_turn;
            let order = rank(accounts, Tier::T2, demand, now);
            let first = order.first()?;
            let stays = session.on.as_ref().filter(|held| {
                let is_urgent = is_urgent(accounts, demand, now, [held, first], leaves.margin);
                order.contains(held) && !(may_leave && is_urgent)
            });
            let pick = stays.unwrap_or(first).clone();
            stored +=
                f64::from(u8::from(session.moves(&pick))) * week.burn / week.ratio * SWITCH_COSTS;
            Some(pick)
        },
    );
    (outcome, stored)
}

/// What a rule costs in a week of `seeds`, in minutes of work: quota that ran out unused, and
/// conversations stored again.
fn wasted(seeds: std::ops::RangeInclusive<u64>, ultra: bool, leaves: Leaves) -> (f64, f64) {
    #[allow(clippy::cast_precision_loss)]
    let weeks = seeds.clone().count() as f64;
    let (lapsed, stored) = seeds.fold((0.0, 0.0), |(lapsed, stored), seed| {
        let week = random_week(seed, ultra);
        let (out, again) = conversation(&week, seed, leaves);
        let to_minutes = week.ratio / week.burn;
        (
            lapsed + out.lapsed * to_minutes,
            stored + again * to_minutes,
        )
    });
    (lapsed / weeks, stored / weeks)
}

/// Owner, 29 Dec 2026: "the cost of switch is one time, urgency not respected is wasted money".
#[test]
#[ignore = "business case: run with --release -- --ignored"]
fn bench_waiting_for_the_end_of_a_turn_wastes_more_quota_than_it_saves() {
    let margin = crate::router::select::MOVE_MARGIN;
    for (seeds, ultra) in [(1..=120, false), (121..=240, true)] {
        let of = |margin, in_a_turn| {
            let (lapsed, stored) = wasted(seeds.clone(), ultra, Leaves { margin, in_a_turn });
            eprintln!(
                "margin {margin}, in a turn {in_a_turn}: {lapsed:.0} unused + {stored:.0} stored again = {:.0} min of work a week",
                lapsed + stored
            );
            lapsed + stored
        };
        let now = of(margin, true);
        of(1.2, true);
        assert!(now < of(margin, false), "waiting for the turn's end");
        for other in [1.0, 2.0, 3.0] {
            assert!(now < of(other, true), "margin {other}");
        }
    }
}
