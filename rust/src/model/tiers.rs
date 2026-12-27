//! Model capability tiers, T1 (best in class) to T5: the routing vocabulary, in place of
//! Claude's family names. The table is static and hand-maintained (`assets/tiers.json`,
//! compiled in; `~/.cdeck/tiers.json` overrides or adds rows), built from public
//! benchmarks: there is no way to infer a model's tier, so it is written down, with its
//! sources, and changed only on two independent measurements.
//!
//! Model ids are never listed in code: providers' catalogues name them, and a row matches
//! an id by a family word (`opus`, `gemini-4-neon`, `glm-5.4`). The longest matching word
//! wins, so `glm-5.3-flash` is `glm-5.3`'s tier and not another's.
//!
//! Claude Code asks by Claude family; each family is the anchor of one tier, so every
//! request has a tier: fable T1, opus T2, sonnet T3, haiku T4. T5 holds models below
//! Haiku, which serve haiku work only as a profile's declared stand-in.

use std::collections::HashSet;
use std::path::Path;
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::model::paths::Home;

const BUILT_IN: &str = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/assets/tiers.json"));

/// A capability tier. Declared best first, so `T1 < T2`: a smaller tier is a stronger model.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum Tier {
    T1,
    T2,
    T3,
    T4,
    T5,
}

impl Tier {
    pub const ALL: [Self; 5] = [Self::T1, Self::T2, Self::T3, Self::T4, Self::T5];

    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::T1 => "T1",
            Self::T2 => "T2",
            Self::T3 => "T3",
            Self::T4 => "T4",
            Self::T5 => "T5",
        }
    }

    /// `T3`, `t3` or `3`.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        match text.trim().trim_start_matches(['T', 't']) {
            "1" => Some(Self::T1),
            "2" => Some(Self::T2),
            "3" => Some(Self::T3),
            "4" => Some(Self::T4),
            "5" => Some(Self::T5),
            _ => None,
        }
    }

    /// Whether a model of this tier may answer a request of `wanted`: its own tier or any
    /// lower one (a stronger model serves weaker work; never the reverse).
    #[must_use]
    pub fn serves(self, wanted: Self) -> bool {
        self <= wanted
    }

    /// The Claude family Claude Code names for this tier, where there is one.
    #[must_use]
    pub const fn claude_family(self) -> Option<&'static str> {
        match self {
            Self::T1 => Some("fable"),
            Self::T2 => Some("opus"),
            Self::T3 => Some("sonnet"),
            Self::T4 => Some("haiku"),
            Self::T5 => None,
        }
    }

    /// The tier as a person reads it: `T4 (haiku)`, or `T5` where Claude Code has no word for it.
    #[must_use]
    pub fn describe(self) -> String {
        match self.claude_family() {
            Some(family) => format!("{self} ({family})"),
            None => self.to_string(),
        }
    }

    /// What a server standing in for this tier answers: `T3 (sonnet) work and below`.
    #[must_use]
    pub fn answers_phrase(self) -> String {
        if self == Self::T5 {
            format!("{self} work")
        } else {
            format!("{} work and below", self.describe())
        }
    }

    /// The tier a Claude family word anchors (`fable`, `opus`, `sonnet`, `haiku`).
    #[must_use]
    pub fn of_claude_family(family: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|t| t.claude_family() == Some(family))
    }

    /// One tier stronger, for a stand-in (T1 has none).
    #[must_use]
    pub const fn above(self) -> Option<Self> {
        match self {
            Self::T1 => None,
            Self::T2 => Some(Self::T1),
            Self::T3 => Some(Self::T2),
            Self::T4 => Some(Self::T3),
            Self::T5 => Some(Self::T4),
        }
    }
}

impl std::fmt::Display for Tier {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// One row of the table: a family word and its tier.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    pub provider: String,
    pub word: String,
    pub tier: Tier,
    /// One of the Claude families a request can name.
    pub anchor: bool,
}

/// The table: rows longest word first, and the roles' tiers.
#[derive(Debug, Clone, PartialEq)]
pub struct Tiers {
    rows: Vec<Row>,
    roles: Vec<(String, Tier)>,
    pub costs: Costs,
}

/// What work costs at each tier, against T3.
#[derive(Debug, Clone, PartialEq)]
pub struct Costs(Vec<(Tier, f64)>);

impl Costs {
    fn read(table: &Value) -> Self {
        let cost = |tier: Tier| Some((tier, table.get("costs")?.get(tier.as_str())?.as_f64()?));
        Self(Tier::ALL.into_iter().filter_map(cost).collect())
    }

    fn lay_over(&mut self, extra: Self) {
        self.0
            .retain(|(tier, _)| extra.0.iter().all(|(other, _)| other != tier));
        self.0.extend(extra.0);
    }

    #[must_use]
    pub fn of(&self, tier: Tier) -> f64 {
        let found = self.0.iter().find(|(t, _)| *t == tier);
        found.map_or(1.0, |(_, cost)| *cost)
    }
}

