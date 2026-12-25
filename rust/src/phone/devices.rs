//! The phones and browsers that are signed in to stay. Each came in once with a code that the
//! command line showed, and holds a cookie from then on; of the cookie only a digest is kept.
//! What each is to be told, and where, is kept beside it. One file, written by the daemon alone.

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard, PoisonError};

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};

use super::push::Address;
use crate::model::p256::Signer;
use crate::model::paths::Home;
use crate::model::store;

/// Long enough to add the page to a phone's home screen and type it there.
pub const CODE_MS: u64 = 10 * 60 * 1000;
/// A device that was not seen for so long signs in again.
pub const STAYS_MS: u64 = 90 * DAY_MS;
const DAY_MS: u64 = 24 * 60 * 60 * 1000;
/// How often the last sign of a device is written down.
const SEEN_EVERY_MS: u64 = 60 * 60 * 1000;
/// Wrong codes, from anybody, until the open ones are void.
const WRONG_MAX: u32 = 20;
/// Without what looks alike when it is read from one screen and typed on another.
const LETTERS: &[u8; 32] = b"23456789abcdefghjkmnpqrstuvwxyz9";
const CODE_LEN: usize = 8;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Device {
    pub name: String,
    /// The digest of its cookie.
    secret: String,
    pub added_ms: u64,
    pub seen_ms: u64,
    /// Where its browser is told something, once it was asked to.
    #[serde(default)]
    push: Option<Address>,
    /// Whether it also hears of teams that finished and stand still.
    #[serde(default)]
    finished: bool,
    /// Why the last notice did not arrive.
    #[serde(default)]
    fault: Option<String>,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct Kept {
    /// The address with `https` that leads to this daemon, such as `https://studio.example.ts.net`.
    front: Option<String>,
    /// The number of the key that notices are signed with.
    key: Option<String>,
    devices: Vec<Device>,
    /// What was told and is still so.
    told: BTreeSet<String>,
}

#[derive(Default)]
struct Codes {
    open: Vec<(String, u64)>,
    wrong: u32,
}

/// Where one device is told, and what.
#[derive(Debug, Clone)]
pub struct Told {
    pub name: String,
    pub at: Address,
    pub finished: bool,
}

/// What a browser holds once it is signed in.
#[derive(Debug, Clone)]
pub struct Entered {
    pub id: String,
    pub csrf: String,
}

#[derive(Default)]
pub struct Devices {
    /// None in tests of the plane alone: nothing is kept then.
    file: Option<PathBuf>,
    kept: Mutex<Kept>,
    codes: Mutex<Codes>,
    /// A device was added, changed or removed.
    pub changed: tokio::sync::Notify,
}

fn held<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn digest(of: &str, text: &str) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(format!("{of}:{text}")))
}

/// What the page of the device with cookie `id` repeats with each write. It follows from the
/// cookie, which no script can read, so nothing more is kept.
fn csrf(id: &str) -> String {
    digest("csrf", id)
}

fn random<const N: usize>() -> std::io::Result<[u8; N]> {
    let mut bytes = [0u8; N];
    getrandom::fill(&mut bytes).map_err(std::io::Error::other)?;
    Ok(bytes)
}

/// What a browser says it runs on, in a word.
fn kind_of(agent: &str) -> &'static str {
    [
        ("iPhone", "iPhone"),
        ("iPad", "iPad"),
        ("Android", "Android"),
        ("CrOS", "Chromebook"),
        ("Windows", "Windows"),
        ("Macintosh", "Mac"),
        ("Linux", "Linux"),
    ]
    .iter()
    .find(|(word, _)| agent.contains(word))
    .map_or("Browser", |(_, name)| name)
}

impl Devices {
    /// Those of `home`.
    #[must_use]
    pub fn of(home: &Home) -> Self {
        Self::at(home.root().join("devices.json"))
    }

