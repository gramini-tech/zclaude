//! What the session that asked for a command hears of it: that it runs, and how it ended. Each is an
//! order with a name of its own, so that it counts once, however often a holder says how it stands.

use crate::session::ask::run::Hands;
use crate::session::ids::{AskId, OrderId, SessionId};
use crate::session::order::What;
use crate::wire::made::Facts;

/// An order to the session `to`.
#[derive(Debug, Clone, PartialEq)]
pub struct Word {
    pub to: SessionId,
    /// Who opened the terminal.
    pub by: String,
    pub id: OrderId,
    pub what: What,
}

/// What its session is to hear of the terminal `id`, which is as `now` says and was as `was`. The first
/// time that the daemon hears of it all is said, since an earlier daemon may not have got to it.
pub(super) fn words(id: &str, was: Option<&Facts>, now: &Facts) -> Vec<Word> {
    // A command that has never begun leaves its question open.
    if now.command.is_empty() || now.session.is_empty() || now.locked {
        return Vec::new();
    }
    let word = |of: &str, what| Word {
        to: SessionId::from(&*now.session),
        by: now.by.clone(),
        id: OrderId(format!("{id}.{of}")),
        what,
    };
    let begins = !now.ask.is_empty() && was.is_none_or(|was| was.locked);
    let begun = begins.then(|| {
        let value = Hands::Run(id.to_owned()).answer();
        let ask = AskId::from(&*now.ask);
        word("runs", What::Answer { ask, value })
    });
    let ended = now.ended.map(|exit| {
        let what = What::Ran {
            command: now.command.clone(),
            exit,
            printed: String::from_utf8_lossy(&now.last).into_owned(),
        };
        word("ended", what)
    });
    begun.into_iter().chain(ended).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_session_hears_of_its_command_once_it_runs_and_once_it_ended() {
        let asked = Facts {
            session: "s1".into(),
            ask: "a1".into(),
            command: "sudo make".into(),
            by: "a phone".into(),
            locked: true,
            ..Facts::default()
        };
        let named = |was: Option<&Facts>, now: &Facts| -> Vec<String> {
            let words = words("t1", was, now).into_iter();
            words.map(|word| word.id.0).collect()
        };
        assert_eq!(named(None, &asked), [""; 0]);
        // Given up before the password.
        let left = Facts {
            ended: Some(1),
            ..asked.clone()
        };
        assert_eq!(named(Some(&asked), &left), [""; 0]);
        let runs = Facts {
            locked: false,
            ..asked.clone()
        };
        assert_eq!(named(Some(&asked), &runs), ["t1.runs"]);
        assert_eq!(named(Some(&runs), &runs), [""; 0]);
        let ended = Facts {
            ended: Some(2),
            last: b"done".to_vec().into(),
            ..runs.clone()
        };
        assert_eq!(named(Some(&runs), &ended), ["t1.ended"]);
        // Too quick for its beginning to be seen, or for a daemon that has just come.
        assert_eq!(named(Some(&asked), &ended), ["t1.runs", "t1.ended"]);
        assert_eq!(named(None, &ended), ["t1.runs", "t1.ended"]);
        // The person's own: nobody waits for an answer, and the session hears the end.
        let of_mine = Facts {
            ask: String::new(),
            ..ended
        };
        assert_eq!(named(None, &of_mine), ["t1.ended"]);
        let shell = Facts {
            command: String::new(),
            ..of_mine
        };
        assert_eq!(named(None, &shell), [""; 0]);
    }
}
