//! Usage for several accounts at once, with the cache in front (Node's
//! usage/index.js): one claim per account under the cache lock, one lookup per
//! account however many names share it, one write for the whole fan-out.
//!
//! A login is read, never refreshed: an access token that has run out is
//! reported as `stale-token`, because the renewal job (or Claude Code itself)
//! is the one refresher of a login and two refreshers sign the account out.

use std::path::PathBuf;

use crate::model::credentials::{self, Login, SystemSecurity};
use crate::model::env::Env;
use crate::model::js;
use crate::model::lock::{Lock, Policy};
use crate::model::paths::Home;
use crate::model::usage::UsageCache;
use crate::providers::{Credential, PollFailure, ProviderId, Reading, driver};
use serde_json::{Map, Value, json};

use super::fetch::Endpoints;
use super::pace::{self, POLL_MS, number_field};
use crate::ops::text::signed_out;

/// What a lookup reads: a Claude login, or a Z.ai key.
#[derive(Debug, Clone)]
pub enum Source {
    Anthropic {
        login: Login,
        /// The `.claude.json` that says which account the slot is signed in to.
        identity_file: PathBuf,
        /// The account the profile is bound to (none for the default login).
        bound: Option<crate::model::registry::Binding>,
    },
    Zai,
}

/// One name to look up: the default login (`claude`) or a profile.
#[derive(Debug, Clone)]
pub struct Record {
    pub name: String,
    pub source: Source,
}

/// Everything a lookup needs from outside: where, with what environment, and how to read a Z.ai key.
pub struct Sources<'a> {
    pub env: &'a Env,
    pub endpoints: Endpoints,
    pub zai_key: &'a (dyn Fn(&str) -> Result<String, String> + Sync),
}

impl Record {
    fn endpoint(&self) -> &'static str {
        match self.source {
            Source::Anthropic { .. } => "anthropic",
            Source::Zai => "zai",
        }
    }

    /// Where its numbers are filed ([`crate::accounts::identity::filed_under`]); `zai:<name>`
    /// for a key.
    fn key(&self) -> String {
        match &self.source {
            Source::Zai => format!("zai:{}", self.name),
            Source::Anthropic {
                identity_file,
                bound,
                ..
            } => crate::accounts::identity::filed_under_file(
                identity_file,
                bound.as_ref(),
                &self.name,
            ),
        }
    }
}

type Entry = Map<String, Value>;

/// A reading with no numbers: why there are none.
fn empty(state: &str, detail: Option<&str>) -> Entry {
    let mut entry = Map::new();
    entry.insert("state".into(), state.into());
    entry.insert("fiveHour".into(), Value::Null);
    entry.insert("weekly".into(), Value::Null);
    entry.insert("scoped".into(), json!([]));
    entry.insert("credits".into(), Value::Null);
    entry.insert("fetchedAt".into(), 0.into());
    entry.insert("detail".into(), detail.map_or(Value::Null, Value::from));
    entry
}

/// Numbers worth keeping when the next lookup fails.
fn has_numbers(entry: Option<&Value>) -> bool {
    let present = |field: &str| {
        entry
            .and_then(|e| e.get(field))
            .is_some_and(|v| !v.is_null())
    };
    present("fiveHour")
        || present("weekly")
        || entry
            .and_then(|e| e.get("scoped"))
            .and_then(Value::as_array)
            .is_some_and(|s| !s.is_empty())
}

fn state_of(entry: &Entry) -> &str {
    entry.get("state").and_then(Value::as_str).unwrap_or("")
}

fn object(value: &Value) -> Entry {
    value.as_object().cloned().unwrap_or_default()
}

/// Whether a refusal was the usage endpoint's own (its detail says so).
fn endpoint_refusal(entry: &Entry) -> bool {
    entry
        .get("detail")
        .and_then(Value::as_str)
        .is_some_and(|d| d.starts_with("usage endpoint"))
}

