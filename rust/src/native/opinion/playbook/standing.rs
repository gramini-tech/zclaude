//! Where a skill that was begun stands: the phase that is open, and what its record leaves out.

use super::{Exit, Phase, Playbook, done_of, record, stage_of, verdict};
use crate::native::boot::skills::Skill;
use crate::native::opinion::Work;
use crate::native::prompt::around;
use crate::native::tools::Cx;

fn book_of(skill: &Skill, cx: &Cx) -> Option<Playbook> {
    let dir = skill.path.parent()?;
    let raw = std::fs::read_to_string(dir.join("playbook.json")).ok()?;
    let text = skill.text("", &around(cx)).ok()?;
    Playbook::read(&raw, dir, &text).ok()
}

/// The phase that a skill which was begun is in. `None` where nothing is left to go on with: also
/// where a reader has found that the work ends here.
#[must_use]
pub fn open_phase(skill: &Skill, cx: &Cx) -> Option<String> {
    let book = book_of(skill, cx)?;
    let key = stage_of(&skill.name);
    let done = cx.past.judge(cx, |work| done_of(work, &key)).flatten()?;
    let phase = book.phases.iter().find(|p| !done.contains(&p.id))?;
    (!is_over(&book, phase, cx)).then(|| phase.section.clone())
}

fn is_over(book: &Playbook, phase: &Phase, cx: &Cx) -> bool {
    phase.exit.iter().any(|exit| {
        let Exit::Verdict { section, reader } = exit else {
            return false;
        };
        let part = book.part(&cx.gate.laws().places.root, section);
        let part = part.unwrap_or_default();
        let falls = |work: &Work<'_>| verdict::ends_it(work, reader, &part);
        cx.past.judge(cx, falls).unwrap_or_default()
    })
}

/// What the person said that the record of a skill's document leaves out.
#[must_use]
pub fn unrecorded(skill: &Skill, cx: &Cx) -> Option<String> {
    let book = book_of(skill, cx)?;
    let exits = book.phases.iter().flat_map(|phase| &phase.exit);
    let left = exits.filter_map(|exit| match exit {
        Exit::Record(name) => {
            let part = book.part(&cx.gate.laws().places.root, name).ok()?;
            cx.past
                .judge(cx, |work| record::unquoted(work, name, &part))
        }
        _ => None,
    });
    left.flatten().next()
}
