//! The terminal side of the screen: the frames, and the threads that talk to the daemon. The
//! screen's state is `Deck`; nothing here knows what a session holds.

use std::io::{BufRead as _, IsTerminal as _, Write};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel, sync_channel};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::compose::{Decoder, Input};
use super::{Deck, Msg, Out};
use crate::harness::Delta;
use crate::host::keys::{self as host_keys, Piece};
use crate::host::live::{self, Live};
use crate::host::menu::{Menu, Picked};
use crate::model::api::{ApiError, Client, ErrorKind};
use crate::model::cli::{self, CliError, Outcome, Parsed, exit};
use crate::model::env::Env;
use crate::model::paths::Home;
use crate::session::block::Block;
use crate::session::event::Event;
use crate::session::ids::{PileId, SessionId};
use crate::session::talk::{self, Heard, Talk};
use crate::ui::ansi::{CURSOR_HIDE, CURSOR_SHOW, cursor_to, cursor_up, width};
use crate::ui::blocks::Look;
use crate::ui::prompt::{Io, Terminal};
use crate::ui::terminal::{self, Colour};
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

/// One call for the thread that talks to the daemon.
enum Job {
    Order { to: SessionId, order: Value },
    Open(Value),
    Show { of: SessionId, pile: PileId },
}

/// What that thread, and the others, bring back.
enum Back {
    Msg(Msg),
    /// A session was opened: go to it.
    Opened(SessionId),
}

/// Calls in order. An order is repeated until the daemon hears it: its id makes twice once.
fn worker(dial: &Dial, jobs: &Receiver<Job>, back: &Sender<Back>) {
    let send = |msg| back.send(Back::Msg(msg)).is_ok();
    while let Ok(job) = jobs.recv() {
        let alive = match job {
            Job::Order { to, order } => {
                let id = order
                    .get("id")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned();
                let result = loop {
                    let path = format!("sessions/{to}/orders");
                    match dial().and_then(|c| c.post(&path, &order)) {
                        Ok(v) => break Ok(v.get("taken") != Some(&Value::Bool(false))),
                        Err(error) if error.kind == ErrorKind::Upstream => {
                            if !send(Msg::Connected(false)) {
                                return;
                            }
                            std::thread::sleep(Duration::from_secs(1));
                        }
                        Err(error) => break Err(error.message),
                    }
                };
                send(Msg::Sent { order: id, result })
            }
            Job::Open(body) => match dial().and_then(|c| c.post("sessions", &body)) {
                Ok(_) => {
                    let id = body.get("id").and_then(Value::as_str).unwrap_or_default();
                    back.send(Back::Opened(SessionId::from(id))).is_ok()
                }
                Err(error) => send(Msg::Notice(error.message)),
            },
            Job::Show { of, pile } => {
                let path = format!("sessions/{of}/piles/{pile}");
                match dial().and_then(|c| c.bytes(&path, super::OUTPUT_MAX)) {
                    Ok(bytes) => send(Msg::Output(pile, bytes)),
                    Err(error) => send(Msg::Notice(error.message)),
                }
            }
        };
        if !alive {
            return;
        }
    }
}

/// What a `data:` line of the event stream is: an event, or words on their way.
fn streamed(value: Value) -> Option<Msg> {
    if value.get("seq").is_some() {
        serde_json::from_value::<Event>(value)
            .ok()
            .map(|e| Msg::Event(Box::new(e)))
    } else {
        serde_json::from_value::<Delta>(value).ok().map(Msg::Delta)
    }
}

/// Follow a session from its first event until nobody listens.
fn follow(dial: &Dial, id: &SessionId, to: &std::sync::mpsc::SyncSender<Msg>) {
    let mut after = 0;
    let ended = talk::listen(&**dial, id, &mut after, &mut |heard| match heard {
        Heard::Here(shown) => {
            to.send(Msg::Shown(shown)).is_ok() && to.send(Msg::Connected(true)).is_ok()
        }
        Heard::Said(value) => streamed(value).is_none_or(|msg| to.send(msg).is_ok()),
        Heard::Away => to.send(Msg::Connected(false)).is_ok(),
    });
    if let Err(error) = ended {
        let _ = to.send(Msg::Notice(error.message));
    }
}

