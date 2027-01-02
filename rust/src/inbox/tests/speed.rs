//! Years of talk are answered for in a moment.

use std::time::{Duration, Instant};

use super::super::chat::Chat;
use super::super::looks::Stretch;
use super::super::post::{By, Post, What};
use super::super::scribe::message;
use super::super::search::Wanted;
use super::written;
use crate::agui::event::Role;
use crate::session::block::Block;

/// What the browser deck leaves the daemon of its 300 ms for a screen.
const WITHIN: Duration = Duration::from_millis(60);
/// Some day of the year 2027.
const NOW: u64 = 1_800_000_000_000;
const SESSIONS: usize = 500;
const LONGEST: usize = 100_000;

/// `many` messages of the conversation `s<room>`, a second between them and the last one `ago`
/// seconds back; the first one speaks of a lighthouse.
fn talk(room: usize, many: usize, ago: usize) -> Vec<Post> {
    let text = "The build is green on both machines. ".repeat(12);
    let post = |n: usize| {
        let id = format!("p{room}.{n}");
        let text = if n == 0 { "The lighthouse." } else { &text };
        let message = message(&id.as_str().into(), Role::Assistant, &[Block::text(text)]);
        Post {
            by: By::Agent {
                session: format!("s{room}").as_str().into(),
                child: None,
            },
            at_ms: NOW - 1000 * (ago + many - n) as u64,
            room: format!("s{room}").as_str().into(),
            ..written(&id, What::Message { message })
        }
    };
    (0..many).map(post).collect()
}

/// How long `ask` takes, at the best of five times: what else this machine does is not its fault.
fn timed(name: &str, ask: impl Fn() -> usize) -> (String, Duration) {
    let once = || {
        let begun = Instant::now();
        let bytes = ask();
        (begun.elapsed(), bytes)
    };
    let (took, bytes) = (0..5).map(|_| once()).min().unwrap();
    (format!("{name}: {took:?}, {bytes} bytes"), took)
}

fn size(what: &impl serde::Serialize) -> usize {
    serde_json::to_vec(what).unwrap().len()
}

#[test]
#[ignore = "speed: run with --release -- --ignored"]
fn every_answer_to_the_browser_deck_is_there_within_60_ms() {
    let dir = tempfile::tempdir().unwrap();
    let open = || Chat::open(dir.path().join("inbox"), "den", "home").unwrap();
    let chat = open();
    for room in 1..SESSIONS {
        chat.post(talk(room, 100, LONGEST + 100 * (SESSIONS - room)))
            .unwrap();
    }
    chat.post(talk(0, LONGEST, 0)).unwrap();
    drop(chat);
    let begun = Instant::now();
    let chat = open();
    let opened = begun.elapsed();
    let of = |stretch: Stretch| size(&chat.shown(&"s0".into(), &stretch, NOW).unwrap());
    let latest = Stretch {
        most: Some(200),
        ..Stretch::default()
    };
    let earlier = Stretch {
        before: Some("p0.500".into()),
        ..latest.clone()
    };
    let finds = |words: &str| {
        let words = words.to_owned();
        size(
            &chat
                .search(&Wanted {
                    words,
                    ..Wanted::default()
                })
                .unwrap(),
        )
    };
    let all = [
        timed("list", || size(&chat.heads(NOW))),
        timed("missed", || size(&chat.since_then(0, NOW))),
        timed("latest", || of(latest.clone())),
        timed("earlier", || of(earlier.clone())),
        timed("channel", || {
            size(&chat.shown(&"#decisions".into(), &latest, NOW).unwrap())
        }),
        timed("rare word", || finds("lighthouse")),
        timed("common word", || finds("green")),
        timed("no such word", || finds("windmill")),
    ];
    let told: Vec<&str> = all.iter().map(|(told, _)| told.as_str()).collect();
    crate::model::cli::out(&format!(
        "opened in {opened:?}, {} bytes\n{}",
        chat.bytes(),
        told.join("\n")
    ));
    for (told, took) in &all {
        assert!(*took < WITHIN, "{told}");
    }
}
