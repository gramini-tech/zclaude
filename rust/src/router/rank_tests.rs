use super::*;

const HOUR: f64 = MS_PER_HOUR;
const NOW: f64 = 1_000.0 * HOUR;

fn window(name: &str, pct: f64, resets_in_hours: Option<f64>) -> AccountWindow {
    AccountWindow::new(name, pct, false, resets_in_hours.map(|h| NOW + h * HOUR))
}

fn account(name: &str, weight: f64, windows: Vec<AccountWindow>) -> AccountState {
    AccountState {
        name: name.into(),
        weight,
        windows,
        ..AccountState::default()
    }
}

#[test]
fn full_signed_out_and_drifted_accounts_drop_out_and_a_passed_reset_counts_as_reset() {
    let accounts = vec![
        account("full", 20.0, vec![window("fiveHour", 96.0, Some(2.0))]),
        AccountState {
            signed_out: true,
            ..account("out", 20.0, vec![])
        },
        AccountState {
            drifted: true,
            ..account("drifted", 20.0, vec![])
        },
        account(
            "came-back",
            5.0,
            vec![window("fiveHour", 100.0, Some(-0.5))],
        ),
    ];
    assert_eq!(rank(&accounts, "opus", NOW), ["came-back"]);
}

#[test]
fn a_models_own_window_binds_that_class_only_and_a_critical_window_binds_as_99() {
    let fable_spent = account("roomy", 5.0, vec![window("Fable", 99.0, Some(30.0))]);
    assert!(!eligible(&fable_spent, "fable", NOW) && eligible(&fable_spent, "opus", NOW));
    let critical = account(
        "c",
        5.0,
        vec![AccountWindow::new("weekly", 10.0, true, Some(NOW + HOUR))],
    );
    assert!(!eligible(&critical, "haiku", NOW));
}

#[test]
fn room_that_lapses_soon_is_spent_before_fresh_room() {
    let accounts = vec![
        account("fresh-big", 20.0, vec![]),
        account(
            "open-half",
            5.0,
            vec![
                window("fiveHour", 50.0, Some(1.0)),
                window("weekly", 30.0, Some(100.0)),
            ],
        ),
    ];
    assert_eq!(
        rank(&accounts, "opus", NOW),
        ["open-half", "fresh-big"],
        "a five-hour window resetting in an hour with room left is used before a fresh account opens one"
    );
}

#[test]
fn a_weekly_budget_that_resets_soon_is_drained_first() {
    let accounts = vec![
        account("late", 5.0, vec![window("weekly", 20.0, Some(120.0))]),
        account("soon", 5.0, vec![window("weekly", 60.0, Some(10.0))]),
    ];
    assert_eq!(rank(&accounts, "opus", NOW), ["soon", "late"]);
}

#[test]
fn with_nothing_running_the_most_room_goes_first() {
    let accounts = vec![
        account("pro", 1.0, vec![]),
        account("max", 20.0, vec![]),
        account("five", 5.0, vec![]),
    ];
    assert_eq!(rank(&accounts, "opus", NOW), ["max", "five", "pro"]);
}

/// Node's order (rank.js), the baseline the simulation measures against: most
/// room first, a window not yet opened ahead, then a lower weekly figure.
fn node_rank(accounts: &[AccountState], klass: &str, now_ms: f64) -> Vec<String> {
    let mut eligible: Vec<&AccountState> = accounts
        .iter()
        .filter(|a| eligible(a, klass, now_ms))
        .collect();
    let closed = |a: &AccountState| {
        a.windows
            .iter()
            .find(|w| w.name == "fiveHour")
            .is_none_or(|w| live(w, now_ms).1.is_none())
    };
    let weekly = |a: &AccountState| {
        a.windows
            .iter()
            .find(|w| w.name == "weekly")
            .map_or(0.0, |w| live(w, now_ms).0)
    };
    eligible.sort_by(|a, b| {
        capacity(b, klass, now_ms)
            .total_cmp(&capacity(a, klass, now_ms))
            .then_with(|| closed(b).cmp(&closed(a)))
            .then_with(|| weekly(a).total_cmp(&weekly(b)))
    });
    eligible.into_iter().map(|a| a.name.clone()).collect()
}

