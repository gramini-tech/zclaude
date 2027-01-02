//! A command that wants the rights of root is the person's to run. It goes to them as a question, and
//! the call is answered with what becomes of it: an agent never has their password, nor leave to use it.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use super::act::{self, Act, Kind};
use super::case::{Case, Judged, said_of};
use super::person::{answer_to, said_no};
use super::word::Word;
use crate::native::command::{parts, sudo_in, words};
use crate::native::fence::Fence;
use crate::native::tools::{Cx, Done, resolve};
use crate::session::ask::run::{Command, Hands, Named};
use crate::session::ask::{Ask, Want};
use crate::session::block::Block;

/// What an agent in a container hears. Nobody becomes root there, the person neither.
const IN_CONTAINER: &str = "nothing has the rights of root in this container; put what the work needs into the project's image";
const HAVE_IT: &str = "only the user can run it, and they have the question";

impl Case<'_> {
    /// The word on a command that nobody refuses, where it wants the rights of root.
    pub(super) fn for_hands(&self, act: &Act) -> Option<Word> {
        let command = command_of(act).filter(|_| act.can_be_handed)?;
        sudo_in(command).map(|_| match (self.gate.is_contained(), act.is_unasked) {
            (true, _) => Word::No(IN_CONTAINER.to_owned()),
            (_, true) => Word::No(HAVE_IT.to_owned()),
            _ => Word::Hands,
        })
    }

    /// Have the person run what is theirs to run. The error is the answer to the call, which is over
    /// with that, however it goes.
    pub(super) async fn hand_over(&self, judged: &[Judged]) -> Result<(), Done> {
        let theirs = judged.iter().find(|one| one.word == Word::Hands);
        let Some((act, asked)) = theirs.and_then(|one| Some((&one.act, command_of(&one.act)?)))
        else {
            return Ok(());
        };
        let mut wanted = asked.to_owned();
        loop {
            let ask = self.to_run(act, wanted.clone()).await;
            match ask.hands(&answer_to(&ask, self.cx).await?) {
                Hands::Run(_) => return Err(Done::ok(vec![Block::text(runs(asked, &wanted))])),
                Hands::Command(other) => wanted = other,
                Hands::Deny(why) => return Err(said_no(&why)),
            }
        }
    }

    /// The question whether the person runs `command`, with all that they have to see before.
    async fn to_run(&self, act: &Act, command: String) -> Ask {
        let laws = std::sync::Arc::clone(&self.laws);
        let read = move |cx: &Cx| Command {
            files: files_in(&command, &cx.cwd, &laws.fence),
            led_by_files: sudo_in(&command).unwrap_or_default().led_by_files,
            folder: cx.cwd.to_string_lossy().into_owned(),
            command,
        };
        let command = self.cx.blocking(read).await;
        let title = format!(
            "{} with administrator rights?",
            said_of(&Act::run(&command.command, None), &self.cx.cwd)
        );
        let why = match &act.kind {
            Kind::Run { outside, .. } => outside.clone().map(Block::text),
            _ => None,
        };
        Ask {
            why: why.into_iter().collect(),
            ..Ask::new(
                self.cx.journal.opened().id.clone(),
                title,
                Want::Run(command),
            )
        }
    }
}

fn command_of(act: &Act) -> Option<&str> {
    match &act.kind {
        Kind::Run { command, .. } => Some(command),
        _ => None,
    }
}

/// What the agent hears once the person has started `wanted`, where it `asked` for something.
fn runs(asked: &str, wanted: &str) -> String {
    let other = if asked == wanted {
        String::new()
    } else {
        format!(", changed to this: `{wanted}`")
    };
    format!(
        "The user runs it in a terminal of theirs{other}. You are told when it ends, with the end of its output: go on with what does not need it, or end your turn."
    )
}

/// The files that `command` names and that agents can write, as they are now: between the question and
/// the answer somebody could change them.
fn files_in(command: &str, cwd: &Path, fence: &Fence) -> Vec<Named> {
    let parts: Vec<Vec<String>> = parts(command).iter().map(|part| words(part)).collect();
    let goes_to = parts.iter().filter_map(|words| match words.as_slice() {
        [go, to, ..] if go == "cd" => Some(resolve(cwd, to)),
        _ => None,
    });
    let folders: Vec<PathBuf> = std::iter::once(cwd.to_owned()).chain(goes_to).collect();
    let named = parts.iter().flatten().flat_map(|word| {
        let at = folders.iter().map(move |folder| resolve(folder, word));
        at.map(|at| act::real(&at))
    });
    let is_theirs = |at: &PathBuf| at.is_file() && fence.may_write(at) && !fence.hides(at);
    let files: BTreeSet<PathBuf> = named.filter(is_theirs).collect();
    files.iter().filter_map(|at| Named::of(at)).collect()
}