/// When a full window resets: until then its reading cannot change (usage only rises within a
/// window), so it is not asked for again. A full account polled every few minutes spent its
/// user's few usage-endpoint calls for nothing (two accounts of one user, 21 Dec).
fn full_until(entry: &Value, now: f64) -> Option<f64> {
    ["weekly", "fiveHour"]
        .iter()
        .filter_map(|name| entry.get(*name))
        .filter(|w| {
            w.get("pct")
                .and_then(Value::as_f64)
                .is_some_and(|p| p >= 100.0)
        })
        .filter_map(|w| w.get("resetsAt").and_then(Value::as_f64))
        .filter(|&at| at > now)
        .reduce(f64::max)
}

/// The cache's answer when it has one worth giving: fresh numbers, a full window's numbers until
/// it resets, or the account's backoff (the numbers marked stale).
fn served_from_cache(cache: &UsageCache, key: &str, now: f64, force: bool) -> Option<Entry> {
    let cached = cache.accounts.get(key);
    if let Some(cached) = cached.filter(|_| !force)
        && full_until(cached, now).is_some()
    {
        return Some(object(cached));
    }
    if let Some(cached) = cached.filter(|_| !force)
        && now - number_field(Some(cached), "fetchedAt") < POLL_MS
    {
        let mut entry = object(cached);
        if entry.get("state").is_none_or(Value::is_null) {
            entry.insert("state".into(), "ok".into());
        }
        return Some(entry);
    }
    let until = cache
        .backoff_until
        .max(number_field(cached, "backoffUntil"));
    if until <= now {
        return None;
    }
    let Some(cached) = cached else {
        return Some(empty("throttled", None));
    };
    let mut entry = object(cached);
    if has_numbers(Some(cached)) {
        entry.insert("state".into(), "stale".into());
    }
    Some(entry)
}

/// What a caller gets when no lookup was made: the cached numbers ("stale" once
/// older than a poll), or the reason when there are none.
fn without_lookup(entry: Option<&Value>, why: &str, now: f64) -> Entry {
    if has_numbers(entry) {
        let mut kept = entry.map(object).unwrap_or_default();
        let old = now - number_field(entry, "fetchedAt") >= POLL_MS;
        let stale = old || state_of(&kept) != "ok";
        kept.insert("state".into(), if stale { "stale" } else { "ok" }.into());
        return kept;
    }
    match entry.map(object) {
        Some(kept) if state_of(&kept) != "ok" => kept,
        _ => empty("throttled", Some(why)),
    }
}

/// One lookup's outcome: what is filed, and what the caller is told.
struct Settled {
    key: String,
    entry: Entry,
    backoff_until: f64,
    returned: Entry,
}

/// Old numbers beat no numbers when the lookup merely failed, so a timeout or
/// a 429 keeps the last good ones and says they are stale; a signed-out state
/// is definite and replaces them.
fn settle(key: &str, fetched: Entry, now: f64, previous: Option<&Value>) -> Settled {
    let state = state_of(&fetched).to_owned();
    // The usage endpoint refusing a login that is there (it limits a user's calls) says nothing
    // about the numbers: they are kept, stale, as for a 429. Only a missing or unreadable login
    // is a definite answer that clears them.
    let definite = state == "ok" || (signed_out(&state) && !endpoint_refusal(&fetched));
    let mut entry = if definite {
        fetched.clone()
    } else if has_numbers(previous) {
        let mut kept = previous.map(object).unwrap_or_default();
        kept.insert("state".into(), "stale".into());
        kept.insert(
            "detail".into(),
            fetched.get("detail").cloned().unwrap_or(Value::Null),
        );
        kept
    } else {
        fetched.clone()
    };
    let backoff_until = if state == "throttled" {
        now + fetched
            .get("retryAfterMs")
            .and_then(Value::as_f64)
            .unwrap_or(pace::RETRY_MS)
    } else {
        0.0
    };
    if backoff_until > 0.0 {
        entry.insert("backoffUntil".into(), js::number_value(backoff_until));
    }
    Settled {
        key: key.to_owned(),
        returned: if definite { fetched } else { entry.clone() },
        entry,
        backoff_until,
    }
}

