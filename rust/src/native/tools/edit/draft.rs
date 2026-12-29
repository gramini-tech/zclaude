//! The files of a call as it will leave them: nothing is written before all changes are made here.

use std::collections::BTreeMap;
use std::ops::Range;
use std::path::{Path, PathBuf};

use super::{Change, Changed, replace};
use crate::model::logger::{MASK, redact_shown};
use crate::native::files::{LARGE, Since, Text};
use crate::native::gate::act::real;
use crate::native::tools::{Cx, notebook, resolve, shown_path};

/// A file as this call will leave it.
#[derive(Debug)]
struct Draw {
    /// `None`: it was not there.
    was: Option<Vec<u8>>,
    /// `None`: it will not be there.
    now: Option<Text>,
    /// The notebook that `now` shows the cells of.
    made_of: Option<Vec<u8>>,
    /// What this call wrote into it so far.
    written: Vec<Range<usize>>,
    /// Lines that somebody else had changed.
    news: Option<String>,
}

#[derive(Debug, Default)]
pub(super) struct Draft {
    files: BTreeMap<PathBuf, Draw>,
}

/// What one change does to its file.
enum What<'a> {
    Replace(&'a str, &'a str),
    Create(&'a str),
    Delete,
    Move(&'a str),
}

impl Change {
    fn what(&self) -> Result<What<'_>, &'static str> {
        let words = self.old.is_some() || self.new.is_some();
        match (words, &self.create, self.delete, &self.move_to) {
            (true, None, false, None) => match (&self.old, &self.new) {
                (Some(old), Some(new)) => Ok(What::Replace(old, new)),
                _ => Err("`old` and `new` go together."),
            },
            (false, Some(text), false, None) => Ok(What::Create(text)),
            (false, None, true, None) => Ok(What::Delete),
            (false, None, false, Some(to)) => Ok(What::Move(to)),
            _ => Err("a change has `old` and `new`, or `create`, or `delete`, or `move_to`."),
        }
    }

    /// Whether it would write stars for a secret that `there` has and that was not shown.
    fn hides(&self, there: &str) -> bool {
        let mut written = self.create.iter().chain(&self.old).chain(&self.new);
        written.any(|text| text.contains(MASK))
            && !there.contains(MASK)
            && redact_shown(there) != there
    }
}

impl Draw {
    fn of(path: &Path, name: &str, cx: &Cx) -> Result<Self, String> {
        let was = read(path, name)?;
        let text = was.as_deref().map(|bytes| {
            let text = notebook::opened(path, bytes);
            text.ok_or_else(|| format!("{name} is not UTF-8 text: change it with a command."))
        });
        let news = match cx.files.since(path) {
            Since::Changed(lines) => Some(lines.unwrap_or_default()),
            Since::NeverSeen | Since::Same => None,
        };
        Ok(Self {
            now: text.transpose()?,
            made_of: was.clone().filter(|_| notebook::is_one(path)),
            was,
            written: vec![],
            news,
        })
    }

    fn create(&mut self, text: &str, is_new: bool) -> Result<(), String> {
        match (&mut self.now, &self.news) {
            (None, _) => self.now = Text::of(text.as_bytes()),
            (Some(_), Some(lines)) => {
                return Err(format!(
                    " was changed since you read it:\n{lines}Read it again before you replace it."
                ));
            }
            (Some(_), None) if is_new && self.written.is_empty() => {
                return Err(" exists: read it before you replace it.".to_owned());
            }
            (Some(there), None) => text.clone_into(&mut there.text),
        }
        self.written = std::iter::once(0..text.len()).collect();
        Ok(())
    }
}

impl Draft {
    fn open(&mut self, path: &Path, name: &str, cx: &Cx) -> Result<&mut Draw, String> {
        if !self.files.contains_key(path) {
            self.files
                .insert(path.to_owned(), Draw::of(path, name, cx)?);
        }
        let gone = || format!("{name} is gone.");
        self.files.get_mut(path).ok_or_else(gone)
    }

    /// Make one more change.
    pub(super) fn make(&mut self, change: &Change, cx: &Cx) -> Result<(), String> {
        let path = real(&resolve(&cx.cwd, &change.path));
        let name = shown_path(&cx.cwd, &path);
        let what = change.what().map_err(|why| format!("{name}: {why}"))?;
        let is_new = matches!(cx.files.since(&path), Since::NeverSeen);
        let file = self.open(&path, &name, cx)?;
        let there = file.now.as_ref().map(|there| there.text.as_str());
        if there.is_some_and(|there| change.hides(there)) {
            return Err(format!(
                "{name}: `{MASK}` stands for a secret in it that is not shown, and would be written as stars. Change the lines around it alone, or change it with a command."
            ));
        }
        if let What::Create(text) = what {
            return file
                .create(text, is_new)
                .map_err(|why| format!("{name}{why}"));
        }
        let gone = || format!("{name} does not exist.");
        let there = file.now.as_mut().ok_or_else(gone)?;
        match what {
            What::Replace(old, new) => {
                replace(&mut there.text, &mut file.written, old, new, change.all)
                    .map_err(|why| cx.files.missed(&path, &name, &why))
            }
            What::Move(to) => self.moved(&path, to, cx),
            What::Delete | What::Create(_) => {
                file.now = None;
                Ok(())
            }
        }
    }

    fn moved(&mut self, from: &Path, to: &str, cx: &Cx) -> Result<(), String> {
        let to = real(&resolve(&cx.cwd, to));
        let name = shown_path(&cx.cwd, &to);
        if self.open(&to, &name, cx)?.now.is_some() {
            return Err(format!("{name} exists already."));
        }
        let file = self.files.get_mut(from);
        let taken = file.map(|file| (file.now.take(), file.made_of.take()));
        let target = self.open(&to, &name, cx)?;
        (target.now, target.made_of) = taken.unwrap_or_default();
        Ok(())
    }

    /// The files that are no longer as they were.
    pub(super) fn changed(self, cx: &Cx) -> Result<Vec<Changed>, String> {
        let changed = self.files.into_iter().map(|(path, file)| {
            let name = shown_path(&cx.cwd, &path);
            let now = file.now.as_ref();
            let now = now.map(|text| notebook::closed(&path, text, file.made_of.as_deref()));
            let now = now.transpose();
            Ok(Changed {
                now: now.map_err(|why| format!("{name}: {why}\nNothing was changed."))?,
                name,
                path,
                was: file.was,
                news: file.news,
            })
        });
        let mut changed = changed.collect::<Result<Vec<Changed>, String>>()?;
        changed.retain(|one| one.was != one.now);
        Ok(changed)
    }
}

/// A file's bytes, or `None` when there is none.
fn read(path: &Path, name: &str) -> Result<Option<Vec<u8>>, String> {
    let meta = match std::fs::metadata(path) {
        Ok(meta) => meta,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(format!("{name}: {error}")),
    };
    if !meta.is_file() {
        return Err(format!("{name} is not an ordinary file."));
    }
    if meta.len() > LARGE {
        return Err(format!("{name} is over 10 MB: change it with a command."));
    }
    std::fs::read(path)
        .map(Some)
        .map_err(|error| format!("{name}: {error}"))
}
