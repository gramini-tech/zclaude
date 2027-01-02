//! The six digits that let a browser in, as an authenticator makes them every 30 seconds
//! ([RFC 6238](https://www.rfc-editor.org/rfc/rfc6238)), and what was done with them. Six digits can be
//! guessed, so few wrong ones are taken and none works twice.

use serde::{Deserialize, Serialize};

use super::bech32::regroup;
use crate::model::cipher;

const STEP_MS: i64 = 30_000;
const DIGITS: usize = 6;
/// So many may be tried before nobody new is let in for a while.
const TRIES: u8 = 5;
const CLOSED_MS: i64 = 24 * 60 * 60 * 1000;
const LETTERS: &[u8; 32] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";

/// What the authenticator has too, and how the trying went.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Code {
    /// As it is typed into an authenticator.
    key: String,
    /// The last of the 30 seconds whose digits let somebody in.
    #[serde(default)]
    used: u64,
    /// How often it was tried since.
    #[serde(default)]
    tried: u8,
    /// Until when nobody new is let in.
    #[serde(default)]
    closed_ms: i64,
}

impl std::fmt::Debug for Code {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Code(.., {}, {})", self.used, self.tried)
    }
}

/// Why digits are not looked at.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Not {
    /// Their time is over, or they were used.
    Now,
    /// Too many were wrong. Until when.
    Closed(i64),
}

/// The 30 seconds that it is at `now_ms`, counted since 1970.
#[must_use]
pub fn step_at(now_ms: i64) -> u64 {
    (now_ms / STEP_MS).unsigned_abs()
}

fn letters_of(key: &[u8]) -> String {
    let groups = regroup(key, 8, 5, true).unwrap_or_default();
    let letters = groups.iter().filter_map(|v| LETTERS.get(usize::from(*v)));
    letters.map(|letter| char::from(*letter)).collect()
}

fn bytes_of(key: &str) -> Option<Vec<u8>> {
    let group = |b: u8| u8::try_from(LETTERS.iter().position(|letter| *letter == b)?).ok();
    let groups: Option<Vec<u8>> = key.bytes().map(group).collect();
    regroup(&groups?, 5, 8, false)
}

impl Code {
    #[must_use]
    pub fn of(key: &str) -> Self {
        Self {
            key: key.to_owned(),
            used: 0,
            tried: 0,
            closed_ms: 0,
        }
    }

    /// A new one. `None`: this system gives no random numbers.
    #[must_use]
    pub fn fresh() -> Option<Self> {
        let key: [u8; 20] = cipher::random().ok()?;
        Some(Self::of(&letters_of(&key)))
    }

    /// What an authenticator takes in, for the fleet called `name`.
    #[must_use]
    pub fn link(&self, name: &str) -> String {
        let name: String = url::form_urlencoded::byte_serialize(name.as_bytes()).collect();
        let name = name.replace('+', "%20");
        format!(
            "otpauth://totp/cdeck:{name}?secret={}&issuer=cdeck",
            self.key
        )
    }

    #[must_use]
    pub fn key(&self) -> &str {
        &self.key
    }

    /// The digits of one step. `None`: the key is none.
    #[must_use]
    pub fn digits(&self, step: u64) -> Option<String> {
        let mac = cipher::mac_1(&bytes_of(&self.key)?, &step.to_be_bytes());
        let from = usize::from(mac.last()? & 0xf);
        let four: [u8; 4] = mac.get(from..from + 4)?.try_into().ok()?;
        let number = (u32::from_be_bytes(four) & 0x7fff_ffff) % 1_000_000;
        Some(format!("{number:0DIGITS$}"))
    }

    /// The step that `typed` are the digits of: that of now, or the one before or after. Where they are of
    /// none, the last step that they could have been of, which is the one to count the try for: the digits
    /// of now may have been used, and a try for those counts as none.
    pub fn near(&self, now_ms: i64, typed: &str) -> Result<u64, u64> {
        let now = step_at(now_ms);
        let is_its = |step: &u64| {
            let digits = self.digits(*step).unwrap_or_default();
            cipher::is_same(digits.as_bytes(), typed.as_bytes())
        };
        let all: Vec<u64> = (now.saturating_sub(1)..=now + 1).filter(is_its).collect();
        all.last().copied().ok_or(now + 1)
    }

    /// Whether `typed` are the digits of now, or of the step before or after.
    #[must_use]
    pub fn is_shown_at(&self, now_ms: i64, typed: &str) -> bool {
        self.near(now_ms, typed).is_ok()
    }

