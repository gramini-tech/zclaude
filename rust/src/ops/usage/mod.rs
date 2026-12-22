//! `GET usage`: how much of every account's quota is left, from the shared
//! cache or one lookup per account the machine's budget allows (Node's
//! `usageForAll`). The reply maps each name to its reading; `zclaude usage`
//! joins it with the account list.

mod fetch;
mod lookup;
mod pace;

use std::path::{Path, PathBuf};

use crate::model::api::{Call, Ctx};
use crate::model::credentials::Login;
use crate::model::paths::Home;
use crate::model::registry::Registry;
use crate::providers::AuthKind;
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
        source: Source::Anthropic {
            login: Login::Default {
                home_dir: home_dir.clone(),
            },
            identity_file: home_dir.join(".claude.json"),
            bound: None,
        },
    };
    let (registry, _) = Registry::read(&ctx.home.registry(), &base_dir());
    let mut sorted: Vec<_> = registry.profiles.iter().collect();
    sorted.sort_by(|a, b| locale_compare(&a.name, &b.name));
    // What a profile's numbers are read from follows its driver's credential: an OAuth
    // lineage is read through Claude Code's login and identity file in its directory, a key
    // through the provider's usage endpoint; a server of the owner's own has none.
    let profiles = sorted.into_iter().filter_map(|p| {
        let kind = crate::providers::driver(p.provider).auth().first()?.kind;
        match kind {
            AuthKind::OAuthLineage => Some(Record {
                name: p.name.clone(),
                source: Source::Anthropic {
                    login: Login::Profile {
                        canonical_dir: p.dir()?.to_owned(),
                    },
                    identity_file: Path::new(p.dir()?).join(".claude.json"),
                    bound: p.account().cloned(),
                },
            }),
            AuthKind::MintedKey | AuthKind::ApiKey => Some(Record {
                name: p.name.clone(),
                source: Source::Zai,
            }),
            AuthKind::NoAuth | AuthKind::SubscriptionOAuth => None,
        }
    });
    std::iter::once(default).chain(profiles).collect()
}

/// `GET usage[?force=1]`: `{ "<name>": reading, ... }`.
pub(crate) fn get(ctx: &Ctx<'_>, call: &Call) -> Value {
    let force = matches!(call.query("force"), Some("1" | "true"));
    let machine = Machine::new(ctx.home.clone(), ctx.env.clone(), base_dir());
    let zai_key = |name: &str| machine.zai_key(Some(name));
    let sources = Sources {
        env: ctx.env,
        endpoints: Endpoints::live(ctx.env),
        zai_key: &zai_key,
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
/// client asks: before 21 Dec only `GET usage` (the extension, the console, `zclaude usage`)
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