fn following(dial: &Dial, id: &SessionId) -> Receiver<Msg> {
    let (tx, rx) = sync_channel(1024);
    let (dial, id) = (Arc::clone(dial), id.clone());
    std::thread::spawn(move || follow(&dial, &id, &tx));
    rx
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
    dial: Dial,
    home: Home,
    /// The machine it works on, when that is another one.
    machine: Option<String>,
    events: Receiver<Msg>,
    jobs: Sender<Job>,
    back: Receiver<Back>,
    to_back: Sender<Back>,
}

impl Screen {
    fn new(
        dial: Dial,
        home: Home,
        machine: Option<String>,
        id: SessionId,
        look: Look,
        colour: Colour,
    ) -> Self {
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
            dial,
            home,
            machine,
            jobs,
            back,
            to_back,
        }
    }

    fn switch(&mut self, id: SessionId) {
        let (look, colour) = (self.deck.look(), self.deck.colour);
        self.events = following(&self.dial, &id);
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
                Out::Switch(id) => {
                    self.switch(id);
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

    fn farewell(&self) -> String {
        let on = self.machine.as_ref();
        let on = on.map_or_else(String::new, |machine| format!("{machine}/"));
        format!(
            "The session goes on. Back to it: cdeck attach {on}{}",
            self.deck.id()
        )
    }
}

/// The host's account menu, on a screen of its own.
struct OpenMenu(Menu);

impl OpenMenu {
    fn draw(&mut self, screen: &Screen, out: &mut dyn Write) -> std::io::Result<()> {
        let away = Live::AWAY;
        let live = screen.deck.account().unwrap_or(&away);
        let look = screen.deck.look();
        let drawn = self.0.draw(
            live,
            screen.deck.profile(),
            look.theme,
            look.width + 1,
            live::now(),
        );
        out.write_all(drawn.as_bytes())?;
        out.flush()
    }

    /// Whether the menu stays open after what was typed.
    fn feed(&mut self, typed: &str, screen: &mut Screen, out: &mut dyn Write) -> bool {
        let mut paste = false;
        let (pieces, _) = host_keys::scan(typed.as_bytes(), &mut paste);
        if pieces.iter().any(|p| matches!(p, Piece::Key(_))) {
            return false;
        }
        let live = screen.deck.account().unwrap_or(&Live::AWAY).clone();
        let look = screen.deck.look();
        let profile = screen.deck.profile().to_owned();
        let (picked, _) = self.0.feed(
            typed.as_bytes(),
            &live,
            &profile,
            look.theme,
            look.width + 1,
        );
        match picked {
            Picked::Nothing => true,
            Picked::Redraw => self.draw(screen, out).is_ok(),
            Picked::Close => false,
            Picked::Say(text) => {
                screen.deck.say_notice(text, Instant::now());
                false
            }
            Picked::Run(action) => {
                let back = screen.to_back.clone();
                action.run_off_thread(screen.home.clone(), move |text| {
                    let _ = back.send(Back::Msg(Msg::Notice(text)));
                });
                false
            }
        }
    }
}

const MENU_SCREEN: &str = "\u{1b}[?1049h";
const MENU_OFF: &str = "\u{1b}[?1049l";
const PASTE_ON: &str = "\u{1b}[?2004h";
const PASTE_OFF: &str = "\u{1b}[?2004l";

/// SIGTERM and SIGHUP: leave as usual, so that the terminal is left as it was found.
fn told_to_go() -> Arc<std::sync::atomic::AtomicBool> {
    let flag = Arc::new(std::sync::atomic::AtomicBool::new(false));
    #[cfg(unix)]
    for signal in [signal_hook::consts::SIGTERM, signal_hook::consts::SIGHUP] {
        let _ = signal_hook::flag::register(signal, Arc::clone(&flag));
    }
    flag
}

/// Stop as Ctrl-Z stops any program, and take the terminal back on return.
fn suspend() {
    #[cfg(unix)]
    {
        let _ = crossterm::terminal::disable_raw_mode();
        let _ = nix::sys::signal::raise(nix::sys::signal::Signal::SIGTSTP);
        if let Ok(raw) = terminal::RawMode::for_prompt() {
            // The mode is put back by the guard that the whole screen holds.
            std::mem::forget(raw);
        }
    }
}

/// The look for the terminal's size now.
fn look_now(theme: Theme, ascii: bool) -> (Look, usize) {
    let (columns, rows) = terminal::size();
    // The last column stays empty, so that no line wraps by itself.
    let mut look = Look::new(theme, usize::from(columns).saturating_sub(1));
    look.ascii = ascii;
    (look, usize::from(rows))
}

fn drive(screen: &mut Screen, io: &mut Io<'_>) -> std::io::Result<()> {
    let going = told_to_go();
    let (theme, ascii) = (screen.deck.look().theme, screen.deck.look().ascii);
    let mut decoder = Decoder::default();
    let mut painter = Painter::default();
    let mut menu: Option<OpenMenu> = None;
    io.out.write_all(PASTE_ON.as_bytes())?;
    let mut leave = false;
    while !leave && !going.load(std::sync::atomic::Ordering::SeqCst) {
        let typed = (io.read)(Some(TICK));
        if typed.as_deref() == Some("") {
            break;
        }
        let now = Instant::now();
        screen.receive(now);
        let inputs = match (&mut menu, typed) {
            (Some(open), Some(typed)) => {
                if !open.feed(&typed, screen, io.out) {
                    menu = None;
                    io.out.write_all(MENU_OFF.as_bytes())?;
                }
                Vec::new()
            }
            (Some(_), None) => Vec::new(),
            (None, Some(typed)) => decoder.feed(&typed),
            (None, None) => decoder.idle(),
        };
        let mut raw = String::new();
        for input in inputs {
            if input == Input::Suspend {
                painter.wipe(io.out, &[])?;
                io.out.write_all(PASTE_OFF.as_bytes())?;
                io.out.flush()?;
                suspend();
                io.out.write_all(PASTE_ON.as_bytes())?;
                continue;
            }
            let outs = screen.deck.input(input, now);
            if outs.contains(&Out::Menu) && menu.is_none() {
                let consented = screen.deck.account().is_some_and(|l| l.routing);
                let mut open = OpenMenu(Menu::new(false, consented));
                io.out.write_all(MENU_SCREEN.as_bytes())?;
                open.draw(screen, io.out)?;
                menu = Some(open);
            }
            leave |= screen.act(outs, &mut raw);
        }
        io.out.write_all(raw.as_bytes())?;
        // The painter writes nothing when nothing moved, and leaving the menu is no move of its.
        io.out.flush()?;
        let (look, height) = look_now(theme, ascii);
        screen.deck.resize(look);
        if menu.is_none() {
            let finished = screen.deck.drain();
            let now_ms = live::now();
            let (rows, cursor) = screen.deck.screen(height, now, now_ms);
            painter.paint(io.out, &finished, rows, cursor, look.width + 1)?;
        }
    }
    if menu.is_some() {
        io.out.write_all(MENU_OFF.as_bytes())?;
    }
    let finished = screen.deck.drain();
    painter.wipe(io.out, &finished)?;
    write!(io.out, "{PASTE_OFF}{CURSOR_SHOW}{}\r\n", screen.farewell())?;
    io.out.flush()
}

/// Plain mode: lines only, typed lines in the terminal's own editing, for a screen reader and
/// for a terminal that moves no cursor.
fn plain(screen: &mut Screen) -> std::io::Result<()> {
    let (tx, typed) = channel();
    std::thread::spawn(move || {
        for line in std::io::stdin().lock().lines() {
            let Ok(line) = line else { break };
            if tx.send(line).is_err() {
                break;
            }
        }
    });
    let mut out = std::io::stdout();
    let mut asked = Vec::new();
    loop {
        let line = match typed.recv_timeout(TICK) {
            Ok(line) => Some(line),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => None,
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
        };
        let now = Instant::now();
        screen.receive(now);
        if let Some(line) = line {
            let outs = screen.deck.line(&line, now);
            let mut raw = String::new();
            let leave = screen.act(outs, &mut raw);
            out.write_all(raw.as_bytes())?;
            if leave {
                break;
            }
        }
        for line in screen.deck.drain() {
            writeln!(out, "{line}")?;
        }
        let question = screen.deck.question();
        if question != asked {
            for line in &question {
                writeln!(out, "{line}")?;
            }
            asked = question;
        }
        out.flush()?;
    }
    writeln!(out, "{}", screen.farewell())
}

/// The screen on session `id`, of `machine` when that is another one. Leaving it never ends the
/// session.
fn screen(env: &Env, machine: Option<&str>, id: SessionId, ask_plain: bool) -> Outcome {
    let home = Home::from_env(env).map_err(|e| CliError::internal(e.to_string()))?;
    let _ = crate::launch::ensure_router(&home, env, START);
    let dial: Dial = {
        let (home, machine) = (home.clone(), machine.map(str::to_owned));
        Arc::new(move || {
            let client = Client::connect(&home)?;
            Ok(match &machine {
                Some(machine) => client.on(machine),
                None => client,
            })
        })
    };
    // A session that is not there is said at once, not on a screen.
    dial()?.get(&format!("sessions/{id}"))?;
    let lines_only = ask_plain
        || env.pick("CDECK_PLAIN").is_some()
        || env.get("TERM") == Some("dumb")
        || !std::io::stdin().is_terminal()
        || !std::io::stdout().is_terminal();
    let theme = if lines_only {
        Theme::plain()
    } else {
        Theme::detect(env, true)
    };
    let colour = if lines_only {
        Colour::None
    } else {
        Colour::for_terminal(env, true)
    };
    let columns = crate::model::view::columns(env).saturating_sub(1);
    let look = Look::new(theme, columns);
    let mut screen = Screen::new(dial, home, machine.map(str::to_owned), id, look, colour);
    let done = if lines_only {
        plain(&mut screen)
    } else {
        Terminal::detect(env).with_io(|io| drive(&mut screen, io))
    };
    done.map_err(|e| CliError::internal(format!("The terminal could not be written: {e}")))?;
    Ok(exit::OK)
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
    let home = Home::from_env(env).map_err(|e| CliError::internal(e.to_string()))?;
    let _ = crate::launch::ensure_router(&home, env, START);
    let cwd = std::env::current_dir()?;
    let talk = Talk::open(
        &home,
        super::AT,
        json!({
            "cwd": cwd, "harness": start.harness, "profile": start.profile, "tier": start.tier,
        }),
    )?;
    if let Some(prompt) = &start.prompt {
        talk.say(&[Block::text(prompt)])?;
    }
    screen(env, None, talk.id, start.plain)
}

/// `cdeck attach [<machine>/]<id> [--plain]`.
pub fn attach(parsed: &Parsed, env: &Env) -> Outcome {
    let Some(word) = parsed.arg(0) else {
        cli::info("`cdeck sessions` lists the sessions of every machine.");
        return Err(CliError::usage("Which session? cdeck attach <id>"));
    };
    let home = Home::from_env(env).map_err(|e| CliError::internal(e.to_string()))?;
    let _ = crate::launch::ensure_router(&home, env, START);
    let machine = word.split_once('/').map(|(machine, _)| machine.trim());
    let (_, id) = crate::ops::session_at(Client::connect(&home)?, word)?;
    screen(env, machine, id, parsed.flag("plain"))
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

    #[test]
    fn a_data_line_is_an_event_or_words_on_their_way() {
        assert!(matches!(
            streamed(json!({"seq":1,"at_ms":1,"event":"closed"})),
            Some(Msg::Event(_))
        ));
        assert!(matches!(
            streamed(json!({"item":"r","text":"wo"})),
            Some(Msg::Delta(_))
        ));
        assert!(streamed(json!({"odd":true})).is_none());
    }
}
