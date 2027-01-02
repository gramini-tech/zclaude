//! A long session of another harness, of which only a part is read.

use std::time::{Duration, Instant};

use serde_json::json;

use super::*;
use crate::agui::event::{Kind, Message};
use crate::agui::screen::seq_of;
use crate::harness::slug_of;
use crate::session::ask::Ask;
use crate::session::block::Block;
use crate::session::event::{Opened, TurnEnd};
use crate::session::log::Writer;
use crate::session::log::testkit::opened;

const ID: &str = "0a1b2c3d-0000-4000-8000-000000000001";
/// What the daemon may take for an answer of the 300 ms that a screen has.
const WITHIN: Duration = Duration::from_millis(60);

struct World {
    _dir: tempfile::TempDir,
    record: Record,
    last: u64,
}

fn question(turn: usize) -> Ask {
    let ask = json!({
        "id": format!("a{turn}"), "from": ID, "title": "Which name?", "stops": "nothing",
        "want": { "kind": "text" },
    });
    serde_json::from_value(ask).unwrap()
}

/// A session as its worker writes it: the log, and what its harness keeps in a record of its own.
struct Written {
    log: Writer,
    kept: Vec<u8>,
}

fn by() -> Author {
    Author::Owner { at: "page".into() }
}

impl Written {
    fn says(&mut self, body: Body) -> u64 {
        self.log.append(body).unwrap().seq
    }

    fn sees(&mut self, line: &serde_json::Value) {
        let (from, line) = (self.kept.len() as u64, line.to_string());
        self.kept.extend_from_slice(line.as_bytes());
        self.kept.push(b'\n');
        let len = u32::try_from(line.len()).unwrap();
        self.says(Body::Seen { from, len });
    }

    fn runs(&mut self, call: &str) {
        let input = json!({ "command": "./build --all" });
        let calls = json!([{ "type": "tool_use", "id": call, "name": "Bash", "input": input }]);
        let reply = json!({ "id": format!("r{call}"), "content": calls });
        self.sees(&json!({ "type": "assistant", "message": reply }));
        let gave = "built ".repeat(40);
        let ran = json!([{ "type": "tool_result", "tool_use_id": call, "content": gave }]);
        self.sees(&json!({ "type": "user", "message": { "content": ran } }));
    }

    /// What you said, twenty calls and the end; in the second turn and the third a question too.
    fn turn(&mut self, turn: usize) {
        let said = format!("i{turn}");
        let id = said.as_str().into();
        let content = vec![Block::text(format!("Go on with part {turn}"))];
        self.says(Body::Said {
            id,
            by: by(),
            content,
        });
        for n in 0..20 {
            self.runs(&format!("c{turn}.{n}"));
        }
        if turn == 1 || turn == 2 {
            self.says(Body::Asked(question(turn)));
        }
        let (said, how) = (vec![said.as_str().into()], TurnEnd::Done);
        self.says(Body::Ended { said, how });
    }
}

/// `turns` turns, and at the very end the answer to the question of the third.
fn world(turns: usize) -> World {
    let dir = tempfile::tempdir().unwrap();
    let home = Home::at(dir.path().join("cdeck"));
    let opened = Opened {
        cwd: dir.path().join("work"),
        harness: "claude-code".into(),
        ..opened(ID)
    };
    let project = slug_of(&opened.cwd.to_string_lossy());
    let log = Writer::open(&home, opened).unwrap();
    let kept = Vec::new();
    let mut written = Written { log, kept };
    (0..turns).for_each(|turn| written.turn(turn));
    let last = written.says(Body::Answered {
        ask: "a2".into(),
        by: by(),
        value: json!("yes"),
        assumed: false,
    });
    let record = dir.path().join(".claude/projects").join(project);
    std::fs::create_dir_all(&record).unwrap();
    std::fs::write(record.join(format!("{ID}.jsonl")), written.kept).unwrap();
    let env = Env::from_pairs([("HOME", dir.path().to_str().unwrap())]);
    let id = ID.into();
    World {
        _dir: dir,
        record: Record { id, home, env },
        last,
    }
}

fn snapshot(screen: &Screen, after: u64) -> Vec<Message> {
    let again = screen.again(after).into_iter();
    let mut lists = again.filter_map(|one| match one.is {
        Kind::MessagesSnapshot { messages } => Some(messages),
        _ => None,
    });
    lists.next().unwrap()
}

#[test]
fn a_part_of_a_session_is_what_the_whole_has_there() {
    let world = world(12);
    let (_, whole) = world.record.screen(0).unwrap();
    for from in (0..world.last).step_by(7) {
        let (teller, part) = world.record.screen(from).unwrap();
        assert_eq!(teller.seq(), world.last);
        assert_eq!(snapshot(&part, from), snapshot(&whole, from), "from {from}");
        assert_eq!(part.state(), whole.state(), "from {from}");
        let upto = (from + 50).min(world.last);
        let is_in = |one: &&Message| seq_of(one).is_some_and(|seq| seq > from && seq <= upto);
        let stretch = world.record.stretch(from, upto).unwrap();
        let some = |of: &Screen| {
            of.messages()
                .iter()
                .filter(is_in)
                .cloned()
                .collect::<Vec<_>>()
        };
        assert_eq!(some(&stretch), some(&whole), "from {from} to {upto}");
    }
    let asked = snapshot(&whole, world.last - 1);
    let asked: Vec<&str> = asked.iter().map(|one| one.id.as_str()).collect();
    assert_eq!(
        asked,
        ["ask.a1", "ask.a2"],
        "one is open, one was answered just now"
    );
}

#[test]
#[ignore = "speed: run with --release -- --ignored"]
fn a_part_of_a_hundred_thousand_events_is_there_within_60_ms() {
    let world = world(2_400);
    assert!(world.last > 100_000);
    let best = |read: &dyn Fn()| {
        let once = || {
            let begun = Instant::now();
            read();
            begun.elapsed()
        };
        (0..5).map(|_| once()).min().unwrap()
    };
    let end = best(&|| {
        world.record.late(120, 0).unwrap();
    });
    let middle = best(&|| {
        world.record.stretch(50_000, 50_200).unwrap();
    });
    crate::model::cli::out(&format!(
        "{} events: the last 120 in {end:?}, 200 in the middle in {middle:?}",
        world.last
    ));
    assert!(end < WITHIN && middle < WITHIN, "{end:?}, {middle:?}");
}
