//! What the bar knows about the machine, and how it is kept current: read from
//! the daemon's `api/state` once at start, then again on every event of
//! `api/events` (any kind), from a thread that reconnects with a backoff when
//! the daemon goes away. Nothing is polled: the daemon announces every change
//! its clients show, including a window reset (the ranker's timed event). What
//! it says on the bar is bar.rs's.

use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::host::session::{Event, Tx};
use crate::model::api::Client;
use crate::model::kill_switch::is_off;
use crate::model::paths::Home;
use crate::model::time::now_ms;
use crate::ops::table::Reading;

/// One account as the ranking sees it.
#[derive(Debug, Clone, PartialEq)]
pub struct Account {
    pub name: String,
    pub plan: String,
    /// Its windows as the ranking lists them: `fiveHour`, `weekly`, then one per model.
    pub reading: Reading,
    /// The sessions running on it.
    pub sessions: u64,
    /// Locked out of contention (by hand, for an auth failure, a penalty or quarantine).
    pub locked: Option<Lock>,
    /// The harness its sessions run on, and the others they could.
    pub runs_on: Option<String>,
    pub could_run_on: Vec<String>,
}

/// An account's lock, as `locked` in an account row carries it.
#[derive(Debug, Clone, PartialEq)]
pub struct Lock {
    /// When it opens again (none: until unlocked).
    pub until_ms: Option<f64>,
    pub why: Option<String>,
    pub source: String,
}

impl Lock {
    /// `locked until 14:20`, `locked (why)` or `locked`.
    #[must_use]
    pub fn text(&self, now: u64) -> String {
        let until = self
            .until_ms
            .map(crate::model::time::whole_ms)
            .filter(|ms| *ms > 0)
            .map(|ms| crate::model::time::local_clock(ms, now))
            .filter(|clock| !clock.is_empty());
        let why = self
            .why
            .as_deref()
            .map(str::trim)
            .filter(|why| !why.is_empty());
        match (until, why) {
            (Some(until), _) => format!("locked until {until}"),
            (None, Some(why)) => format!("locked ({why})"),
            (None, None) => "locked".to_owned(),
        }
    }
}

/// The machine as the daemon last said it is.
#[derive(Debug, Clone, PartialEq)]
pub struct Live {
    /// The daemon answered `api/state`.
    pub daemon: bool,
    /// Routing is on (`router.enabled`).
    pub routing: bool,
    /// `sticky` or `balanced` (`router.mode`).
    pub mode: String,
    pub accounts: Vec<Account>,
    /// Who ranks first for T2 (opus) work (`ranking.tiers.T2[0].name`).
    pub t2_first: Option<String>,
    /// The kill switch is set.
    pub off: bool,
}

impl Live {
    /// The bar before the daemon answered, and while it is away.
    pub const AWAY: Self = Self {
        daemon: false,
        routing: false,
        mode: String::new(),
        accounts: Vec::new(),
        t2_first: None,
        off: false,
    };

    /// The reading from one `api/state` body, with the kill switch read from the
    /// home's marker (the daemon announces that file's change, it is not in the body).
    #[must_use]
    pub fn read(state: &Value, off: bool) -> Self {
        let router = state.get("router");
        let text = |value: Option<&Value>| {
            value
                .and_then(Value::as_str)
                .map(str::to_owned)
                .unwrap_or_default()
        };
        Self {
            daemon: true,
            routing: router
                .and_then(|r| r.get("enabled"))
                .and_then(Value::as_bool)
                .unwrap_or(false),
            mode: text(router.and_then(|r| r.get("mode"))),
            accounts: state
                .pointer("/ranking/accounts")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .map(|row| Account {
                    name: text(row.get("name")),
                    plan: text(row.get("plan")),
                    locked: row.get("locked").filter(|l| l.is_object()).map(|l| Lock {
                        until_ms: l.get("until").and_then(Value::as_f64),
                        why: l.get("why").and_then(Value::as_str).map(str::to_owned),
                        source: text(l.get("source")),
                    }),
                    runs_on: row
                        .pointer("/runs/on")
                        .and_then(Value::as_str)
                        .map(str::to_owned),
                    could_run_on: row
                        .pointer("/runs/can")
                        .and_then(Value::as_array)
                        .into_iter()
                        .flatten()
                        .filter_map(Value::as_str)
                        .filter(|id| row.pointer("/runs/on").and_then(Value::as_str) != Some(id))
                        .map(str::to_owned)
                        .collect(),
                    sessions: row.get("sessions").and_then(Value::as_u64).unwrap_or(0),
                    reading: Reading {
                        state: "ok".to_owned(),
                        windows: row
                            .get("windows")
                            .and_then(Value::as_array)
                            .into_iter()
                            .flatten()
                            .filter_map(|w| {
                                Some((
                                    text(w.get("name")),
                                    crate::ops::table::Window {
                                        pct: w.get("pct").and_then(Value::as_f64)?,
                                        resets_at: w
                                            .get("resetsAtMs")
                                            .and_then(Value::as_f64)
                                            .filter(|ms| *ms > 0.0),
                                    },
                                ))
                            })
                            .collect(),
                    },
                })
                .collect(),
            t2_first: state
                .pointer("/ranking/tiers/T2/0/name")
                .and_then(Value::as_str)
                .map(str::to_owned),
            off,
        }
    }

