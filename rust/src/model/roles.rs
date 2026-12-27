//! Roles and the two routing modes (design: tmp/plans/rust-cdeck.md section 5; owner,
//! 21 Dec 2026: "roles also follow the urgency rules, within each role the placement is
//! decided by the profile/account that is most urgent").
//!
//! A profile holds roles in `profiles.json` (its `roles` field, which Node 0.6.7 reads past:
//! its sanitiser keeps known fields only). A profile with none is unassigned and behaves as
//! before roles existed: an Anthropic login is master-equivalent, a Z.ai or local profile
//! stays an alternate the route table uses. The routing mode, the subagent-type map and the
//! failover chain's tie-break live in `~/.cdeck/roles.json`, which only Rust reads.

use std::path::{Path, PathBuf};

use serde_json::{Map, Value, json};

use crate::model::paths::Home;
use crate::model::store::{self, Read};
use crate::model::tiers::Tier;

pub const ROLES_VERSION: u64 = 1;

/// What a profile may do. `Extreme` and `Master` play every role and are the only ones that run
/// a main session; only `Extreme` takes T1 work (the user picked fable).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Role {
    Extreme,
    Master,
    Researcher,
    Coding,
    Documentation,
}

impl Role {
    pub const ALL: [Self; 5] = [
        Self::Extreme,
        Self::Master,
        Self::Researcher,
        Self::Coding,
        Self::Documentation,
    ];

    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Extreme => "extreme",
            Self::Master => "master",
            Self::Researcher => "researcher",
            Self::Coding => "coding",
            Self::Documentation => "documentation",
        }
    }

    /// The tier a role works at when neither the tier table nor `roles.json` says: the work its
    /// name stands for (`Extreme` T1, `Master` T2, `Coding` and `Researcher` T3, `Documentation` T4).
    #[must_use]
    pub const fn default_tier(self) -> Tier {
        match self {
            Self::Extreme => Tier::T1,
            Self::Master => Tier::T2,
            Self::Coding | Self::Researcher => Tier::T3,
            Self::Documentation => Tier::T4,
        }
    }

    /// Whether the role runs a main session (and so plays every other role).
    #[must_use]
    pub const fn runs_sessions(self) -> bool {
        matches!(self, Self::Extreme | Self::Master)
    }

    /// A role by its name, any case; `docs` and `research` are accepted too.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        match text.trim().to_ascii_lowercase().as_str() {
            "extreme" => Some(Self::Extreme),
            "master" => Some(Self::Master),
            "researcher" | "research" => Some(Self::Researcher),
            "coding" | "coder" | "code" => Some(Self::Coding),
            "documentation" | "docs" | "doc" => Some(Self::Documentation),
            _ => None,
        }
    }
}

/// A list of roles as stored: known names only, each once, in `Role::ALL` order.
#[must_use]
pub fn from_value(value: Option<&Value>) -> Vec<Role> {
    let mut roles: Vec<Role> = value
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .filter_map(Role::parse)
        .collect();
    roles.sort();
    roles.dedup();
    roles
}

impl std::fmt::Display for Role {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

impl Role {
    /// The tier it works at: as the owner set it, else as the tier table lists it, else its default.
    #[must_use]
    pub fn tier_in(self, settings: &Settings, listed: Option<Tier>) -> Tier {
        let own = settings.tiers.iter().find(|(role, _)| *role == self);
        own.map(|(_, tier)| *tier)
            .or(listed)
            .unwrap_or_else(|| self.default_tier())
    }
}

/// Names given by a person (`master,coding` or several words): every one must be a role.
pub fn parse_list<'a>(words: impl IntoIterator<Item = &'a str>) -> Result<Vec<Role>, String> {
    let mut roles = Vec::new();
    for word in words
        .into_iter()
        .flat_map(|w| w.split(','))
        .map(str::trim)
        .filter(|w| !w.is_empty())
    {
        if word.eq_ignore_ascii_case("none") {
            continue;
        }
        roles.push(Role::parse(word).ok_or_else(|| {
            format!("\"{word}\" is not a role (extreme, master, researcher, coding, documentation)")
        })?);
    }
    roles.sort();
    roles.dedup();
    Ok(roles)
}

