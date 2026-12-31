//! `account list`: every profile with what one read of each says about its login,
//! and the default login as the first row. A Z.ai profile is a key, not an
//! account: an Anthropic login its directory happens to hold is never reported as
//! its identity.

use std::collections::HashMap;
use std::fmt::Write as _;

use crate::model::cli::{self, Stream, Style};
use crate::model::credentials::OAuth;
use crate::model::credentials::Security;
use crate::model::env::Env;
use crate::model::paths::Home;
use crate::model::registry::{Profile, Registry};
use crate::model::renew_state::RenewState;
use crate::providers::{AuthKind, ProviderId};
use crate::router::locks::{self, Facts, Hold, sign_in_here};
use serde_json::{Value, json};

use crate::accounts::binding::{AccountState as BindingState, account_state, describe_binding};
use crate::accounts::clock::Now;
use crate::accounts::create::server_fields;
use crate::accounts::identity::{Identity, binding_of, describe_identity};
use crate::accounts::local::{describe_model, describe_network};
use crate::accounts::paths::{config_file_path, default_login_dir};
use crate::accounts::probe::{Probe, SignedIn, account_label, probe, read_login, signed_in};
use crate::accounts::seed::canonical;
use crate::accounts::support;
use crate::model::proc::side_by_side;

/// One registered profile with one read of its login.
#[derive(Debug, Clone)]
pub struct Row {
    pub profile: Profile,
    pub probe: Probe,
    /// The home the row was read on: what a signed-out row says to do depends on the machine.
    pub home: Home,
}

/// Every registered profile, in `listRegistered` order, each read once.
pub fn rows(registry: &Registry, home: &Home, env: &Env, security: &impl Security) -> Vec<Row> {
    side_by_side(registry.sorted(), |profile| Row {
        probe: probe(profile, home, env, security),
        profile: profile.clone(),
        home: home.clone(),
    })
}

/// The default login's Keychain item: the bare `Claude Code-credentials`, never one derived from `~/.claude`.
#[must_use]
pub fn default_login(env: &Env) -> crate::model::credentials::Login {
    crate::model::credentials::Login::Default {
        home_dir: std::path::PathBuf::from(env.pick("HOME").unwrap_or_default()),
    }
}

/// The identity block of the default login's own config file (`~/.claude.json`).
#[must_use]
pub fn default_identity(env: &Env) -> Option<Identity> {
    let text = std::fs::read_to_string(config_file_path(env)).ok()?;
    let value: Value = serde_json::from_str(&text).ok()?;
    describe_identity(value.get("oauthAccount"))
}

/// Which names are one account: the groups with more than one name in them. The
/// same account under two names is not two accounts: its two rows report one
/// pool, so identical numbers on both are the truth and look like a bug.
#[must_use]
pub fn same_account_groups(
    accounts: &[(String, Option<String>, Option<String>)],
) -> Vec<Vec<String>> {
    let mut seen: HashMap<(String, String), Vec<String>> = HashMap::new();
    for (name, account_uuid, organization_uuid) in accounts {
        if let (Some(account_uuid), Some(organization_uuid)) = (account_uuid, organization_uuid) {
            seen.entry((account_uuid.clone(), organization_uuid.clone()))
                .or_default()
                .push(name.clone());
        }
    }
    let mut groups: Vec<Vec<String>> = seen.into_values().filter(|names| names.len() > 1).collect();
    for names in &mut groups {
        names.sort();
    }
    groups.sort();
    groups
}

fn pairs<'a>(
    accounts: impl IntoIterator<Item = (&'a str, Option<&'a Identity>)>,
) -> Vec<(String, Option<String>, Option<String>)> {
    accounts
        .into_iter()
        .map(|(name, identity)| {
            (
                name.to_owned(),
                identity.and_then(|i| i.account_uuid.clone()),
                identity.and_then(|i| i.organization_uuid.clone()),
            )
        })
        .collect()
}

