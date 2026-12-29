//! How long the person lets a session wait: for a command that says nothing about it, and for their answer.

use std::time::Duration;

use super::settings::Settings;

/// Of a command, in seconds, where neither the call nor the person says.
const COMMAND: u64 = 120;
/// The most that a call may ask for.
const COMMAND_MOST: u64 = 3600;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Waits {
    command: u64,
    most: u64,
    /// After this long without an answer the session goes on with its own choice; `None` waits for ever.
    pub answer: Option<Duration>,
}

impl Default for Waits {
    fn default() -> Self {
        Self {
            command: COMMAND,
            most: COMMAND_MOST,
            answer: None,
        }
    }
}

impl Waits {
    #[must_use]
    pub fn of(settings: &Settings) -> Self {
        let env = settings.env();
        let seconds = |name: &str| {
            let (_, ms) = env.iter().find(|(known, _)| known == name)?;
            let ms = ms.trim().parse::<u64>().ok().filter(|ms| *ms > 0)?;
            Some(ms.div_ceil(1000))
        };
        let most = seconds("BASH_MAX_TIMEOUT_MS").unwrap_or(COMMAND_MOST);
        let answer = settings.persons("/askUserQuestionTimeout");
        Self {
            command: seconds("BASH_DEFAULT_TIMEOUT_MS")
                .unwrap_or(COMMAND)
                .min(most),
            most,
            answer: answer.and_then(|word| written(word.as_str()?)),
        }
    }

    /// The seconds that a call waits which asks for `asked`.
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        clippy::cast_precision_loss
    )] // clamped
    #[must_use]
    pub fn seconds(&self, asked: Option<f64>) -> u64 {
        let clamped = |seconds: f64| seconds.clamp(1.0, self.most as f64).ceil() as u64;
        asked.map_or(self.command, clamped)
    }
}

/// `60s` or `5m`.
fn written(word: &str) -> Option<Duration> {
    let (number, each) = match word.strip_suffix('m') {
        Some(minutes) => (minutes, 60),
        None => (word.strip_suffix('s')?, 1),
    };
    let count = number.parse::<u64>().ok().filter(|count| *count > 0)?;
    Some(Duration::from_secs(count.checked_mul(each)?))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::super::settings::{Layer, Level};
    use super::*;

    #[test]
    fn a_call_waits_as_long_as_it_says_within_what_the_person_lets_it() {
        assert_eq!(Waits::default().seconds(None), COMMAND);
        assert_eq!(Waits::default().seconds(Some(1e9)), COMMAND_MOST);
        let of = |level: Level| {
            let value = json!({
                "env": {"BASH_DEFAULT_TIMEOUT_MS": "30000", "BASH_MAX_TIMEOUT_MS": 60000},
                "askUserQuestionTimeout": "5m"
            });
            let path = "x".into();
            Waits::of(&Settings {
                layers: vec![Layer { level, path, value }],
                trusted: true,
            })
        };
        let own = of(Level::Person);
        assert_eq!((own.seconds(None), own.seconds(Some(500.0))), (30, 60));
        assert_eq!(own.answer, Some(Duration::from_mins(5)));
        assert_eq!(
            of(Level::Project).answer,
            None,
            "nobody else answers for the person"
        );
        assert_eq!(written("never"), None);
    }
}