/// A row of the table in JSON.
fn row_of(row: &Value) -> Result<Row, String> {
    let text = |key: &str| row.get(key).and_then(Value::as_str);
    let word = text("match").unwrap_or_default().to_ascii_lowercase();
    if word.trim().is_empty() {
        return Err(format!("a row has no match word: {row}"));
    }
    let tier = text("tier").and_then(Tier::parse);
    Ok(Row {
        provider: text("provider").unwrap_or_default().to_owned(),
        tier: tier.ok_or_else(|| format!("{word}: no tier T1 to T5"))?,
        anchor: row.get("anchor") == Some(&Value::Bool(true)),
        word,
    })
}

fn rows_in(table: &Value) -> Result<Vec<Row>, String> {
    let rows = table.get("models").and_then(Value::as_array);
    rows.into_iter().flatten().map(row_of).collect()
}

fn roles_in(table: &Value) -> Result<Vec<(String, Tier)>, String> {
    let roles = table.get("roles").and_then(Value::as_object);
    let one = |(role, tier): (&String, &Value)| {
        let tier = tier.as_str().and_then(Tier::parse);
        let tier = tier.ok_or_else(|| format!("role {role}: no tier T1 to T5"))?;
        Ok((role.to_ascii_lowercase(), tier))
    };
    roles.into_iter().flatten().map(one).collect()
}

impl Tiers {
    /// The built-in table with `~/.cdeck/tiers.json` laid over it (its rows win on the same
    /// word; its roles replace the built-in ones by name). An override that cannot be read is
    /// ignored, and said so in the log.
    #[must_use]
    pub fn load(home: &Home) -> Self {
        let mut tiers = Self::built_in();
        let path = home.root().join("tiers.json");
        if path.exists() {
            match Self::read(&path) {
                Ok(extra) => tiers.lay_over(extra),
                Err(why) => {
                    tracing::warn!(path = %path.display(), why, "the tier override was not read");
                }
            }
        }
        tiers
    }

    /// The compiled-in table.
    ///
    /// # Panics
    ///
    /// Never at run time: a test proves the built-in file parses.
    #[must_use]
    #[allow(clippy::expect_used)]
    pub fn built_in() -> Self {
        Self::parse(BUILT_IN).expect("assets/tiers.json parses (tested)")
    }

    fn read(path: &Path) -> Result<Self, String> {
        let text = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
        Self::parse(&text)
    }

    /// A table from its JSON text.
    ///
    /// # Errors
    ///
    /// The text is not JSON, or a row has no word or an unknown tier.
    pub fn parse(text: &str) -> Result<Self, String> {
        let value: Value = serde_json::from_str(text).map_err(|e| e.to_string())?;
        let mut tiers = Self {
            rows: rows_in(&value)?,
            roles: roles_in(&value)?,
            costs: Costs::read(&value),
        };
        tiers.sort();
        Ok(tiers)
    }

    fn lay_over(&mut self, extra: Self) {
        for row in extra.rows {
            self.rows.retain(|r| r.word != row.word);
            self.rows.push(row);
        }
        for (role, tier) in extra.roles {
            self.roles.retain(|(r, _)| *r != role);
            self.roles.push((role, tier));
        }
        self.costs.lay_over(extra.costs);
        self.sort();
    }

    fn sort(&mut self) {
        self.rows
            .sort_by(|a, b| b.word.len().cmp(&a.word.len()).then(a.word.cmp(&b.word)));
    }

    /// The tier of a model id, by its longest matching family word; `None` for a model the
    /// table does not know (it is offered to nothing until a row places it).
    #[must_use]
    pub fn of(&self, model_id: &str) -> Option<Tier> {
        let id = model_id.to_ascii_lowercase();
        self.rows
            .iter()
            .find(|r| id.contains(&r.word))
            .map(|r| r.tier)
    }

    /// The tier a Claude Code request names: its model's anchor family.
    #[must_use]
    pub fn of_request(&self, model_id: &str) -> Option<Tier> {
        let id = model_id.to_ascii_lowercase();
        self.rows
            .iter()
            .filter(|r| r.anchor)
            .find(|r| id.contains(&r.word))
            .map(|r| r.tier)
    }

    /// The tier a role works at (`extreme` T1, `master` T2, ...).
    #[must_use]
    pub fn of_role(&self, role: &str) -> Option<Tier> {
        let role = role.to_ascii_lowercase();
        self.roles.iter().find(|(r, _)| *r == role).map(|(_, t)| *t)
    }

    /// The tier a request is routed as: its model's Claude family; else the tier the table
    /// gives its model (a request for `glm-5.4` is T4 work); else T2, master work, with one
    /// line in the log the first time that id is seen.
    #[must_use]
    pub fn of_asked(&self, model_id: &str) -> Tier {
        // Our own harness names no model, only the tier it works at.
        if let Some(tier) = Tier::parse(model_id) {
            return tier;
        }
        if let Some(tier) = self.of_request(model_id).or_else(|| self.of(model_id)) {
            return tier;
        }
        let id = model_id.trim().to_ascii_lowercase();
        // A Claude id of a family the table does not know is master work too, and not news.
        if !id.starts_with("claude-") {
            static SEEN: Mutex<Option<HashSet<String>>> = Mutex::new(None);
            let mut seen = SEEN
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if seen.get_or_insert_with(HashSet::new).insert(id.clone()) {
                tracing::info!(model = %id, "no tier is listed for this model; routing it as T2");
            }
        }
        Tier::T2
    }

