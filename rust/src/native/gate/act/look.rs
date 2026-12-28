//! What each operation of a `look` reads.

use std::path::Path;

use serde_json::{Value, json};

use super::{Act, Kind, copy, real, set};
use crate::native::tools::resolve;

/// Those of a list of `{read: ..}`, `{find: ..}`, `{list: ..}` and `{ask: ..}`. A question looks through a
/// folder; each reading that comes of it is judged by itself.
#[must_use]
pub fn looks(ops: &[Value], cwd: &Path) -> Vec<Act> {
    ops.iter().map(|op| look(op, cwd)).collect()
}

fn look(op: &Value, cwd: &Path) -> Act {
    let (tool, key, named, mut given) = if let Some(read) = op.get("read") {
        ("Read", "file_path", read.get("path"), lines(read))
    } else if let Some(find) = op.get("find") {
        let mut given = json!({});
        copy(
            find,
            &mut given,
            &[("pattern", "pattern"), ("glob", "glob")],
        );
        ("Grep", "path", find.get("in"), given)
    } else {
        let all = json!({ "pattern": "*" });
        let place = op.pointer("/list/path").or_else(|| op.pointer("/ask/in"));
        ("Glob", "path", place, all)
    };
    let named = named.and_then(Value::as_str).unwrap_or(".");
    // A kept output is the session's own.
    let at = if named.trim().starts_with('#') {
        cwd.to_owned()
    } else {
        real(&resolve(cwd, named))
    };
    set(&mut given, key, json!(at.to_string_lossy()));
    Act::new(tool, given, Kind::Read(at))
}

/// The lines that a reading wants, as where it starts and how many.
fn lines(read: &Value) -> Value {
    let line = |key: &str| read.get(key).and_then(Value::as_u64);
    let mut given = json!({});
    if let Some(from) = line("from") {
        set(&mut given, "offset", json!(from));
    }
    if let Some(to) = line("to") {
        let limit = (to + 1).saturating_sub(line("from").unwrap_or(1));
        set(&mut given, "limit", json!(limit));
    }
    given
}
