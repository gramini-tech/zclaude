//! What hooks say, and what of it counts.

use serde_json::{Map, Value};

use super::moment::TELL_PLAINLY;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Decision {
    Allow,
    Ask,
    Deny,
}

/// What the hooks of one moment say together: the strictest decision, and everything else.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Heard {
    pub decision: Option<Decision>,
    /// Of that decision.
    pub reason: String,
    /// The input a hook wants instead.
    pub updated: Option<Value>,
    /// For the model.
    pub context: Vec<String>,
    /// For the person.
    pub notes: Vec<String>,
    /// The turn is to end, for this reason.
    pub halt: Option<String>,
    /// What else they say that belongs to this moment alone, by Claude Code's names.
    own: Map<String, Value>,
}

impl Heard {
    pub(super) fn decide(&mut self, decision: Decision, reason: &str) {
        if self.decision.is_none_or(|d| d < decision) {
            self.decision = Some(decision);
            reason.trim().clone_into(&mut self.reason);
        }
    }

    pub(super) fn refused(reason: &str) -> Self {
        let mut heard = Self::default();
        heard.decide(Decision::Deny, reason);
        heard
    }

    pub(super) fn join(&mut self, other: Self) {
        if let Some(decision) = other.decision {
            self.decide(decision, &other.reason);
        }
        self.updated = other.updated.or(self.updated.take());
        self.context.extend(other.context);
        self.notes.extend(other.notes);
        self.halt = self.halt.take().or(other.halt);
        self.own.extend(other.own);
    }

    #[must_use]
    pub fn denies(&self) -> bool {
        self.decision == Some(Decision::Deny)
    }

    /// What they say under this name for the moment.
    #[must_use]
    pub fn own(&self, name: &str) -> Option<&Value> {
        self.own.get(name)
    }

    #[must_use]
    pub fn word(&self, name: &str) -> Option<&str> {
        let word = self.own(name)?.as_str()?.trim();
        (!word.is_empty()).then_some(word)
    }
}

impl Heard {
    /// What a hook that ended well printed.
    pub(super) fn said(event: &str, text: &str) -> Self {
        let text = text.trim();
        let value = serde_json::from_str(text).ok().filter(Value::is_object);
        value.map_or_else(|| Self::plain(event, text), |value| Self::of(&value))
    }

    /// Plain words are for the model at some moments, and for nobody at the others.
    fn plain(event: &str, text: &str) -> Self {
        Self {
            context: told_plainly(event, text).into_iter().collect(),
            ..Self::default()
        }
    }

    fn of(value: &Value) -> Self {
        decisions(value).fold(Self::beside(value), |mut heard, (decision, reason)| {
            heard.decide(decision, reason);
            heard
        })
    }

    /// All but the decision.
    fn beside(value: &Value) -> Self {
        let word = |pointer: &str| value.pointer(pointer).and_then(Value::as_str);
        let own = value.pointer("/hookSpecificOutput");
        let updated = own.and_then(|own| own.get("updatedInput"));
        let context = word("/hookSpecificOutput/additionalContext").map(str::trim);
        Self {
            updated: updated.filter(|v| v.is_object()).cloned(),
            context: context
                .filter(|c| !c.is_empty())
                .map(str::to_owned)
                .into_iter()
                .collect(),
            notes: word("/systemMessage")
                .map(str::to_owned)
                .into_iter()
                .collect(),
            halt: halt_in(value),
            own: own.and_then(Value::as_object).cloned().unwrap_or_default(),
            ..Self::default()
        }
    }
}

fn told_plainly(event: &str, text: &str) -> Option<String> {
    (TELL_PLAINLY.contains(&event) && !text.is_empty()).then(|| text.to_owned())
}

/// Why the turn is to end, where it is.
fn halt_in(value: &Value) -> Option<String> {
    let goes_on = value.get("continue")?.as_bool()?;
    let why = value.get("stopReason").and_then(Value::as_str);
    (!goes_on).then(|| why.unwrap_or("it gave no reason").to_owned())
}

/// The decisions in what a hook printed, wherever Claude Code has a place for one.
fn decisions(value: &Value) -> impl Iterator<Item = (Decision, &str)> {
    let word = |pointer: &str| value.pointer(pointer).and_then(Value::as_str);
    let of = |at: &str, reason: &str| {
        let decision = match word(at)? {
            "block" | "deny" => Decision::Deny,
            "approve" | "allow" => Decision::Allow,
            "ask" => Decision::Ask,
            _ => return None,
        };
        Some((decision, word(reason).unwrap_or_default()))
    };
    let behaves = of(
        "/hookSpecificOutput/decision/behavior",
        "/hookSpecificOutput/decision/message",
    );
    // One that allows something else than what is asked for allows nothing.
    let has_other = value.pointer("/hookSpecificOutput/decision/updatedInput");
    let behaves = behaves.filter(|(d, _)| *d != Decision::Allow || has_other.is_none());
    let all = [
        of("/decision", "/reason"),
        of(
            "/hookSpecificOutput/permissionDecision",
            "/hookSpecificOutput/permissionDecisionReason",
        ),
        behaves,
    ];
    all.into_iter().flatten()
}
