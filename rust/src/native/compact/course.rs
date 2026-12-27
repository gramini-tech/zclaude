//! What the model itself said and did in a stretch that is folded up, in order: its words as they
//! were, and a line for each command, edit and child. A summary keeps facts and loses the way that
//! led to them; what stands here was never retold.

use crate::native::opinion::{Step, edited, steps};
use crate::native::team::said_of;
use crate::session::block::Block;
use crate::session::event::{Body, Event, Part};
use crate::session::handoff::{SAID, last_within};

/// All of it, in bytes: about 10,000 tokens. The oldest goes first.
const MOST: usize = 30_000;
/// Of one message.
const WORDS: usize = 2_000;

/// The course of events up to a request that had read no further than `upto`.
#[must_use]
pub fn course(events: &[&Event], upto: u64) -> String {
    let steps = steps(events);
    let parent = events.iter().find_map(|event| match &event.body {
        Body::Opened(opened) => opened.parent.as_ref(),
        _ => None,
    });
    let mut said = 0;
    let lines = events.iter().filter_map(|event| {
        let is_read = event.seq <= upto;
        match &event.body {
            Body::Told { key, value, .. } if key == SAID => {
                said += value["said"].as_array().map_or(0, Vec::len);
                None
            }
            Body::Said { by, .. } if is_read && by.leads(parent) => {
                said += 1;
                Some(format!("[the user's message {said}]"))
            }
            Body::Replied {
                parts, upto: read, ..
            } => own(parts).filter(|_| *read < upto),
            Body::Ran { .. } if is_read => {
                let step = steps.iter().find(|step| step.seq == event.seq);
                step.and_then(done)
            }
            _ => None,
        }
    });
    last_of(&lines.collect::<Vec<_>>())
}

/// As many of the last lines as fit, and how many are left out before them.
fn last_of(lines: &[String]) -> String {
    let kept = last_within(lines, MOST);
    match lines.len() - kept.len() {
        0 => kept.join("\n"),
        left => format!("[{left} earlier entries are left out]\n{}", kept.join("\n")),
    }
}

/// The words of a reply.
fn own(parts: &[Part]) -> Option<String> {
    let words = parts.iter().filter_map(|part| match part {
        Part::Text { text } => Some(text.trim()),
        _ => None,
    });
    let words = words.collect::<Vec<_>>().join("\n");
    let cut = words.floor_char_boundary(WORDS);
    match words.get(..cut) {
        None | Some("") => None,
        Some(start) if cut < words.len() => Some(format!("{start} [..]")),
        Some(all) => Some(all.to_owned()),
    }
}

/// A call that did something, in one line; what only read is left out.
fn done(step: &Step<'_>) -> Option<String> {
    let number = step.shown.iter().find_map(|block| match block {
        Block::Output { pile, .. } => Some(format!(" #{}", pile.as_str())),
        _ => None,
    });
    let ran = step.command().map(|command| {
        let number = number.unwrap_or_default();
        format!("{}{number}", said_of(command, step.how))
    });
    let what = match step.name {
        "edit" => format!("edited {}", edited(step.input).join(", ")),
        "task" => format!("child: {}", step.input.pointer("/start/outcome")?.as_str()?),
        _ => String::new(),
    };
    let both: Vec<String> = [Some(what).filter(|w| !w.is_empty()), ran]
        .into_iter()
        .flatten()
        .collect();
    (!both.is_empty()).then(|| format!("- {}", both.join(", ")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::native::opinion::testkit::Log;

    fn all(log: &Log, upto: u64) -> String {
        course(&log.events.iter().collect::<Vec<_>>(), upto)
    }

    #[test]
    fn its_own_words_stay_in_order_with_a_line_for_each_thing_done() {
        let mut log = Log::new();
        log.said("Make the parser fast.");
        log.replied("The table is copied for each token; I will borrow it.");
        log.edit("src/parse.rs", None, "x");
        let look = log.asked("look", serde_json::json!({ "ops": [{ "read": "a" }] }));
        log.ran(&look, crate::session::event::RunEnd::Ok, "text", vec![]);
        log.shell("cargo test parse", 101, "1 failed");
        log.replied("Borrowing breaks the borrow in lex.rs, so that way is out.");
        log.said("Then try an arena.");
        assert_eq!(
            all(&log, u64::MAX),
            "[the user's message 1]\nThe table is copied for each token; I will borrow it.\n- edited src/parse.rs\n- `cargo test parse` (exit 101)\nBorrowing breaks the borrow in lex.rs, so that way is out.\n[the user's message 2]"
        );
        // A reply to a request that had read further stands in the tail, with all after it.
        let last = log.events.len() as u64;
        log.replied("The arena works.");
        if let Some(Body::Replied { upto, .. }) = log.events.last_mut().map(|e| &mut e.body) {
            *upto = last;
        }
        assert!(all(&log, last).ends_with("[the user's message 2]"));
        assert!(all(&log, u64::MAX).ends_with("The arena works."));
    }

    #[test]
    fn the_oldest_goes_first_and_one_message_cannot_fill_it() {
        let mut log = Log::new();
        log.replied("the first");
        for n in 0..40 {
            log.replied(&format!("{n} {}", "x".repeat(3000)));
        }
        let text = all(&log, u64::MAX);
        assert!(text.len() < MOST + 200, "{}", text.len());
        assert!(text.starts_with('['), "{}", &text[..60]);
        assert!(text.contains("earlier entries are left out") && !text.contains("the first"));
        assert!(text.contains("\n39 x") && text.ends_with("[..]"));
    }
}
