//! The terminal side of the screen: the frames, and the threads that talk to the daemon. The
//! screen's state is `Deck`; nothing here knows what a session holds.

mod driving;
mod following;
mod there;
mod typed;

use driving::drive;
use following::following;
use there::There;

use std::io::{BufRead as _, IsTerminal as _, Write};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel, sync_channel};
use std::time::{Duration, Instant};

use serde_json::json;

use super::calls::{Back, Job, worker};
use super::resume::Way;
use super::window::{Hand, Seat as Window};
use super::{Deck, Msg, Out};
use crate::host::live;
use crate::model::api::{ApiError, Client};
use crate::model::cli::{CliError, Outcome, Parsed, exit};
use crate::model::env::Env;
use crate::model::paths::Home;
use crate::session::block::Block;
use crate::session::ground::Ground;
use crate::session::ids::SessionId;
use crate::session::talk::Talk;
use crate::ui::ansi::{CURSOR_HIDE, CURSOR_SHOW, cursor_to, cursor_up, width};
use crate::ui::blocks::Look;
use crate::ui::prompt::{Io, Terminal};
use crate::ui::terminal::Colour;
use crate::ui::theme::Theme;

/// How long the daemon may take to start.
const START: Duration = Duration::from_secs(15);
/// The longest wait for a key, which is also how often what arrived is drawn.
const TICK: Duration = Duration::from_millis(80);
/// How often the team's other sessions are read.
const TEAMS: Duration = Duration::from_secs(3);

/// A way to the daemon, made anew for every use: it may have restarted on another port, and it
/// may be another machine's.
pub type Dial = Arc<dyn Fn() -> Result<Client, ApiError> + Send + Sync>;

/// The live rows on the terminal: what was drawn, so the next frame can take its place.
#[derive(Debug, Default)]
pub struct Painter {
    rows: Vec<String>,
    cursor: (usize, usize),
    columns: usize,
}

impl Painter {
    /// Rows of the terminal above the cursor that the drawn block takes now. A terminal made
    /// narrower has wrapped the lines it shows.
    fn above(&self, columns: usize) -> usize {
        let columns = columns.max(1);
        let rows: usize = self
            .rows
            .iter()
            .take(self.cursor.0)
            .map(|row| width(row).div_ceil(columns).max(1))
            .sum();
        rows + self.cursor.1 / columns
    }

    /// One synchronized frame: the live rows go, the finished lines are printed where they were,
    /// and the live rows are drawn again under them.
    pub fn paint(
        &mut self,
        out: &mut dyn Write,
        finished: &[String],
        rows: Vec<String>,
        cursor: (usize, usize),
        columns: usize,
    ) -> std::io::Result<()> {
        if finished.is_empty()
            && rows == self.rows
            && cursor == self.cursor
            && columns == self.columns
        {
            return Ok(());
        }
        let mut frame = format!("\u{1b}[?2026h{CURSOR_HIDE}");
        frame.push_str(&cursor_up(self.above(columns)));
        frame.push_str("\r\u{1b}[J");
        for line in finished {
            frame.push_str(line);
            frame.push_str("\r\n");
        }
        frame.push_str(&rows.join("\r\n"));
        let back = rows.len().saturating_sub(1).saturating_sub(cursor.0);
        frame.push_str(&cursor_up(back));
        frame.push_str(&cursor_to(cursor.1));
        frame.push_str(CURSOR_SHOW);
        frame.push_str("\u{1b}[?2026l");
        out.write_all(frame.as_bytes())?;
        out.flush()?;
        self.rows = rows;
        self.cursor = cursor;
        self.columns = columns;
        Ok(())
    }

    /// Take the live rows off the screen, leaving the cursor where they began.
    pub fn wipe(&mut self, out: &mut dyn Write, finished: &[String]) -> std::io::Result<()> {
        let columns = self.columns.max(1);
        self.paint(out, finished, Vec::new(), (0, 0), columns)?;
        self.rows.clear();
        self.cursor = (0, 0);
        Ok(())
    }
}

/// The daemon's state for the bar, as the host follows it.
fn account(home: Home, back: Sender<Back>) {
    let (tx, rx) = sync_channel(16);
    live::follow(home, tx);
    std::thread::spawn(move || {
        while let Ok(event) = rx.recv() {
            if let crate::host::session::Event::Live(live) = event
                && back.send(Back::Msg(Msg::Account(Box::new(live)))).is_err()
            {
                break;
            }
        }
    });
}

