use std::path::Path;

use futures_util::stream;
use portable_pty::CommandBuilder;
use tokio::sync::mpsc::{Receiver, UnboundedSender, channel, unbounded_channel};
use tokio::time::timeout;
use tonic::Status;

use super::*;
use crate::native::keep::pty::{open, size as of_size};
use crate::terminal::page::look;
use crate::wire::made::{Typed, View, typed};

const SIZE: Size = Size { cols: 80, rows: 24 };
const SOON: Duration = Duration::from_secs(10);

fn runs(script: &str) -> Arc<Terminal> {
    let argv = ["bash", "-c", script].map(Into::into).into();
    let opened = open(CommandBuilder::from_argv(argv), of_size(80, 24)).unwrap();
    Terminal::of(opened, Facts::default(), SIZE)
}

/// A page: what it says, and what it is shown.
struct Seen {
    says: UnboundedSender<typed::Is>,
    shown: Receiver<Drawn>,
    screen: vt100::Parser,
    at: u64,
    ended: Option<i32>,
    taken: u64,
}

fn page(terminal: &Arc<Terminal>, viewer: &str, after: u64) -> Seen {
    let (says, said) = unbounded_channel();
    let first = typed::Is::View(View {
        viewer: viewer.to_owned(),
        after,
        size: Some(SIZE),
    });
    says.send(first).unwrap();
    let said = stream::unfold(said, |mut said| async {
        let is = said.recv().await?;
        Some((Ok::<_, Status>(Typed { is: Some(is) }), said))
    });
    let (to, shown) = channel(1);
    let terminal = Arc::clone(terminal);
    tokio::spawn(async move { look(&terminal, Box::pin(said), to).await });
    let (cols, rows) = fit(SIZE);
    Seen {
        says,
        shown,
        screen: vt100::Parser::new(rows, cols, 0),
        at: after,
        ended: None,
        taken: 0,
    }
}

impl Seen {
    /// Take in the next that it is shown, and say so.
    async fn hears(&mut self) -> Option<Drawn> {
        let drawn = timeout(SOON, self.shown.recv())
            .await
            .expect("nothing came")?;
        if drawn.anew {
            let (cols, rows) = fit(SIZE);
            self.screen = vt100::Parser::new(rows, cols, 0);
        }
        self.screen.process(&drawn.drawn);
        self.at = drawn.end;
        self.ended = drawn.ended;
        self.taken = drawn.taken;
        let _ = self.says.send(typed::Is::Seen(self.at));
        Some(drawn)
    }

    async fn until(&mut self, text: &str) {
        while !self.screen.screen().contents().contains(text) {
            let more = self.hears().await;
            assert!(more.is_some(), "{}", self.screen.screen().contents());
        }
    }

    fn types(&self, at: u64, keys: &[u8]) {
        let typed = keys.to_vec().into();
        self.says.send(typed::Is::Keys(Keys { at, typed })).unwrap();
    }
}

/// The same numbers in every run.
fn dice(seed: u64) -> impl FnMut(u64) -> u64 {
    let mut state = seed | 1;
    move |sides| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state % sides
    }
}

