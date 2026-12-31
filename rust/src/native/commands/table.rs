//! What there is to call up, and by which names.

use std::collections::BTreeSet;

use super::{At, diff, export, folders, fork, memory, reports};
use crate::session::block::Block;
use crate::session::options::{EFFORT, MODE, TIER};

/// What a report is made from: the session, and what was typed after the name.
pub type Report = fn(&At, &str) -> Result<Vec<Block>, String>;

/// How a command is answered.
#[derive(Clone, Copy)]
pub enum Does {
    /// From what is known here, at once.
    Show(Report),
    /// From the daemon's record of what was asked of models.
    Used,
    /// A setting of the session: said without a word more it shows what there is.
    Set(&'static str),
    /// What there is of a kind of thing, and what is to be done about one.
    Things(Things),
    Rename,
    Compact,
    /// A model is asked, beside the conversation.
    Aside,
    /// The same, with a question that is always the same.
    Recap,
    /// Work goes on until something is so.
    Goal,
    /// The surface does it.
    There(&'static str),
}

impl Does {
    /// Why whoever leads the session cannot call this up, where that is so.
    pub(super) const fn not_for_a_lead(self) -> Option<&'static str> {
        match self {
            Self::Aside | Self::Recap | Self::Goal => {
                Some("That is a question to its model: `tell` it.")
            }
            // It may be given no wider one than its lead has, which `set` sees to.
            Self::Set(_) => Some("`set` does that."),
            _ => None,
        }
    }
}

/// What a person has here beside the session, and adds to.
#[derive(Clone, Copy)]
pub enum Things {
    Servers,
    Plugins,
}

pub struct Row {
    pub name: &'static str,
    /// Other names of it, as other harnesses have them.
    pub aliases: &'static [&'static str],
    /// What may follow it.
    pub takes: &'static str,
    pub about: &'static str,
    pub does: Does,
}

const fn row(name: &'static str, takes: &'static str, about: &'static str, does: Does) -> Row {
    Row {
        name,
        aliases: &[],
        takes,
        about,
        does,
    }
}

impl Row {
    const fn or(mut self, aliases: &'static [&'static str]) -> Self {
        self.aliases = aliases;
        self
    }
}

