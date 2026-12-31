//! The conversation as a Markdown file: what was said, what was answered, and which calls were made.

use std::fmt::Write as _;
use std::path::PathBuf;

use super::At;
use crate::model::logger::redact_shown;
use crate::model::spelling::slug;
use crate::native::gate::act::real;
use crate::native::tools::about::summary;
use crate::native::tools::resolve;
use crate::session::block::{Block, say_all};
use crate::session::event::{Author, Body, Call, Event, Part, RunEnd};
use crate::session::reading::live;

fn heading(by: &Author) -> &'static str {
    match by {
        Author::Owner { .. } => "You",
        Author::Session { .. } | Author::Peer(_) => "Another session",
        Author::Harness => "cdeck",
    }
}

fn called(call: &Call, events: &[&Event], at: &At) -> String {
    let how = events.iter().find_map(|event| match &event.body {
        Body::Ran { call: id, how, .. } if *id == call.id => Some(how),
        _ => None,
    });
    let end = match how {
        Some(RunEnd::Ok) => "",
        Some(RunEnd::Denied(_)) => " (refused)",
        Some(_) => " (failed)",
        None => " (no result)",
    };
    let about = summary(&call.input, &at.cx.cwd).replace('`', "'");
    format!("- `{}` {about}{end}\n", call.name)
}

fn markdown(at: &At, events: &[&Event]) -> String {
    let opened = at.cx.journal.opened();
    let title = at.cx.journal.now().title;
    let mut out = format!(
        "# {title}\n\nSession {}, in {}.\n",
        opened.id,
        opened.cwd.display()
    );
    let mut last = "";
    for event in events {
        let (by, text) = match &event.body {
            Body::Said { by, content, .. } => (heading(by), say_all(content)),
            Body::Replied { parts, .. } => {
                let mut text = String::new();
                for part in parts {
                    match part {
                        Part::Text { text: said } => {
                            let _ = writeln!(text, "{}\n", said.trim());
                        }
                        Part::Call(call) => text.push_str(&called(call, events, at)),
                        _ => {}
                    }
                }
                ("Answer", text)
            }
            Body::Folded { .. } => ("cdeck", "The conversation was folded up here.".to_owned()),
            _ => continue,
        };
        if text.trim().is_empty() {
            continue;
        }
        if by != last {
            let _ = write!(out, "\n## {by}\n");
            last = by;
        }
        let _ = write!(out, "\n{}\n", text.trim());
    }
    redact_shown(&out)
}

/// Where it is written: a file that was named, else one of cdeck's own.
fn place(at: &At, named: &str) -> PathBuf {
    let journal = &at.cx.journal;
    if !named.is_empty() {
        return resolve(&at.cx.cwd, named);
    }
    let id: String = journal.opened().id.as_str().chars().take(8).collect();
    let name = slug(&journal.now().title);
    let folder = journal.home().root().join("exports");
    folder.join(format!("{id}-{name}.md"))
}

pub fn export(at: &At, named: &str) -> Result<Vec<Block>, String> {
    let events = at.events()?;
    let text = markdown(at, &live(&events));
    // Its folder may be reached by a link.
    let path = real(&place(at, named));
    if !named.is_empty() && path.exists() {
        return Err(format!(
            "{} is there already: name another file.",
            path.display()
        ));
    }
    // It is written by cdeck and not by a tool, and holds to the same fence.
    let laws = at.cx.gate.laws();
    let is_own = named.is_empty();
    if !is_own && !laws.fence.may_write(&path) {
        return Err(format!(
            "{} is outside what this session may write in.",
            path.display()
        ));
    }
    let written = path
        .parent()
        .map_or(Ok(()), std::fs::create_dir_all)
        .and_then(|()| crate::native::files::write(&path, text.as_bytes()));
    written.map_err(|error| format!("{}: {error}", path.display()))?;
    let machine = &at.cx.journal.opened().machine;
    Ok(vec![Block::text(format!(
        "Written to {} on {machine}.",
        path.display()
    ))])
}