/// The lookup a record's provider answers, as an entry.
fn fetch_one(record: &Record, sources: &Sources<'_>, now: f64) -> Entry {
    match &record.source {
        Source::Zai => zai_entry(record, sources, now),
        Source::Anthropic { login, .. } => anthropic_entry(login, sources, now),
    }
}

/// A poll's result as the entry usage.json files: the numbers when there are some, else why not.
fn polled(result: Result<Reading, PollFailure>, now: f64) -> Entry {
    match result {
        Err(failed) => {
            let mut entry = empty(failed.state, failed.detail.as_deref());
            if let Some(wait) = failed.retry_after_ms {
                entry.insert("retryAfterMs".into(), js::number_value(wait));
            }
            entry
        }
        Ok(reading) => {
            let mut entry = Map::new();
            entry.insert("state".into(), "ok".into());
            if let Value::Object(fields) = reading.entry {
                entry.extend(fields);
            }
            entry.insert("fetchedAt".into(), js::number_value(now));
            entry.insert("detail".into(), Value::Null);
            entry
        }
    }
}

fn zai_entry(record: &Record, sources: &Sources<'_>, now: f64) -> Entry {
    let Ok(key) = (sources.zai_key)(&record.name) else {
        return empty("unauthorized", None);
    };
    polled(
        driver(ProviderId::Zai).poll(Some(&sources.endpoints.zai_quota), &Credential::Secret(key)),
        now,
    )
}

fn anthropic_entry(login: &Login, sources: &Sources<'_>, now: f64) -> Entry {
    let text = match credentials::read_login(&SystemSecurity, login, sources.env) {
        Ok(Some(text)) => text,
        Ok(None) => return empty("unauthorized", Some("no login in the store")),
        Err(error) => return empty("unknown", Some(&error.to_string())),
    };
    let Some(oauth) = credentials::parse_login(&text) else {
        return empty("unauthorized", Some("the stored login does not parse"));
    };
    // `needs_refresh` fires five minutes early, so a token due a refresh is
    // usually still good for this one request; one that has run out is not.
    if oauth.needs_refresh(now) && !oauth.expires_at_ms.is_some_and(|at| at > now) {
        return empty("stale-token", None);
    }
    polled(
        driver(ProviderId::Anthropic).poll(
            Some(&sources.endpoints.anthropic_usage),
            &Credential::Secret(oauth.access_token),
        ),
        now,
    )
}

/// A claim's outcome: it stands, or why the lookup is not made (with the entry the cache holds).
struct Verdict {
    ok: bool,
    why: String,
    entry: Option<Value>,
}

