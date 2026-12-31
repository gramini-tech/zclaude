//! How long a window and a reply may get, as the settings say.

use super::Settings;

impl Settings {
    /// How long a reply may be, when the person has said so.
    #[must_use]
    pub fn reply(&self) -> Option<u64> {
        let (_, said) = self
            .env()
            .into_iter()
            .find(|(name, _)| name == "CLAUDE_CODE_MAX_OUTPUT_TOKENS")?;
        said.trim().parse().ok().filter(|n| *n > 0)
    }

    /// Where a window of `model` is to be rolled, when the person has said so.
    #[must_use]
    pub fn compact_at(&self, model: &str) -> Option<u64> {
        let of_model = self
            .table("/modelSettings")
            .into_iter()
            .find_map(|(name, v)| {
                is_model(model, &name).then(|| v.get("autoCompactWindow")?.as_u64())?
            });
        of_model.or_else(|| self.get("/autoCompactWindow")?.as_u64())
    }
}

/// Whether `id` is the model `name`, perhaps with a date or a qualifier in brackets. A longer
/// version is another model.
fn is_model(id: &str, name: &str) -> bool {
    let rest = id.strip_prefix(name);
    let is_date = |rest: &str| {
        let date = rest.strip_prefix('-').unwrap_or_default();
        date.len() == 8 && date.bytes().all(|b| b.is_ascii_digit())
    };
    rest.is_some_and(|rest| rest.is_empty() || rest.starts_with('[') || is_date(rest))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_longer_version_is_another_model() {
        let name = "claude-opus-5";
        for id in [name, "claude-opus-5-20260801", "claude-opus-5[1m]"] {
            assert!(is_model(id, name), "{id}");
        }
        for id in ["claude-opus-5-6", "claude-opus-55", "claude-sonnet-5"] {
            assert!(!is_model(id, name), "{id}");
        }
    }
}