    /// Until when nobody new is let in, if that is so.
    #[must_use]
    pub fn closed_until(&self, now_ms: i64) -> Option<i64> {
        (now_ms < self.closed_ms).then_some(self.closed_ms)
    }

    fn is_open_for(&self, step: u64, now_ms: i64) -> Result<(), Not> {
        let is_near = step_at(now_ms).abs_diff(step) <= 1;
        (is_near && step > self.used).then_some(()).ok_or(Not::Now)
    }

    /// The same once the digits of `step` are about to be tried. That counts as a wrong try until they
    /// turn out right, so whoever breaks off has used one too.
    ///
    /// # Errors
    ///
    /// They are not looked at.
    pub fn tried(&self, step: u64, now_ms: i64) -> Result<Self, Not> {
        if let Some(until) = self.closed_until(now_ms) {
            return Err(Not::Closed(until));
        }
        self.is_open_for(step, now_ms)?;
        let tried = self.tried + 1;
        let is_last = tried >= TRIES;
        Ok(Self {
            tried: if is_last { 0 } else { tried },
            closed_ms: if is_last { now_ms + CLOSED_MS } else { 0 },
            ..self.clone()
        })
    }

    /// The same once the digits of `step` were right.
    ///
    /// # Errors
    ///
    /// Somebody else came in with them.
    pub fn used(&self, step: u64, now_ms: i64) -> Result<Self, Not> {
        self.is_open_for(step, now_ms)?;
        Ok(Self {
            used: step,
            ..self.opened()
        })
    }

    /// The same, open to new browsers again.
    #[must_use]
    pub fn opened(&self) -> Self {
        Self {
            tried: 0,
            closed_ms: 0,
            ..self.clone()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The key of the RFC's own examples.
    fn of_the_rfc() -> Code {
        Code::of(&letters_of(b"12345678901234567890"))
    }

    #[test]
    fn the_digits_are_those_of_the_rfc() {
        let code = of_the_rfc();
        assert_eq!(code.key(), "GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ");
        let shown = [
            (59, "287082"),
            (1_111_111_109, "081804"),
            (1_111_111_111, "050471"),
            (1_234_567_890, "005924"),
            (2_000_000_000, "279037"),
            (20_000_000_000, "353130"),
        ];
        for (seconds, digits) in shown {
            let step = step_at(seconds * 1000);
            assert_eq!(code.digits(step).as_deref(), Some(digits), "{seconds}");
        }
        assert_eq!(Code::of("no key").digits(1), None);
        let link = code.link("my fleet");
        assert!(
            link.starts_with("otpauth://totp/cdeck:my%20fleet?secret=GEZD"),
            "{link}"
        );
    }

    #[test]
    fn digits_work_once_and_only_around_their_time() {
        let code = of_the_rfc();
        let now = 1_000 * STEP_MS;
        assert!(code.is_shown_at(now, &code.digits(999).unwrap()));
        assert!(!code.is_shown_at(now, &code.digits(998).unwrap()));
        let tries = [998, 999, 1000, 1001, 1002].map(|step| code.tried(step, now).is_ok());
        assert_eq!(tries, [false, true, true, true, false]);
        let used = code.used(1000, now).unwrap();
        assert_eq!(
            used.tried(1000, now),
            Err(Not::Now),
            "the same digits again"
        );
        assert_eq!(used.tried(999, now), Err(Not::Now), "older ones");
        assert_eq!(used.used(1000, now), Err(Not::Now), "two at once");
        assert!(used.tried(1001, now).is_ok());
    }

    #[test]
    fn the_fifth_wrong_one_closes_it_for_a_day_and_a_right_one_opens_it() {
        let now = 1_000 * STEP_MS;
        let tries = |mut code: Code, count: u8| {
            for _ in 0..count {
                code = code.tried(1000, now).unwrap();
            }
            code
        };
        let four = tries(of_the_rfc(), 4);
        assert_eq!(four.closed_until(now), None);
        let five = tries(four, 1);
        assert_eq!(five.tried(1001, now), Err(Not::Closed(now + CLOSED_MS)));
        assert_eq!(five.opened().closed_until(now), None);
        let after = now + CLOSED_MS;
        assert!(five.tried(step_at(after), after).is_ok());
        // The fifth may still be right.
        let right = five.used(1000, now).unwrap();
        assert_eq!(tries(right, 0).closed_until(now), None);
    }
}