    /// The account named `profile`, as the ranking lists it.
    #[must_use]
    pub fn account(&self, profile: &str) -> Option<&Account> {
        self.accounts.iter().find(|a| a.name == profile)
    }

    /// Another account ranks first for opus: the one a balanced main agent goes to next.
    #[must_use]
    pub fn next_for(&self, profile: &str) -> Option<&str> {
        if !self.routing {
            return None;
        }
        self.t2_first.as_deref().filter(|first| *first != profile)
    }
}

/// The shortest and longest wait before the feed asks for the daemon again.
const BACKOFF: (Duration, Duration) = (Duration::from_secs(1), Duration::from_secs(8));
/// A connection that lasted this long resets the backoff.
const STEADY: Duration = Duration::from_secs(10);
/// How long one call of the feed may take.
const CALL: Duration = Duration::from_secs(5);

/// Events that arrive within this of each other are one reading.
const SETTLE: Duration = Duration::from_millis(100);
/// A burst of events is read at the latest this long after it starts.
const BURST: Duration = Duration::from_secs(1);

/// Keep `tx` told of the machine as the daemon sees it: a reading at connect, then one per
/// burst of events (of any kind: every routed request is one, and a hundred in a second
/// cost one reading, not a hundred), then again when the daemon comes back. The daemon being
/// away is announced once per absence, and asked for again with a backoff (1 to 8 s). The
/// threads end when the host does (`tx` closed).
pub fn follow(home: Home, tx: Tx) {
    let (wake, woken) = mpsc::channel::<()>();
    let reading = home.clone();
    let readings = tx.clone();
    let _ = thread::Builder::new()
        .name("cdeck-bar-read".into())
        .spawn(move || {
            while woken.recv().is_ok() {
                settle(&woken);
                let live = Client::connect(&reading)
                    .and_then(|client| client.with_timeout(CALL).get("state"))
                    .map(|state| Live::read(&state, is_off(&reading)));
                // A daemon that does not answer here is announced by the follower below.
                if let Ok(live) = live
                    && readings.send(Event::Live(live)).is_err()
                {
                    return;
                }
            }
        });
    let _ = thread::Builder::new()
        .name("cdeck-bar-feed".into())
        .spawn(move || {
            let mut wait = BACKOFF.0;
            // Whether the host was last told the daemon is away.
            let mut away = false;
            loop {
                let started = Instant::now();
                let connected = match Client::connect(&home) {
                    Ok(client) => {
                        away = false;
                        let client = client.with_timeout(CALL);
                        // Every event, of any kind, is a reason to read the state again.
                        let following = wake
                            .send(())
                            .map(|()| client.follow("events", |_| wake.send(()).is_ok()));
                        let Ok(following) = following else { return };
                        started.elapsed() >= STEADY && following.is_ok()
                    }
                    Err(_) => false,
                };
                if !connected && !away {
                    away = true;
                    if tx.send(Event::Live(Live::AWAY)).is_err() {
                        return;
                    }
                }
                wait = if connected {
                    BACKOFF.0
                } else {
                    wait.saturating_mul(2).min(BACKOFF.1)
                };
                thread::sleep(wait);
            }
        });
}

/// Let a burst of wake-ups finish: until none came for `SETTLE`, or `BURST` has passed.
fn settle(woken: &mpsc::Receiver<()>) {
    let started = Instant::now();
    while started.elapsed() < BURST {
        if woken.recv_timeout(SETTLE).is_err() {
            return;
        }
    }
}

/// The bar text helper the loop shares: `now` as epoch ms.
#[must_use]
pub fn now() -> u64 {
    now_ms().unsigned_abs()
}