/// For every name that shares an account, the other names it shares it with.
#[must_use]
pub fn shared_accounts(rows: &[Row], fallback: Option<&Identity>) -> Shared {
    let accounts = pairs(
        std::iter::once(("claude", fallback)).chain(
            rows.iter()
                .map(|row| (row.profile.name.as_str(), row.probe.identity.as_ref())),
        ),
    );
    let mut by_name = Shared::new();
    for names in same_account_groups(&accounts) {
        for name in &names {
            by_name.insert(
                name.clone(),
                names
                    .iter()
                    .filter(|other| *other != name)
                    .cloned()
                    .collect(),
            );
        }
    }
    by_name
}

/// Names to the other names on the same account.
pub type Shared = std::collections::BTreeMap<String, Vec<String>>;

/// Where a profile's numbers are filed: the account it is signed in to now. A
/// Z.ai key is its own pool, named by profile; a server of your own has no
/// account; a slot with no account is filed under its own name, so it shares nothing.
#[must_use]
pub fn usage_key(profile: &Profile, identity: Option<&Identity>) -> String {
    match profile.provider {
        ProviderId::Zai => format!("zai:{}", profile.name),
        ProviderId::Local => format!("local:{}", profile.name),
        ProviderId::Anthropic => {
            crate::accounts::identity::filed_under(identity, profile.account(), &profile.name)
        }
        // The account it is (a project, a subscription's account), else the name it was added
        // under: a rename does not start its numbers again.
        ProviderId::Google | ProviderId::Keyed(_) => profile
            .identity
            .clone()
            .unwrap_or_else(|| format!("{}:{}", profile.provider, profile.name)),
    }
}

/// [`usage_key`] with the identity read from the profile's own config file.
#[must_use]
pub fn usage_key_of(profile: &Profile) -> String {
    if profile.provider == ProviderId::Anthropic {
        crate::accounts::identity::filed_under_file(
            &crate::accounts::paths::config_file_in(profile.dir().unwrap_or_default()),
            profile.account(),
            &profile.name,
        )
    } else {
        usage_key(profile, None)
    }
}

/// How a profile's signed-in state reads at the end of a row. A Claude profile with no login
/// here says where to sign in, since its login never arrives by sync ([`sign_in_here`]).
#[must_use]
pub fn signed_in_text(probe: &Probe, profile: &Profile, home: &Home) -> String {
    if let Some(fields) = server_fields(profile) {
        let network = fields
            .get("network")
            .and_then(Value::as_str)
            .unwrap_or("internet");
        return format!("{} model server", describe_network(network));
    }
    if profile.provider == ProviderId::Zai {
        return if probe.signed_in == Some(SignedIn::Yes(true)) {
            "z.ai coding plan".to_owned()
        } else {
            "z.ai coding plan, no key stored".to_owned()
        };
    }
    match profile.scheme().map(|scheme| (scheme, scheme.kind)) {
        Some((_, AuthKind::ApiKey)) => return key_text(probe, profile),
        Some((scheme, AuthKind::VendorProgram)) => return scheme.label(),
        _ => {}
    }
    match probe.signed_in {
        Some(SignedIn::Unknown(_)) if probe.service.is_none() => {
            "unknown (the fleet's store does not open)".to_owned()
        }
        Some(SignedIn::Unknown(_)) => "unknown (keychain locked?)".to_owned(),
        Some(SignedIn::Yes(false)) | None => sign_in_here(home, &profile.name),
        Some(SignedIn::Yes(true)) => account_label(probe.identity.as_ref())
            .unwrap_or_else(|| format!("signed in ({})", probe.credential.as_str())),
    }
}

/// An account let in by a key: whose key it is, and whether it is there.
fn key_text(probe: &Probe, profile: &Profile) -> String {
    let label = crate::providers::driver(profile.provider).label();
    // A project is said; the name an account was first added under says nothing more.
    let project = profile
        .identity
        .as_deref()
        .filter(|_| profile.provider == ProviderId::Google)
        .map(|project| format!(", {project}"))
        .unwrap_or_default();
    let missing = match probe.signed_in {
        Some(SignedIn::Yes(true)) => "",
        _ => ", no key stored",
    };
    format!("{label} API key{project}{missing}")
}

