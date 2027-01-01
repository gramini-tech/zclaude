//! What failed or stands still in the fleet and belongs to no conversation, for the channel of that:
//! a login that has ended, a machine that is always on and does not answer, a browser that was let in.
//! The machine that leads looks; what it says has an id made of what it is about, so nothing is said
//! twice, also not by the next one that leads.

use std::sync::Arc;
use std::time::Duration;

use crate::agui::event::Role;
use crate::fleet::entries::{Entries, Kind, Login};
use crate::inbox::channels::Channel;
use crate::inbox::post::{By, Post, PostId, What};
use crate::inbox::scribe::message;
use crate::link::{Links, roster};
use crate::model::pool;
use crate::model::time::now_ms;
use crate::session::block::Block;

/// How often it looks, beside whenever the store has changed.
const LOOK: Duration = Duration::from_secs(60);
/// So long a machine may be away for an update or a restart.
const AWAY_MS: i64 = 10 * 60_000;
/// What began longer ago is no news.
const NEWS_MS: i64 = 24 * 3_600_000;

/// Something that stands still.
#[derive(Debug, PartialEq, Eq)]
struct Trouble {
    id: String,
    at_ms: i64,
    say: String,
}

impl Trouble {
    fn post(self) -> Post {
        let id = PostId(self.id);
        let message = message(&id, Role::System, &[Block::text(self.say)]);
        let at_ms = self.at_ms.unsigned_abs();
        let what = What::Message { message };
        Post::new(id, Channel::Trouble.room(), at_ms, By::Harness, what)
    }
}

fn ended(entries: &Entries) -> impl Iterator<Item = Trouble> {
    entries.all::<Login>(Kind::Login).filter_map(|(name, login)| {
        let why = login.ended?;
        Some(Trouble {
            id: format!("ended-{name}-{}-{}", login.sign_in, login.renewed),
            at_ms: login.from_ms,
            say: format!("The sign-in of the account {name} has ended: {why} Sign in again with `cdeck account login {name}`."),
        })
    })
}

fn let_in(entries: &Entries, now: i64) -> impl Iterator<Item = Trouble> {
    entries.browsers(now).into_iter().map(|(key, browser)| {
        let key: String = key.chars().take(12).collect();
        Trouble {
            id: format!("browser-{key}-{}", browser.since_ms),
            at_ms: browser.since_ms,
            say: format!(
                "{} was let in. If that was not you, remove it: `cdeck fleet browsers remove`.",
                browser.called
            ),
        }
    })
}

/// The machines that are always on, and are away for too long.
fn away(all: &[roster::Machine], now: i64) -> impl Iterator<Item = Trouble> {
    let away = all.iter().filter(|one| !one.up && one.is.always_on);
    away.filter_map(move |one| {
        let seen = one.seen_ms?;
        (now - seen >= AWAY_MS).then(|| Trouble {
            id: format!("away-{}-{seen}", one.id),
            at_ms: seen,
            say: format!(
                "{} does not answer, and is meant to be always on.",
                one.label
            ),
        })
    })
}

/// All that began within the last day.
fn found(entries: &Entries, machines: &[roster::Machine], now: i64) -> Vec<Trouble> {
    let all = ended(entries).chain(let_in(entries, now));
    let all = all.chain(away(machines, now));
    all.filter(|one| now - one.at_ms < NEWS_MS).collect()
}

impl Links {
    pub(super) async fn reports_trouble(self: Arc<Self>) {
        let mut renewed = self.renewed.subscribe();
        loop {
            self.reports().await;
            tokio::select! {
                () = tokio::time::sleep(LOOK) => {}
                changed = renewed.changed() => if changed.is_err() { return },
            }
        }
    }

    async fn reports(&self) {
        let Some((chat, kept)) = self.inbox().zip(self.kept()).filter(|_| self.leads()) else {
            return;
        };
        let machines = roster::of(&self.machines());
        let found = found(&kept.held.entries, &machines, now_ms());
        let posts: Vec<Post> = found.into_iter().map(Trouble::post).collect();
        if let Err(error) = pool::blocking(move || chat.post(posts)).await {
            tracing::error!(%error, "what stands still could not be written down");
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_machine_that_should_be_on_is_named_once_it_is_away_for_long() {
        let row = |id: &str, up: bool, always_on: bool, seen_ms: i64| json!({ "id": id, "label": id, "up": up, "seen_ms": seen_ms, "is": { "always_on": always_on } });
        let now = NEWS_MS * 2;
        let all = json!({ "machines": [
            row("den", true, true, now),
            row("lab", false, true, now - AWAY_MS),
            row("hall", false, true, now - AWAY_MS + 1),
            row("laptop", false, false, now - AWAY_MS),
            row("attic", false, true, now - NEWS_MS),
        ] });
        let found = found(&Entries::default(), &roster::of(&all), now);
        let named: Vec<&str> = found.iter().map(|one| one.say.as_str()).collect();
        assert_eq!(
            named,
            ["lab does not answer, and is meant to be always on."]
        );
    }
}