    /// The tier a server's model serves at: the tier it is declared to stand in for, but at most
    /// one above the model's own table tier (a stand-in lifts a model one tier, never more). A
    /// model the table does not know serves as declared.
    #[must_use]
    pub fn serving(&self, model_id: &str, stand_in: Tier) -> Tier {
        match self.of(model_id) {
            Some(own) => stand_in.max(own.above().unwrap_or(own)),
            None => stand_in,
        }
    }

    #[must_use]
    pub fn rows(&self) -> &[Row] {
        &self.rows
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_built_in_table_parses_and_anchors_every_requestable_tier() {
        let tiers = Tiers::built_in();
        for (family, tier) in [
            ("fable", Tier::T1),
            ("opus", Tier::T2),
            ("sonnet", Tier::T3),
            ("haiku", Tier::T4),
        ] {
            assert_eq!(
                tiers.of_request(&format!("claude-{family}-5-5")),
                Some(tier)
            );
            assert_eq!(Tier::of_claude_family(family), Some(tier));
        }
        assert_eq!(
            tiers.of_request("glm-5.4"),
            None,
            "only Claude families are request anchors"
        );
        assert_eq!(tiers.of_role("master"), Some(Tier::T2));
        assert_eq!(tiers.of_role("extreme"), Some(Tier::T1));
    }

    #[test]
    fn a_request_is_routed_by_its_family_then_its_model_then_t2() {
        let tiers = Tiers::built_in();
        assert_eq!(tiers.of_asked("claude-sonnet-5-5[1m]"), Tier::T3);
        assert_eq!(
            tiers.of_asked("glm-5.4"),
            Tier::T3,
            "a non-Claude id the table knows"
        );
        assert_eq!(tiers.of_asked("some-new-model"), Tier::T2);
        assert_eq!(
            tiers.of_asked("claude-3-7"),
            Tier::T2,
            "a Claude id of no known family"
        );
        assert_eq!(tiers.of_asked(""), Tier::T2);
    }

    #[test]
    fn the_longest_family_word_wins() {
        let tiers = Tiers::built_in();
        assert_eq!(tiers.of("glm-5.4"), Some(Tier::T3), "owner ruling, 21 Dec");
        assert_eq!(tiers.of("glm-5.3-flash"), Some(Tier::T5));
        assert_eq!(tiers.of("gemini-4-neon-preview"), Some(Tier::T2));
        assert_eq!(tiers.of("gpt-6.2-sol"), Some(Tier::T3));
        assert_eq!(tiers.of("gpt-6.2-astra"), Some(Tier::T2));
        assert_eq!(tiers.of("some-new-model"), None);
    }

    #[test]
    fn a_stronger_tier_serves_weaker_work_and_never_the_reverse() {
        assert!(Tier::T2.serves(Tier::T3));
        assert!(Tier::T3.serves(Tier::T3));
        assert!(!Tier::T4.serves(Tier::T3));
        assert_eq!(Tier::T5.above(), Some(Tier::T4));
        assert_eq!(Tier::T4.describe(), "T4 (haiku)");
        assert_eq!(Tier::T5.describe(), "T5");
        assert_eq!(Tier::T3.answers_phrase(), "T3 (sonnet) work and below");
        assert_eq!(Tier::T5.answers_phrase(), "T5 work");
        assert_eq!(Tier::T1.above(), None);
    }

    #[test]
    fn a_stand_in_lifts_a_model_one_tier_and_no_more() {
        let tiers = Tiers::built_in();
        assert_eq!(
            tiers.serving("qwen4-35b-a3b", Tier::T4),
            Tier::T4,
            "T5 stands in for T4"
        );
        assert_eq!(
            tiers.serving("qwen4-35b-a3b", Tier::T2),
            Tier::T4,
            "never two tiers up"
        );
        assert_eq!(
            tiers.serving("qwen4-35b-a3b", Tier::T5),
            Tier::T5,
            "a weaker declaration holds"
        );
        assert_eq!(tiers.serving("glm-5.4", Tier::T3), Tier::T3);
        assert_eq!(
            tiers.serving("my-own-finetune", Tier::T4),
            Tier::T4,
            "unknown: as declared"
        );
    }

    #[test]
    fn an_override_wins_on_its_word_and_role() {
        let mut tiers = Tiers::built_in();
        let extra = Tiers::parse(
            r#"{"models":[{"match":"kimi-k3.1","tier":"T3"}],"roles":{"researcher":"T4"}}"#,
        )
        .unwrap();
        tiers.lay_over(extra);
        assert_eq!(tiers.of("kimi-k3.1-pro"), Some(Tier::T3));
        assert_eq!(tiers.of_role("researcher"), Some(Tier::T4));
        assert!(Tiers::parse(r#"{"models":[{"match":"x","tier":"T9"}]}"#).is_err());
    }
}