/// The screen and everything that feeds it.
struct Screen {
    deck: Deck,
    there: There,
    home: Home,
    events: Receiver<Msg>,
    jobs: Sender<Job>,
    back: Receiver<Back>,
    to_back: Sender<Back>,
    /// When the daemon was last told that somebody is here.
    used: Option<Instant>,
    /// What the person wants done in this window.
    hand: Option<Hand>,
    /// The name of a session that the person wants to go to.
    wanted: Option<String>,
    /// That session, once it is reached: this screen ends and one on it follows.
    next: Option<There>,
}

impl Screen {
    fn new(there: There, home: Home, look: Look, colour: Colour) -> Self {
        let (dial, id) = (Arc::clone(&there.dial), there.way.id.clone());
        let (jobs, job_rx) = channel();
        let (to_back, back) = channel();
        {
            let (dial, to_back) = (Arc::clone(&dial), to_back.clone());
            std::thread::spawn(move || worker(&dial, &job_rx, &to_back));
        }
        {
            let (dial, to_back) = (Arc::clone(&dial), to_back.clone());
            std::thread::spawn(move || {
                loop {
                    if let Ok(teams) = dial().and_then(|c| c.get("sessions"))
                        && to_back.send(Back::Msg(Msg::Teams(teams))).is_err()
                    {
                        break;
                    }
                    std::thread::sleep(TEAMS);
                }
            });
        }
        account(home.clone(), to_back.clone());
        Self {
            events: following(&dial, &id),
            deck: Deck::new(id, look, colour),
            there,
            home,
            jobs,
            back,
            to_back,
            used: None,
            hand: None,
            wanted: None,
            next: None,
        }
    }

    fn switch(&mut self, id: SessionId) {
        let (look, colour) = (self.deck.look(), self.deck.colour);
        self.events = following(&self.there.dial, &id);
        let old = std::mem::replace(&mut self.deck, Deck::new(id, look, colour));
        self.deck.live = old.live;
        self.deck.teams = old.teams;
        let id: String = self.deck.id().as_str().chars().take(8).collect();
        let line = format!("{} session {id}", look.mark("──", "--"));
        self.deck.printed.push(String::new());
        self.deck.printed.push(line);
    }

    /// Take in what arrived, without waiting.
    fn receive(&mut self, now: Instant) {
        // Bounded, so that a long history is printed in pieces and keys are still read.
        for _ in 0..2048 {
            let Ok(msg) = self.events.try_recv() else {
                break;
            };
            self.deck.msg(msg, now);
        }
        while let Ok(back) = self.back.try_recv() {
            match back {
                Back::Msg(msg) => self.deck.msg(msg, now),
                Back::Opened(id) => self.switch(id),
                Back::Nothing => {}
            }
        }
    }

    /// Do what the screen asked for; the bytes for the terminal, and whether to leave.
    fn act(&mut self, outs: Vec<Out>, raw: &mut String) -> bool {
        for out in outs {
            let job = match out {
                Out::Order { to, order } => Job::Order { to, order },
                Out::Open(body) => Job::Open(body),
                Out::Show(pile) => Job::Show {
                    of: self.deck.id().clone(),
                    pile,
                },
                Out::Commands => Job::Commands(self.deck.id().clone()),
                Out::Files(like) => Job::Files {
                    of: self.deck.id().clone(),
                    like,
                },
                Out::Resume(name) => {
                    self.wanted = Some(name);
                    continue;
                }
                Out::Terminal(hand) => {
                    self.hand = Some(hand);
                    continue;
                }
                Out::Raw(bytes) => {
                    raw.push_str(&bytes);
                    continue;
                }
                Out::Leave => return true,
                // The terminal's own two are handled where the terminal is.
                Out::Menu | Out::Suspend => continue,
            };
            if self.jobs.send(job).is_err() {
                self.deck
                    .say_notice("The daemon can no longer be reached.", Instant::now());
            }
        }
        false
    }

    /// Do that in this window, and say on the screen what came of it.
    fn does(&mut self, hand: Hand, io: &mut Io<'_>) {
        let way = Way {
            machine: self.there.way.machine.clone(),
            id: self.deck.id().clone(),
        };
        let window = Window {
            home: &self.home,
            way: &way,
            folder: self.there.folder().to_owned(),
        };
        let said = window.does(hand, io).unwrap_or_else(Some);
        if let Some(said) = said {
            self.deck.print_note(&said);
        }
    }

