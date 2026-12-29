use super::*;

#[path = "rank_turns_tests.rs"]
mod turns;

const HOUR: f64 = MS_PER_HOUR;
const NOW: f64 = 1_000.0 * HOUR;

/// A window as usage readings give it: a model-named one binds that model's tier only.
fn win(name: &str, pct: f64, critical: bool, resets_at: Option<f64>) -> Window {
    Window {
        name: name.to_owned(),
        pct,
        resets_at_ms: resets_at,
        critical,
        status: None,
        binds: Tier::of_claude_family(&name.to_ascii_lowercase())
            .into_iter()
            .collect(),
        source: crate::providers::WindowSource::Poll,
    }
}

fn window(name: &str, pct: f64, resets_in_hours: Option<f64>) -> Window {
    win(name, pct, false, resets_in_hours.map(|h| NOW + h * HOUR))
}

/// The order with nothing learned about the pace of work: earliest deadline first throughout.
fn deadline_order(accounts: &[AccountState], tier: Tier, now: f64) -> Vec<String> {
    rank(accounts, tier, Demand::default(), now)
}

fn account(name: &str, weight: f64, windows: Vec<Window>) -> AccountState {
    AccountState {
        name: name.into(),
        billing: Billing::Subscription { weight },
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
    assert_eq!(
        rank(&accounts, Tier::T2, Demand::default(), NOW),
        ["came-back"]
    );
}

#[test]
fn a_models_own_window_binds_that_class_only_and_a_critical_window_binds_as_99() {
    let fable_spent = account("roomy", 5.0, vec![window("Fable", 99.0, Some(30.0))]);
    assert!(!eligible(&fable_spent, Tier::T1, NOW) && eligible(&fable_spent, Tier::T2, NOW));
    let critical = account("c", 5.0, vec![win("weekly", 10.0, true, Some(NOW + HOUR))]);
    assert!(!eligible(&critical, Tier::T4, NOW));
}

#[test]
fn room_that_lapses_soon_is_spent_before_fresh_room() {
    let accounts = vec![
        // Fresh as the endpoint reports it: read, nothing used, no reset running.
        account("fresh-big", 20.0, vec![window("fiveHour", 0.0, None)]),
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
        rank(&accounts, Tier::T2, Demand::default(), NOW),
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
    assert_eq!(
        rank(&accounts, Tier::T2, Demand::default(), NOW),
        ["soon", "late"]
    );
}

#[test]
fn with_nothing_running_the_most_room_goes_first() {
    let accounts = vec![
        account("pro", 1.0, vec![]),
        account("max", 20.0, vec![]),
        account("five", 5.0, vec![]),
    ];
    assert_eq!(
        rank(&accounts, Tier::T2, Demand::default(), NOW),
        ["max", "five", "pro"]
    );
}

/// Node's order (rank.js), the baseline the simulation measures against: most
/// room first, a window not yet opened ahead, then a lower weekly figure.
fn node_rank(accounts: &[AccountState], tier: Tier, now_ms: f64) -> Vec<String> {
    let mut eligible: Vec<&AccountState> = accounts
        .iter()
        .filter(|a| eligible(a, tier, now_ms))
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
        capacity(b, tier, now_ms)
            .total_cmp(&capacity(a, tier, now_ms))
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
    ranker: fn(&[AccountState], Tier, f64) -> Vec<String>,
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
        let Some(first) = ranker(&accounts, Tier::T2, now).into_iter().next() else {
            stalled += 1;
            continue;
        };
        let account = accounts.iter_mut().find(|a| a.name == first).unwrap();
        let cost = burn / account.weight();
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
    let ours = stalled_minutes(accounts, 2.6, 8.0, 16.0, deadline_order);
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
    let ours = stalled_minutes(accounts, 4.0, 100.0, 24.0, deadline_order);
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
    assert_eq!(
        rank(&[relaxed, tight], Tier::T2, Demand::default(), NOW),
        ["tight", "relaxed"]
    );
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
    assert_eq!(
        rank(&[ultra, pro], Tier::T2, Demand::default(), NOW),
        ["pro", "ultra"]
    );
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
        next_event_ms(&accounts, Demand::default(), NOW),
        Some(NOW + 3.0 * HOUR),
        "a past reset is not next"
    );
    accounts[1].refresh_expires_at_ms = Some(NOW + HOUR);
    assert_eq!(
        next_event_ms(&accounts, Demand::default(), NOW),
        Some(NOW + HOUR)
    );
    assert!(next_event_ms(&[], Demand::default(), NOW).is_none());
}

/// Weekly capacity lost at reset across the Pro accounts over a week (percent of a
/// Pro weekly budget), for the order `ranker` gives.
fn lapsed_pro_weekly(ranker: fn(&[AccountState], Tier, f64) -> Vec<String>) -> f64 {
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
        let Some(first) = ranker(&accounts, Tier::T2, now).into_iter().next() else {
            continue;
        };
        let account = accounts.iter_mut().find(|a| a.name == first).unwrap();
        let cost = 1.0 / account.weight();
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
    let ours = lapsed_pro_weekly(deadline_order);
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
    let at = |a: &AccountState| deadline(a, Tier::T2, Demand::default(), NOW).unwrap();
    assert!((at(&prior) - (NOW + 72.0 * HOUR - 0.45 * 8.0 * 5.0 * HOUR)).abs() < 1.0);
    assert!((at(&learned) - (NOW + 72.0 * HOUR - 0.45 * 4.0 * 5.0 * HOUR)).abs() < 1.0);
    assert_eq!(
        rank(
            &[learned.clone(), prior.clone()],
            Tier::T2,
            Demand::default(),
            NOW
        ),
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
        let order = rank(&accounts, Tier::T2, Demand::default(), now);
        let Some(first) = order.first().cloned() else {
            stalled += 1;
            continue;
        };
        let slack = |name: &str| {
            accounts
                .iter()
                .find(|a| a.name == name)
                .and_then(|a| deadline(a, Tier::T2, Demand::default(), now))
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
        let cost = burn / account.weight();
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

/// A plan with the learned pace: windows per week and weekly points per minute of work.
fn paced(name: &str, weight: f64, windows: Vec<Window>, burn: f64) -> AccountState {
    AccountState {
        windows_per_week: Some(8.0),
        burn: Some(burn),
        ..account(name, weight, windows)
    }
}

const WORKING: Demand = Demand { duty: Some(0.3) };

/// A Pro with a running five-hour window, a fresh Pro, and a plan without five-hour limits; no
/// weekly room due for days.
fn calm() -> Vec<AccountState> {
    vec![
        paced(
            "running",
            1.0,
            vec![
                window("fiveHour", 60.0, Some(2.0)),
                window("weekly", 10.0, Some(150.0)),
            ],
            0.3,
        ),
        paced(
            "fresh",
            1.0,
            vec![
                window("fiveHour", 0.0, None),
                window("weekly", 10.0, Some(150.0)),
            ],
            0.3,
        ),
        paced("ultra", 20.0, vec![window("weekly", 0.0, Some(160.0))], 0.2),
    ]
}

#[test]
fn with_the_pace_of_work_unknown_the_order_is_earliest_deadline_first() {
    let accounts = calm();
    assert!(urgent(&accounts, Tier::T2, Demand::default(), NOW));
    assert_eq!(
        rank(&accounts, Tier::T2, Demand::default(), NOW)[0],
        "running",
        "a running five-hour window lapses first"
    );
}

#[test]
fn with_no_room_due_the_least_used_five_hour_window_goes_first_and_a_plan_without_one_last() {
    let accounts = calm();
    assert!(!urgent(&accounts, Tier::T2, WORKING, NOW));
    assert_eq!(
        rank(&accounts, Tier::T2, WORKING, NOW),
        ["fresh", "running", "ultra"]
    );
}

#[test]
fn room_due_within_a_day_makes_the_order_earliest_deadline_first() {
    let mut accounts = calm();
    // The running Pro's weekly room resets in 40 h; its windows need 34 h to deliver it.
    accounts[0].windows[1] = window("weekly", 10.0, Some(40.0));
    let start = pool_latest_start(&accounts[..1], Tier::T2, WORKING, NOW).unwrap();
    assert!(
        (start - (NOW + 6.0 * HOUR)).abs() < 0.1 * HOUR,
        "{}",
        (start - NOW) / HOUR
    );
    assert!(urgent(&accounts, Tier::T2, WORKING, NOW));
    assert_eq!(rank(&accounts, Tier::T2, WORKING, NOW)[0], "running");
}

#[test]
fn rooms_that_fit_alone_but_not_together_make_the_order_urgent() {
    // Each needs 20 h of the person's work before its reset in 45 h; one at a time, both need 40.
    let burn = 95.0 / (20.0 * 60.0) / 0.5;
    let demand = Demand { duty: Some(0.5) };
    let one = paced("one", 20.0, vec![window("weekly", 0.0, Some(45.0))], burn);
    let two = paced("two", 20.0, vec![window("weekly", 0.0, Some(45.0))], burn);
    let alone = pool_latest_start(std::slice::from_ref(&one), Tier::T2, demand, NOW).unwrap();
    assert!((alone - (NOW + 25.0 * HOUR)).abs() < 0.1 * HOUR);
    assert!(
        !urgent(std::slice::from_ref(&one), Tier::T2, demand, NOW),
        "25 h of slack on its own"
    );
    let both = [one, two];
    let pool = pool_latest_start(&both, Tier::T2, demand, NOW).unwrap();
    assert!(
        (pool - (NOW + 5.0 * HOUR)).abs() < 0.1 * HOUR,
        "{}",
        (pool - NOW) / HOUR
    );
    assert!(urgent(&both, Tier::T2, demand, NOW));
}

#[test]
fn a_plan_paced_by_the_work_has_no_five_hour_deadline() {
    // A Max 20x: its five-hour window holds more than a person works in five hours.
    let big = paced(
        "big",
        20.0,
        vec![
            window("fiveHour", 10.0, Some(3.0)),
            window("weekly", 40.0, Some(100.0)),
        ],
        0.02,
    );
    let demand = Demand { duty: Some(0.5) };
    assert_eq!(
        deadline(&big, Tier::T2, Demand::default(), NOW),
        Some(NOW + 3.0 * HOUR)
    );
    let weekly = NOW + 100.0 * HOUR - 0.55 * 8.0 * 5.0 * HOUR;
    let due = deadline(&big, Tier::T2, demand, NOW).unwrap();
    assert!((due - weekly).abs() < 1.0, "{}", (due - NOW) / HOUR);
    // A Pro under the same work is bound by its windows: its five-hour reset still counts.
    let pro = paced(
        "pro",
        1.0,
        vec![
            window("fiveHour", 10.0, Some(3.0)),
            window("weekly", 40.0, Some(100.0)),
        ],
        0.4,
    );
    assert_eq!(
        deadline(&pro, Tier::T2, demand, NOW),
        Some(NOW + 3.0 * HOUR)
    );
}

#[test]
fn a_spending_limit_is_no_quota_and_is_never_due() {
    let limited = |billing| AccountState {
        billing,
        ..account("key", 1.0, vec![window("dailySpend", 20.0, Some(3.0))])
    };
    let due = |billing| deadline(&limited(billing), Tier::T2, Demand::default(), NOW);
    let tokens = Billing::Metered {
        daily_budget_usd: 5.0,
    };
    assert_eq!(due(tokens), None, "what is not spent today costs nothing");
    assert_eq!(due(Billing::Free), None);
    assert!(due(Billing::Subscription { weight: 1.0 }).is_some());
}

#[test]
fn the_moment_room_becomes_due_is_a_moment_the_order_changes() {
    let accounts: Vec<AccountState> = calm().into_iter().skip(1).collect();
    let flip = pool_latest_start(&accounts, Tier::T2, WORKING, NOW).unwrap() - URGENT_WITHIN_MS;
    assert!(flip > NOW && flip < NOW + 150.0 * HOUR);
    assert_eq!(next_event_ms(&accounts, WORKING, NOW), Some(flip));
    assert_eq!(
        next_event_ms(&accounts, Demand::default(), NOW),
        Some(NOW + 150.0 * HOUR),
        "with the pace unknown the order never flips"
    );
}

// ---------------------------------------------------------------------------------------------
// Benchmark: the order against the other ways an account could be chosen, on randomized weeks.
// A business case (it judges whether the order is the right one, not whether the code works),
// so it is out of every gate: run it with
//   cargo test --release --lib router::rank::rank_tests::bench -- --ignored --nocapture

/// A seeded source (xorshift64*), so every run sees the same weeks.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }

    #[allow(clippy::cast_precision_loss)]
    fn unit(&mut self) -> f64 {
        (self.next() >> 11) as f64 / (1u64 << 53) as f64
    }

    fn between(&mut self, low: f64, high: f64) -> f64 {
        low + (high - low) * self.unit()
    }
}

/// One week to schedule: the accounts as they start it, which minutes have work, and what a
/// work-minute costs (percent of a weight-1 five-hour window; the weekly window takes 1/ratio).
#[derive(Clone)]
struct BenchWeek {
    accounts: Vec<AccountState>,
    demand: Vec<bool>,
    burn: f64,
    ratio: f64,
}

const WEEK_MINUTES: usize = 7 * 24 * 60;

/// A random week: 3 to 6 accounts (Pro, Max 5x, Max 20x weights; with `ultra`, a fifth of them
/// a plan without a five-hour limit), weekly budgets part spent with random resets or not yet
/// started, and bursty work inside a daily stretch of 10 to 16 hours.
fn random_week(seed: u64, ultra: bool) -> BenchWeek {
    let mut rng = Rng(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1);
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let count = 3 + (rng.unit() * 4.0) as usize;
    let accounts = (0..count)
        .map(|i| {
            let weight = [1.0, 1.0, 5.0, 20.0][usize::try_from(rng.next() % 4).unwrap()];
            let weekly = if rng.unit() < 0.3 {
                window("weekly", 0.0, None)
            } else {
                window(
                    "weekly",
                    rng.between(0.0, 70.0),
                    Some(rng.between(1.0, 168.0)),
                )
            };
            if ultra && rng.unit() < 0.2 {
                return account(&format!("acct{i}"), 20.0, vec![weekly]);
            }
            account(
                &format!("acct{i}"),
                weight,
                vec![window("fiveHour", 0.0, None), weekly],
            )
        })
        .collect();
    let start = rng.between(6.0, 10.0);
    let length = rng.between(10.0, 16.0);
    let mut demand = vec![false; WEEK_MINUTES];
    let mut on = true;
    for (minute, slot) in demand.iter_mut().enumerate() {
        #[allow(clippy::cast_precision_loss)]
        let hour = (minute % (24 * 60)) as f64 / 60.0;
        let working = hour >= start && hour < start + length;
        if rng.unit() < if on { 0.02 } else { 0.08 } {
            on = !on;
        }
        *slot = working && on;
    }
    BenchWeek {
        accounts,
        demand,
        burn: rng.between(1.5, 3.5),
        ratio: rng.between(6.0, 10.0),
    }
}

#[derive(Debug, Default, Clone, Copy)]
struct Outcome {
    stalled: u32,
    /// Weekly room (percentage points times the plan's weight) that reset unused.
    lapsed: f64,
}

#[allow(clippy::cast_precision_loss)]
fn minute_ms(minute: usize) -> f64 {
    NOW + minute as f64 * 60_000.0
}

fn reset_windows(accounts: &mut [AccountState], now: f64, lapsed: &mut f64) {
    for account in accounts {
        let weight = account.weight();
        for w in &mut account.windows {
            if w.resets_at_ms.is_some_and(|at| at <= now) {
                if w.name == "weekly" {
                    *lapsed += (CEILING - w.pct).max(0.0) * weight;
                }
                w.pct = 0.0;
                w.resets_at_ms = None;
            }
        }
    }
}

fn spend(accounts: &mut [AccountState], name: &str, now: f64, burn: f64, ratio: f64) {
    let account = accounts.iter_mut().find(|a| a.name == name).unwrap();
    let cost = burn / account.weight();
    for (window, spent, hours) in [("fiveHour", cost, 5.0), ("weekly", cost / ratio, 168.0)] {
        if let Some(w) = account.windows.iter_mut().find(|w| w.name == window) {
            w.pct += spent;
            w.resets_at_ms.get_or_insert(now + hours * HOUR);
        }
    }
}

type Policy<'a> = dyn FnMut(&[AccountState], f64, usize) -> Option<String> + 'a;

fn play(
    week: &BenchWeek,
    from: usize,
    to: usize,
    accounts: &mut [AccountState],
    policy: &mut Policy<'_>,
) -> Outcome {
    let mut out = Outcome::default();
    for minute in from..to {
        let now = minute_ms(minute);
        reset_windows(accounts, now, &mut out.lapsed);
        if !week.demand[minute] {
            continue;
        }
        match policy(accounts, now, minute) {
            Some(name) => spend(accounts, &name, now, week.burn, week.ratio),
            None => out.stalled += 1,
        }
    }
    out
}

/// What the daemon learns (`router::pace`), off by the given factors: windows per week, each
/// account's burn (weekly points per minute of work) and the share of minutes with work.
#[allow(clippy::cast_precision_loss)]
fn learned(week: &BenchWeek, burn_off: f64, duty_off: f64) -> (Vec<AccountState>, Demand) {
    let accounts = week
        .accounts
        .iter()
        .cloned()
        .map(|mut a| {
            a.windows_per_week = Some(week.ratio);
            a.burn = Some(week.burn / a.weight() / week.ratio * burn_off);
            a
        })
        .collect();
    let duty = week.demand.iter().filter(|d| **d).count() as f64 / WEEK_MINUTES as f64;
    (
        accounts,
        Demand {
            duty: Some((duty * duty_off).min(1.0)),
        },
    )
}

/// A clairvoyant planner: at each work-minute, try every account that can take it, play the next
/// `horizon` minutes out with the order knowing the demand exactly, and keep the account whose
/// future stalls least (then lapses least). It never does worse than the order it rolls out over
/// its horizon, so it stands in for what perfect foresight could add.
fn rollout(
    week: &BenchWeek,
    demand: Demand,
    horizon: usize,
) -> impl FnMut(&[AccountState], f64, usize) -> Option<String> + '_ {
    move |accounts, now, minute| {
        let candidates = rank(accounts, Tier::T2, demand, now);
        let end = (minute + horizon).min(WEEK_MINUTES);
        candidates
            .iter()
            .map(|candidate| {
                let mut future = accounts.to_vec();
                spend(&mut future, candidate, now, week.burn, week.ratio);
                let outcome = play(week, minute + 1, end, &mut future, &mut |a, t, _| {
                    rank(a, Tier::T2, demand, t).into_iter().next()
                });
                (outcome.stalled, outcome.lapsed, candidate)
            })
            .min_by(|a, b| a.0.cmp(&b.0).then(a.1.total_cmp(&b.1)))
            .map(|(_, _, name)| name.clone())
    }
}

const POLICIES: [&str; 10] = [
    "ours",
    "ours, burn 30% low",
    "ours, burn 30% high",
    "ours, duty 30% low",
    "ours, duty 30% high",
    "earliest deadline alone",
    "most room (Node 0.6.7)",
    "round robin",
    "least loaded",
    "ours, deadlines only (no gate)",
];

/// Every policy over the weeks `seeds`; the clairvoyant rollout too when `clairvoyant`.
fn tournament(
    seeds: std::ops::RangeInclusive<u64>,
    ultra: bool,
    clairvoyant: bool,
) -> Vec<(String, Outcome, u128)> {
    let mut names: Vec<String> = POLICIES.iter().map(|n| (*n).to_owned()).collect();
    if clairvoyant {
        names.push("clairvoyant rollout (6 h)".to_owned());
    }
    let mut totals = vec![(Outcome::default(), 0u128, 0u64); names.len()];
    for seed in seeds {
        let week = random_week(seed, ultra);
        for (index, total) in totals.iter_mut().enumerate() {
            let off = [(1.0, 1.0), (0.7, 1.0), (1.3, 1.0), (1.0, 0.7), (1.0, 1.3)];
            let (mut accounts, demand) = learned(
                &week,
                off.get(index).map_or(1.0, |o| o.0),
                off.get(index).map_or(1.0, |o| o.1),
            );
            let mut rr_next = 0usize;
            let mut count = 0u64;
            let started = std::time::Instant::now();
            let mut decide = |policy: &mut Policy<'_>| {
                let mut counted = |a: &[AccountState], t: f64, m: usize| {
                    count += 1;
                    policy(a, t, m)
                };
                play(&week, 0, WEEK_MINUTES, &mut accounts, &mut counted)
            };
            let outcome = match index {
                0..=4 => decide(&mut |a, t, _| rank(a, Tier::T2, demand, t).into_iter().next()),
                5 => decide(&mut |a, t, _| {
                    rank(a, Tier::T2, Demand::default(), t).into_iter().next()
                }),
                6 => decide(&mut |a, t, _| node_rank(a, Tier::T2, t).into_iter().next()),
                7 => decide(&mut |a, t, _| {
                    let mut names = rank(a, Tier::T2, Demand::default(), t);
                    names.sort();
                    let pick = names.get(rr_next % names.len().max(1)).cloned();
                    rr_next += 1;
                    pick
                }),
                8 => decide(&mut |a, t, _| {
                    let eligible = rank(a, Tier::T2, Demand::default(), t);
                    a.iter()
                        .filter(|x| eligible.contains(&x.name))
                        .min_by(|x, y| {
                            let used = |w: &AccountState| {
                                w.windows
                                    .iter()
                                    .find(|w| w.name == "fiveHour")
                                    .map_or(0.0, |w| w.pct)
                            };
                            used(x).total_cmp(&used(y))
                        })
                        .map(|x| x.name.clone())
                }),
                9 => decide(&mut |a, t, _| order(a, Tier::T2, demand, t, false).into_iter().next()),
                _ => decide(&mut rollout(&week, demand, 360)),
            };
            total.0.stalled += outcome.stalled;
            total.0.lapsed += outcome.lapsed;
            total.1 += started.elapsed().as_nanos();
            total.2 += count;
        }
    }
    names
        .into_iter()
        .zip(totals)
        .map(|(name, (outcome, nanos, count))| (name, outcome, nanos / u128::from(count.max(1))))
        .collect()
}

fn report(title: &str, rows: &[(String, Outcome, u128)]) {
    eprintln!("{title}");
    for (name, outcome, nanos) in rows {
        eprintln!(
            "  {name:<27} stalled {:>6} min   weekly room lapsed {:>8.0}   {:>8} ns per decision",
            outcome.stalled, outcome.lapsed, nanos
        );
    }
}

/// The order meets both objectives (owner, 21 Dec: waste first, downtime second, both met):
/// it lapses no more weekly room than any of the four other policies, and stalls within half a
/// percent of the least-stalling of them, on the weeks the urgency threshold was chosen on and on weeks it
/// never saw.
fn assert_meets_both(rows: &[(String, Outcome, u128)]) {
    let ours = rows[0].1;
    // The four other policies; rows 1 to 4 are ours with the learned pace off by 30%, row 9 ours
    // without the urgency gate (an ablation, reported, not a competitor).
    let others = &rows[5..9];
    let least_lapse = others
        .iter()
        .map(|r| r.1.lapsed)
        .fold(f64::INFINITY, f64::min);
    let least_stall = others.iter().map(|r| r.1.stalled).min().unwrap();
    assert!(
        ours.lapsed <= least_lapse,
        "lapsed {} against {least_lapse}",
        ours.lapsed
    );
    assert!(
        f64::from(ours.stalled) <= f64::from(least_stall) * 1.005,
        "stalled {} against {least_stall}",
        ours.stalled
    );
}

#[test]
#[ignore = "business case: run with --release -- --ignored"]
fn bench_the_order_against_the_alternatives() {
    let tuned = tournament(1..=24, false, true);
    report(
        "24 weeks the urgency threshold was chosen on (3 to 6 accounts, five-hour limits on all):",
        &tuned,
    );
    let unseen = tournament(25..=72, false, false);
    report("48 weeks it never saw:", &unseen);
    let ultra = tournament(73..=120, true, false);
    report("48 weeks with plans that have no five-hour limit:", &ultra);
    assert_meets_both(&tuned);
    assert_meets_both(&unseen);
    assert_meets_both(&ultra);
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
    assert_eq!(rank(&accounts, Tier::T2, Demand::default(), NOW).len(), 2);
    accounts[0].locked = Some(held(None));
    for tier in [Tier::T1, Tier::T2, Tier::T3, Tier::T4] {
        assert_eq!(
            rank(&accounts, tier, Demand::default(), NOW),
            ["side"],
            "{tier}"
        );
        assert!(!eligible(&accounts[0], tier, NOW));
    }
    accounts[0].locked = None;
    assert_eq!(rank(&accounts, Tier::T2, Demand::default(), NOW).len(), 2);
}

#[test]
fn a_lock_that_ends_leaves_the_ranking_alone_after_its_end() {
    let mut a = account("work", 20.0, vec![window("fiveHour", 10.0, Some(2.0))]);
    a.locked = Some(held(Some(NOW + HOUR / 2.0)));
    assert!(!eligible(&a, Tier::T2, NOW));
    assert!(
        eligible(&a, Tier::T2, NOW + HOUR),
        "the ranker may be a moment late; the lock still does not outlive its end"
    );
}

#[test]
fn a_lock_s_end_is_a_moment_the_ranking_changes() {
    let mut a = account("work", 20.0, vec![window("fiveHour", 10.0, Some(2.0))]);
    a.locked = Some(held(Some(NOW + HOUR / 2.0)));
    assert_eq!(
        next_event_ms(&[a.clone()], Demand::default(), NOW),
        Some(NOW + HOUR / 2.0),
        "earlier than the window's reset"
    );
    assert_eq!(
        next_event_ms(&[a], Demand::default(), NOW + HOUR),
        Some(NOW + 2.0 * HOUR),
        "an ended lock is no event"
    );
    let mut forever = account("side", 20.0, vec![]);
    forever.locked = Some(held(None));
    assert_eq!(
        next_event_ms(&[forever], Demand::default(), NOW),
        None,
        "a lock that never ends is none"
    );
}

#[test]
fn an_account_whose_access_token_expired_is_not_ranked_until_it_is_renewed() {
    let fresh = account("fresh", 1.0, vec![window("fiveHour", 50.0, Some(1.0))]);
    let expired = AccountState {
        access_expired: true,
        ..account("expired", 1.0, vec![window("fiveHour", 10.0, Some(0.5))])
    };
    let accounts = [expired.clone(), fresh.clone()];
    assert_eq!(rank(&accounts, Tier::T2, Demand::default(), NOW), ["fresh"]);
    let renewed = AccountState {
        access_expired: false,
        ..expired
    };
    assert_eq!(
        rank(&[renewed, fresh], Tier::T2, Demand::default(), NOW),
        ["expired", "fresh"]
    );
}

fn billed(name: &str, billing: Billing, windows: Vec<Window>) -> AccountState {
    AccountState {
        name: name.into(),
        billing,
        windows,
        ..AccountState::default()
    }
}

#[test]
fn a_refused_window_is_full_whatever_its_percentage() {
    let mut refused = window("fiveHour", 10.0, Some(2.0));
    refused.status = Some(WindowStatus::Rejected);
    let a = account("refused", 5.0, vec![refused]);
    assert!(
        !eligible(&a, Tier::T2, NOW),
        "status is read before utilization"
    );
    // A refusal past its reset is over, like any window.
    let mut over = window("fiveHour", 10.0, Some(-1.0));
    over.status = Some(WindowStatus::Rejected);
    assert!(eligible(&account("over", 5.0, vec![over]), Tier::T2, NOW));
}

#[test]
fn a_scoped_window_binds_only_its_tier() {
    let opus_week = window("Opus", 99.0, Some(30.0));
    assert_eq!(opus_week.binds, [Tier::T2]);
    let a = account(
        "pro",
        1.0,
        vec![window("weekly", 10.0, Some(100.0)), opus_week],
    );
    assert!(!eligible(&a, Tier::T2, NOW));
    for tier in [Tier::T1, Tier::T3, Tier::T4, Tier::T5] {
        assert!(eligible(&a, tier, NOW), "{tier}");
    }
}

#[test]
fn subscription_room_is_spent_before_metered_free_and_own_machines() {
    let sub = billed(
        "sub",
        Billing::Subscription { weight: 1.0 },
        vec![window("fiveHour", 50.0, Some(3.0))],
    );
    let metered = billed(
        "metered",
        Billing::Metered {
            daily_budget_usd: 5.0,
        },
        vec![],
    );
    let free = billed(
        "free",
        Billing::Free,
        vec![window("daily", 0.0, Some(10.0))],
    );
    let local = billed("local", Billing::Unmetered, vec![]);
    let credits = billed(
        "credits",
        Billing::Credits {
            monthly_usd: 20.0,
            rollover_months: 1,
        },
        vec![],
    );
    // Even where the others have a deadline running and the subscription has none.
    let idle_sub = billed(
        "idle-sub",
        Billing::Subscription { weight: 1.0 },
        vec![window("fiveHour", 0.0, None)],
    );
    let order = rank(
        &[
            local,
            metered.clone(),
            free,
            idle_sub,
            credits,
            metered,
            sub,
        ],
        Tier::T3,
        Demand::default(),
        NOW,
    );
    assert_eq!(
        order[..2],
        ["sub", "idle-sub"],
        "subscription accounts first, the running window ahead of the idle one: {order:?}"
    );
    assert_eq!(order[2], "credits");
    assert_eq!(order[3], "free");
    assert_eq!(order[4..], ["metered", "metered", "local"]);
}

#[test]
fn an_account_billing_overage_counts_as_full() {
    let mut a = account("over", 5.0, vec![window("fiveHour", 10.0, Some(2.0))]);
    assert!(eligible(&a, Tier::T2, NOW));
    a.overage = true;
    assert!(!eligible(&a, Tier::T2, NOW) && !usable(&a, NOW));
}

#[test]
fn a_tier_costs_what_its_work_costs() {
    let a = account("a", 1.0, vec![window("fiveHour", 50.0, Some(2.0))]);
    let room = |tier| capacity(&a, tier, NOW);
    assert!(room(Tier::T1) < room(Tier::T2) && room(Tier::T2) < room(Tier::T3));
    assert!(room(Tier::T3) < room(Tier::T4) && room(Tier::T4) < room(Tier::T5));
}

/// One request settles an unread Claude account (its reply carries the quota, a refusal too), so
/// it is tried first; last, it never got one (max, 22 Dec). An unread account of a provider whose
/// replies carry no quota would stay first for good, so it comes after every account with room.
#[test]
fn an_unread_claude_account_is_tried_first_and_any_other_unread_one_last() {
    let roomy = account("roomy", 1.0, vec![window("fiveHour", 40.0, Some(3.0))]);
    let full = account("full", 20.0, vec![window("fiveHour", 99.0, Some(3.0))]);
    let unread = account("unread", 20.0, vec![]);
    let mut other = account("other", 20.0, vec![]);
    other.provider = ProviderId::Zai;
    for demand in [Demand::default(), WORKING] {
        assert_eq!(
            rank(
                &[other.clone(), full.clone(), roomy.clone(), unread.clone()],
                Tier::T2,
                demand,
                NOW
            ),
            ["unread", "roomy", "other"],
            "the full one is out"
        );
    }
    // The reading its first reply brings ranks it as any other: spent, it leaves the order.
    let mut read = unread;
    read.windows = vec![window("weekly", 100.0, Some(30.0))];
    assert_eq!(
        rank(&[read, roomy], Tier::T2, Demand::default(), NOW),
        ["roomy"]
    );
}