/// Which account this profile is for, and whether it is holding it. On every
/// row, because the answer is invisible otherwise: a drifted profile is signed
/// in, reports numbers and looks entirely healthy, and the numbers belong to
/// somebody else's plan.
#[must_use]
pub fn binding_summary(profile: &Profile, identity: Option<&Identity>) -> Value {
    let (state, bound, found) = account_state(profile, identity);
    json!({
        "state": state.as_str(),
        "boundTo": bound.map(|b| describe_binding(Some(b))),
        "signedInAs": found.as_ref().map(|f| describe_binding(Some(f))),
    })
}

/// `config + history`, `config`, `history` or `nothing`.
#[must_use]
pub fn describe_share(share: (bool, bool)) -> String {
    let parts: Vec<&str> = [share.0.then_some("config"), share.1.then_some("history")]
        .into_iter()
        .flatten()
        .collect();
    if parts.is_empty() {
        "nothing".to_owned()
    } else {
        parts.join(" + ")
    }
}

/// What one read of a profile says keeps its login from being used.
fn facts_of<'a>(
    profile: &'a Profile,
    probe: &Probe,
    renew: &RenewState,
    home: &'a Home,
    now: f64,
) -> Facts<'a> {
    let login = probe
        .secret
        .as_deref()
        .and_then(crate::model::credentials::parse_login);
    Facts {
        signed_out: probe.signed_in == Some(SignedIn::Yes(false)),
        refresh_expired: login
            .as_ref()
            .and_then(|l| l.refresh_expires_at_ms)
            .is_some_and(|at| at <= now),
        access_expired: login
            .as_ref()
            .and_then(|l| l.expires_at_ms)
            .is_some_and(|at| at <= now),
        drifted: account_state(profile, probe.identity.as_ref()).0 == BindingState::Drifted,
        quarantined: renew.is_quarantined(
            &profile.name,
            login.as_ref().and_then(OAuth::lineage).as_deref(),
        ),
        here: Some((home, profile.name.as_str())),
    }
}

/// The row's `locked` field: why the router sends this profile no work, or `null`. A hand
/// lock, a signed-out or expired login and a renewal quarantine are read here; a refusal's
/// sit-out lives in the router and shows on `api/state` only.
#[must_use]
pub fn lock_view(profile: &Profile, probe: &Probe, renew: &RenewState, home: &Home) -> Value {
    let now = crate::model::time::now_js();
    let facts = facts_of(profile, probe, renew, home, now);
    locks::view(Hold::of(profile, now).as_ref(), facts, None, now)
}

/// The row's `signIn` field (`locks::Facts::sign_in`): whether the login needs the person.
fn sign_in_view(profile: &Profile, probe: &Probe, renew: &RenewState, home: &Home) -> Value {
    let account = match profile.scheme().map(|scheme| scheme.kind) {
        Some(AuthKind::OAuthLineage) => {
            profile.account().map(|bound| describe_binding(Some(bound)))
        }
        Some(AuthKind::SubscriptionOAuth) => profile
            .identity
            .as_deref()
            .map(|identity| crate::accounts::oauth_flow::account_of(identity).to_owned()),
        _ => return Value::Null,
    };
    facts_of(profile, probe, renew, home, crate::model::time::now_js()).sign_in(account.as_deref())
}

/// A profile's summary: one object per row, for `account list --json` and the API.
#[must_use]
pub fn summary(row: &Row, shared: &Shared, renew: &RenewState) -> Value {
    let profile = &row.profile;
    let probe = &row.probe;
    let mut out = json!({
        "name": profile.name,
        "provider": profile.provider,
        "dir": profile.dir(),
        "share": profile.share().map(|(config, history)| json!({ "config": config, "history": history })),
        "signedIn": probe.signed_in,
        "identity": probe.identity,
        "accountKey": usage_key(profile, probe.identity.as_ref()),
        "credential": probe.credential.as_str(),
        "account": signed_in_text(probe, profile, &row.home),
        "sameAccountAs": shared.get(&profile.name).cloned().unwrap_or_default(),
        "binding": binding_summary(profile, probe.identity.as_ref()),
        "roles": crate::model::roles::to_value(&profile.roles),
        "locked": lock_view(profile, probe, renew, &row.home),
        "signIn": sign_in_view(profile, probe, renew, &row.home),
    });
    // The way in, where its provider has more than one.
    if let (Some(way), Some(out)) = (profile.auth, out.as_object_mut()) {
        out.insert("auth".to_owned(), way.as_str().into());
    }
    if let Some(fields) = server_fields(profile)
        && let (Some(out), Some(fields)) = (out.as_object_mut(), fields.as_object())
    {
        for (key, value) in fields {
            out.insert(key.clone(), value.clone());
        }
    }
    with_harness(out, profile)
}

