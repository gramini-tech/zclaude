//! Reading one file: its lines, or a picture.

use std::borrow::Cow;
use std::fmt::Write as _;
use std::fs::{File, Metadata};
use std::io::{BufRead, BufReader, Cursor};
use std::path::{Path, PathBuf};

use ignore::WalkBuilder;

use super::ops::{ListOp, ReadOp};
use super::{LINE_MAX, SHOWN, WHOLE_MAX, list};
use crate::native::tools::{Cx, notebook, pile_file, resolve, shown_path};
use crate::session::block::{Block, Ref};

/// A file that a read asks for.
struct Wanted {
    path: PathBuf,
    /// As it is told.
    name: String,
    /// It is a stored output, and no file of the project.
    is_pile: bool,
}

impl Wanted {
    fn of(op: &ReadOp, cx: &Cx) -> Self {
        let pile = pile_file(cx, &op.path).map(|path| Self {
            path,
            name: op.path.trim().to_owned(),
            is_pile: true,
        });
        pile.unwrap_or_else(|| {
            let path = resolve(&cx.cwd, &op.path);
            Self {
                name: shown_path(&cx.cwd, &path),
                path,
                is_pile: false,
            }
        })
    }

    fn failed(&self, error: &std::io::Error) -> String {
        format!("{}: {error}", self.name)
    }

    /// A picture, where the file begins as one.
    fn picture(
        &self,
        reader: &mut dyn BufRead,
        size: u64,
        cx: &Cx,
    ) -> std::io::Result<Option<Block>> {
        if size > WHOLE_MAX || media_type(reader.fill_buf()?).is_none() {
            return Ok(None);
        }
        let mut bytes = Vec::new();
        reader.read_to_end(&mut bytes)?;
        let pile = cx.piles.keep(&bytes)?;
        let alt = self.name.clone();
        Ok(Some(Block::Image { pile, alt }))
    }

    /// The lines that are asked for.
    fn code(&self, reader: &mut dyn BufRead, op: &ReadOp) -> Result<Block, String> {
        let from = op.from.unwrap_or(1).max(1);
        let part = lines(reader, from, op.to.unwrap_or(u64::MAX));
        let part = part.map_err(|error| self.failed(&error))?;
        let end = self.path.extension().map(|end| end.to_string_lossy());
        Ok(Block::Code {
            text: part.said(&self.name, from)?,
            lang: end.map(Cow::into_owned).filter(|end| end.len() <= 8),
            at: Some(Ref::File {
                path: self.name.clone(),
                line: (from > 1).then(|| u32::try_from(from).unwrap_or(u32::MAX)),
            }),
        })
    }

    fn read(&self, op: &ReadOp, size: u64, cx: &Cx) -> Result<Block, String> {
        let failed = |error: std::io::Error| self.failed(&error);
        let words = notebook::in_words(&self.path, size);
        let mut reader = opened(&self.path, words).map_err(failed)?;
        if let Some(picture) = self.picture(&mut *reader, size, cx).map_err(failed)? {
            return Ok(picture);
        }
        if reader.fill_buf().map_err(failed)?.contains(&0) {
            return Err(format!("{} is binary, {size} bytes.", self.name));
        }
        let code = self.code(&mut *reader, op);
        if code.is_ok() && !self.is_pile {
            cx.files.saw(&self.path);
        }
        code
    }
}

pub(super) fn read(op: &ReadOp, cx: &Cx) -> Result<Block, String> {
    let wanted = Wanted::of(op, cx);
    let meta = std::fs::metadata(&wanted.path)
        .map_err(|error| missing(&wanted.name, &wanted.path, cx, &error))?;
    if meta.is_dir() {
        let path = Some(op.path.clone());
        return list(&ListOp { path, depth: None }, cx);
    }
    is_readable(op, &wanted.name, &meta)?;
    wanted.read(op, meta.len(), cx)
}

