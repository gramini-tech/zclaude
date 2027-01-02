//! What the person does themselves, in the window that they sit at: a shell, or a command that they
//! want or that an agent asked for. On this machine it runs in this window; on another one the window
//! looks at a terminal there, which opens for the six digits.

mod afar;
mod sits;

use std::path::PathBuf;

use serde_json::json;

use self::afar::Afar;
use self::sits::{Left, sits};
use super::asks::Panel;
use super::calls::order_of;
use super::resume::Way;
use super::{AT, Deck, Out};
use crate::model::api::{ApiError, Client};
use crate::model::env::Env;
use crate::model::paths::Home;
use crate::native::command::sudo_in;
use crate::native::shell_env;
use crate::session::ask::run::{Command, Hands};
use crate::session::ask::{Ask, Want};
use crate::session::ids::{AskId, SessionId};
use crate::session::order::What;
use crate::terminal::given::{Asked, Given};
use crate::terminal::here::{Here, Page};
use crate::ui::blocks::render_all;
use crate::ui::input::Password;
use crate::ui::prompt::{Io, run};
use crate::ui::terminal;

/// What is done in a terminal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Hand {
    Shell,
    Own(String),
    /// What the open question `ask` of the session `of` wants.
    Asked {
        of: SessionId,
        ask: AskId,
        command: Command,
    },
}

impl Deck {
    /// Print all of a command that is to be run, above the rows that stay: it is to be read before.
    pub(super) fn shows_whole(&mut self, ask: &Ask) {
        let whole = matches!(ask.want, Want::Run(_)).then(|| ask.story());
        self.printed
            .extend(render_all(&whole.unwrap_or_default(), self.look));
    }

    /// A command of the person's own.
    pub(super) fn run(&mut self, command: &str) -> Out {
        if sudo_in(command).is_some() {
            // It asks for a password, which only a terminal can.
            self.composer.remember(&format!("!{command}"));
            return Out::Terminal(Hand::Own(command.to_owned()));
        }
        let what = What::Run {
            command: command.to_owned(),
        };
        self.sends(&format!("! {command}"), &what)
    }

    /// The session that the panel's question is of.
    pub(super) fn asker(&self, panel: &Panel) -> SessionId {
        let of = if panel.child {
            &panel.ask.from
        } else {
            &self.id
        };
        of.clone()
    }

    /// Run what the question wants run. It stays open until that has begun.
    pub(super) fn runs_asked(&self) -> Vec<Out> {
        let hand = self.ask.as_ref().and_then(|panel| match &panel.ask.want {
            Want::Run(command) => Some(Hand::Asked {
                of: self.asker(panel),
                ask: panel.ask.id.clone(),
                command: command.clone(),
            }),
            _ => None,
        });
        hand.map(Out::Terminal).into_iter().collect()
    }
}

/// Where it is done: for which session, and in which folder of its machine.
pub(super) struct Seat<'a> {
    pub home: &'a Home,
    pub way: &'a Way,
    pub folder: PathBuf,
}

/// A terminal that a window looks at.
trait Terminal {
    fn is_locked(&self) -> bool;
    /// Unlock `sudo`. Why it stays locked, where it does; an error where it is over.
    fn unlocks(&self, password: String) -> Result<Option<String>, String>;
    /// Look at it.
    fn page(&self) -> Result<Page, String>;
    /// Whether it goes on without this window.
    fn is_afar(&self) -> bool;
    /// The window is done with it, or its person has not unlocked it.
    fn ends(self: Box<Self>, is_given_up: bool);
}

/// One that this window holds itself.
struct Mine<'a> {
    here: Here,
    /// The question that its command answers.
    asked: Option<Question<'a>>,
}

impl Terminal for Mine<'_> {
    fn is_locked(&self) -> bool {
        self.here.is_locked()
    }

    fn unlocks(&self, password: String) -> Result<Option<String>, String> {
        // What it names may have changed while the password was typed.
        self.asked.as_ref().map_or(Ok(()), Question::stands)?;
        Ok(self.here.unlocks(password))
    }

    fn page(&self) -> Result<Page, String> {
        Ok(self.here.page())
    }

    fn is_afar(&self) -> bool {
        false
    }

    fn ends(self: Box<Self>, _: bool) {
        self.here.ends();
    }
}

/// What an agent asked to have run.
struct Question<'a> {
    home: &'a Home,
    of: SessionId,
    ask: AskId,
    command: Command,
}

impl Question<'_> {
    /// Where a file that the command names is another than the person has read, the question comes again.
    fn stands(&self) -> Result<(), String> {
        let Some(file) = self.command.changed() else {
            return Ok(());
        };
        let value = Hands::Command(self.command.command.clone()).answer();
        let ask = self.ask.clone();
        let order = order_of(&What::Answer { ask, value }).1;
        let path = format!("sessions/{}/orders", self.of);
        let asked = Client::connect(self.home).and_then(|client| client.post(&path, &order));
        asked.map_err(in_words)?;
        Err(format!(
            "{file} is another than you have read. The question comes again with it."
        ))
    }
}