/// `out` with the harness its sessions run on, where one is set.
#[must_use]
pub fn with_harness(mut out: Value, profile: &Profile) -> Value {
    if let (Some(harness), Some(out)) = (&profile.harness, out.as_object_mut()) {
        out.insert("harness".to_owned(), harness.clone().into());
    }
    out
}

/// Everything `account list` shows.
#[derive(Debug, Clone)]
pub struct Listing {
    /// The default login's row: the login plain `claude` and the editor use, which cdeck reads and never changes.
    pub builtin: Value,
    pub rows: Vec<Row>,
    pub shared: Shared,
    /// The renewal job's quarantines, read once for every row.
    pub renew: RenewState,
}

impl Listing {
    /// `account list --json`: the default login first, then every profile.
    #[must_use]
    pub fn json(&self) -> Vec<Value> {
        let mut first = self.builtin.clone();
        if let Some(out) = first.as_object_mut() {
            out.insert(
                "sameAccountAs".into(),
                json!(self.shared.get("claude").cloned().unwrap_or_default()),
            );
        }
        let mut all = vec![first];
        all.extend(
            self.rows
                .iter()
                .map(|row| summary(row, &self.shared, &self.renew)),
        );
        all
    }

    /// `cdeck account list`: every account with its provider, its login and what it shares.
    pub fn print(&self) {
        print_json(&self.json());
    }
}

/// The listing's text form, from the rows `account list --json` prints.
#[must_use]
pub fn print_json_string(rows: &[Value]) -> String {
    // Columns are sized from the content: an account is an email plus its
    // organization, which is how two profiles on one login stay distinguishable.
    let width = column_width(rows, "name", 4);
    let account_width = column_width(rows, "account", 12);
    let indent = " ".repeat(width + 2);
    let mut out = String::new();
    for row in rows {
        let _ = writeln!(
            out,
            "{}  {:<9} {:<account_width$}  {}",
            pad(&field(row, "name"), width),
            provider_word(row),
            field(row, "account"),
            grey(&row_tail(row))
        );
        for note in notes(row) {
            let _ = writeln!(out, "{indent}{}", grey(&note));
        }
    }
    out
}

fn grey(text: &str) -> String {
    cli::paint(text, Style::Grey, Stream::Stdout)
}

fn field(row: &Value, key: &str) -> String {
    row.get(key)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned()
}

fn column_width(rows: &[Value], key: &str, least: usize) -> usize {
    rows.iter()
        .map(|row| field(row, key).chars().count())
        .chain([least])
        .max()
        .unwrap_or(least)
}

fn provider_word(row: &Value) -> String {
    if row.get("builtin") == Some(&Value::Bool(true)) {
        "default".to_owned()
    } else {
        field(row, "provider")
    }
}

