//! The one-time converter of a version 2 `router.json` to version 3.
//!
//! Version 2 keyed its routes by Claude family word (`fable`, `opus`, `sonnet`, `haiku`) and a
//! fifth key `unknown` for any model that was not a Claude family; version 3 keys them by tier
//! (`T1` to `T5`). `fable` becomes `T1`, `opus` `T2`, `sonnet` `T3`, `haiku` `T4`, and `unknown`
//! `T2` (a request the table could not place is master work), where an explicit `opus` route
//! wins over it. The file is written back converted by [`super::RouteTable::load`].
//!
//! This is the only code that knows the class words. It is deleted in the release after both
//! machines (mbp, mini) have run version 3, with the fixtures under `goldens/model/router`
//! named `v2-*` and the tests that read them.

use serde_json::{Map, Value};

use crate::model::tiers::Tier;

/// The tier a version 2 route key becomes.
fn tier_of(class: &str) -> Option<Tier> {
    match class {
        "unknown" => Some(Tier::T2),
        family => Tier::of_claude_family(family),
    }
}

/// Rewrite `raw.routes` from class words to tiers, in place. A key that is no class word stays
/// as it is (the reader warns of it as it does of any unknown key).
pub(super) fn convert(raw: &mut Map<String, Value>) {
    let Some(Value::Object(routes)) = raw.get_mut("routes") else {
        return;
    };
    let mut converted = Map::new();
    let old = std::mem::take(routes);
    // `unknown` is the weakest claim on T2: an explicit `opus` route replaces it.
    let (unknown, rest): (Vec<_>, Vec<_>) = old.into_iter().partition(|(key, _)| key == "unknown");
    for (key, value) in unknown.into_iter().chain(rest) {
        match tier_of(&key) {
            Some(tier) => converted.insert(tier.as_str().to_owned(), value),
            None => converted.insert(key, value),
        };
    }
    *routes = converted;
}
