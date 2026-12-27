//! What a look sends back. Text that the window has already and that is still the same is named where
//! it stands instead of being sent a second time; asked for once more after that, it is sent.

use std::path::Path;

use super::SHOWN;
use crate::native::opinion::{Work, window_since};
use crate::native::tools::Cx;
use crate::session::block::{Block, Ref};

/// Shorter ones cost no more than the words that would stand for them.
const LEAST: usize = 1024;

/// What was found, without what the model has before it, and as much as one call may show.
#[must_use]
pub fn answer(found: Vec<Block>, cx: &Cx) -> Vec<Block> {
    let named = cx.past.judge(cx, |work| {
        let found = found.iter().cloned();
        found.map(|block| or_named(block, work)).collect()
    });
    let found: Vec<Block> = named.unwrap_or(found);
    let mut room = SHOWN;
    found
        .into_iter()
        .map(|block| fit(block, &mut room))
        .collect()
}

/// Take a block's text out of what is left of the call's room.
fn fit(block: Block, room: &mut usize) -> Block {
    let Block::Code { text, lang, at } = block else {
        return block;
    };
    if text.len() <= *room {
        *room -= text.len();
        return Block::Code { text, lang, at };
    }
    let cut = text.floor_char_boundary(*room);
    let cut = text
        .get(..cut)
        .and_then(|t| t.rfind('\n'))
        .map_or(0, |n| n + 1);
    *room = 0;
    let kept = text.get(..cut).unwrap_or_default();
    let lines = kept.lines().count();
    let left = text.lines().count() - lines;
    Block::Code {
        text: format!("{kept}[{left} more lines: this call is full, ask for them in another]"),
        lang,
        at,
    }
}

/// `block`, or a line in its place when this window holds the same lines of the same file.
fn or_named(block: Block, work: &Work<'_>) -> Block {
    let Block::Code {
        text,
        at: Some(Ref::File { path, line }),
        ..
    } = &block
    else {
        return block;
    };
    if text.len() < LEAST {
        return block;
    }
    let from = line.unwrap_or(1);
    let named = named(path, from, text);
    let since = window_since(&work.events);
    let looks = work.steps().iter().rev();
    let shown = looks
        .take_while(|step| step.seq > since)
        .filter(|step| step.name == "look")
        .flat_map(|step| step.shown);
    for before in shown {
        match before {
            Block::Text { text } if *text == named => return block,
            Block::Code {
                text: was,
                at: Some(Ref::File { path: of, line }),
                ..
            } if Path::new(of) == Path::new(path) && holds(was, line.unwrap_or(1), text, from) => {
                return Block::text(named);
            }
            _ => {}
        }
    }
    block
}

fn named(path: &str, from: u32, text: &str) -> String {
    let count = u32::try_from(text.lines().count()).unwrap_or(u32::MAX);
    let to = from.saturating_add(count).saturating_sub(1);
    format!(
        "{path}, lines {from} to {to}: you have been shown them in this conversation, and they are the same now. Use what stands there. If you ask for them once more, you get them."
    )
}

/// Whether `was`, which begins at line `began`, has `text` at line `from`.
fn holds(was: &str, began: u32, text: &str, from: u32) -> bool {
    let Some(skip) = from
        .checked_sub(began)
        .and_then(|n| usize::try_from(n).ok())
    else {
        return false;
    };
    let mut was = was.lines().skip(skip);
    text.lines().all(|line| was.next() == Some(line))
}

#[cfg(test)]
mod tests {
    use super::super::super::super::opinion::testkit::Log;
    use super::*;
    use crate::session::event::{Body, RunEnd};

    fn part(path: &str, from: u32, to: u32, change: &str) -> Block {
        let lines = (from..=to).map(|n| format!("{n} {}{change}", "word ".repeat(9)));
        let text = lines.collect::<Vec<_>>().join("\n");
        Block::Code {
            text,
            lang: None,
            at: Some(Ref::File {
                path: path.into(),
                line: (from > 1).then_some(from),
            }),
        }
    }

    fn shown(log: &mut Log, block: Block) {
        let call = log.asked("look", serde_json::json!({ "ops": [] }));
        log.push(Body::Ran {
            call,
            how: RunEnd::Ok,
            shown: vec![block],
            full: None,
            touched: vec![],
        });
    }

    #[test]
    fn lines_that_the_window_has_are_named_once_and_then_sent() {
        let mut log = Log::new();
        let whole = part("a.rs", 1, 200, "");
        assert_eq!(or_named(whole.clone(), &log.work()), whole);
        shown(&mut log, whole.clone());
        let some = part("a.rs", 40, 90, "");
        let named = or_named(some.clone(), &log.work());
        assert!(
            matches!(&named, Block::Text { text } if text.starts_with("a.rs, lines 40 to 90: ")),
            "{named:?}"
        );
        for other in [
            part("a.rs", 40, 90, "new"),
            part("b.rs", 40, 90, ""),
            part("a.rs", 180, 210, ""),
            part("a.rs", 3, 4, ""),
        ] {
            assert_eq!(or_named(other.clone(), &log.work()), other);
        }
        shown(&mut log, named);
        assert_eq!(or_named(some.clone(), &log.work()), some, "asked for again");
        shown(&mut log, some.clone());
        assert_ne!(or_named(some.clone(), &log.work()), some);
        log.push(Body::Window {
            system: "s".into(),
            tools: "t".into(),
            carried: None,
            upto: 0,
        });
        assert_eq!(or_named(some.clone(), &log.work()), some, "a new window");
    }
}