/// Type all of `text`, in pieces that are said again after cuts of the line.
async fn types_with_cuts(terminal: Arc<Terminal>, viewer: &'static str, text: Vec<u8>) {
    let mut roll = dice(viewer.len() as u64 * 7919);
    let (mut at, all) = (0, text.len() as u64);
    while at < all {
        let to = (at + 1 + roll(9)).min(all);
        let piece = text[usize::try_from(at).unwrap()..usize::try_from(to).unwrap()].to_vec();
        let keys = Keys {
            at,
            typed: piece.into(),
        };
        assert!(terminal.types(viewer, keys, SIZE).await.is_some());
        // After a cut it goes on from somewhere that was typed before.
        at = if roll(4) == 0 {
            to - roll(to.min(20))
        } else {
            to
        };
        if roll(8) == 0 {
            tokio::task::yield_now().await;
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn keys_of_two_pages_come_once_each_and_in_order_whatever_is_cut() {
    let dir = tempfile::tempdir().unwrap();
    let typed = dir.path().join("typed");
    let script = format!(
        "stty raw -echo; echo ready; head -c 6000 > {}",
        typed.display()
    );
    let terminal = runs(&script);
    page(&terminal, "looks", 0).until("ready").await;
    let small = (0..3000u32).map(|n| b'a' + u8::try_from(n % 26).unwrap());
    let large = (0..3000u32).map(|n| b'A' + u8::try_from(n % 25).unwrap());
    let (small, large): (Vec<u8>, Vec<u8>) = (small.collect(), large.collect());
    tokio::join!(
        types_with_cuts(Arc::clone(&terminal), "one", small.clone()),
        types_with_cuts(Arc::clone(&terminal), "other", large.clone()),
    );
    let done = timeout(SOON, terminal.is_done_with()).await;
    assert!(
        done.is_ok(),
        "{} bytes came",
        std::fs::read(&typed).unwrap().len()
    );
    let (low, high): (Vec<u8>, Vec<u8>) = std::fs::read(&typed)
        .unwrap()
        .into_iter()
        .partition(u8::is_ascii_lowercase);
    assert!(low == small, "the first one's");
    assert!(high == large, "the second one's");
    let gap = Keys {
        at: 9000,
        typed: vec![b'x'].into(),
    };
    assert!(
        terminal.types("one", gap, SIZE).await.is_none(),
        "something is missing before it"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_page_that_comes_back_sees_what_one_sees_that_stayed() {
    let terminal = runs(
        "printf 'first\\n'; read -r a; seq 1 200; read -r b; printf '\\033[2J\\033[Hgot %s %s' $a $b; read -r c; exit 5",
    );
    let mut stays = page(&terminal, "stays", 0);
    let mut leaves = page(&terminal, "leaves", 0);
    stays.until("first").await;
    leaves.until("first").await;
    let at = leaves.at;
    drop(leaves);
    stays.types(0, b"one\n");
    stays.until("200").await;
    // It typed while its line was cut, and says it once more.
    let mut back = page(&terminal, "leaves", at);
    back.types(0, b"two\n");
    back.types(0, b"two\n");
    back.until("got one two").await;
    stays.until("got one two").await;
    let contents = |seen: &Seen| seen.screen.screen().contents();
    assert_eq!(contents(&back), contents(&stays));
    let mut late = page(&terminal, "late", 1 << 40);
    assert!(late.hears().await.unwrap().anew);
    assert_eq!(contents(&late), contents(&stays));

    stays.types(4, b"\n");
    while stays.ended.is_none() {
        assert!(stays.hears().await.is_some());
    }
    assert_eq!((stays.ended, stays.taken), (Some(5), 5));
    assert_eq!(terminal.facts.borrow().ended, Some(5));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_flood_is_shown_a_few_times_a_second_and_hears_a_key_at_once() {
    let terminal =
        runs("trap 'echo; echo caught; exit 9' INT; while :; do printf '%01000d' 1; done");
    let mut seen = page(&terminal, "p", 0);
    seen.until("1").await;
    let (began, mut count, mut most) = (Instant::now(), 0, 0);
    while began.elapsed() < Duration::from_secs(1) {
        count += 1;
        most = most.max(seen.hears().await.unwrap().drawn.len());
    }
    assert!(count <= 24, "{count} messages in a second");
    assert!(most <= 64 << 10, "{most} bytes in one");
    let began = Instant::now();
    seen.types(0, &[3]);
    while seen.ended.is_none() {
        assert!(seen.hears().await.is_some());
    }
    assert_eq!(seen.ended, Some(9));
    assert!(
        began.elapsed() < Duration::from_secs(2),
        "{:?}",
        began.elapsed()
    );
    assert!(seen.screen.screen().contents().contains("caught"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_page_that_takes_nothing_in_holds_nothing_up() {
    let terminal = runs("yes | head -c 3000000; echo; echo done; read -r a");
    let asleep = page(&terminal, "asleep", 0);
    let mut awake = page(&terminal, "awake", 0);
    awake.until("done").await;
    drop(asleep);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn its_size_is_that_of_who_typed_last() {
    let terminal = runs("while read -r a; do stty size; done");
    let size = |cols| Size { cols, rows: 30 };
    let first = terminal.looked_at(size(90));
    let _second = terminal.looked_at(size(40));
    let now = locked(&terminal.shown).size.cols;
    assert_eq!(now, 90, "who comes second makes nothing smaller");
    let mut seen = page(&terminal, "p", 0);
    let keys = |at| Keys {
        at,
        typed: b"\n".to_vec().into(),
    };
    terminal.types("first", keys(0), size(90)).await;
    seen.until("30 90").await;
    terminal.types("second", keys(0), size(40)).await;
    seen.until("30 40").await;
    terminal.is_resized(Some("first"), size(99));
    terminal.types("second", keys(1), size(40)).await;
    terminal.is_resized(Some("second"), size(41));
    terminal.types("second", keys(2), size(41)).await;
    seen.until("30 41").await;
    assert!(!seen.screen.screen().contents().contains("99"));
    drop(first);
}

fn lives(pid: &Path) -> bool {
    let pid = std::fs::read_to_string(pid).unwrap();
    let pid = nix::unistd::Pid::from_raw(pid.trim().parse().unwrap());
    nix::sys::signal::kill(pid, None).is_ok()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn hanging_up_ends_what_runs_behind_too() {
    let dir = tempfile::tempdir().unwrap();
    let pid = dir.path().join("pid");
    let script = format!(
        "bash -c 'trap \"\" HUP; echo $$ > {}; echo there; while :; do sleep 1; done' & wait",
        pid.display()
    );
    let terminal = runs(&script);
    page(&terminal, "p", 0).until("there").await;
    assert!(lives(&pid));
    assert_eq!(terminal.front.ends().await, Vec::<String>::new());
    assert!(!lives(&pid));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn one_that_nobody_uses_is_forgotten_and_one_that_is_looked_at_is_not() {
    let terminal = runs("read -r a");
    let patience = Duration::from_millis(200);
    let looks = terminal.looked_at(SIZE);
    let forgotten = timeout(Duration::from_secs(1), terminal.is_forgotten(patience));
    assert!(forgotten.await.is_err());
    drop(looks);
    let forgotten = timeout(Duration::from_secs(2), terminal.is_forgotten(patience));
    assert!(forgotten.await.is_ok());
}
