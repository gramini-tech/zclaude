//! Model capability tiers, T1 (best in class) to T5: the routing vocabulary, in place of
//! Claude's family names. The table is static and hand-maintained (`assets/tiers.json`,
//! compiled in; `~/.zclaude/tiers.json` overrides or adds rows), built from public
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

use std::path::Path;

use serde_json::Value;

use crate::model::paths::Home;

const BUILT_IN: &str = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/assets/tiers.json"));

/// A capability tier. Declared best first, so `T1 < T2`: a smaller tier is a stronger model.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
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
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tiers {
    rows: Vec<Row>,
    roles: Vec<(String, Tier)>,
}

impl Tiers {
    /// The built-in table with `~/.zclaude/tiers.json` laid over it (its rows win on the same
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
        let mut rows = Vec::new();
        for row in value
            .get("models")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let word = row
                .get("match")
                .and_then(Value::as_str)
                .map(str::to_ascii_lowercase)
                .filter(|w| !w.trim().is_empty())
                .ok_or_else(|| format!("a row has no match word: {row}"))?;
            let tier = row
                .get("tier")
                .and_then(Value::as_str)
                .and_then(Tier::parse)
                .ok_or_else(|| format!("{word}: no tier T1 to T5"))?;
            rows.push(Row {
                provider: row
                    .get("provider")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned(),
                word,
                tier,
                anchor: row.get("anchor").and_then(Value::as_bool) == Some(true),
            });
        }
        let mut roles = Vec::new();
        for (role, tier) in value
            .get("roles")
            .and_then(Value::as_object)
            .into_iter()
            .flatten()
        {
            let tier = tier
                .as_str()
                .and_then(Tier::parse)
                .ok_or_else(|| format!("role {role}: no tier T1 to T5"))?;
            roles.push((role.to_ascii_lowercase(), tier));
        }
        let mut tiers = Self { rows, roles };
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
    fn the_longest_family_word_wins() {
        let tiers = Tiers::built_in();
        assert_eq!(tiers.of("glm-5.4"), Some(Tier::T4));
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
        assert_eq!(Tier::T1.above(), None);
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