/// Whether a file is one that is read, or why it is not.
fn is_readable(op: &ReadOp, name: &str, meta: &Metadata) -> Result<(), String> {
    if !meta.is_file() {
        return Err(format!(
            "{name} is not an ordinary file, so it is not read."
        ));
    }
    let is_whole = op.from.is_none() && op.to.is_none();
    if is_whole && meta.len() > WHOLE_MAX {
        return Err(format!(
            "{name} has {} bytes: read a part with `from` and `to`, or search it.",
            meta.len()
        ));
    }
    Ok(())
}

/// A file to be read, or the text that it is read as.
fn opened(path: &Path, text: Option<String>) -> std::io::Result<Box<dyn BufRead>> {
    match text {
        Some(text) => Ok(Box::new(Cursor::new(text.into_bytes()))),
        None => Ok(Box::new(BufReader::new(File::open(path)?))),
    }
}

pub(super) struct Part {
    pub(super) text: String,
    pub(super) shown: u64,
    seen: u64,
    more: bool,
}

impl Part {
    /// The lines as they are told, or why there is none.
    fn said(self, name: &str, from: u64) -> Result<String, String> {
        let mut text = self.text;
        match (self.shown, self.seen) {
            (0, 0) => return Err(format!("{name} is empty.")),
            (0, seen) => return Err(format!("{name} has {seen} lines.")),
            _ => {}
        }
        if self.more {
            let last = from + self.shown - 1;
            let _ = write!(text, "[lines {from} to {last}; the file goes on]");
        }
        Ok(text)
    }
}

/// Lines `from` to `to`, at most what a call can show.
pub(super) fn lines(reader: &mut dyn BufRead, from: u64, to: u64) -> std::io::Result<Part> {
    let mut part = Part {
        text: String::new(),
        shown: 0,
        seen: 0,
        more: false,
    };
    let mut line = Vec::new();
    loop {
        line.clear();
        if reader.read_until(b'\n', &mut line)? == 0 {
            return Ok(part);
        }
        part.seen += 1;
        if part.seen < from {
            continue;
        }
        if part.seen > to {
            return Ok(part);
        }
        if part.text.len() >= SHOWN {
            part.more = true;
            return Ok(part);
        }
        let text = String::from_utf8_lossy(&line);
        push_line(&mut part.text, text.trim_end_matches('\n'));
        part.shown += 1;
    }
}

pub(super) fn push_line(out: &mut String, line: &str) {
    if line.len() > LINE_MAX {
        let cut = line.floor_char_boundary(LINE_MAX);
        let _ = write!(
            out,
            "{}[{} more bytes on this line]",
            line.get(..cut).unwrap_or_default(),
            line.len() - cut
        );
    } else {
        out.push_str(line);
    }
    out.push('\n');
}

/// The kinds of image a model takes, by their first bytes.
#[must_use]
pub fn media_type(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("image/png")
    } else if bytes.starts_with(b"\xff\xd8\xff") {
        Some("image/jpeg")
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        Some("image/gif")
    } else if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP") {
        Some("image/webp")
    } else {
        None
    }
}

/// What a PDF begins with.
const PDF: &[u8] = b"%PDF-";

/// What kind of block a model takes these bytes as, and what they are: an image or a PDF.
#[must_use]
pub fn kind_of(bytes: &[u8]) -> Option<(&'static str, &'static str)> {
    if bytes.starts_with(PDF) {
        return Some(("document", "application/pdf"));
    }
    Some(("image", media_type(bytes)?))
}

/// Why a path could not be opened, with files of that name elsewhere when there are any.
pub(super) fn missing(name: &str, path: &Path, cx: &Cx, error: &std::io::Error) -> String {
    if error.kind() != std::io::ErrorKind::NotFound {
        return format!("{name}: {error}");
    }
    let near: Vec<String> = path
        .file_name()
        .map(|file| {
            WalkBuilder::new(&cx.cwd)
                .max_depth(Some(8))
                .build()
                .flatten()
                .filter(|e| e.file_name() == file)
                .take(3)
                .map(|e| shown_path(&cx.cwd, e.path()))
                .collect()
        })
        .unwrap_or_default();
    if near.is_empty() {
        format!("{name} does not exist.")
    } else {
        format!("{name} does not exist. There is {}.", near.join(", "))
    }
}
