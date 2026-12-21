//! What the bar knows about the machine, and how it is kept current: read from
//! the daemon's `api/state` once at start, then again on every event of
//! `api/events` (any kind), from a thread that reconnects with a backoff when
//! the daemon goes away. Nothing is polled: the daemon announces every change
//! its clients show, including a window reset (the ranker's timed event).

use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::host::session::{Event, Tx};
use crate::model::api::Client;
use crate::model::kill_switch::is_off;
use crate::model::paths::Home;
use crate::model::time::now_ms;

/// One usage window of an account, as `ranking.accounts[].windows[]` carries it.
#[derive(Debug, Clone, PartialEq)]
pub struct Window {
    pub name: String,
    /// 0 to 100.
    pub pct: f64,
    pub resets_at_ms: Option<f64>,
}

/// One account as the ranking sees it.
#[derive(Debug, Clone, PartialEq)]
pub struct Account {
    pub name: String,
    pub plan: String,
    pub windows: Vec<Window>,
    /// Locked out of contention (by hand, for an auth failure, a penalty or quarantine).
    pub locked: Option<Lock>,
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
    /// Who ranks first for opus-class work (`ranking.classes.opus[0].name`).
    pub opus_first: Option<String>,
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
        opus_first: None,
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
                    windows: row
                        .get("windows")
                        .and_then(Value::as_array)
                        .into_iter()
                        .flatten()
                        .map(|w| Window {
                            name: text(w.get("name")),
                            pct: w.get("pct").and_then(Value::as_f64).unwrap_or(0.0),
                            resets_at_ms: w
                                .get("resetsAtMs")
                                .and_then(Value::as_f64)
                                .filter(|ms| *ms > 0.0),
                        })
                        .collect(),
                })
                .collect(),
            opus_first: state
                .pointer("/ranking/classes/opus/0/name")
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
        self.opus_first.as_deref().filter(|first| *first != profile)
    }

    /// What the bar says for a session on `profile`: the account and its plan, the kill
    /// switch, the last action's result, the daemon, the account's windows, routing, who ranks
    /// next, and last the menu key's hint (the menu's heading leaves that last one out).
    #[must_use]
    pub fn segments(&self, profile: &str, notice: Option<&str>, now: u64) -> Vec<String> {
        let me = self.account(profile);
        let mut head = match me.map(|a| a.plan.as_str()) {
            Some(plan) if !plan.is_empty() => format!("● {profile} · {plan}"),
            _ => format!("● {profile}"),
        };
        if let Some(locked) = me.and_then(|a| a.locked.as_ref()) {
            head.push_str(" · ");
            head.push_str(&locked.text(now));
        }
        let mut out = vec![head];
        if self.off {
            out.push("zclaude off".into());
        }
        // The last action's result sits up front, where a narrow terminal still shows it.
        if let Some(notice) = notice {
            out.push(notice.to_owned());
        }
        if !self.daemon {
            out.push("daemon not running".into());
        }
        if let Some(me) = me {
            out.extend(me.windows.iter().map(|w| w.text(now)));
        }
        if self.daemon && !self.off {
            out.push(if self.routing {
                format!("router on · {}", self.mode)
            } else {
                "router off".into()
            });
            if let Some(next) = self.next_for(profile) {
                out.push(format!("next: {next}"));
            }
        }
        out.push(HINT.into());
        out
    }
}

/// The bar's last segment: how to open the menu.
pub const HINT: &str = "⌥Z or Ctrl-] menu";