/// A week of demand, minute by minute: during working hours one stream of opus
/// work goes to the first account `ranker` names; a minute nobody can take is a
/// stall. A work-minute costs `burn / weight` percent of the five-hour window and
/// `1 / weekly_ratio` of that of the weekly one; windows open on first use and
/// reset five hours or seven days later. Returns the stalled minutes.
fn stalled_minutes(
    mut accounts: Vec<AccountState>,
    burn: f64,
    weekly_ratio: f64,
    working_hours: f64,
    ranker: fn(&[AccountState], &str, f64) -> Vec<String>,
) -> u32 {
    let mut stalled = 0;
    for minute in 0..7 * 24 * 60 {
        let now = NOW + f64::from(minute) * 60_000.0;
        for account in &mut accounts {
            for w in &mut account.windows {
                if w.resets_at_ms.is_some_and(|at| at <= now) {
                    w.pct = 0.0;
                    w.resets_at_ms = None;
                }
            }
        }
        if f64::from(minute % (24 * 60)) >= working_hours * 60.0 {
            continue;
        }
        let Some(first) = ranker(&accounts, "opus", now).into_iter().next() else {
            stalled += 1;
            continue;
        };
        let account = accounts.iter_mut().find(|a| a.name == first).unwrap();
        let cost = burn / account.weight;
        for (name, spent, hours) in [
            ("fiveHour", cost, 5.0),
            ("weekly", cost / weekly_ratio, 168.0),
        ] {
            let w = account.windows.iter_mut().find(|w| w.name == name).unwrap();
            w.pct += spent;
            w.resets_at_ms.get_or_insert(now + hours * HOUR);
        }
    }
    stalled
}

fn pool(weekly: &[(f64, Option<f64>)]) -> Vec<AccountState> {
    weekly
        .iter()
        .enumerate()
        .map(|(i, (pct, resets))| {
            account(
                &format!("acct{i}"),
                5.0,
                vec![
                    window("fiveHour", 0.0, None),
                    window("weekly", *pct, *resets),
                ],
            )
        })
        .collect()
}

#[test]
fn reset_aware_order_stalls_less_than_most_room_first_when_weekly_budgets_bind() {
    // One account's weekly window resets in 20 hours with 45% left; Node's order
    // leaves it for the roomier ones and that 45% is lost at the reset.
    let accounts = pool(&[(55.0, Some(20.0)), (20.0, Some(120.0)), (0.0, None)]);
    let node = stalled_minutes(accounts.clone(), 2.6, 8.0, 16.0, node_rank);
    let ours = stalled_minutes(accounts, 2.6, 8.0, 16.0, rank);
    eprintln!("weekly-bound week: stalled minutes, Node's order {node}, reset-aware {ours}");
    assert!(
        ours < node,
        "reset-aware {ours} must stall less than Node's {node}"
    );
}

#[test]
fn reset_aware_order_stalls_less_than_most_room_first_when_five_hour_windows_bind() {
    // Weekly room to spare (a weekly window holds 100 five-hour windows), round-the-
    // clock demand, two accounts: only the five-hour windows limit the work.
    let accounts = pool(&[(0.0, None), (0.0, None)]);
    let node = stalled_minutes(accounts.clone(), 4.0, 100.0, 24.0, node_rank);
    let ours = stalled_minutes(accounts, 4.0, 100.0, 24.0, rank);
    eprintln!("five-hour-bound week: stalled minutes, Node's order {node}, reset-aware {ours}");
    assert!(
        ours <= node,
        "reset-aware {ours} must not stall more than Node's {node}"
    );
}