    /// The last line: where the person goes, or how they come back.
    fn farewell(&self) -> String {
        let name = |way: &Way, id: &SessionId| match &way.machine {
            Some(machine) => format!("{machine}/{id}"),
            None => id.to_string(),
        };
        self.next.as_ref().map_or_else(
            || {
                let here = name(&self.there.way, self.deck.id());
                format!("The session goes on. Back to it: cdeck resume {here}")
            },
            |next| {
                let rule = self.deck.look().mark("──", "--");
                format!("{rule} session {}", name(&next.way, &next.way.id))
            },
        )
    }
}

/// Plain mode: lines only, typed lines in the terminal's own editing, for a screen reader and
/// for a terminal that moves no cursor.
fn plain(screen: &mut Screen, typed: &Receiver<String>) -> std::io::Result<()> {
    let mut out = std::io::stdout();
    let mut asked = Vec::new();
    loop {
        let line = match typed.recv_timeout(TICK) {
            Err(RecvTimeoutError::Disconnected) => break,
            line => line.ok(),
        };
        screen.receive(Instant::now());
        if line.map_or(Ok(false), |line| takes_line(screen, &line, &mut out))? {
            break;
        }
        for line in told(screen, &mut asked) {
            writeln!(out, "{line}")?;
        }
        out.flush()?;
    }
    writeln!(out, "{}", screen.farewell())
}

/// Whether to leave after a typed line.
fn takes_line(screen: &mut Screen, line: &str, out: &mut dyn Write) -> std::io::Result<bool> {
    let outs = screen.line(line, Instant::now());
    let mut raw = String::new();
    let leaves = screen.act(outs, &mut raw);
    out.write_all(raw.as_bytes())?;
    if screen.hand.take().is_some() {
        let why = "That needs the whole window. Leave out `--plain`, or use the browser deck.";
        screen.deck.say_notice(why, Instant::now());
    }
    Ok(screen.goes(None)? || leaves)
}

/// What is new to be read, with the open question once.
fn told(screen: &mut Screen, asked: &mut Vec<String>) -> Vec<String> {
    let mut lines = screen.deck.drain();
    let question = screen.deck.question();
    if question != *asked {
        lines.extend_from_slice(&question);
        *asked = question;
    }
    lines
}

/// What is typed, line by line: read by one thread for all sessions that are gone to.
fn lines() -> Receiver<String> {
    let (tx, typed) = channel();
    std::thread::spawn(move || {
        let lines = std::io::stdin().lock().lines();
        lines
            .map_while(Result::ok)
            .all(|line| tx.send(line).is_ok());
    });
    typed
}

/// How sessions are shown on this terminal.
struct Seat<'a> {
    env: &'a Env,
    home: Home,
    look: Look,
    colour: Colour,
    /// What is typed, where only lines can be shown.
    lines: Option<Receiver<String>>,
}

impl<'a> Seat<'a> {
    fn of(env: &'a Env, home: Home, ask_plain: bool) -> Self {
        let lines_only = ask_plain
            || env.pick("CDECK_PLAIN").is_some()
            || env.get("TERM") == Some("dumb")
            || !is_terminal();
        let (theme, colour) = if lines_only {
            (Theme::plain(), Colour::None)
        } else {
            (Theme::detect(env, true), Colour::for_terminal(env, true))
        };
        let columns = crate::model::view::columns(env).saturating_sub(1);
        Self {
            env,
            home,
            look: Look::new(theme, columns),
            colour,
            lines: lines_only.then(lines),
        }
    }

    /// The screen on that session, and the one that the person goes to from it. Leaving it never
    /// ends the session.
    fn show(&self, there: There) -> Result<Option<There>, CliError> {
        let mut screen = Screen::new(there, self.home.clone(), self.look, self.colour);
        let done = match &self.lines {
            Some(lines) => plain(&mut screen, lines),
            None => Terminal::detect(self.env).with_io(|io| drive(&mut screen, io)),
        };
        done.map_err(|e| CliError::internal(format!("The terminal could not be written: {e}")))?;
        Ok(screen.next)
    }