#[must_use]
pub fn to_value(roles: &[Role]) -> Value {
    Value::Array(roles.iter().map(|r| Value::from(r.as_str())).collect())
}

/// How a session's work is spread once roles are assigned.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Mode {
    /// One master does all of a session's work; the session steps to the next master when
    /// the active one is spent or refuses with a quota 429. No alternates, never a non-master.
    Failover,
    /// The main agent stays on masters; each subagent conversation goes to the most urgent
    /// profile holding its role, a master only when none of those can take it.
    #[default]
    Balance,
}

impl Mode {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Failover => "failover",
            Self::Balance => "balance",
        }
    }

    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        match text.trim().to_ascii_lowercase().as_str() {
            "failover" => Some(Self::Failover),
            "balance" | "balanced" | "load-balancing" | "loadbalancing" | "lb" => {
                Some(Self::Balance)
            }
            _ => None,
        }
    }
}

/// Built-in subagent types and their roles; the owner's `agents` map wins over them.
const BUILT_IN_AGENTS: [(&str, Role); 3] = [
    ("Explore", Role::Researcher),
    ("Plan", Role::Researcher),
    ("general-purpose", Role::Coding),
];

/// `~/.cdeck/roles.json`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Settings {
    pub mode: Mode,
    /// Subagent type to role, as the owner set it (file order).
    pub agents: Vec<(String, Role)>,
    /// Masters in the owner's order: the tie-break among masters the ranking cannot order
    /// (none of their windows running). Urgency decides everywhere else.
    pub chain: Vec<String>,
    /// Roles the owner moved to another tier (`roles.json` `tiers`); the others follow the tier
    /// table's `roles`.
    pub tiers: Vec<(Role, Tier)>,
    /// The owner lets an Anthropic account that is past its plan spend extra-usage credits and
    /// stay in the ranking (`overageOk`); off, such an account counts as full.
    pub overage_ok: bool,
}

#[must_use]
pub fn file(home: &Home) -> PathBuf {
    home.root().join("roles.json")
}

impl Settings {
    /// Never fails: a missing or broken file is the defaults (a broken one is logged).
    #[must_use]
    pub fn read(path: &Path) -> Self {
        match store::read_json(path) {
            Read::Json(value) => Self::from_value(&value),
            Read::Missing => Self::default(),
            Read::Unreadable(why) => {
                tracing::warn!(%why, "roles.json is unreadable; the defaults are in use");
                Self::default()
            }
        }
    }

    #[must_use]
    pub fn from_value(value: &Value) -> Self {
        let agents = value
            .get("agents")
            .and_then(Value::as_object)
            .into_iter()
            .flatten()
            .filter_map(|(agent, role)| {
                let role = Role::parse(role.as_str()?)?;
                (!agent.trim().is_empty()).then(|| (agent.trim().to_owned(), role))
            })
            .collect();
        let chain = value
            .get("chain")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect();
        let tiers = value
            .get("tiers")
            .and_then(Value::as_object)
            .into_iter()
            .flatten()
            .filter_map(|(role, tier)| Some((Role::parse(role)?, Tier::parse(tier.as_str()?)?)))
            .collect();
        Self {
            mode: value
                .get("mode")
                .and_then(Value::as_str)
                .and_then(Mode::parse)
                .unwrap_or_default(),
            agents,
            chain,
            tiers,
            overage_ok: value.get("overageOk") == Some(&Value::Bool(true)),
        }
    }

    #[must_use]
    pub fn to_value(&self) -> Value {
        let agents: Map<String, Value> = self
            .agents
            .iter()
            .map(|(agent, role)| (agent.clone(), role.as_str().into()))
            .collect();
        let tiers: Map<String, Value> = self
            .tiers
            .iter()
            .map(|(role, tier)| (role.as_str().to_owned(), tier.as_str().into()))
            .collect();
        json!({
            "version": ROLES_VERSION,
            "mode": self.mode.as_str(),
            "agents": agents,
            "chain": self.chain,
            "tiers": tiers,
            "overageOk": self.overage_ok,
        })
    }

    pub fn write(&self, path: &Path) -> std::io::Result<()> {
        store::write_json_atomic(path, &self.to_value(), 0o600)
    }