#[test]
fn a_weekly_budget_its_five_hour_windows_can_only_just_deliver_starts_first() {
    // 80% of a Pro week left is about six five-hour windows: with 30 hours to the
    // reset it must start now; with 120 hours it can wait 90.
    let tight = account(
        "tight",
        1.0,
        vec![
            window("fiveHour", 0.0, None),
            window("weekly", 20.0, Some(30.0)),
        ],
    );
    let relaxed = account(
        "relaxed",
        1.0,
        vec![
            window("fiveHour", 0.0, None),
            window("weekly", 20.0, Some(120.0)),
        ],
    );
    assert_eq!(rank(&[relaxed, tight], "opus", NOW), ["tight", "relaxed"]);
}

#[test]
fn a_plan_without_a_five_hour_limit_is_base_load_while_pro_windows_lapse() {
    // An Ultra-class account (no five-hour window, big plan) can spend its week at any
    // pace; a Pro account must start now to spend its week through five-hour windows.
    let ultra = account("ultra", 20.0, vec![window("weekly", 30.0, Some(100.0))]);
    let pro = account(
        "pro",
        1.0,
        vec![
            window("fiveHour", 0.0, None),
            window("weekly", 20.0, Some(30.0)),
        ],
    );
    assert_eq!(rank(&[ultra, pro], "opus", NOW), ["pro", "ultra"]);
}

#[test]
fn the_next_event_is_the_earliest_reset_or_refresh_expiry() {
    let mut accounts = vec![
        account(
            "a",
            5.0,
            vec![
                window("fiveHour", 50.0, Some(3.0)),
                window("weekly", 10.0, Some(150.0)),
            ],
        ),
        account(
            "b",
            5.0,
            vec![
                window("fiveHour", 10.0, Some(-1.0)),
                window("weekly", 10.0, Some(40.0)),
            ],
        ),
    ];
    assert_eq!(
        next_event_ms(&accounts, NOW),
        Some(NOW + 3.0 * HOUR),
        "a past reset is not next"
    );
    accounts[1].refresh_expires_at_ms = Some(NOW + HOUR);
    assert_eq!(next_event_ms(&accounts, NOW), Some(NOW + HOUR));
    assert!(next_event_ms(&[], NOW).is_none());
}

/// Weekly capacity lost at reset across the Pro accounts over a week (percent of a
/// Pro weekly budget), for the order `ranker` gives.
fn lapsed_pro_weekly(ranker: fn(&[AccountState], &str, f64) -> Vec<String>) -> f64 {
    let mut accounts = vec![
        account("ultra", 20.0, vec![window("weekly", 0.0, None)]),
        account(
            "pro1",
            1.0,
            vec![
                window("fiveHour", 0.0, None),
                window("weekly", 0.0, Some(48.0)),
            ],
        ),
        account(
            "pro2",
            1.0,
            vec![
                window("fiveHour", 0.0, None),
                window("weekly", 0.0, Some(96.0)),
            ],
        ),
    ];
    let mut lapsed = 0.0;
    for minute in 0..7 * 24 * 60 {
        let now = NOW + f64::from(minute) * 60_000.0;
        for account in &mut accounts {
            for w in &mut account.windows {
                if w.resets_at_ms.is_some_and(|at| at <= now) {
                    if account.name.starts_with("pro") && w.name == "weekly" {
                        lapsed += (CEILING - w.pct).max(0.0);
                    }
                    w.pct = 0.0;
                    w.resets_at_ms = None;
                }
            }
        }
        if minute % (24 * 60) >= 12 * 60 {
            continue;
        }
        let Some(first) = ranker(&accounts, "opus", now).into_iter().next() else {
            continue;
        };
        let account = accounts.iter_mut().find(|a| a.name == first).unwrap();
        let cost = 1.0 / account.weight;
        for (name, spent, hours) in [("fiveHour", cost, 5.0), ("weekly", cost / 8.0, 168.0)] {
            if let Some(w) = account.windows.iter_mut().find(|w| w.name == name) {
                w.pct += spent;
                w.resets_at_ms.get_or_insert(now + hours * HOUR);
            }
        }
    }
    lapsed
}