pub static ROWS: [Row; 31] = [
    row("help", "", "What you can call up here", Does::Show(reports::help)).or(&["commands"]),
    row(
        "btw",
        "<question>",
        "Ask something on the side: the work goes on, and the conversation does not grow by it",
        Does::Aside,
    )
    .or(&["side"]),
    row(
        "recap",
        "",
        "In a sentence or two: what this is about, how far it is and what comes next",
        Does::Recap,
    ),
    row(
        "goal",
        "<what is to be so> | check <command> | clear",
        "Work on until this is so, as a look at the results or a command shows it",
        Does::Goal,
    ),
    row(
        "context",
        "",
        "What fills the model's window",
        Does::Show(reports::context),
    ),
    row(
        "usage",
        "",
        "What this session and its children have used, and what for",
        Does::Used,
    )
    .or(&["cost", "stats"]),
    row(
        "status",
        "",
        "What this session is: model, account, folder, version",
        Does::Show(reports::status),
    ),
    row(
        "agents",
        "",
        "The children: what each is to bring about, how it stands, and how such work has gone here",
        Does::Show(reports::agents),
    )
    .or(&["subagents"]),
    row(
        "list",
        "[item]",
        "What is to be done, by whom and how it stands; with an item, all that happened to it",
        Does::Show(reports::list),
    )
    .or(&["todos", "todo"]),
    row(
        "tasks",
        "",
        "What runs in the background, and the wakes to come",
        Does::Show(reports::tasks),
    )
    .or(&["bashes", "ps"]),
    row(
        "diff",
        "",
        "Every file that this session and its children have changed",
        Does::Show(diff::diff),
    ),
    row(
        "compact",
        "[what to keep]",
        "Fold the conversation up to make room",
        Does::Compact,
    )
    .or(&["compress"]),
    row(
        "fork",
        "[name]",
        "Copy the conversation into a session of its own, to try something else",
        Does::Show(fork::fork),
    )
    .or(&["branch"]),
    row(
        "cd",
        "<folder>",
        "Go on with the conversation in another folder, as a session of its own",
        Does::Show(fork::cd),
    ),
    row(
        "add-dir",
        "[folder]",
        "Let this session read and write in another folder too, and use the skills and roles there",
        Does::Show(folders::add),
    ),
    row("rename", "<name>", "Give this session a name", Does::Rename).or(&["title"]),
    row(
        "export",
        "[file]",
        "Write the conversation to a file, as Markdown",
        Does::Show(export::export),
    ),
    row(
        "model",
        "[T1 to T5]",
        "How strong a model works here",
        Does::Set(TIER),
    ),
    row("effort", "[how hard]", "How hard it thinks", Does::Set(EFFORT)),
    row(
        "mode",
        "[mode]",
        "What it may do without asking",
        Does::Set(MODE),
    ),
    row(
        "permissions",
        "",
        "What is allowed, asked about and refused here",
        Does::Show(reports::permissions),
    )
    .or(&["allowed-tools"]),
    row(
        "hooks",
        "",
        "The hooks that run here, and whose they are",
        Does::Show(reports::hooks),
    ),
    row(
        "memory",
        "",
        "The instructions and notes that a session starts from",
        Does::Show(memory::memory),
    ),
    row(
        "skills",
        "",
        "The skills that are there",
        Does::Show(reports::skills),
    ),
    row(
        "mcp",
        "[add | remove | login | logout | reconnect | enable | disable <name>]",
        "The MCP servers, and how each stands; add one, sign in to it, or switch it here",
        Does::Things(Things::Servers),
    ),
    row(
        "plugin",
        "[add | find | about | update | remove | enable | disable | set] <name>",
        "What comes with skills, hooks and servers of its own: what is here, and more from a marketplace, a repository or a folder",
        Does::Things(Things::Plugins),
    )
    .or(&["plugins"]),
    row(
        "remember",
        "<what>",
        "Keep this for every session of the project",
        Does::Show(reports::remember),
    ),
    row(
        "rules",
        "",
        "What the project has taught, and how often each rule held",
        Does::Show(reports::rules),
    ),
    row(
        "house",
        "[sort | undo <id>]",
        "What was learned here by itself, and what that cost",
        Does::Show(reports::the_house),
    ),
    row(
        "copy",
        "[how many back]",
        "Copy the last reply, or an earlier one",
        Does::There("In a terminal `/copy` takes the last reply and `/copy 2` the one before it; on the page you can mark the text."),
    ),
    row(
        "rewind",
        "",
        "Go back to before an earlier prompt, files and all",
        Does::There("In a terminal `/rewind` offers your earlier prompts; on the page each of them has a button to go back."),
    )
    .or(&["undo", "checkpoint"]),
];

/// The same thing as another surface does it; not in the list, since here it is no command.
pub const ELSEWHERE: [(&str, &str); 5] = [
    (
        "new",
        "A new session is started from the list of sessions, or with `cdeck` in a terminal.",
    ),
    (
        "clear",
        "A new session starts with nothing in it: from the list of sessions, or with `cdeck` in a terminal.",
    ),
    (
        "resume",
        "Every earlier session is in the list of sessions, and goes on when you write in it.",
    ),
    (
        "continue",
        "Every earlier session is in the list of sessions, and goes on when you write in it.",
    ),
    (
        "login",
        "Accounts are signed in with `cdeck account add`, or on the page under Profiles.",
    ),
];

pub fn find(name: &str) -> Option<&'static Row> {
    ROWS.iter()
        .find(|row| row.name == name || row.aliases.contains(&name))
}

/// Name, what it is for and what may follow it, of what can be called up here: `skills` win over a command of the same name.
pub fn listed(skills: &BTreeSet<String>) -> impl Iterator<Item = [&'static str; 3]> {
    let rows = ROWS.iter().filter(|row| !skills.contains(row.name));
    rows.map(|row| [row.name, row.about, row.takes])
}

/// `/name what follows`; `None` for a prompt that only begins with a slash.
pub fn split(text: &str) -> Option<(&str, &str)> {
    let line = text.trim().strip_prefix('/')?;
    let (name, rest) = line.split_once(char::is_whitespace).unwrap_or((line, ""));
    let is_name = |c: char| c.is_ascii_alphanumeric() || "-_:.".contains(c);
    (!name.is_empty() && name.chars().all(is_name)).then_some((name, rest.trim()))
}