#[cfg(test)]
#[allow(clippy::cast_precision_loss)] // epoch milliseconds as the API carries them
mod tests {
    use super::*;

    /// `api/state` as the scratch daemon of the scripted pty run answered it (tmp/bar-lane, 21 Dec 2026):
    /// two Anthropic profiles, usage.json written through `usage::observe`, routing on and balanced.
    const RECORDED: &str = include_str!("state.recorded.json");

    fn recorded() -> Value {
        serde_json::from_str(RECORDED).unwrap()
    }

    #[test]
    fn a_reading_holds_every_account_s_plan_windows_sessions_and_lock() {
        let live = Live::read(&recorded(), false);
        assert!(live.routing && live.daemon && !live.off);
        assert_eq!(live.mode, "balanced");
        let names: Vec<&str> = live.accounts.iter().map(|a| a.name.as_str()).collect();
        assert_eq!(names, ["work", "side"]);
        let work = live.account("work").unwrap();
        assert_eq!(work.plan, "Max 5x");
        let five = work.reading.window("fiveHour").unwrap();
        assert_eq!(five.pct, 42.0);
        assert_eq!(
            five.resets_at,
            Some(1_797_836_276_051.0),
            "the reset as the ranking carries it, in milliseconds"
        );
        let keys: Vec<&str> = work
            .reading
            .windows
            .iter()
            .map(|(name, _)| name.as_str())
            .collect();
        assert_eq!(keys, ["fiveHour", "weekly"]);
        assert_eq!(live.account("nobody"), None);
        // The row as the daemon will carry it: a scoped window, a lock with no end, sessions.
        let row = serde_json::json!({ "name": "fable", "plan": "Max 20x", "sessions": 3, "windows": [
            { "name": "fiveHour", "pct": 10.0, "resetsAtMs": 0 },
            { "name": "Fable", "pct": 55.5, "resetsAtMs": null }],
            "locked": { "until": null, "why": null, "source": "auth" } });
        let live = Live::read(
            &serde_json::json!({ "router": { "enabled": false }, "ranking": { "accounts": [row] } }),
            false,
        );
        let fable = live.account("fable").unwrap();
        assert_eq!(fable.plan, "Max 20x");
        assert_eq!(fable.sessions, 3);
        assert_eq!(
            fable.reading.window("fiveHour").unwrap().resets_at,
            None,
            "no reset at 0"
        );
        assert_eq!(fable.reading.window("Fable").unwrap().pct, 55.5);
        assert_eq!(
            fable.locked.as_ref().map(|l| l.source.as_str()),
            Some("auth")
        );
        assert!(!live.routing);
    }

    #[test]
    fn every_event_kind_brings_a_new_reading() {
        // What the daemon announces, and the state each leaves behind; the feed reads the state
        // again after each, whatever its kind.
        let state = |enabled: bool, off: bool, active: &str| {
            let mut value = recorded();
            value["router"]["enabled"] = enabled.into();
            value["ranking"]["tiers"]["T2"] = serde_json::json!([{ "name": active }]);
            Live::read(&value, off)
        };
        let events = [
            ("router", state(false, false, "work")),
            ("use", state(true, false, "side")),
            ("mode", state(true, false, "work")),
            ("off", state(false, true, "work")),
            ("ranking", state(true, false, "work")),
            ("files", state(true, false, "side")),
            ("request", state(true, false, "work")),
            ("profiles", state(true, false, "work")),
        ];
        let mut read = Vec::new();
        for (kind, live) in events {
            let event = serde_json::json!({ "kind": kind });
            assert_eq!(event["kind"], kind);
            read.push((
                live.routing,
                live.off,
                live.next_for("work").map(str::to_owned),
            ));
        }
        assert!(!read[0].0, "the router event: routing off");
        assert_eq!(read[1].2.as_deref(), Some("side"), "the use event");
        assert_eq!(read[2].2, None, "the mode event: work ranks first again");
        assert!(read[3].1, "the off event: the kill switch");
        assert_eq!(read[5].2.as_deref(), Some("side"), "the files event");
        assert_eq!(read[6].2, None, "the request event");
    }

    #[test]
    fn without_a_daemon_the_reading_is_away() {
        let away = Live::AWAY;
        assert!(!away.daemon && !away.routing && away.accounts.is_empty());
        assert_eq!(away.next_for("work"), None);
        let unreadable = Live::read(&serde_json::json!({ "router": {} }), false);
        assert!(!unreadable.routing && unreadable.daemon);
        assert_eq!(unreadable.accounts, vec![]);
    }

