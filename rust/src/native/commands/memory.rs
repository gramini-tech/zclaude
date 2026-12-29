//! `/memory`: the instructions, rules and notes that a session starts from.
#![expect(
    clippy::unnecessary_wraps,
    reason = "reports have one shape, and some can fail"
)]

use super::reports::{ABOUT, pairs, tokens};
use super::{At, Shown};
use crate::native::boot::instructions::Instructions;
use crate::native::boot::settings::Settings;
use crate::native::boot::skills::first_sentence;
use crate::native::boot::taught::{Entry, Taught};
use crate::native::boot::{EXCLUDES, Places, markdown_in};
use crate::session::block::{Block, Unit};

fn listed(title: &str, rows: Vec<(String, String)>) -> Option<Block> {
    (!rows.is_empty()).then(|| pairs(title, "", rows))
}

fn files(places: &Places) -> Option<Block> {
    let size = |text: &str| Unit::Tokens.say(tokens(text.len()));
    let without = Settings::read(places).unwrap_or_default().names(EXCLUDES);
    let read = Instructions::read(places, std::env::home_dir(), &without);
    let always = read.always.iter();
    let always = always.map(|told| (told.path.display().to_string(), size(&told.text)));
    let some = read.when.iter().map(|when| {
        let says = format!("{}, for {}", size(&when.told.text), when.paths.join(", "));
        (when.told.path.display().to_string(), says)
    });
    listed("Instruction files", always.chain(some).collect())
}

fn row(entry: &Entry) -> (String, String) {
    let when = entry.when.as_ref();
    let when = when.map_or_else(String::new, |when| format!(" (when: {when})"));
    let says = first_sentence(&entry.about, ABOUT);
    (entry.name.clone(), format!("{says}{when}"))
}

/// Whether the person agreed to what came with the project, if any did.
fn is_agreed(places: &Places) -> bool {
    places.is_trusted() || !places.own().join("rules").is_dir()
}

fn taught(places: &Places) -> [Option<Block>; 2] {
    let agreed = is_agreed(places).then(|| places.own());
    let taught = agreed.map(|own| Taught::read(&own)).unwrap_or_default();
    let rows = |all: &[Entry]| all.iter().map(row).collect();
    [
        listed(
            "Rules that the project taught (.cdeck/rules)",
            rows(&taught.rules),
        ),
        listed("Notes on the project (.cdeck/memory)", rows(&taught.memory)),
    ]
}

fn notes(places: &Places) -> Option<Block> {
    let count = markdown_in(&places.memory()).len();
    let folder = places.memory().display().to_string();
    (count > 0).then(|| Block::text(format!("{count} more notes are in {folder}.")))
}

pub fn memory(at: &At, _: &str) -> Shown {
    let places = at.places();
    let [rules, facts] = taught(&places);
    let all = [files(&places), rules, facts, notes(&places)];
    let mut blocks: Vec<Block> = all.into_iter().flatten().collect();
    if blocks.is_empty() {
        blocks.push(Block::text("Nothing is written down for this project."));
    }
    let more = "/remember <what> adds to it, and /house shows what was learned by itself.";
    blocks.push(Block::text(more));
    Ok(blocks)
}