    fn at(file: PathBuf) -> Self {
        let kept = match store::read_json(&file) {
            store::Read::Missing => Kept::default(),
            store::Read::Json(value) => serde_json::from_value(value).unwrap_or_else(|error| {
                tracing::warn!(%error, "the signed-in devices could not be read: they sign in again");
                Kept::default()
            }),
            store::Read::Unreadable(why) => {
                tracing::warn!(why, "the signed-in devices could not be read: they sign in again");
                Kept::default()
            }
        };
        Self {
            file: Some(file),
            kept: Mutex::new(kept),
            ..Self::default()
        }
    }

    /// Change what is kept, on disk first: what could not be written is not so.
    fn change<T>(&self, change: impl FnOnce(&mut Kept) -> T) -> std::io::Result<T> {
        let mut kept = held(&self.kept);
        let mut next = Kept {
            front: kept.front.clone(),
            key: kept.key.clone(),
            devices: kept.devices.clone(),
            told: kept.told.clone(),
        };
        let done = change(&mut next);
        if let Some(file) = &self.file {
            store::write_json_atomic(file, &next, 0o600)?;
        }
        *kept = next;
        Ok(done)
    }

    #[must_use]
    pub fn front(&self) -> Option<String> {
        held(&self.kept).front.clone()
    }

    /// Whether a request that names `host` came through the address with `https`.
    #[must_use]
    pub fn is_front(&self, host: &str) -> bool {
        held(&self.kept)
            .front
            .as_deref()
            .and_then(|front| front.strip_prefix("https://"))
            .is_some_and(|name| name.eq_ignore_ascii_case(host))
    }

    pub fn set_front(&self, front: Option<String>) -> std::io::Result<()> {
        self.change(|kept| kept.front = front)
    }

    /// A code for one device.
    pub fn code(&self, now: u64) -> std::io::Result<String> {
        let code: String = random::<CODE_LEN>()?
            .iter()
            .filter_map(|byte| LETTERS.get(usize::from(byte % 32)))
            .map(|letter| char::from(*letter))
            .collect();
        let mut codes = held(&self.codes);
        codes.open.retain(|(_, until)| *until > now);
        codes.wrong = 0;
        codes.open.push((code.clone(), now + CODE_MS));
        Ok(code)
    }

    /// Sign the browser that calls itself `agent` in with a code. `None`: the code is not good.
    pub fn enter(&self, typed: &str, agent: &str, now: u64) -> std::io::Result<Option<Entered>> {
        let typed: String = typed
            .chars()
            .filter(char::is_ascii_alphanumeric)
            .map(|letter| letter.to_ascii_lowercase())
            .collect();
        {
            let mut codes = held(&self.codes);
            codes.open.retain(|(_, until)| *until > now);
            let found = codes
                .open
                .iter()
                .position(|(code, _)| crate::router::control::same(code, &typed));
            let Some(at) = found else {
                codes.wrong += 1;
                if codes.wrong >= WRONG_MAX {
                    codes.open.clear();
                }
                return Ok(None);
            };
            codes.open.remove(at);
        }
        self.add(agent, now).map(|(entered, _)| Some(entered))
    }

    /// Sign a browser in to stay: what it holds, and what it is called.
    pub fn add(&self, agent: &str, now: u64) -> std::io::Result<(Entered, String)> {
        let id = URL_SAFE_NO_PAD.encode(random::<32>()?);
        let kind = kind_of(agent);
        let name = self.change(|kept| {
            kept.devices.retain(|one| one.seen_ms + STAYS_MS > now);
            let is_free = |name: &String| kept.devices.iter().all(|one| one.name != *name);
            // One more name than there are devices: one of them is free.
            let name = (1..=kept.devices.len() + 1)
                .map(|n| match n {
                    1 => kind.to_owned(),
                    n => format!("{kind} {n}"),
                })
                .find(is_free)
                .unwrap_or_default();
            kept.devices.push(Device {
                name: name.clone(),
                secret: digest("device", &id),
                added_ms: now,
                seen_ms: now,
                push: None,
                finished: false,
                fault: None,
            });
            name
        })?;
        let csrf = csrf(&id);
        Ok((Entered { id, csrf }, name))
    }