    /// One session after the other, for as long as the person goes on to another.
    fn sit(&self, way: Way) -> Outcome {
        let mut next = Some(There::reach(&self.home, way)?);
        while let Some(there) = next {
            let window = there.window().filter(|_| self.lines.is_none());
            if let Some(words) = window {
                return there.goes_on_in_its_own(&words);
            }
            next = self.show(there)?;
        }
        Ok(exit::OK)
    }
}

fn is_terminal() -> bool {
    std::io::stdin().is_terminal() && std::io::stdout().is_terminal()
}

/// Where cdeck lives, with its daemon at work.
fn home_of(env: &Env) -> Result<Home, CliError> {
    let home = Home::from_env(env).map_err(|e| CliError::internal(e.to_string()))?;
    let _ = crate::launch::ensure_router(&home, env, START);
    Ok(home)
}

/// What a new session on the screen is opened with.
#[derive(Debug, Clone, Default)]
pub struct Start {
    pub harness: Option<String>,
    pub profile: Option<String>,
    pub tier: Option<String>,
    /// What is said first.
    pub prompt: Option<String>,
    /// Lines only, whatever the terminal can do.
    pub plain: bool,
}

/// Open a session in this folder and show it.
pub fn open(env: &Env, start: &Start) -> Outcome {
    let home = home_of(env)?;
    let cwd = std::env::current_dir()?;
    let talk = Talk::open(
        &home,
        super::AT,
        json!({
            "ground": Ground::at(&cwd), "harness": start.harness, "profile": start.profile, "tier": start.tier,
        }),
    )?;
    if let Some(prompt) = &start.prompt {
        talk.say(&[Block::text(prompt)])?;
    }
    let way = Way {
        machine: None,
        id: talk.id,
    };
    Seat::of(env, home, start.plain).sit(way)
}

/// `cdeck resume [[<machine>/]<name or id>] [--plain]`.
pub fn resume(parsed: &Parsed, env: &Env) -> Outcome {
    let home = home_of(env)?;
    let way = there::asked_for(&home, parsed.arg(0), env)?;
    let seat = |way| Seat::of(env, home, parsed.flag("plain")).sit(way);
    way.map_or(Ok(exit::INTERRUPTED), seat)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(screen: &vt100::Parser) -> Vec<String> {
        screen
            .screen()
            .contents()
            .lines()
            .map(str::to_owned)
            .collect()
    }

    fn rows(all: &[&str]) -> Vec<String> {
        all.iter().map(|r| (*r).to_owned()).collect()
    }

    #[test]
    fn finished_lines_are_printed_once_above_the_live_rows() {
        let mut terminal = vt100::Parser::new(20.try_into().unwrap(), 40.try_into().unwrap(), 100);
        let mut painter = Painter::default();
        let mut frame = |finished: &[&str], live: &[&str], cursor| {
            let mut out = Vec::new();
            painter
                .paint(&mut out, &rows(finished), rows(live), cursor, 40)
                .unwrap();
            terminal.process(&out);
            (lines(&terminal), terminal.screen().cursor_position())
        };
        frame(&[], &["> ", "bar"], (0, 2));
        let (seen, _) = frame(&["one"], &["running", "> ab", "bar"], (1, 4));
        assert_eq!(seen, ["one", "running", "> ab", "bar"]);
        let (seen, cursor) = frame(&["two"], &["> ab", "bar"], (0, 4));
        assert_eq!(seen, ["one", "two", "> ab", "bar"], "no row is left behind");
        assert_eq!(cursor, (2, 4));
        let mut out = Vec::new();
        painter.wipe(&mut out, &rows(&["three"])).unwrap();
        terminal.process(&out);
        assert_eq!(lines(&terminal), ["one", "two", "three"]);
    }

    #[test]
    fn an_unchanged_frame_writes_nothing_and_a_narrower_one_climbs_further() {
        let mut painter = Painter::default();
        let mut out = Vec::new();
        let live = rows(&["x".repeat(30).as_str(), "> ", "bar"]);
        painter
            .paint(&mut out, &[], live.clone(), (1, 2), 40)
            .unwrap();
        out.clear();
        painter
            .paint(&mut out, &[], live.clone(), (1, 2), 40)
            .unwrap();
        assert_eq!(out, b"");
        painter.paint(&mut out, &[], live, (1, 2), 20).unwrap();
        let written = String::from_utf8(out).unwrap();
        assert!(written.contains("\u{1b}[2A\r\u{1b}[J"), "{written:?}");
    }
}