    /// The daemon being absent is announced once per absence and asked for again with a
    /// backoff, not every second (a redraw each time would flicker an open menu).
    #[test]
    fn an_absent_daemon_is_not_announced_every_second() {
        let dir = tempfile::tempdir().unwrap();
        let (tx, rx) = mpsc::sync_channel(16);
        follow(Home::at(dir.path()), tx);
        thread::sleep(Duration::from_millis(3500));
        let n = rx
            .try_iter()
            .filter(|e| matches!(e, Event::Live(_)))
            .count();
        assert!(n <= 1, "{n} Live events in 3.5 s with no daemon");
    }

    #[test]
    fn the_feed_ends_with_the_host() {
        let dir = tempfile::tempdir().unwrap();
        let (tx, rx) = mpsc::sync_channel(16);
        follow(Home::at(dir.path()), tx);
        thread::sleep(Duration::from_millis(300));
        drop(rx);
        // The feed's next send fails and it returns; nothing to assert but that it ends.
        thread::sleep(Duration::from_millis(1500));
    }

    /// The scratch home the scripted pty run starts from: two profiles bound to accounts,
    /// their usage written by the production writer (`usage::observe`). Run with
    /// `CDECK_SEED_HOME=<dir> cargo test --lib host::live::tests::seed_a_scratch_home -- --ignored`.
    #[test]
    #[ignore = "seeds the scratch home of the scripted pty run (tmp/bar-lane)"]
    fn seed_a_scratch_home() {
        use crate::model::registry::{Binding, Login, Profile, Registry};
        use crate::model::usage::{Observed, ObservedWindow, observe};
        let Ok(dir) = std::env::var("CDECK_SEED_HOME") else {
            return;
        };
        let home = Home::at(dir);
        let profiles = ["work", "side"].map(|name| Profile {
            name: name.to_owned(),
            login: Some(Login {
                dir: home
                    .profile_root(name)
                    .unwrap()
                    .join("home")
                    .display()
                    .to_string(),
                share_config: false,
                share_history: false,
                account: Some(Binding {
                    account_uuid: format!("acc-{name}"),
                    organization_uuid: format!("org-{name}"),
                    email: None,
                    organization: None,
                    bound_at: None,
                }),
            }),
            ..Default::default()
        });
        let at = now() as f64;
        // A login blob as Claude Code writes it (the scratch runs with CDECK_NO_KEYCHAIN=1, so
        // the file is where it is read from): a profile with one ranks, and its plan shows. The
        // identity file beside it names the account, so the usage cache's numbers are the
        // profile's (the picker's rows, the host's bar).
        for (profile, tier) in profiles
            .iter()
            .zip(["default_claude_max_5x", "default_claude_pro"])
        {
            if let Some(dir) = profile.dir() {
                std::fs::create_dir_all(dir).unwrap();
                std::fs::write(
                    std::path::Path::new(dir).join(".credentials.json"),
                    serde_json::json!({
                        "claudeAiOauth": {
                            "accessToken": format!("access-{}", profile.name),
                            "refreshToken": format!("refresh-{}", profile.name),
                            "expiresAt": at + 86_400_000.0,
                            "scopes": ["user:inference"],
                            "subscriptionType": if profile.name == "work" { "max" } else { "pro" },
                            "rateLimitTier": tier,
                        }
                    })
                    .to_string(),
                )
                .unwrap();
                std::fs::write(
                    std::path::Path::new(dir).join(".claude.json"),
                    serde_json::json!({
                        "oauthAccount": {
                            "accountUuid": format!("acc-{}", profile.name),
                            "organizationUuid": format!("org-{}", profile.name),
                            "emailAddress": format!("{}@example.test", profile.name),
                        }
                    })
                    .to_string(),
                )
                .unwrap();
            }
        }
        Registry {
            profiles: profiles.to_vec(),
        }
        .write(&home.registry())
        .unwrap();
        let window = |pct: f64, hours: u64| ObservedWindow {
            pct,
            resets_at_ms: Some(at + (hours * 3_600_000) as f64),
            status: None,
        };
        let _ = observe(
            &home,
            "acc-work/org-work",
            &Observed {
                five_hour: Some(window(42.0, 3)),
                weekly: Some(window(18.0, 50)),
                overage: false,
                fetched_at_ms: at,
            },
        );
        let _ = observe(
            &home,
            "acc-side/org-side",
            &Observed {
                five_hour: Some(window(7.0, 6)),
                weekly: Some(window(3.0, 70)),
                overage: false,
                fetched_at_ms: at,
            },
        );
    }
}
