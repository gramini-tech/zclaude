//! A window as the page of a terminal: what is typed in it goes there, and what is drawn there is drawn
//! here. What programs ask of a terminal is answered where it is held, so the answers that this window
//! would give are left out.

use std::io::Write as _;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread::{JoinHandle, sleep, spawn};
use std::time::Duration;

use tokio::sync::mpsc::Sender;

use super::{Page, Terminal};
use crate::model::cipher::random;
use crate::model::paths::hex;
use crate::ui::prompt::Io;
use crate::ui::terminal;
use crate::wire::made::{Drawn, Keys, Size, Typed, View, typed};

/// The longest wait for a key, which is also how soon the end is seen.
const TICK: Duration = Duration::from_millis(40);
/// How much may be drawn before it is said that it was.
const TOLD: u64 = 64 << 10;
/// Ctrl-], which leaves a terminal of another machine to itself.
const LEAVES: char = '\u{1d}';
/// How often a line that broke is tried again, and how long after each time.
const TRIES: usize = 10;
const AGAIN: Duration = Duration::from_secs(2);
/// Before the whole screen is drawn anew.
const ANEW: &str = "\u{1b}[0m\u{1b}[2J\u{1b}[H";
/// What a full-screen program may have left switched on.
const AS_BEFORE: &str =
    "\u{1b}[?1049l\u{1b}[?1l\u{1b}[?1000;1002;1003;1006;2004l\u{1b}[?25h\u{1b}[0m";

/// How the window left the terminal.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Left {
    Ended(i32),
    /// It runs on there.
    Away,
    Lost,
}

impl Left {
    pub(super) fn words(self) -> Option<String> {
        match self {
            Self::Ended(0) => None,
            Self::Ended(code) => Some(format!("It ended with {code}.")),
            Self::Away => Some("It runs on. The browser deck shows it.".to_owned()),
            Self::Lost => Some("Its machine does not answer. What runs there goes on.".to_owned()),
        }
    }
}

/// What came of drawing until nothing more came.
struct Shown {
    /// Everything before this byte is in the window.
    end: u64,
    ended: Option<i32>,
}

/// What the person types. It is counted from the first key on, and kept until it is there, so that none is
/// lost or comes twice when the line breaks.
struct Keyboard {
    viewer: String,
    /// So many bytes are there for certain, as the drawing side hears.
    taken: Arc<AtomicU64>,
    /// The number of the first byte in `waits`.
    at: u64,
    waits: Vec<u8>,
}

impl Keyboard {
    fn new() -> Self {
        Self {
            viewer: hex(&random::<8>().unwrap_or_default()),
            taken: Arc::default(),
            at: 0,
            waits: Vec::new(),
        }
    }

    fn forgets(&mut self) {
        let there = self.taken.load(Ordering::Relaxed).saturating_sub(self.at);
        let there = usize::try_from(there)
            .unwrap_or(usize::MAX)
            .min(self.waits.len());
        self.waits.drain(..there);
        self.at += there as u64;
    }

    /// Type `more`.
    fn types(&mut self, more: &str, to: &Sender<Typed>) {
        self.forgets();
        let at = self.at + self.waits.len() as u64;
        self.waits.extend_from_slice(more.as_bytes());
        let typed = more.as_bytes().to_vec().into();
        says(to, typed::Is::Keys(Keys { at, typed }));
    }

    /// Type once more, on a new line, what may not have come.
    fn repeats(&mut self, to: &Sender<Typed>) {
        self.forgets();
        if !self.waits.is_empty() {
            let typed = self.waits.clone().into();
            says(to, typed::Is::Keys(Keys { at: self.at, typed }));
        }
    }
}

fn size_now() -> Size {
    let (cols, rows) = terminal::size();
    Size {
        cols: cols.into(),
        rows: rows.into(),
    }
}

/// On a line that has broken nothing is said, and the next one begins anew.
fn says(to: &Sender<Typed>, is: typed::Is) {
    let _ = to.blocking_send(Typed { is: Some(is) });
}