/// Claim the lookups the machine may make now, under one take of the cache
/// lock and against the cache as it is on disk this moment. Claimed in order,
/// so a budget that runs out part way says "no" to the rest. A lock that
/// cannot be had is a "no" for all: the cache is served, nothing is fetched.
fn claim_lookups(
    home: &Home,
    wanted: &[(String, &'static str)],
    now: f64,
    force: bool,
) -> Vec<(String, Verdict)> {
    let refuse = |why: &str| {
        wanted
            .iter()
            .map(|(key, _)| {
                (
                    key.clone(),
                    Verdict {
                        ok: false,
                        why: why.to_owned(),
                        entry: None,
                    },
                )
            })
            .collect()
    };
    let Ok(_lock) = Lock::acquire(&home.usage_lock(), Policy::USAGE) else {
        return refuse("another cdeck holds the usage cache");
    };
    let mut cache = UsageCache::read(&home.usage());
    let mut changed = false;
    let mut verdicts = Vec::new();
    for (key, endpoint) in wanted {
        let allowed = pace::may_look_up(&cache, key, endpoint, now, force);
        if allowed.is_ok() {
            pace::claim(&mut cache, key, endpoint, now);
            changed = true;
        } else {
            tracing::debug!(account = %key, why = ?allowed, "lookup not made");
        }
        verdicts.push((
            key.clone(),
            Verdict {
                ok: allowed.is_ok(),
                why: allowed.err().unwrap_or_default().to_owned(),
                entry: cache.accounts.get(key).cloned(),
            },
        ));
    }
    if changed && let Err(error) = cache.write(&home.usage()) {
        tracing::debug!(%error, "cache not written");
    }
    verdicts
}

/// Merge settled results into the cache and write it once, under the lock
/// (every caller does read-modify-write on one shared file). A write that
/// cannot take the lock is skipped: a cache not written costs a re-fetch.
fn persist(home: &Home, settled: &[Settled], now: f64) {
    if settled.is_empty() {
        return;
    }
    let Ok(_lock) = Lock::acquire(&home.usage_lock(), Policy::USAGE) else {
        tracing::debug!("cache lock busy; not writing");
        return;
    };
    let mut cache = UsageCache::read(&home.usage());
    for one in settled {
        cache
            .accounts
            .insert(one.key.clone(), Value::Object(one.entry.clone()));
        // The lookup is over: its claim ends here; when it was made stays, which spaces out a retry.
        if let Some(claim) = cache
            .claims
            .get_mut(&one.key)
            .and_then(Value::as_object_mut)
        {
            claim.insert("until".into(), 0.into());
        }
    }
    let throttled: Vec<f64> = settled
        .iter()
        .map(|s| s.backoff_until)
        .filter(|b| *b > now)
        .collect();
    let affected = cache
        .accounts
        .values()
        .filter(|a| number_field(Some(a), "backoffUntil") > now)
        .count();
    // A limit catching two accounts at once is not per-account: pause the machine, monotonically.
    if !throttled.is_empty() && affected > 1 {
        cache.backoff_until = throttled
            .iter()
            .copied()
            .fold(cache.backoff_until, f64::max);
    }
    if let Err(error) = cache.write(&home.usage()) {
        tracing::debug!(%error, "cache not written");
    }
}

/// The lookup of an account by the first of its names whose login serves: the default login may
/// have run out long ago while a profile is signed in to the same account.
fn fetch_any<'a>(
    names: &[&'a Record],
    sources: &Sources<'_>,
    now: f64,
) -> Option<(&'a Record, Entry)> {
    let mut first = None;
    for record in names {
        let entry = fetch_one(record, sources, now);
        if !matches!(state_of(&entry), "stale-token" | "unauthorized") {
            return Some((record, entry));
        }
        first.get_or_insert((*record, entry));
    }
    first
}

/// Usage for one account (`names` are the records on it): the cache while it is fresh or in
/// backoff, else a lookup on a granted claim.
fn usage_for(
    names: &[&Record],
    key: &str,
    cache: &UsageCache,
    verdict: Option<&Verdict>,
    sources: &Sources<'_>,
    now: f64,
    force: bool,
) -> (Entry, Option<Settled>) {
    let with_account = |mut entry: Entry| {
        entry.insert("account".into(), key.into());
        entry
    };
    if let Some(served) = served_from_cache(cache, key, now, force) {
        return (with_account(served), None);
    }
    if let Some(Verdict {
        ok: false,
        why,
        entry,
    }) = verdict
    {
        return (
            with_account(without_lookup(
                entry.as_ref().or_else(|| cache.accounts.get(key)),
                why,
                now,
            )),
            None,
        );
    }
    let Some((record, fetched)) = fetch_any(names, sources, now) else {
        return (with_account(empty("unknown", None)), None);
    };
    // Filed under the account the slot holds after the lookup: a sign-in that
    // landed while it ran moved the slot, and these numbers came from whichever
    // credential the lookup read, so they are filed only when the two agree.
    let after = if matches!(record.source, Source::Anthropic { .. }) {
        record.key()
    } else {
        key.to_owned()
    };
    if after != key {
        tracing::warn!(profile = %record.name, "the account changed during a usage lookup; not filed");
        let moved = empty(
            "unknown",
            Some("the account changed while its usage was being read"),
        );
        return (with_account(moved), None);
    }
    let settled = settle(key, fetched, now, cache.accounts.get(key));
    (with_account(settled.returned.clone()), Some(settled))
}

/// Usage for several records at once: `(name, reading)` in the records' order.
/// Two names on one account (the default login and a profile) are one quota,
/// so one lookup answers both.
#[must_use]
pub fn for_all(
    home: &Home,
    records: &[Record],
    sources: &Sources<'_>,
    now: f64,
    force: bool,
) -> Vec<(String, Value)> {
    let cache = UsageCache::read(&home.usage());
    let keyed: Vec<(String, &Record)> = records.iter().map(|r| (r.key(), r)).collect();
    let mut unique: Vec<(String, Vec<&Record>)> = Vec::new();
    for (key, record) in &keyed {
        match unique.iter_mut().find(|(k, _)| k == key) {
            Some((_, names)) => names.push(record),
            None => unique.push((key.clone(), vec![record])),
        }
    }
    // Every account that is not fresh in the cache is claimed at once, under one take of the lock.
    let due: Vec<(String, &'static str)> = unique
        .iter()
        .filter(|(key, _)| served_from_cache(&cache, key, now, force).is_none())
        .filter_map(|(key, names)| Some((key.clone(), names.first()?.endpoint())))
        .collect();
    let verdicts = if due.is_empty() {
        Vec::new()
    } else {
        claim_lookups(home, &due, now, force)
    };
    let outcomes: Vec<(Entry, Option<Settled>)> = std::thread::scope(|scope| {
        let handles: Vec<_> = unique
            .iter()
            .map(|(key, names)| {
                let verdict = verdicts.iter().find(|(k, _)| k == key).map(|(_, v)| v);
                let cache = &cache;
                scope.spawn(move || usage_for(names, key, cache, verdict, sources, now, force))
            })
            .collect();
        handles
            .into_iter()
            .map(|h| {
                h.join()
                    .unwrap_or_else(|_| (empty("unknown", Some("the lookup failed")), None))
            })
            .collect()
    });
    // One write for the whole fan-out: one write per profile let whoever finished
    // last quietly revert what the others had recorded in between.
    let settled: Vec<Settled> = outcomes
        .iter()
        .filter_map(|(_, s)| s.as_ref())
        .map(clone_settled)
        .collect();
    persist(home, &settled, now);
    keyed
        .iter()
        .map(|(key, record)| {
            let at = unique.iter().position(|(k, _)| k == key);
            let entry = at
                .and_then(|i| outcomes.get(i))
                .map(|(e, _)| e.clone())
                .unwrap_or_default();
            (record.name.clone(), Value::Object(entry))
        })
        .collect()
}

fn clone_settled(s: &Settled) -> Settled {
    Settled {
        key: s.key.clone(),
        entry: s.entry.clone(),
        backoff_until: s.backoff_until,
        returned: s.returned.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ok_entry(fetched_at: f64) -> Entry {
        let mut e = empty("ok", None);
        e.insert("fiveHour".into(), json!({"pct": 10, "resetsAt": null}));
        e.insert("fetchedAt".into(), js::number_value(fetched_at));
        e
    }

    #[test]
    fn a_failed_lookup_keeps_the_last_numbers_and_calls_them_stale() {
        let previous = Value::Object(ok_entry(1000.0));
        let failed = empty("offline", Some("timed out"));
        let settled = settle("k", failed, 2000.0, Some(&previous));
        assert_eq!(settled.entry.get("state"), Some(&json!("stale")));
        assert_eq!(settled.entry.get("detail"), Some(&json!("timed out")));
        assert_eq!(
            settled.entry.get("fiveHour"),
            Some(&json!({"pct": 10, "resetsAt": null}))
        );
        assert_eq!(settled.backoff_until, 0.0);
    }

    /// The usage endpoint refusing a login that is there keeps the numbers (stale), as a 429
    /// does; a login missing from the store still clears them (max, 21 Dec).
    #[test]
    fn an_endpoint_refusal_keeps_the_numbers_and_a_missing_login_clears_them() {
        let previous = Value::Object(ok_entry(1000.0));
        let refused = empty(
            "unauthorized",
            Some("usage endpoint HTTP 401 authentication_error: refused"),
        );
        let settled = settle("k", refused, 2000.0, Some(&previous));
        assert_eq!(settled.entry.get("state"), Some(&json!("stale")));
        assert_eq!(
            settled.entry.get("fiveHour").and_then(|w| w.get("pct")),
            Some(&json!(10))
        );
        let gone = empty("unauthorized", Some("no login in the store"));
        let settled = settle("k", gone, 2000.0, Some(&previous));
        assert_eq!(settled.entry.get("state"), Some(&json!("unauthorized")));
        assert_eq!(settled.entry.get("fiveHour"), Some(&Value::Null));
    }

    /// A full window is not asked for again until it resets: its reading cannot change before
    /// then. After the reset, the account is polled as any other.
    #[test]
    fn a_full_window_is_served_from_the_cache_until_it_resets() {
        let full = json!({
            "state": "ok", "fetchedAt": 1000,
            "fiveHour": null,
            "weekly": {"pct": 100, "resetsAt": 1_000_000},
        });
        let mut cache = UsageCache::default();
        cache.accounts.insert("max".into(), full);
        let served = served_from_cache(&cache, "max", 500_000.0, false);
        assert_eq!(
            served.and_then(|e| e.get("weekly").cloned()),
            Some(json!({"pct": 100, "resetsAt": 1_000_000})),
            "hours after its fetch, still served: it cannot have changed"
        );
        assert!(
            served_from_cache(&cache, "max", 1_000_001.0, false).is_none(),
            "reset: poll it"
        );
        assert!(
            served_from_cache(&cache, "max", 500_000.0, true).is_none(),
            "forced: poll it"
        );
    }

    #[test]
    fn a_signed_out_answer_replaces_old_numbers() {
        let previous = Value::Object(ok_entry(1000.0));
        let settled = settle("k", empty("dead", None), 2000.0, Some(&previous));
        assert_eq!(settled.entry.get("state"), Some(&json!("dead")));
        assert_eq!(settled.entry.get("fiveHour"), Some(&Value::Null));
    }

    #[test]
    fn a_429_backs_the_account_off_for_the_endpoints_own_retry_after() {
        let mut throttled = empty("throttled", None);
        throttled.insert("retryAfterMs".into(), 90_000.into());
        let settled = settle("k", throttled, 10_000.0, None);
        assert_eq!(settled.backoff_until, 100_000.0);
        assert_eq!(settled.entry.get("backoffUntil"), Some(&json!(100_000)));
        let plain = settle("k", empty("throttled", None), 10_000.0, None);
        assert_eq!(plain.backoff_until, 70_000.0);
    }

    #[test]
    fn a_fresh_cache_entry_is_served_and_a_backoff_marks_numbers_stale() {
        let mut cache = UsageCache::default();
        cache
            .accounts
            .insert("k".into(), Value::Object(ok_entry(1000.0)));
        let served = served_from_cache(&cache, "k", 1000.0 + 1000.0, false).unwrap();
        assert_eq!(served.get("state"), Some(&json!("ok")));
        assert!(served_from_cache(&cache, "k", 1000.0 + POLL_MS, false).is_none());
        assert!(
            served_from_cache(&cache, "k", 1000.0 + 1000.0, true).is_none(),
            "force skips a fresh entry"
        );
        cache.backoff_until = 1_000_000.0;
        let backed = served_from_cache(&cache, "k", 1000.0 + POLL_MS, true).unwrap();
        assert_eq!(backed.get("state"), Some(&json!("stale")));
        assert_eq!(
            served_from_cache(&cache, "never", 5.0, false)
                .unwrap()
                .get("state"),
            Some(&json!("throttled"))
        );
    }

    #[test]
    fn without_a_lookup_old_numbers_say_so_and_an_empty_entry_says_why() {
        let old = Value::Object(ok_entry(0.0));
        let said = without_lookup(Some(&old), "read recently", POLL_MS + 1.0);
        assert_eq!(said.get("state"), Some(&json!("stale")));
        let nothing = without_lookup(None, "the machine's request budget is spent", 5.0);
        assert_eq!(nothing.get("state"), Some(&json!("throttled")));
        assert_eq!(
            nothing.get("detail"),
            Some(&json!("the machine's request budget is spent"))
        );
        let dead = Value::Object(empty("dead", None));
        assert_eq!(
            without_lookup(Some(&dead), "x", 5.0).get("state"),
            Some(&json!("dead"))
        );
    }
}