impl Window {
    /// `5h 42% · resets 14:20`, `week 18% · resets Tue 09:00`; a window the bar has no short name
    /// for is named as the ranking names it.
    #[must_use]
    pub fn text(&self, now: u64) -> String {
        let label = match self.name.as_str() {
            "fiveHour" => "5h",
            "weekly" => "week",
            other => other,
        };
        let pct = self.pct.clamp(0.0, 999.0).round();
        let reset = self
            .resets_at_ms
            .map(crate::model::time::whole_ms)
            .filter(|ms| *ms > 0)
            .map(|ms| crate::model::time::local_clock(ms, now))
            .filter(|clock| !clock.is_empty());
        match reset {
            Some(clock) => format!("{label} {pct:.0}% · resets {clock}"),
            None => format!("{label} {pct:.0}%"),
        }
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
        .name("zclaude-bar-read".into())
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
        .name("zclaude-bar-feed".into())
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

    fn visible(segments: &[String]) -> String {
        segments.join(" | ")
    }

    #[test]
    fn the_bar_shows_the_session_s_account_its_windows_routing_and_who_ranks_next() {
        let live = Live::read(&recorded(), false);
        assert!(live.routing);
        assert_eq!(live.mode, "balanced");
        let now = now();
        let bar = visible(&live.segments("side", None, now));
        assert!(
            bar.starts_with("● side · Pro | 5h 7% · resets ")
                && bar.contains(" | week 3% · resets "),
            "{bar}"
        );
        assert!(
            bar.ends_with("| router on · balanced | next: work | ⌥Z or Ctrl-] menu"),
            "{bar}"
        );
        let own = visible(&live.segments("work", Some("routing off"), now));
        assert!(
            own.starts_with("● work · Max 5x | routing off | 5h 42% · resets ")
                && own.contains(" | week 18% · resets ")
                && own.contains(" | router on · balanced | "),
            "{own}"
        );
        assert!(
            !own.contains("next:"),
            "this session's account ranks first: {own}"
        );
        let mut killed = recorded();
        killed["router"]["enabled"] = false.into();
        let bar = visible(&Live::read(&killed, true).segments("work", None, now));
        assert!(
            bar.starts_with("● work · Max 5x | zclaude off | 5h 42%"),
            "{bar}"
        );
        assert!(!bar.contains("router"), "the kill switch says it: {bar}");
    }

    #[test]
    fn the_reset_times_are_short_and_on_this_machine_s_clock() {
        let now = 1_800_000_000_000_u64;
        let window = |name: &str, pct: f64, resets: Option<f64>| Window {
            name: name.into(),
            pct,
            resets_at_ms: resets,
        };
        let soon = (now + 3 * 3_600_000) as f64;
        let text = window("fiveHour", 42.4, Some(soon)).text(now);
        let clock = crate::model::time::local_clock(now + 3 * 3_600_000, now);
        assert_eq!(text, format!("5h 42% · resets {clock}"));
        assert_eq!(clock.len(), 5, "within a day: just the time");
        let later = now + 3 * 86_400_000;
        let text = window("weekly", 18.0, Some(later as f64)).text(now);
        assert!(
            text.starts_with("week 18% · resets "),
            "further out: the weekday too: {text}"
        );
        assert_eq!(window("weekly", 18.0, None).text(now), "week 18%");
        assert_eq!(
            window("scoped:claude-code", 3.0, None).text(now),
            "scoped:claude-code 3%"
        );
        assert_eq!(window("fiveHour", 99.6, None).text(now), "5h 100%");
    }

    #[test]
    fn every_event_kind_brings_a_new_reading_and_the_bar_follows_it() {
        // What the daemon announces, and the state each leaves behind; the feed reads the state
        // again after each, whatever its kind.
        let state = |enabled: bool, off: bool, active: &str| {
            let mut value = recorded();
            value["router"]["enabled"] = enabled.into();
            value["ranking"]["classes"]["opus"] = serde_json::json!([{ "name": active }]);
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
        let now = now();
        let mut bars = Vec::new();
        for (kind, live) in events {
            let event = serde_json::json!({ "kind": kind });
            assert_eq!(event["kind"], kind);
            bars.push(visible(&live.segments("work", None, now)));
        }
        assert!(bars[0].contains("| router off |"), "{}", bars[0]);
        assert!(bars[1].contains("next: side"), "{}", bars[1]);
        assert!(!bars[2].contains("next:"), "{}", bars[2]);
        assert!(bars[3].contains("zclaude off"), "{}", bars[3]);
        assert!(
            !bars[3].contains("router"),
            "the kill switch turns routing off too: {}",
            bars[3]
        );
        assert!(bars[5].contains("next: side"), "{}", bars[5]);
        assert!(!bars[6].contains("next:"), "{}", bars[6]);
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

    #[test]
    fn without_a_daemon_the_bar_says_so_in_one_short_segment() {
        let away = Live::AWAY;
        let bar = visible(&away.segments("work", None, now()));
        assert_eq!(bar, "● work | daemon not running | ⌥Z or Ctrl-] menu");
        let unreadable = Live::read(&serde_json::json!({ "router": {} }), false);
        assert!(!unreadable.routing && unreadable.daemon);
        assert_eq!(unreadable.accounts, vec![]);
    }

    #[test]
    fn a_reading_holds_every_account_s_windows() {
        let live = Live::read(&recorded(), false);
        let names: Vec<&str> = live.accounts.iter().map(|a| a.name.as_str()).collect();
        assert_eq!(names, ["work", "side"]);
        assert_eq!(live.account("work").unwrap().windows.len(), 2);
        assert_eq!(live.account("work").unwrap().windows[0].name, "fiveHour");
        assert_eq!(live.account("nobody"), None);
    }

    /// The scratch home the scripted pty run starts from: two profiles bound to accounts,
    /// their usage written by the production writer (`usage::observe`). Run with
    /// `ZCLAUDE_SEED_HOME=<dir> cargo test --lib host::live::tests::seed_a_scratch_home -- --ignored`.
    #[test]
    #[ignore = "seeds the scratch home of the scripted pty run (tmp/bar-lane)"]
    fn seed_a_scratch_home() {
        use crate::model::registry::{Binding, Kind, Profile, Provider, Registry};
        use crate::model::usage::{Observed, ObservedWindow, observe};
        let Ok(dir) = std::env::var("ZCLAUDE_SEED_HOME") else {
            return;
        };
        let home = Home::at(dir);
        let profiles = ["work", "side"].map(|name| Profile {
            name: name.to_owned(),
            kind: Kind::Login {
                provider: Provider::Anthropic,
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
            },
            roles: Vec::new(),
            lock: None,
            created_at: None,
            label: None,
        });
        let at = now() as f64;
        // A login blob as Claude Code writes it (the scratch runs with ZCLAUDE_NO_KEYCHAIN=1, so
        // the file is where it is read from): a profile with one ranks, and its plan shows.
        for (profile, tier) in profiles
            .iter()
            .zip(["default_claude_max_5x", "default_claude_pro"])
        {
            if let Kind::Login { dir, .. } = &profile.kind {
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
            }
        }
        Registry {
            profiles: profiles.to_vec(),
        }
        .write(&home.registry())
        .unwrap();
        let window = |pct: f64, hours: u64| ObservedWindow {
            pct,
            resets_at: Some(crate::model::time::iso_js(at + (hours * 3_600_000) as f64)),
        };
        let _ = observe(
            &home,
            "acc-work/org-work",
            &Observed {
                five_hour: Some(window(42.0, 3)),
                weekly: Some(window(18.0, 50)),
                fetched_at_ms: at,
            },
        );
        let _ = observe(
            &home,
            "acc-side/org-side",
            &Observed {
                five_hour: Some(window(7.0, 6)),
                weekly: Some(window(3.0, 70)),
                fetched_at_ms: at,
            },
        );
    }
}
