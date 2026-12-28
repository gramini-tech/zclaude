//! What a turn that would end falls short of, by what its log shows.

use super::list::written;
use super::{Loop, Mind};
use crate::model::paths::Home;
use crate::native::cancel::Cancel;
use crate::native::gate::hooks;
use crate::native::opinion::checks::Note;
use crate::native::opinion::{Work, checks, claims, clean, kept};
use crate::native::team;
use crate::session::account;
use crate::session::event::Author;
use crate::session::ids::SessionId;
use crate::session::list::{Added, Changed, Hold, List, ListChange};
use crate::session::log::LogError;

/// What the end of a turn shows.
struct Seen {
    /// What is to be answered.
    open: Vec<Note>,
    /// The checks whose last run failed.
    red: Vec<String>,
    /// The message with the commands, for whoever compares them.
    request: Option<serde_json::Value>,
}

fn looked_at(work: &Work<'_>, message: &str, home: &Home) -> Seen {
    let has_changed = |child: &SessionId| team::has_changed(home, child);
    let open = [
        checks::unsaid(work, message, has_changed),
        clean::at_the_end(work),
    ];
    let red = checks::left_failing(work);
    Seen {
        open: open.concat(),
        request: claims::request(work, message, &red),
        red,
    }
}

impl Loop {
    /// Whether what the log shows sends the model back to work.
    pub(super) async fn is_sent_back(
        &mut self,
        words: &str,
        mind: &mut Mind,
        cancel: &Cancel,
    ) -> Result<bool, LogError> {
        let is_back = self.judges()?
            || self.is_not_done(&mut mind.track).await?
            || (!self.cx.past.is_off() && self.leaves_open(words, mind).await?)
            || self.falls_short(words, mind, cancel).await?;
        self.goes_on_or_leaves(is_back, words).await?;
        Ok(is_back)
    }

    async fn goes_on_or_leaves(&mut self, goes_on: bool, words: &str) -> Result<(), LogError> {
        if goes_on {
            return self.takes_over();
        }
        self.says_how_far(words)?;
        self.leaves().await
    }

    async fn falls_short(
        &mut self,
        words: &str,
        mind: &mut Mind,
        cancel: &Cancel,
    ) -> Result<bool, LogError> {
        Ok(
            (mind.once.insert("short") && self.is_short_of(words, cancel).await?)
                || self.is_short_of_goal(cancel).await?
                || (mind.once.insert("kept") && self.is_outside_git().await?),
        )
    }

    /// What the list says at the end of a turn: what is ready, and what only this session can decide.
    pub(super) async fn is_open_still(
        &self,
        words: &str,
        mind: &mut Mind,
    ) -> Result<bool, LogError> {
        self.answers().await?;
        self.speaks_for(words, &mut mind.track);
        if self.has_more(&mut mind.track).await? {
            return Ok(true);
        }
        self.is_answered(words, &mind.track)?;
        self.decides().await
    }

    /// Look once a turn at what the final message claims beyond the commands, and at what it
    /// leaves open without a word; whether the model was told something to answer.
    async fn is_short_of(&self, message: &str, cancel: &Cancel) -> Result<bool, LogError> {
        let (said, home) = (message.to_owned(), self.journal.home().clone());
        let look = move |work: &Work<'_>| looked_at(work, &said, &home);
        let looked = self.cx.blocking(|cx| cx.past.judge(cx, look)).await;
        let Some(Seen { open, red, request }) = looked else {
            return Ok(false);
        };
        let mut notes = open;
        // Where commands have shown all of it, no model is asked, and the turn ends at once.
        let is_shown = red.is_empty() && self.journal.list(List::is_proven);
        if let Some(request) = request.filter(|_| !is_shown) {
            let asker = self.drive.asker();
            let found = claims::check(asker, &request, claims::LIMIT, cancel).await;
            notes.extend(claims::note(
                &found.unwrap_or_else(|| claims::left_out(&red)),
            ));
        }
        for note in &notes {
            self.journal.append(note.told())?;
        }
        if !notes.is_empty() {
            self.tell(account::KEY, account::KEPT)?;
        }
        Ok(!notes.is_empty() && !cancel.is_cancelled())
    }

    /// Whether the model was told to bring into git what the project wants there.
    async fn is_outside_git(&self) -> Result<bool, LogError> {
        let missing = self.outside_git(kept::missing).await;
        if let Some(text) = &missing {
            self.tell(kept::KEY, text)?;
            self.tell(account::KEY, account::KEPT)?;
        }
        Ok(missing.is_some())
    }

    /// A child leaves git to the session that started it.
    async fn outside_git(&self, look: fn(&Work<'_>) -> Option<String>) -> Option<String> {
        let is_child = self.journal.opened().parent.is_some();
        if is_child || self.cx.gate.laws().hooks.run_a(kept::GUARD, hooks::STOP) {
            return None;
        }
        let looked = self.cx.blocking(move |cx| cx.past.judge(cx, look));
        looked.await.flatten()
    }

    /// What the model was told of and left as it is goes on the list, where the person sees it.
    async fn leaves(&self) -> Result<(), LogError> {
        let listed = self.cx.blocking(|cx| cx.past.judge(cx, clean::left));
        let added = listed.await.flatten();
        added.map_or(Ok(()), |added| self.leaves_to_the_person(added))?;
        let text = self.outside_git(kept::left).await;
        text.map_or(Ok(()), |text| self.tell(kept::KEY, &text))
    }

    fn leaves_to_the_person(&self, added: Added) -> Result<(), LogError> {
        let by = || Some(Author::Harness);
        let item = self.journal.put(added, by());
        // Nobody is sent back to it.
        let hold = Changed {
            hold: Some(Hold {
                why: "left for the user to decide".to_owned(),
                until_ms: None,
            }),
            ..Changed::default()
        };
        written(item.and_then(|item| self.journal.say_of(&item, ListChange::Set(hold), by())))
    }
}
