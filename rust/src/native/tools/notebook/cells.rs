//! A notebook put together again from the text that shows its cells.

use serde::Serialize as _;
use serde_json::ser::{PrettyFormatter, Serializer};
use serde_json::{Map, Value, json};

use super::{HEAD, is_guarded, joined, name_of};
use crate::session::ids::SessionId;

/// One cell as the text has it.
struct Cell {
    kind: String,
    /// Empty for a new one.
    name: String,
    source: String,
}

fn cells_of(text: &str) -> Result<Vec<Cell>, String> {
    let mut cells: Vec<Cell> = Vec::new();
    for line in text.lines() {
        if let Some((kind, name)) = line.strip_prefix(HEAD).and_then(|l| l.split_once(']')) {
            cells.push(Cell {
                kind: kind.to_owned(),
                name: name.trim().to_owned(),
                source: String::new(),
            });
        } else if let Some(cell) = cells.last_mut() {
            let own = line.strip_prefix('\\').filter(|own| is_guarded(own));
            cell.source.push_str(own.unwrap_or(line));
            cell.source.push('\n');
        } else if !line.trim().is_empty() {
            return Err(format!(
                "A notebook is a list of cells: each begins with a line such as `{HEAD}code]` or `{HEAD}markdown]`."
            ));
        }
    }
    for cell in &mut cells {
        // The last line end stands between two cells.
        cell.source.pop();
    }
    Ok(cells)
}

/// The notebook `was` with the cells that the text has.
pub(super) fn put(text: &str, was: Option<&[u8]>) -> Result<Vec<u8>, String> {
    let empty = json!({ "cells": [], "metadata": {}, "nbformat": 4, "nbformat_minor": 5 });
    let mut book: Value = was
        .and_then(|was| serde_json::from_slice(was).ok())
        .unwrap_or(empty);
    let has_ids = book.get("nbformat_minor").and_then(Value::as_u64) >= Some(5);
    let mut there = there(&mut book);
    let cells = cells_of(text)?.into_iter().map(|cell| {
        let old = taken(&cell, &mut there)?;
        Ok(made(&cell, old, has_ids))
    });
    let cells = cells.collect::<Result<Vec<Value>, String>>()?;
    if let Some(book) = book.as_object_mut() {
        book.insert("cells".to_owned(), cells.into());
    }
    Ok(written(&book, was))
}

/// The cells that a notebook has, by name; they are taken out of it.
fn there(book: &mut Value) -> Vec<(String, Value)> {
    let cells = book.get_mut("cells").and_then(Value::as_array_mut);
    let cells = cells.map(std::mem::take).unwrap_or_default();
    cells.into_iter().enumerate().map(named).collect()
}

/// The cell that this one was, if it is no new one.
fn taken(cell: &Cell, there: &mut Vec<(String, Value)>) -> Result<Option<Value>, String> {
    let at = there.iter().position(|(name, _)| *name == cell.name);
    match at {
        Some(at) => Ok(Some(there.swap_remove(at).1)),
        None if cell.name.is_empty() => Ok(None),
        None => Err(format!(
            "There is no cell {:?}, or it is there twice. A new cell has a line without a name: `{HEAD}{}]`.",
            cell.name, cell.kind
        )),
    }
}

fn named((n, cell): (usize, Value)) -> (String, Value) {
    (name_of(&cell, n), cell)
}

/// A cell as the file has it. What a changed one had put out is no longer true of it.
fn made(cell: &Cell, old: Option<Value>, has_ids: bool) -> Value {
    match old {
        Some(old) if is_same(cell, &old) => old,
        Some(Value::Object(old)) => changed(cell, old, has_ids),
        _ => changed(cell, Map::new(), has_ids),
    }
}

fn is_same(cell: &Cell, old: &Value) -> bool {
    old.get("cell_type").and_then(Value::as_str) == Some(&*cell.kind)
        && joined(old.get("source")) == cell.source
}

fn changed(cell: &Cell, mut new: Map<String, Value>, has_ids: bool) -> Value {
    let lines: Vec<&str> = cell.source.split_inclusive('\n').collect();
    if has_ids && !new.contains_key("id") {
        new.insert("id".to_owned(), name().into());
    }
    new.insert("cell_type".to_owned(), cell.kind.as_str().into());
    new.entry("metadata").or_insert_with(|| json!({}));
    new.insert("source".to_owned(), json!(lines));
    let ran = [("execution_count", Value::Null), ("outputs", json!([]))];
    for (key, nothing) in ran {
        if cell.kind == "code" {
            new.insert(key.to_owned(), nothing);
        } else {
            new.shift_remove(key);
        }
    }
    Value::Object(new)
}

/// A name for a new cell.
fn name() -> String {
    SessionId::fresh().as_str().chars().take(8).collect()
}

/// The notebook as it was written before: with the same step to the right, and its last line end.
fn written(book: &Value, was: Option<&[u8]>) -> Vec<u8> {
    let was = String::from_utf8_lossy(was.unwrap_or(b"{\n \"\n")).into_owned();
    let second = was.lines().nth(1).unwrap_or_default();
    let step: String = second.chars().take_while(|c| c.is_whitespace()).collect();
    let mut out = Vec::new();
    let form = PrettyFormatter::with_indent(step.as_bytes());
    let _ = book.serialize(&mut Serializer::with_formatter(&mut out, form));
    if was.ends_with('\n') {
        out.push(b'\n');
    }
    out
}
