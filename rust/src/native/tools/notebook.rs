//! A Jupyter notebook as text: its cells one after the other, each below a line that names it. `look`
//! shows it so and `edit` changes it so; what stands beside a cell's text stays.

use std::fmt::Write as _;
use std::path::Path;

use serde_json::Value;

use crate::native::files::{LARGE, Text};

mod cells;
use cells::put;

/// What a cell's line begins with: `# %% [code] 3f2a`.
const HEAD: &str = "# %% [";
/// How much of one output is shown.
const OUTPUT: usize = 2000;

#[must_use]
pub fn is_one(path: &Path) -> bool {
    path.extension().is_some_and(|end| end == "ipynb")
}

/// A file as it is read and edited: a notebook by its cells, any other as it is. `None` when it is
/// no text.
#[must_use]
pub fn opened(path: &Path, bytes: &[u8]) -> Option<Text> {
    let cells = is_one(path).then(|| shown(bytes, false)).flatten();
    match cells {
        Some(cells) => Text::of(cells.as_bytes()),
        None => Text::of(bytes),
    }
}

/// The notebook at `path` in words, to read. `None` when it is none, or larger than anybody reads.
/// Blocking.
#[must_use]
pub fn in_words(path: &Path, len: u64) -> Option<String> {
    let bytes = (is_one(path) && len <= LARGE).then(|| std::fs::read(path).ok());
    shown(&bytes??, true)
}

/// The bytes of a file that was edited as `text`; `was` is what it was made of.
///
/// # Errors
///
/// The text of a notebook that is no list of cells.
pub fn closed(path: &Path, text: &Text, was: Option<&[u8]>) -> Result<Vec<u8>, String> {
    if !is_one(path) || (was.is_none() && text.text.trim_start().starts_with('{')) {
        return Ok(text.bytes());
    }
    let Some(was) = was else {
        return put(&text.text, None);
    };
    match shown(was, false) {
        Some(before) if before == text.text => Ok(was.to_vec()),
        Some(_) => put(&text.text, Some(was)),
        None => Ok(text.bytes()),
    }
}

/// Whether cells of a notebook that had run have not any more: what one puts out is of the code
/// that it had then.
#[must_use]
pub fn has_lost_a_run(path: &Path, was: &[u8], now: &[u8]) -> bool {
    let runs = |bytes: &[u8]| {
        let book: Option<Value> = serde_json::from_slice(bytes).ok();
        let cells = book.as_ref().and_then(|book| book.get("cells")?.as_array());
        let mut names = Vec::new();
        for (n, cell) in cells.into_iter().flatten().enumerate() {
            let count = cell.get("execution_count").and_then(Value::as_u64);
            names.extend(count.map(|_| name_of(cell, n)));
        }
        names
    };
    is_one(path) && {
        let left = runs(now);
        runs(was).iter().any(|name| !left.contains(name))
    }
}

/// The cells of a notebook, with what they put out where that is wanted. `None` when it is none.
fn shown(bytes: &[u8], with_outputs: bool) -> Option<String> {
    let book: Value = serde_json::from_slice(bytes).ok()?;
    let mut out = String::new();
    for (n, cell) in book.get("cells")?.as_array()?.iter().enumerate() {
        let kind = cell.get("cell_type").and_then(Value::as_str)?;
        let _ = writeln!(out, "{HEAD}{kind}] {}", name_of(cell, n));
        for line in joined(cell.get("source")).split('\n') {
            let guard = if is_guarded(line) { "\\" } else { "" };
            let _ = writeln!(out, "{guard}{line}");
        }
        let outputs = cell.get("outputs").and_then(Value::as_array);
        for output in outputs.into_iter().flatten().filter(|_| with_outputs) {
            let said = said(output);
            let short = said.get(..said.floor_char_boundary(OUTPUT));
            for line in short.unwrap_or_default().trim_end().lines() {
                let _ = writeln!(out, "#> {line}");
            }
        }
    }
    Some(out)
}

/// Whether a line of a cell's own text would be taken for the head of a cell.
fn is_guarded(line: &str) -> bool {
    line.trim_start_matches('\\').starts_with(HEAD)
}

/// What a cell is called: its id, or its number in a notebook of the time before cells had one.
fn name_of(cell: &Value, n: usize) -> String {
    let id = cell.get("id").and_then(Value::as_str);
    id.map_or_else(|| format!("#{}", n + 1), str::to_owned)
}

/// A text that may be a list of its lines.
fn joined(text: Option<&Value>) -> String {
    match text {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Array(lines)) => lines.iter().filter_map(Value::as_str).collect(),
        _ => String::new(),
    }
}

