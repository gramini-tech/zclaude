//! PDFs in `look`: as text, by `pdftotext` where it is here. One without text in it, or on a machine
//! without that program, is shown to the model as it is, if it is short.

use std::fmt::Write as _;
use std::path::Path;
use std::process::Command;
use std::time::Duration;

use serde_json::Value;

use super::SHOWN;
use super::ops::{Op, ReadOp, op_of};
use crate::model::logger::redact_shown;
use crate::model::pool::blocking;
use crate::model::proc;
use crate::native::tools::{Cx, resolve, shown_path};
use crate::session::block::Block;

/// Pages that are read where nobody says how many.
const PAGES: u64 = 20;
/// One that is larger is not shown whole: a page costs a model some 2,000 tokens.
const WHOLE: u64 = 4 * 1024 * 1024;
const LIMIT: Duration = Duration::from_secs(60);

/// The read of a PDF that an operation is.
pub fn read_of(op: &Value) -> Option<ReadOp> {
    match op_of(op.clone()) {
        Ok(Op::Read(op)) => {
            let end = Path::new(op.path.trim()).extension();
            let is_one = end.is_some_and(|end| end.eq_ignore_ascii_case("pdf"));
            is_one.then_some(op)
        }
        _ => None,
    }
}

/// The pages `from` to `to` of a PDF.
pub async fn read(op: &ReadOp, cx: &Cx) -> Result<Vec<Block>, String> {
    let path = resolve(&cx.cwd, &op.path);
    let name = shown_path(&cx.cwd, &path);
    let from = op.from.unwrap_or(1).max(1);
    let to = op.to.unwrap_or(from + PAGES - 1).max(from);
    let text = text_of(&path, from, to + 1).await;
    if let Some(text) = text.as_deref().filter(|text| !text.trim().is_empty()) {
        return Ok(vec![Block::text(pages(&name, text, from, to))]);
    }
    let most = if op.from.is_none() { WHOLE } else { 0 };
    whole(&path, name, (most, text.is_some()), cx).await
}

/// The PDF itself, for a model to look at, where it is no larger than `most`.
async fn whole(
    path: &Path,
    name: String,
    (most, has_program): (u64, bool),
    cx: &Cx,
) -> Result<Vec<Block>, String> {
    let (piles, path) = (cx.piles.clone(), path.to_owned());
    let keep = move || {
        let is_short = std::fs::metadata(&path)?.len() <= most;
        is_short
            .then(|| piles.keep(&std::fs::read(&path)?))
            .transpose()
    };
    let kept = blocking(keep).await;
    let pile = kept.map_err(|error: std::io::Error| format!("{name}: {error}"))?;
    let pile = pile.ok_or_else(|| unread(&name, has_program))?;
    Ok(vec![Block::Image { pile, alt: name }])
}

fn unread(name: &str, has_program: bool) -> String {
    if has_program {
        format!(
            "{name} has no text on these pages: they are pictures. `pdftoppm -r 80 -png -f <page> -l <page> {name} tmp/page` makes one that you can look at."
        )
    } else {
        format!(
            "{name} is read by `pdftotext`, which is not here. It comes with poppler: brew install poppler, apt install poppler-utils, winget install oschwartz10612.Poppler. Ask the user."
        )
    }
}

/// What `pdftotext` makes of the pages, each ended by a form feed. `None` where it does not run.
async fn text_of(path: &Path, from: u64, to: u64) -> Option<String> {
    let mut command = Command::new("pdftotext");
    command.args(["-layout", "-enc", "UTF-8"]);
    command.args(["-f", &from.to_string(), "-l", &to.to_string()]);
    command.arg(path).arg("-");
    let ran = proc::awaited(command, None, LIMIT).await.ok()?;
    ran.ok.then_some(ran.stdout)
}

/// The pages under their numbers, as much as one call shows.
fn pages(name: &str, text: &str, from: u64, to: u64) -> String {
    let mut out = format!("{name}\n");
    for (page, text) in (from..).zip(text.trim_end_matches('\u{c}').split('\u{c}')) {
        if page > to || out.len() + text.len() > SHOWN {
            let last = page - 1;
            let _ = write!(out, "[pages {from} to {last}; `from` {page} goes on]");
            break;
        }
        let lines = text.lines().map(str::trim_end);
        let lines: Vec<&str> = lines.filter(|line| !line.is_empty()).collect();
        let _ = writeln!(out, "Page {page}\n{}", lines.join("\n"));
    }
    redact_shown(&out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn pages_stand_under_their_numbers_and_say_that_there_are_more() {
        let said = pages("a.pdf", "One  \n\n\nmore\u{c}Two\u{c}Three\u{c}", 4, 5);
        assert_eq!(
            said,
            "a.pdf\nPage 4\nOne\nmore\nPage 5\nTwo\n[pages 4 to 5; `from` 6 goes on]"
        );
        assert_eq!(pages("a.pdf", "One\u{c}", 1, 20), "a.pdf\nPage 1\nOne\n");
    }

    #[test]
    fn only_the_read_of_a_pdf_is_one() {
        let is_one = |op: Value| {
            let ops = super::super::operations(&json!({ "ops": [op] }));
            ops.iter().any(|op| read_of(op).is_some())
        };
        assert!(is_one(json!({ "read": "docs/A.PDF", "from": 2 })));
        assert!(!is_one(json!({ "read": "a.rs" })));
        assert!(!is_one(json!({ "find": "x", "in": "a.pdf" })));
    }

    #[tokio::test]
    async fn one_without_text_is_shown_as_it_is_and_a_long_one_is_not() {
        let (_dir, cx) = crate::native::tools::testkit::cx();
        std::fs::write(cx.cwd.join("scan.pdf"), "%PDF-1.7 nothing in it").unwrap();
        let op = |from| ReadOp {
            path: "scan.pdf".into(),
            from,
            to: None,
        };
        let shown = read(&op(None), &cx).await.unwrap();
        assert!(matches!(&shown[..], [Block::Image { alt, .. }] if alt == "scan.pdf"));
        assert!(read(&op(Some(3)), &cx).await.is_err());
        let gone = ReadOp {
            path: "gone.pdf".into(),
            from: None,
            to: None,
        };
        assert!(
            read(&gone, &cx)
                .await
                .unwrap_err()
                .starts_with("gone.pdf: ")
        );
    }
}
