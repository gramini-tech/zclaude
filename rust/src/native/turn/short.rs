//! What a turn that would end falls short of, by what its log shows.

use super::Loop;
use crate::native::cancel::Cancel;
use crate::native::opinion::{checks, claims, clean};
use crate::native::team;
use crate::session::account;
use crate::session::ids::SessionId;
use crate::session::log::LogError;

impl Loop {
    /// Look once a turn at what the final message claims beyond the commands, and at what it
    /// leaves open without a word; whether the model was told something to answer.
    pub(super) async fn is_short_of(
        &self,
        message: &str,
        cancel: &Cancel,
    ) -> Result<bool, LogError> {
        let looked = self.cx.past.judge(&self.cx, |work| {
            let home = self.journal.home();
            let has_changed = |child: &SessionId| team::has_changed(home, child);
            (
                checks::red_behind(work),
                [
                    checks::unsaid(work, message, has_changed),
                    clean::at_the_end(work),
                ]
                .concat(),
                claims::request(work, message),
            )
        });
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

    /// What the model was told of and left as it is goes on the list, where the person sees it.
    pub(super) fn leaves(&self) -> Result<(), LogError> {
        let left = self.cx.past.judge(&self.cx, clean::left);
        for body in left.unwrap_or_default() {
            self.journal.append(body)?;
        }
        Ok(())
    }
}