#[test]
fn pro_weekly_budgets_are_spent_beside_a_plan_without_five_hour_limits() {
    let node = lapsed_pro_weekly(node_rank);
    let ours = lapsed_pro_weekly(rank);
    eprintln!(
        "Ultra plus two Pro, a week: Pro weekly lapsed at reset, Node's order {node:.0}%, reset-aware {ours:.0}%"
    );
    assert!(
        ours < node,
        "reset-aware {ours} must lapse less than Node's {node}"
    );
}

#[test]
fn a_learned_pace_moves_the_weekly_deadline() {
    // 45 weekly points of room (95% ceiling), resetting in three days, no five-hour window open.
    let windows = vec![
        window("fiveHour", 0.0, None),
        window("weekly", 50.0, Some(72.0)),
    ];
    let prior = account("prior", 1.0, windows.clone());
    let learned = AccountState {
        windows_per_week: Some(4.0),
        ..account("learned", 1.0, windows)
    };
    let at = |a: &AccountState| deadline(a, "opus", NOW).unwrap();
    assert!((at(&prior) - (NOW + 72.0 * HOUR - 0.45 * 8.0 * 5.0 * HOUR)).abs() < 1.0);
    assert!((at(&learned) - (NOW + 72.0 * HOUR - 0.45 * 4.0 * 5.0 * HOUR)).abs() < 1.0);
    assert_eq!(
        rank(&[learned.clone(), prior.clone()], "opus", NOW),
        ["prior", "learned"],
        "eight windows to deliver it must start sooner than four"
    );
}

/// The same week as `stalled_minutes`, as one long conversation: with `margin`, it stays on
/// the account holding its cache unless that account cannot take the work or the first-ranked
/// account's room must start being spent in under `1/margin` of the time its own must (the
/// router's per-turn rule); without, it follows the order every minute. Returns (stalled
/// minutes, account switches).
fn conversation_week(
    mut accounts: Vec<AccountState>,
    burn: f64,
    weekly_ratio: f64,
    working_hours: f64,
    margin: Option<f64>,
) -> (u32, u32) {
    let (mut stalled, mut switches) = (0, 0);
    let mut on: Option<String> = None;
    for minute in 0..7 * 24 * 60 {
        let now = NOW + f64::from(minute) * 60_000.0;
        for account in &mut accounts {
            for w in &mut account.windows {
                if w.resets_at_ms.is_some_and(|at| at <= now) {
                    w.pct = 0.0;
                    w.resets_at_ms = None;
                }
            }
        }
        if f64::from(minute % (24 * 60)) >= working_hours * 60.0 {
            continue;
        }
        let order = rank(&accounts, "opus", now);
        let Some(first) = order.first().cloned() else {
            stalled += 1;
            continue;
        };
        let slack = |name: &str| {
            accounts
                .iter()
                .find(|a| a.name == name)
                .and_then(|a| deadline(a, "opus", now))
                .map(|at| (at - now).max(0.0))
        };
        let stay = match (&on, margin) {
            (Some(current), Some(margin)) if order.contains(current) => {
                match (slack(&first), slack(current)) {
                    (Some(to), Some(from)) => to * margin >= from,
                    (Some(_), None) => false,
                    (None, _) => true,
                }
            }
            _ => false,
        };
        let pick = if stay { on.clone().unwrap() } else { first };
        if on.as_ref().is_some_and(|o| *o != pick) {
            switches += 1;
        }
        on = Some(pick.clone());
        let account = accounts.iter_mut().find(|a| a.name == pick).unwrap();
        let cost = burn / account.weight;
        for (name, spent, hours) in [
            ("fiveHour", cost, 5.0),
            ("weekly", cost / weekly_ratio, 168.0),
        ] {
            let w = account.windows.iter_mut().find(|w| w.name == name).unwrap();
            w.pct += spent;
            w.resets_at_ms.get_or_insert(now + hours * HOUR);
        }
    }
    (stalled, switches)
}