/// What a cell put out, in words.
fn said(output: &Value) -> String {
    if let Some(error) = output.get("ename").and_then(Value::as_str) {
        return format!("{error}: {}", joined(output.get("evalue")));
    }
    let Some(data) = output.get("data").and_then(Value::as_object) else {
        return joined(output.get("text"));
    };
    let picture = data.keys().find(|kind| kind.starts_with("image/"));
    picture.map_or_else(
        || joined(data.get("text/plain")),
        |kind| format!("[a picture, {kind}]"),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const BOOK: &str = "{\n \"cells\": [\n  {\n   \"cell_type\": \"markdown\",\n   \"id\": \"a1\",\n   \"metadata\": {},\n   \"source\": [\n    \"# Sales\"\n   ]\n  },\n  {\n   \"cell_type\": \"code\",\n   \"execution_count\": 3,\n   \"id\": \"b2\",\n   \"metadata\": {\n    \"tags\": [\n     \"keep\"\n    ]\n   },\n   \"outputs\": [\n    {\n     \"name\": \"stdout\",\n     \"output_type\": \"stream\",\n     \"text\": [\n      \"42\\n\"\n     ]\n    }\n   ],\n   \"source\": [\n    \"x = 42\\n\",\n    \"print(x)\"\n   ]\n  }\n ],\n \"metadata\": {},\n \"nbformat\": 4,\n \"nbformat_minor\": 5\n}\n";

    fn edited(change: impl Fn(&str) -> String) -> Result<String, String> {
        let path = Path::new("a.ipynb");
        let mut text = opened(path, BOOK.as_bytes()).unwrap();
        text.text = change(&text.text);
        closed(path, &text, Some(BOOK.as_bytes())).map(|b| String::from_utf8(b).unwrap())
    }

    #[test]
    fn a_notebook_is_shown_by_its_cells_and_comes_back_byte_for_byte() {
        let with = shown(BOOK.as_bytes(), true).unwrap();
        assert_eq!(
            with,
            "# %% [markdown] a1\n# Sales\n# %% [code] b2\nx = 42\nprint(x)\n#> 42\n"
        );
        assert_eq!(edited(str::to_owned).unwrap(), BOOK);
        // One cell changed: the rest of the file stays as it was written.
        let new = edited(|text| text.replace("# Sales", "# Costs\n\nof the year")).unwrap();
        let there = "    \"# Costs\\n\",\n    \"\\n\",\n    \"of the year\"\n";
        assert_eq!(new, BOOK.replace("    \"# Sales\"\n", there));
    }

    #[test]
    fn it_is_known_whether_a_change_cleared_a_run() {
        let has_lost = |from: &str, to: &str| {
            let new = edited(|text| text.replace(from, to)).unwrap();
            has_lost_a_run(Path::new("a.ipynb"), BOOK.as_bytes(), new.as_bytes())
        };
        assert!(has_lost("x = 42", "x = 43"));
        assert!(!has_lost("# Sales", "# Costs"), "it had never run");
    }

    #[test]
    fn a_changed_cell_loses_what_it_had_put_out_and_keeps_the_rest() {
        let new = edited(|text| text.replace("x = 42", "x = 43")).unwrap();
        let new: Value = serde_json::from_str(&new).unwrap();
        let cell = &new["cells"][1];
        assert_eq!(cell["outputs"], json!([]));
        assert_eq!(cell["execution_count"], Value::Null);
        assert_eq!(cell["metadata"]["tags"], json!(["keep"]));
        assert_eq!(cell["source"], json!(["x = 43\n", "print(x)"]));
    }

    #[test]
    fn cells_are_added_moved_and_dropped() {
        let new = edited(|text| {
            let (first, second) = text.split_at(text.find("# %% [code]").unwrap());
            format!("{second}# %% [code]\n\\# %% [not a cell]\n{first}")
        });
        let new: Value = serde_json::from_str(&new.unwrap()).unwrap();
        let cells = new["cells"].as_array().unwrap();
        assert_eq!(cells[0]["id"], "b2");
        assert_eq!(cells[0]["execution_count"], 3, "it was only moved");
        assert_eq!(cells[1]["source"], json!(["# %% [not a cell]"]));
        assert!(cells[1]["id"].as_str().is_some_and(|id| id.len() == 8));
        assert_eq!(cells[2]["id"], "a1");
        let dropped = edited(|text| text.split("# %% [code]").next().unwrap().to_owned());
        assert!(!dropped.unwrap().contains("b2"));
    }

    #[test]
    fn what_is_no_list_of_cells_is_refused_and_a_new_notebook_begins_with_one() {
        assert!(
            edited(|_| "x = 1".into())
                .unwrap_err()
                .contains("list of cells")
        );
        assert!(
            edited(|text| format!("{text}{text}"))
                .unwrap_err()
                .contains("twice")
        );
        let path = Path::new("new.ipynb");
        let text = Text::of(b"# %% [markdown]\nHello").unwrap();
        let new = closed(path, &text, None).unwrap();
        let book: Value = serde_json::from_slice(&new).unwrap();
        assert_eq!(book["cells"][0]["source"], json!(["Hello"]));
        assert_eq!(book["nbformat"], 4);
        // One that is given as the file has it stays as it is given.
        let raw = Text::of(BOOK.as_bytes()).unwrap();
        assert_eq!(closed(path, &raw, None).unwrap(), BOOK.as_bytes());
    }

    #[test]
    fn a_notebook_of_the_time_before_ids_goes_by_numbers() {
        let old = BOOK
            .replace("   \"id\": \"a1\",\n", "")
            .replace("   \"id\": \"b2\",\n", "")
            .replace("\"nbformat_minor\": 5", "\"nbformat_minor\": 2");
        let path = Path::new("a.ipynb");
        let mut text = opened(path, old.as_bytes()).unwrap();
        assert!(text.text.contains("# %% [code] #2"), "{}", text.text);
        text.text.push_str("# %% [markdown]\nend\n");
        let new = closed(path, &text, Some(old.as_bytes())).unwrap();
        assert!(!String::from_utf8(new).unwrap().contains("\"id\""));
    }
}