    /// The name of the device with cookie `id` and what its page repeats with a write.
    #[must_use]
    pub fn known(&self, id: &str, now: u64) -> Option<(String, String)> {
        let secret = digest("device", id);
        let (name, is_old) = {
            let kept = held(&self.kept);
            let one = kept
                .devices
                .iter()
                .find(|one| one.secret == secret && one.seen_ms + STAYS_MS > now)?;
            (one.name.clone(), one.seen_ms + SEEN_EVERY_MS < now)
        };
        if is_old {
            let seen = self.on(&name, |one| one.seen_ms = now);
            if let Err(error) = seen {
                tracing::warn!(%error, "a device's last sign could not be written");
            }
        }
        Some((name, csrf(id)))
    }

    /// Change one device. Whether there is one.
    fn on(&self, name: &str, change: impl FnOnce(&mut Device)) -> std::io::Result<bool> {
        self.change(
            |kept| match kept.devices.iter_mut().find(|one| one.name == name) {
                Some(one) => {
                    change(one);
                    true
                }
                None => false,
            },
        )
    }

    /// Tell `name` at `push` from now on, or no more.
    pub fn tell(&self, name: &str, push: Option<Address>, finished: bool) -> std::io::Result<bool> {
        let is_there = self.on(name, |one| {
            one.push = push;
            one.finished = finished;
            one.fault = None;
        })?;
        self.changed.notify_one();
        Ok(is_there)
    }

    /// How the last notice to `name` went: `Err` says why it did not arrive.
    pub fn arrived(&self, name: &str, went: Result<(), String>) {
        let was = held(&self.kept)
            .devices
            .iter()
            .find(|one| one.name == name)
            .and_then(|one| one.fault.clone());
        let is = went.err();
        if was != is
            && let Err(error) = self.on(name, |one| one.fault = is)
        {
            tracing::warn!(%error, "how a notice went could not be written");
        }
    }

    /// Sign one device out, or all of them. How many there were.
    pub fn remove(&self, name: Option<&str>) -> std::io::Result<usize> {
        let gone = self.change(|kept| {
            let before = kept.devices.len();
            kept.devices
                .retain(|one| name.is_some_and(|name| !one.name.eq_ignore_ascii_case(name)));
            before - kept.devices.len()
        })?;
        self.changed.notify_one();
        Ok(gone)
    }

    /// Who is to be told.
    #[must_use]
    pub fn told_at(&self) -> Vec<Told> {
        held(&self.kept)
            .devices
            .iter()
            .filter_map(|one| {
                Some(Told {
                    name: one.name.clone(),
                    at: one.push.clone()?,
                    finished: one.finished,
                })
            })
            .collect()
    }

    /// What was told and is still so.
    #[must_use]
    pub fn told(&self) -> BTreeSet<String> {
        held(&self.kept).told.clone()
    }

    pub fn set_told(&self, told: BTreeSet<String>) -> std::io::Result<()> {
        if self.told() == told {
            return Ok(());
        }
        self.change(|kept| kept.told = told)
    }

    /// The key that notices are signed with, made when it is first needed.
    pub fn signer(&self) -> std::io::Result<Signer> {
        let kept = held(&self.kept).key.clone();
        let kept = kept
            .and_then(|key| URL_SAFE_NO_PAD.decode(key).ok())
            .and_then(|key| Signer::of(&key));
        if let Some(signer) = kept {
            return Ok(signer);
        }
        let (scalar, signer) =
            Signer::new().ok_or_else(|| std::io::Error::other("no key could be made"))?;
        self.change(|kept| kept.key = Some(URL_SAFE_NO_PAD.encode(scalar)))?;
        Ok(signer)
    }

    /// The list for a surface; `me` is the device that asks. No address and no secret is in it.
    #[must_use]
    pub fn list(&self, me: Option<&str>) -> Value {
        let kept = held(&self.kept);
        let devices: Vec<Value> = kept
            .devices
            .iter()
            .map(|one| {
                json!({
                    "name": one.name, "me": me == Some(one.name.as_str()),
                    "added_ms": one.added_ms, "seen_ms": one.seen_ms,
                    "notices": one.push.is_some(), "finished": one.finished, "fault": one.fault,
                })
            })
            .collect();
        json!({ "front": kept.front, "devices": devices })
    }
}

#[cfg(test)]
#[path = "devices_tests.rs"]
mod tests;