/// What the person is told after it.
type Said = Result<Option<String>, String>;

impl Seat<'_> {
    /// Do it in this window, and say what came of it.
    pub(super) fn does(&self, hand: Hand, io: &mut Io<'_>) -> Said {
        let terminal = match (&self.way.machine, hand) {
            (None, Hand::Shell) => return self.shell(),
            (None, hand) => self.here(hand)?,
            (Some(machine), hand) => self.afar(machine, hand, io)?,
        };
        let unlocked = is_unlocked(&*terminal, io);
        if unlocked != Ok(true) {
            terminal.ends(true);
            return unlocked.map(|_| Some("It did not run.".to_owned()));
        }
        let left = sits(&*terminal, io);
        terminal.ends(false);
        left.map(Left::words)
    }

    /// The person's own shell, as any program that they start from a window.
    fn shell(&self) -> Said {
        let shell = if cfg!(windows) {
            "powershell.exe".to_owned()
        } else {
            shell_env::shell_of(&Env::process())
        };
        let login = (!cfg!(windows)).then_some("-l");
        let mut command = std::process::Command::new(&shell);
        command.args(login).current_dir(&self.folder);
        let _lent = terminal::Lent::as_found();
        command
            .status()
            .map(|_| None)
            .map_err(|error| format!("{shell}: {error}"))
    }

    /// What `hand` runs, and the question that it answers. `None`: a shell.
    fn command(&self, hand: Hand) -> Option<(Command, Option<Question<'_>>)> {
        let (home, folder) = (self.home, self.folder.to_string_lossy().into_owned());
        match hand {
            Hand::Shell => None,
            Hand::Own(command) => Some((Command::bare(command, folder), None)),
            Hand::Asked { of, ask, command } => {
                let runs = command.clone();
                let asked = Question {
                    home,
                    of,
                    ask,
                    command,
                };
                Some((runs, Some(asked)))
            }
        }
    }

    fn here(&self, hand: Hand) -> Result<Box<dyn Terminal + '_>, String> {
        let runs = self.command(hand);
        let (runs, asked) = runs.ok_or("a shell needs no terminal of its own here")?;
        asked.as_ref().map_or(Ok(()), Question::stands)?;
        let of = asked.as_ref().map_or(&self.way.id, |asked| &asked.of);
        let id = asked.as_ref().map(|asked| asked.ask.to_string());
        let client = Client::connect(self.home).map_err(in_words)?;
        let (cols, rows) = terminal::size();
        let given = Given {
            daemon: format!("http://127.0.0.1:{}", client.port()),
            folder: runs.folder,
            by: AT.to_owned(),
            cols: cols.into(),
            rows: rows.into(),
            asked: Some(Asked {
                command: runs.command,
                id: id.unwrap_or_default(),
            }),
            session: of.to_string(),
            ..Given::default()
        };
        let first = crate::terminal::first().map_err(|error| error.to_string())?;
        let here = Here::open(given, client.token(), &Env::process(), first);
        let here = here.map_err(|error| format!("No terminal opened: {error:#}"))?;
        Ok(Box::new(Mine { here, asked }))
    }

    fn afar(
        &self,
        machine: &str,
        hand: Hand,
        io: &mut Io<'_>,
    ) -> Result<Box<dyn Terminal>, String> {
        let (cols, rows) = terminal::size();
        let (session, ask, command) = match hand {
            Hand::Shell => (self.way.id.clone(), None, None),
            Hand::Own(command) => (self.way.id.clone(), None, Some(command)),
            Hand::Asked { of, ask, .. } => (of, Some(ask), None),
        };
        let wanted = json!({
            "session": session, "ask": ask, "command": command, "cols": cols, "rows": rows,
        });
        let digits = typed("The six digits of your authenticator:", io);
        let digits = digits.ok_or("No terminal was opened.")?;
        let client = Client::connect(self.home);
        let opened = client.and_then(|client| Afar::open(client, machine, &digits, &wanted));
        opened
            .map(|afar| Box::new(afar) as Box<dyn Terminal>)
            .map_err(in_words)
    }
}

fn in_words(error: ApiError) -> String {
    let hint = error.hint.map(|hint| format!(" {hint}"));
    format!("{}{}", error.message, hint.unwrap_or_default())
}

/// What is typed at a prompt. `None`: the person left it.
fn typed(question: &str, io: &mut Io<'_>) -> Option<String> {
    let mut prompt = Password::new(question).masked('*');
    let typed = run(&mut prompt, io).ok()?;
    (!typed.is_empty()).then_some(typed)
}

/// Ask for the password until `sudo` takes it. Whether it did.
fn is_unlocked(terminal: &dyn Terminal, io: &mut Io<'_>) -> Result<bool, String> {
    while terminal.is_locked() {
        let Some(password) = typed("Your password, for sudo:", io) else {
            return Ok(false);
        };
        if let Some(why) = terminal.unlocks(password)? {
            let _ = writeln!(io.out, "{why}");
        } else {
            return Ok(true);
        }
    }
    Ok(true)
}
