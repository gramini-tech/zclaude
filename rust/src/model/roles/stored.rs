//! The settings as `roles.json` holds them.

use std::path::Path;

use serde_json::{Map, Value, json};

use super::{Mode, ROLES_VERSION, Role, Settings};
use crate::model::kinds::Kind;
use crate::model::store;
use crate::model::tiers::Tier;

/// The entries of the map `name` in `value`, of those that say something known.
fn entries<K, V>(
    value: &Value,
    name: &str,
    key: impl Fn(&str) -> Option<K>,
    says: impl Fn(&str) -> Option<V>,
) -> Vec<(K, V)> {
    let map = value.get(name).and_then(Value::as_object);
    let all = map.into_iter().flatten();
    all.filter_map(|(word, said)| Some((key(word)?, says(said.as_str()?)?)))
        .collect()
}

fn words_of(value: &Value, name: &str) -> Vec<String> {
    let words = value.get(name).and_then(Value::as_array);
    let words = words.into_iter().flatten().filter_map(Value::as_str);
    words.map(str::to_owned).collect()
}

/// A map as it is written, in the words of both sides.
fn written<K: ToString, V: ToString>(entries: &[(K, V)]) -> Value {
    let all = entries.iter();
    let all = all.map(|(key, says)| (key.to_string(), Value::from(says.to_string())));
    all.collect::<Map<String, Value>>().into()
}

impl Settings {
    /// Never fails: a missing or broken file is the defaults (a broken one is logged).
    #[must_use]
    pub fn read(path: &Path) -> Self {
        let read = store::read_json(path).or_logged("roles.json");
        read.as_ref().map(Self::from_value).unwrap_or_default()
    }

    #[must_use]
    pub fn from_value(value: &Value) -> Self {
        let mode = value.get("mode").and_then(Value::as_str);
        Self {
            mode: mode.and_then(Mode::parse).unwrap_or_default(),
            agents: entries(
                value,
                "agents",
                |agent| {
                    let agent = agent.trim();
                    (!agent.is_empty()).then(|| agent.to_owned())
                },
                Role::parse,
            ),
            chain: words_of(value, "chain"),
            tiers: entries(value, "tiers", Role::parse, Tier::parse),
            kind_tiers: entries(value, "kindTiers", Kind::parse, Tier::parse),
            overage_ok: value.get("overageOk") == Some(&Value::Bool(true)),
        }
    }

    #[must_use]
    pub fn to_value(&self) -> Value {
        json!({
            "version": ROLES_VERSION,
            "mode": self.mode.as_str(),
            "agents": written(&self.agents),
            "chain": self.chain,
            "tiers": written(&self.tiers),
            "kindTiers": written(&self.kind_tiers),
            "overageOk": self.overage_ok,
        })
    }

    pub fn write(&self, path: &Path) -> std::io::Result<()> {
        store::write_json_atomic(path, &self.to_value(), 0o600)
    }
}
