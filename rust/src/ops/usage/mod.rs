//! `GET usage`: how much of every account's quota is left, from the shared
//! cache or one lookup per account the machine's budget allows (Node's
//! `usageForAll`). The reply maps each name to its reading; `cdeck usage`
//! joins it with the account list.

mod claude;
mod fetch;
mod lookup;
mod pace;

use std::path::PathBuf;

use crate::accounts::access::Keeper;
use crate::accounts::list::usage_key;
use crate::model::api::{Call, Ctx};
use crate::model::paths::Home;
use crate::model::registry::Registry;
use crate::providers::{AuthKind, PollFailure, ProviderId};
use crate::router::machine::Machine;
use serde_json::{Map, Value};

use crate::model::collate::locale_compare;
use crate::ops::choice::base_dir;
use lookup::{Record, Source, Sources};

pub use fetch::Endpoints;
pub use lookup::for_all;

/// The default login first, then every registered login of either provider (a local server has no quota).
fn records(ctx: &Ctx<'_>) -> Vec<Record> {
    let home_dir = ctx
        .env
        .pick("HOME")
        .map_or_else(|| PathBuf::from("/"), PathBuf::from);
    let default = Record {
        name: "claude".to_owned(),
        source: Source::Default { home_dir },
    };
    let (registry, _) = Registry::read(&ctx.home.registry(), &base_dir());
    let mut sorted: Vec<_> = registry.profiles.iter().collect();
    sorted.sort_by(|a, b| locale_compare(&a.name, &b.name));
    // What is asked follows what lets the account in; most companies tell no quota.
    let profiles = sorted.into_iter().filter_map(|p| match p.scheme()?.kind {
        AuthKind::SubscriptionOAuth if p.provider == ProviderId::Anthropic => Some(Record {
            name: p.name.clone(),
            source: Source::Claude { key: usage_key(p) },
        }),
        AuthKind::MintedKey => Some(Record {
            name: p.name.clone(),
            source: Source::Zai,
        }),
        AuthKind::ApiKey
        | AuthKind::NoAuth
        | AuthKind::SubscriptionOAuth
        | AuthKind::VendorProgram => None,
    });
    std::iter::once(default).chain(profiles).collect()
}

/// The token of the Claude account `name`, or why there is none: the numbers of one that is signed
/// out are cleared, those of one that could not be renewed yet stay.
fn claude_token(ctx: &Ctx<'_>, name: &str) -> Result<String, PollFailure> {
    let keeper = Keeper {
        home: ctx.home,
        env: ctx.env,
    };
    let login = keeper.login(name);
    login.map(|login| login.access_token).map_err(|why| {
        let (registry, _) = Registry::read(&ctx.home.registry(), &base_dir());
        let is_out = registry.get(name).is_some_and(|p| keeper.signed_out(p));
        let state = if is_out {
            "unauthorized"
        } else {
            "stale-token"
        };
        PollFailure {
            state,
            detail: Some(why),
            retry_after_ms: None,
        }
    })
}

/// `GET usage[?force=1]`: `{ "<name>": reading, ... }`.
pub(crate) fn get(ctx: &Ctx<'_>, call: &Call) -> Value {
    let force = matches!(call.query("force"), Some("1" | "true"));
    let machine = Machine::new(ctx.home.clone(), ctx.env.clone(), base_dir());
    let zai_key = |name: &str| machine.zai_key(Some(name));
    let claude_token = |name: &str| claude_token(ctx, name);
    let sources = Sources {
        env: ctx.env,
        endpoints: Endpoints::live(ctx.env),
        zai_key: &zai_key,
        claude_token: &claude_token,
    };
    with_tiers(readings(ctx.home, &records(ctx), &sources, force))
}

/// Each model's own week names the tier its model is in, for a client to title it by.
fn with_tiers(mut readings: Value) -> Value {
    let tiers = crate::model::tiers::Tiers::built_in();
    let scopes = readings
        .as_object_mut()
        .into_iter()
        .flat_map(Map::values_mut)
        .filter_map(|reading| reading.get_mut("scoped")?.as_array_mut())
        .flatten();
    for scope in scopes {
        let tier = scope
            .get("name")
            .and_then(Value::as_str)
            .and_then(|name| tiers.of(name));
        if let (Some(tier), Some(fields)) = (tier, scope.as_object_mut()) {
            fields.insert("tier".into(), tier.as_str().into());
        }
    }
    readings
}

/// The daemon's own poll, every few minutes, so ranking never runs on stale numbers when no
/// client asks: before 21 Dec only `GET usage` (the extension, the console, `cdeck usage`)
/// polled, and mini, with none open, ranked Z.ai on a reading 326 minutes old (91% where the
/// account stood at 100%). Not forced: a reading younger than the poll interval is kept (the
/// accounts in use stay fresh from their replies' headers), the per-account backoff holds, and a
/// throttled poll keeps the last numbers.
pub fn poll_for_ranking(home: &Home, env: &crate::model::env::Env) {
    let ctx = Ctx {
        home,
        env,
        emit: &|_| {},
    };
    let _ = get(&ctx, &Call::new("GET", "usage", Value::Null));
}

/// The readings as the reply's JSON object.
pub(crate) fn readings(
    home: &Home,
    records: &[Record],
    sources: &Sources<'_>,
    force: bool,
) -> Value {
    let found = for_all(home, records, sources, crate::model::time::now_js(), force);
    Value::Object(found.into_iter().collect::<Map<String, Value>>())
}

#[cfg(test)]
mod tests;
