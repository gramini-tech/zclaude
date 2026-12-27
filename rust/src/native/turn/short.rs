//! What a turn that would end falls short of, by what its log shows.

use super::{Loop, Mind};
use crate::model::paths::Home;
use crate::native::cancel::Cancel;
use crate::native::gate::hooks;
use crate::native::opinion::checks::Note;
use crate::native::opinion::{Work, checks, claims, clean, kept};
use crate::native::team;
use crate::session::account;
use crate::session::event::Body;
use crate::session::ids::SessionId;
use crate::session::log::LogError;

/// What a rule told, what is to be answered, and the message with the commands for whoever compares
/// them.
type Seen = (Vec<Body>, Vec<Note>, Option<serde_json::Value>);

fn looked_at(work: &Work<'_>, message: &str, home: &Home) -> Seen {
    let has_changed = |child: &SessionId| team::has_changed(home, child);
    let open = [
        checks::unsaid(work, message, has_changed),
        clean::at_the_end(work),
    ];
    let request = claims::request(work, message);
    (checks::red_behind(work), open.concat(), request)
}

impl Loop {
    /// Whether what the log shows sends the model back to work.
    pub(super) async fn is_sent_back(
        &self,
        words: &str,
        mind: &mut Mind,
        cancel: &Cancel,
    ) -> Result<bool, LogError> {
        let is_back = self.is_not_done(&mut mind.check).await?
            || (mind.once.insert("short") && self.is_short_of(words, cancel).await?)
            || self.is_short_of_goal(cancel).await?
            || (mind.once.insert("kept") && self.is_outside_git().await?);
        if !is_back {
            self.leaves().await?;
        }
        Ok(is_back)
    }

    /// Look once a turn at what the final message claims beyond the commands, and at what it
    /// leaves open without a word; whether the model was told something to answer.
    async fn is_short_of(&self, message: &str, cancel: &Cancel) -> Result<bool, LogError> {
        let (said, home) = (message.to_owned(), self.journal.home().clone());
        let look = move |work: &Work<'_>| looked_at(work, &said, &home);
        let looked = self.cx.blocking(|cx| cx.past.judge(cx, look)).await;
        let Some((red, open, request)) = looked else {
            return Ok(false);
        };
        for body in red {
            self.journal.append(body)?;
        }
        let mut notes = open;
        if let Some(request) = request {
            let asker = self.drive.asker();
            notes.extend(claims::check(asker, &request, claims::LIMIT, cancel).await);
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
        for body in listed.await.unwrap_or_default() {
            self.journal.append(body)?;
        }
        if let Some(text) = self.outside_git(kept::left).await {
            self.tell(kept::KEY, &text)?;
        }
        Ok(())
    }
}