/// What a listing row says after the account: sharing, the default login, or a local server's
/// model; then the roles, when it has any.
fn row_tail(row: &Value) -> String {
    let tail = row_base(row);
    let roles: Vec<&str> = row
        .get("roles")
        .and_then(Value::as_array)
        .map(|r| r.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    if roles.is_empty() {
        tail
    } else {
        format!("{tail} · roles {}", roles.join(", "))
    }
}

fn row_base(row: &Value) -> String {
    if row.get("builtin") == Some(&Value::Bool(true)) {
        return "your default login, never changed by cdeck".to_owned();
    }
    if row.get("provider").and_then(Value::as_str) == Some("local") {
        return format!(
            "load balancing only · {}",
            describe_model(
                row.get("model").unwrap_or(&Value::Null),
                row.get("standIn").and_then(Value::as_str).unwrap_or("T3")
            )
        );
    }
    if row.get("dir").is_none_or(Value::is_null) {
        return "serves models through the router".to_owned();
    }
    let share = row.get("share");
    format!(
        "shares {}",
        describe_share((
            share.and_then(|s| s.get("config")) != Some(&Value::Bool(false)),
            share.and_then(|s| s.get("history")) != Some(&Value::Bool(false))
        ))
    )
}

/// A lock's reason on its own, for the sentence `describe_lock` builds from an auth lock.
fn plain_why(lock: &Value) -> &str {
    lock.get("why")
        .and_then(Value::as_str)
        .unwrap_or("login expired")
}

/// The grey lines under a row: the default login changed outside cdeck, two
/// names for one account (so both rows report one quota), a profile on the wrong account.
fn notes(row: &Value) -> Vec<String> {
    let mut notes = Vec::new();
    if row.get("builtin") == Some(&Value::Bool(true))
        && let Some(previous) = row.get("previous").and_then(Value::as_str)
    {
        let at = row
            .get("since")
            .and_then(Value::as_str)
            .map(|since| format!("at {since}"))
            .unwrap_or_default();
        notes.push(format!("signed in outside cdeck {at}; was {previous}"));
    }
    // Two profiles on one account report one quota, so their rows carry the
    // same numbers. Said here, that is a fact; left unsaid it reads as a bug.
    let twin: Vec<&str> = row
        .get("sameAccountAs")
        .and_then(Value::as_array)
        .map(|names| names.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    if !twin.is_empty() {
        notes.push(format!(
            "the same account as {}, so both rows report one quota",
            twin.join(", ")
        ));
    }
    if let Some(lock) = row.get("locked").filter(|l| l.is_object()) {
        notes.push(describe_lock(lock, crate::model::time::now_js()));
    }
    let binding = row.get("binding");
    if binding.and_then(|b| b.get("state")).and_then(Value::as_str) == Some("drifted")
        && let Some(bound) = binding
            .and_then(|b| b.get("boundTo"))
            .and_then(Value::as_str)
    {
        notes.push(format!(
            "signed in to the wrong account: this profile is for {bound}"
        ));
    }
    notes
}

/// A `locked` field as a person reads it: `locked by you until 14:20 (other work)`,
/// `out: signed out`, `sitting out until 14:20 (rate limited)`.
#[must_use]
pub fn describe_lock(lock: &Value, now_ms: f64) -> String {
    let until = lock.get("until").and_then(Value::as_f64);
    let when = until.map_or_else(
        || " until you unlock it".to_owned(),
        |at| {
            format!(
                " until {}",
                crate::model::time::local_clock(
                    crate::model::time::whole_ms(at),
                    crate::model::time::whole_ms(now_ms)
                )
            )
        },
    );
    let why = lock
        .get("why")
        .and_then(Value::as_str)
        .filter(|w| !w.is_empty())
        .map(|w| format!(" ({w})"))
        .unwrap_or_default();
    match lock.get("source").and_then(Value::as_str) {
        Some("manual") => format!("locked{when}{why}; `cdeck account unlock` lifts it"),
        Some("auth") => format!("out of the ranking ({})", plain_why(lock)),
        Some("penalty") => format!("sitting out{when}{why}"),
        _ => format!("out of the ranking{why}; `cdeck account lock` holds it out by hand"),
    }
}

/// `cdeck account list`, from the rows the daemon answered.
pub fn print_json(rows: &[Value]) {
    let text = print_json_string(rows);
    if !text.is_empty() {
        cli::out(text.trim_end_matches('\n'));
    }
    let profiles = rows
        .iter()
        .filter(|row| row.get("builtin") != Some(&Value::Bool(true)))
        .count();
    if profiles == 0 {
        cli::info("No profiles yet. `cdeck account add` makes one.");
    }
}

fn pad(text: &str, width: usize) -> String {
    let len = text.chars().count();
    if len >= width {
        text.to_owned()
    } else {
        format!("{text}{}", " ".repeat(width - len))
    }
}

/// The default login as a row of its own. One read of its credential says whether
/// it is signed in, where the login lives.
#[must_use]
pub fn default_login_row(home: &Home, env: &Env, security: &impl Security, now: Now) -> Value {
    let identity = default_identity(env);
    let dir = default_login_dir(env);
    let login = read_login(security, &default_login(env), env);
    let signed_in = signed_in(&login);
    let label = account_label(identity.as_ref());
    let sign_in =
        (signed_in == SignedIn::Yes(false)).then(|| json!({ "why": "signedOut", "as": label }));
    let key = binding_of(identity.as_ref()).map(|b| b.account_key());
    let (since, previous) = notice_default_login(home, key.as_deref(), label.as_deref(), now);
    let account = label.unwrap_or_else(|| match signed_in {
        SignedIn::Yes(true) => "signed in".to_owned(),
        _ => "not signed in".to_owned(),
    });
    json!({
        "name": "claude",
        "builtin": true,
        "provider": "anthropic",
        "dir": canonical(&dir),
        "signedIn": signed_in,
        "signIn": sign_in,
        "identity": identity,
        "accountKey": key.clone().unwrap_or_else(|| "slot:claude".to_owned()),
        "account": account,
        "since": since,
        "previous": previous,
    })
}

/// The default login is the one slot cdeck does not own: `claude /login`, the
/// editor's sign-in, anything can put another account in it. So the account it
/// held is remembered, and a change is noticed and said, with when. Answers
/// `(since, previous)`.
fn notice_default_login(
    home: &Home,
    key: Option<&str>,
    label: Option<&str>,
    now: Now,
) -> (Option<String>, Option<String>) {
    let state = crate::accounts::store::read_state(home);
    let seen = state.get("defaultLogin").filter(|v| v.is_object());
    let text = |at: Option<&Value>, name: &str| {
        at.and_then(|s| s.get(name))
            .and_then(Value::as_str)
            .map(str::to_owned)
    };
    if let Some(seen) = seen.filter(|s| s.get("key").and_then(Value::as_str) == key) {
        return (text(Some(seen), "since"), text(Some(seen), "previous"));
    }
    let was_seen = seen.is_some();
    let since = text(seen, "since");
    let previous = seen.map(|s| {
        s.get("label")
            .and_then(Value::as_str)
            .unwrap_or("signed out")
            .to_owned()
    });
    let next = json!({
        "key": key,
        "label": label,
        "since": if was_seen { Some(now.iso()) } else { None },
        "previous": previous,
    });
    if crate::accounts::store::patch_state(home, &json!({ "defaultLogin": next })).is_err() {
        tracing::debug!(target: "profile", "state not saved");
    }
    if was_seen {
        tracing::warn!(target: "profile", "the default login changed outside cdeck; from = {:?}, to = {:?}", text(seen, "label"), label);
    }
    (since, previous)
}

/// Read every profile once and lay the listing out.
pub fn listing(home: &Home, env: &Env, security: &impl Security, now: Now) -> Listing {
    let registry = support::registry(home);
    let rows = rows(&registry, home, env, security);
    let builtin = default_login_row(home, env, security, now);
    let fallback = builtin
        .get("identity")
        .and_then(|i| serde_json::from_value::<Identity>(i.clone()).ok());
    let shared = shared_accounts(&rows, fallback.as_ref());
    Listing {
        builtin,
        rows,
        shared,
        renew: RenewState::read(home),
    }
}

#[cfg(test)]
mod lock_tests {
    use super::*;

    #[test]
    fn a_locked_row_says_why_and_how_to_lift_it() {
        let now = 1_766_300_000_000.0;
        let manual = json!({ "until": null, "why": "desktop", "source": "manual" });
        assert_eq!(
            describe_lock(&manual, now),
            "locked until you unlock it (desktop); `cdeck account unlock` lifts it"
        );
        // A login problem carries its own fix and no lock hint.
        let auth = json!({ "until": null, "why": "sign in on this machine: x", "source": "auth" });
        assert_eq!(
            describe_lock(&auth, now),
            "out of the ranking (sign in on this machine: x)"
        );
        let penalty =
            json!({ "until": 1_766_301_000_000_u64, "why": "rate limited", "source": "penalty" });
        let said = describe_lock(&penalty, now);
        assert!(
            said.starts_with("sitting out until ") && said.ends_with("(rate limited)"),
            "{said}"
        );
        let rows = [
            json!({ "name": "work", "provider": "anthropic", "account": "me@x", "share": {}, "locked": manual }),
        ];
        let text = print_json_string(&rows);
        assert!(
            text.contains("locked until you unlock it (desktop)"),
            "{text}"
        );
    }
}
