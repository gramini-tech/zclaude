//! The files that a prompt points at with an `@`.

use serde_json::{Value, json};

use super::FILE_MAX;
use crate::native::tools::look::looked;
use crate::native::tools::{Cx, resolve};
use crate::session::block::{Block, say_all};

/// What to read for a name: a file, a folder, or the lines of one as in `a.rs#5-10`.
fn read_for(name: &str, cx: &Cx) -> Option<Value> {
    let is_there = |path: &str| resolve(&cx.cwd, path).exists();
    if is_there(name) {
        return Some(json!({ "path": name }));
    }
    let (path, lines) = name.rsplit_once('#')?;
    let lines = lines.trim_end_matches(|c: char| !c.is_ascii_digit());
    let (from, to) = lines.split_once('-').unwrap_or((lines, lines));
    let (from, to) = (from.parse::<u64>().ok()?, to.parse::<u64>().ok()?);
    is_there(path).then(|| json!({ "path": path, "from": from, "to": to }))
}

/// What is told of a file that the person names, and its text.
pub(super) fn pointed_at(name: &str, cx: &Cx) -> Option<(String, Option<String>)> {
    let read = read_for(name, cx)?;
    let done = looked(&json!({ "ops": [{ "read": read }] }), cx);
    if done.shown.iter().any(|b| matches!(b, Block::Image { .. })) {
        return Some((format!("{name} is an image: open it with `look`."), None));
    }
    let content = say_all(&done.shown);
    let cut = content.floor_char_boundary(FILE_MAX);
    let head = content.get(..cut).unwrap_or_default().to_owned();
    let goes_on = if cut < content.len() {
        " (its first part; `look` gives the rest)"
    } else {
        ""
    };
    Some((format!("The user points at {name}{goes_on}:"), Some(head)))
}