/// Draw what comes, beside the keys.
fn draws(page: Page, after: u64, taken: Arc<AtomicU64>) -> (Sender<Typed>, JoinHandle<Shown>) {
    let Page { typed, mut drawn } = page;
    let to = typed.clone();
    let shows = spawn(move || {
        let (mut out, mut told) = (std::io::stdout(), after);
        let mut shown = Shown {
            end: after,
            ended: None,
        };
        while let Some(next) = drawn.blocking_recv() {
            taken.fetch_max(next.taken, Ordering::Relaxed);
            let clears = if next.anew { ANEW } else { "" };
            let all = [clears.as_bytes(), &next.drawn].concat();
            let _ = out.write_all(&all).and_then(|()| out.flush());
            let Drawn { end, ended, .. } = next;
            shown = Shown { end, ended };
            if next.anew || end.saturating_sub(told) >= TOLD {
                told = end;
                says(&to, typed::Is::Seen(end));
            }
            if ended.is_some() {
                break;
            }
        }
        shown
    });
    (typed, shows)
}

/// Sit at `at` until it ends, or the person leaves it.
pub(super) fn sits(at: &dyn Terminal, io: &mut Io<'_>) -> Result<Left, String> {
    let _ = io.out.flush();
    let raw = terminal::Lent::whole();
    let left = stays(at, io);
    drop(raw);
    let _ = write!(io.out, "{AS_BEFORE}\r\n");
    left
}

fn stays(at: &dyn Terminal, io: &mut Io<'_>) -> Result<Left, String> {
    let (mut after, mut tries, mut keyboard) = (0, 0, Keyboard::new());
    loop {
        match look(at, after, &mut keyboard, io) {
            Ok(None) => return Ok(Left::Away),
            Ok(Some(Shown {
                ended: Some(code), ..
            })) => return Ok(Left::Ended(code)),
            Ok(Some(shown)) if shown.end > after => (after, tries) = (shown.end, 0),
            Err(why) if !at.is_afar() => return Err(why),
            Ok(_) | Err(_) => tries += 1,
        }
        if !at.is_afar() || tries > TRIES {
            return Ok(Left::Lost);
        }
        sleep(AGAIN);
    }
}

/// One line to it, until it breaks or is over. `None`: the person left.
fn look(
    at: &dyn Terminal,
    after: u64,
    keyboard: &mut Keyboard,
    io: &mut Io<'_>,
) -> Result<Option<Shown>, String> {
    let (to, shows) = draws(at.page()?, after, Arc::clone(&keyboard.taken));
    let mut size = size_now();
    let begins = View {
        viewer: keyboard.viewer.clone(),
        after,
        size: Some(size),
    };
    says(&to, typed::Is::View(begins));
    keyboard.repeats(&to);
    while !shows.is_finished() {
        if size != size_now() {
            size = size_now();
            says(&to, typed::Is::Size(size));
        }
        let Some(typed) = (io.read)(Some(TICK)) else {
            continue;
        };
        if typed.is_empty() || at.is_afar() && typed.contains(LEAVES) {
            return Ok(None);
        }
        let typed = by_hand(&typed);
        if !typed.is_empty() {
            keyboard.types(&typed, &to);
        }
    }
    shows
        .join()
        .map(Some)
        .map_err(|_| "what came could not be drawn".to_owned())
}

/// What was typed, without what the window itself answers to a program: where the cursor is, which
/// terminal it is, its colours.
fn by_hand(typed: &str) -> String {
    let mut kept = String::with_capacity(typed.len());
    let mut rest = typed;
    while let Some(at) = rest.find('\u{1b}') {
        let (before, from) = rest.split_at(at);
        kept.push_str(before);
        let length = answer(from);
        let (sequence, after) = from.split_at(length.unwrap_or(1));
        if length.is_none() {
            kept.push_str(sequence);
        }
        rest = after;
    }
    kept + rest
}

/// How long the answer of a terminal is that `text` begins with, if it does.
fn answer(text: &str) -> Option<usize> {
    let after = text.get(1..)?;
    let length = match after.chars().next()? {
        ']' | 'P' => words(after),
        '[' => numbers(after),
        _ => None,
    };
    length.map(|length| 1 + length)
}

/// An answer in words goes on to its end sign.
fn words(said: &str) -> Option<usize> {
    let bell = said.find('\u{7}').map(|at| at + 1);
    let string_end = said.find("\u{1b}\\").map(|at| at + 2);
    bell.into_iter().chain(string_end).min()
}