#[test]
fn staying_on_the_cache_until_urgent_costs_no_coverage_and_saves_switches() {
    for (label, accounts, burn, ratio, hours) in [
        (
            "weekly-bound",
            pool(&[(55.0, Some(20.0)), (20.0, Some(120.0)), (0.0, None)]),
            2.6,
            8.0,
            16.0,
        ),
        (
            "five-hour-bound",
            pool(&[(0.0, None), (0.0, None)]),
            4.0,
            100.0,
            24.0,
        ),
        (
            "four accounts",
            pool(&[
                (30.0, Some(50.0)),
                (60.0, Some(10.0)),
                (0.0, None),
                (10.0, Some(140.0)),
            ]),
            2.2,
            8.0,
            14.0,
        ),
    ] {
        let (strict_stalled, strict_switches) =
            conversation_week(accounts.clone(), burn, ratio, hours, None);
        let (cached_stalled, cached_switches) = conversation_week(
            accounts,
            burn,
            ratio,
            hours,
            Some(crate::router::select::MOVE_MARGIN),
        );
        eprintln!(
            "{label}: following the order every minute stalls {strict_stalled} min with {strict_switches} switches; \
             staying until urgent stalls {cached_stalled} min with {cached_switches} switches"
        );
        assert!(cached_switches <= strict_switches, "{label}");
        assert!(
            cached_stalled <= strict_stalled,
            "{label}: staying must not cost coverage"
        );
    }
}

fn held(until_ms: Option<f64>) -> crate::router::locks::Hold {
    crate::router::locks::Hold {
        until_ms,
        why: None,
    }
}

#[test]
fn a_locked_account_is_never_ranked_and_ranks_again_once_unlocked() {
    let room = || vec![window("fiveHour", 10.0, Some(2.0))];
    let mut accounts = vec![account("work", 20.0, room()), account("side", 20.0, room())];
    assert_eq!(rank(&accounts, "opus", NOW).len(), 2);
    accounts[0].locked = Some(held(None));
    for klass in ["fable", "opus", "sonnet", "haiku"] {
        assert_eq!(rank(&accounts, klass, NOW), ["side"], "{klass}");
        assert!(!eligible(&accounts[0], klass, NOW));
    }
    accounts[0].locked = None;
    assert_eq!(rank(&accounts, "opus", NOW).len(), 2);
}

#[test]
fn a_lock_that_ends_leaves_the_ranking_alone_after_its_end() {
    let mut a = account("work", 20.0, vec![window("fiveHour", 10.0, Some(2.0))]);
    a.locked = Some(held(Some(NOW + HOUR / 2.0)));
    assert!(!eligible(&a, "opus", NOW));
    assert!(
        eligible(&a, "opus", NOW + HOUR),
        "the ranker may be a moment late; the lock still does not outlive its end"
    );
}

#[test]
fn a_lock_s_end_is_a_moment_the_ranking_changes() {
    let mut a = account("work", 20.0, vec![window("fiveHour", 10.0, Some(2.0))]);
    a.locked = Some(held(Some(NOW + HOUR / 2.0)));
    assert_eq!(
        next_event_ms(&[a.clone()], NOW),
        Some(NOW + HOUR / 2.0),
        "earlier than the window's reset"
    );
    assert_eq!(
        next_event_ms(&[a], NOW + HOUR),
        Some(NOW + 2.0 * HOUR),
        "an ended lock is no event"
    );
    let mut forever = account("side", 20.0, vec![]);
    forever.locked = Some(held(None));
    assert_eq!(
        next_event_ms(&[forever], NOW),
        None,
        "a lock that never ends is none"
    );
}