    /// The role a subagent type works in: the owner's map (exact, then any case), the
    /// built-ins (Explore and Plan research, general-purpose codes), a type named after a
    /// role, and `coding` for any other: a subagent is work, and coding is the general role.
    #[must_use]
    pub fn role_of_agent(&self, agent: &str) -> Role {
        let agent = agent.trim();
        let owned = |exact: bool| {
            self.agents
                .iter()
                .find(|(name, _)| {
                    if exact {
                        name == agent
                    } else {
                        name.eq_ignore_ascii_case(agent)
                    }
                })
                .map(|(_, role)| *role)
        };
        owned(true)
            .or_else(|| owned(false))
            .or_else(|| {
                BUILT_IN_AGENTS
                    .iter()
                    .find(|(name, _)| name.eq_ignore_ascii_case(agent))
                    .map(|(_, role)| *role)
            })
            .or_else(|| Role::parse(agent))
            .unwrap_or(Role::Coding)
    }

    /// The whole map a page shows: the built-ins with the owner's entries over them.
    #[must_use]
    pub fn agent_map(&self) -> Map<String, Value> {
        let mut out = Map::new();
        for (agent, role) in BUILT_IN_AGENTS {
            out.insert(agent.to_owned(), role.as_str().into());
        }
        for (agent, role) in &self.agents {
            out.insert(agent.clone(), role.as_str().into());
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roles_parse_store_and_order_once() {
        assert_eq!(
            from_value(Some(&json!(["coding", "MASTER", "coding", "imagen", 3]))),
            [Role::Master, Role::Coding],
            "unknown names (imagen, dropped 21 Dec) and repeats go"
        );
        assert_eq!(
            parse_list(["docs,research", "coding"]).unwrap(),
            [Role::Researcher, Role::Coding, Role::Documentation]
        );
        assert_eq!(parse_list(["none"]).unwrap(), []);
        assert!(parse_list(["painter"]).unwrap_err().contains("painter"));
        assert_eq!(
            to_value(&[Role::Master, Role::Documentation]),
            json!(["master", "documentation"])
        );
    }

    #[test]
    fn maps_subagent_types_to_roles_owner_first() {
        let settings = Settings::from_value(&json!({
            "mode": "failover",
            "agents": { "docs-writer": "documentation", "Explore": "coding", "bad": "painter" },
            "chain": ["a", "b"],
        }));
        assert_eq!(settings.mode, Mode::Failover);
        assert_eq!(settings.role_of_agent("docs-writer"), Role::Documentation);
        assert_eq!(
            settings.role_of_agent("explore"),
            Role::Coding,
            "the owner's map wins over the built-in"
        );
        let plain = Settings::default();
        assert_eq!(plain.mode, Mode::Balance);
        assert_eq!(plain.role_of_agent("Explore"), Role::Researcher);
        assert_eq!(plain.role_of_agent("general-purpose"), Role::Coding);
        assert_eq!(plain.role_of_agent("researcher"), Role::Researcher);
        assert_eq!(plain.role_of_agent("statusline-setup"), Role::Coding);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("roles.json");
        settings.write(&path).unwrap();
        assert_eq!(Settings::read(&path), settings, "round trip");
        assert_eq!(settings.agent_map().get("Plan"), Some(&json!("researcher")));
    }

    #[test]
    fn extreme_is_a_role_with_a_tier_and_roles_json_may_move_a_role() {
        assert_eq!(Role::parse("Extreme"), Some(Role::Extreme));
        assert_eq!(
            from_value(Some(&json!(["master", "extreme"]))),
            [Role::Extreme, Role::Master]
        );
        assert!(Role::Extreme.runs_sessions() && !Role::Coding.runs_sessions());
        assert_eq!(Role::Extreme.default_tier(), Tier::T1);
        assert_eq!(Role::Documentation.default_tier(), Tier::T4);
        let settings = Settings::from_value(&json!({
            "tiers": { "coding": "T2", "painter": "T1", "master": "T9" }, "overageOk": true }));
        assert_eq!(settings.tiers, [(Role::Coding, Tier::T2)]);
        assert!(settings.overage_ok);
        assert!(!Settings::default().overage_ok);
    }
}