/// One in numbers goes on to a letter, which says what it answers; keys look the same.
fn numbers(said: &str) -> Option<usize> {
    let said = said.get(1..)?;
    let end = said.find(|c: char| ('@'..='~').contains(&c))?;
    let (params, last) = said.split_at(end);
    // F3 with Shift and its like.
    let is_key = params.starts_with("1;") && params.len() == 3;
    let is_answer = match last.chars().next()? {
        'R' => params.contains(';') && !is_key,
        'c' => params.starts_with(['?', '>', '=']),
        'n' => params == "0" || params.starts_with('?'),
        'y' => params.ends_with('$'),
        't' => true,
        _ => false,
    };
    is_answer.then_some(end + 2)
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use tokio::sync::mpsc;

    use super::*;
    use crate::ui::theme::Theme;

    /// A terminal whose line breaks at the first key, which did not come, and which ends at the next.
    #[derive(Default)]
    struct Breaks(RefCell<Vec<JoinHandle<Vec<typed::Is>>>>);

    impl Terminal for Breaks {
        fn is_locked(&self) -> bool {
            false
        }

        fn unlocks(&self, _: String) -> Result<Option<String>, String> {
            Ok(None)
        }

        fn page(&self) -> Result<Page, String> {
            let ((typed, mut hears), (to, drawn)) = (mpsc::channel(4), mpsc::channel(4));
            let is_last = !self.0.borrow().is_empty();
            self.0.borrow_mut().push(spawn(move || {
                let view = hears.blocking_recv().and_then(|typed: Typed| typed.is);
                let keys = hears.blocking_recv().and_then(|typed: Typed| typed.is);
                let last = Drawn {
                    end: 7,
                    ended: is_last.then_some(4),
                    ..Drawn::default()
                };
                to.blocking_send(last).unwrap();
                view.into_iter().chain(keys).collect()
            }));
            Ok(Page { typed, drawn })
        }

        fn is_afar(&self) -> bool {
            true
        }

        fn ends(self: Box<Self>, _: bool) {}
    }

    /// Sit at one, and type `keys`.
    fn typing(keys: &[&str]) -> (Breaks, Left) {
        let mut keys = keys.iter().map(|key| (*key).to_owned());
        let mut read = move |_: Option<Duration>| {
            sleep(Duration::from_millis(5));
            keys.next()
        };
        let mut io = Io {
            read: &mut read,
            out: &mut std::io::sink(),
            columns: 80,
            line_columns: None,
            theme: Theme { colour: false },
        };
        let terminal = Breaks::default();
        let left = sits(&terminal, &mut io).unwrap();
        (terminal, left)
    }

    #[test]
    fn a_line_that_breaks_goes_on_where_it_was_and_one_key_leaves() {
        let (terminal, left) = typing(&["a"]);
        assert_eq!(left, Left::Ended(4));
        let lines = terminal.0.into_inner().into_iter();
        let heard: Vec<_> = lines.map(|line| line.join().unwrap()).collect();
        let key = || {
            typed::Is::Keys(Keys {
                at: 0,
                typed: "a".into(),
            })
        };
        let after = |said: &[typed::Is]| match said {
            [typed::Is::View(view), keys] => {
                assert_eq!(keys, &key(), "typed again, as what it was");
                view.after
            }
            _ => panic!("{said:?}"),
        };
        let from: Vec<_> = heard.iter().map(|said| after(said)).collect();
        assert_eq!(from, [0, 7]);
        assert_eq!(typing(&["\u{1d}"]).1, Left::Away);
    }

    #[test]
    fn keys_go_on_and_the_windows_own_answers_do_not() {
        for keys in [
            "ls\r",
            "\u{1b}",
            "\u{1b}[A",
            "\u{1b}[1;2R",
            "\u{1b}OP",
            "\u{1b}[200~a\u{1b}[201~",
            "\u{1b}[<0;3;4M",
            "\u{1b}x",
            "é\u{1b}[3~",
        ] {
            assert_eq!(by_hand(keys), keys, "{keys:?}");
        }
        for answer in [
            "\u{1b}[12;40R",
            "\u{1b}[?62;22c",
            "\u{1b}[>1;95;0c",
            "\u{1b}[0n",
            "\u{1b}[?2026;2$y",
            "\u{1b}]11;rgb:1/2/3\u{7}",
            "\u{1b}]11;rgb:1/2/3\u{1b}\\",
            "\u{1b}P1$r0m\u{1b}\\",
            "\u{1b}[8;24;80t",
        ] {
            assert_eq!(by_hand(&format!("a{answer}b")), "ab", "{answer:?}");
        }
    }
}
