//! The shared files as they are on this machine now. One is read only if it is another than the
//! last time.

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::Path;

use super::known::Seen;
use super::list::hash;
use super::place::Place;
use super::which::{SETTINGS, TREES, is_shared};
use crate::accounts::fsx;
use crate::model::store::mark;
use crate::model::time::of_file;

/// A shared file here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Local {
    pub sha: String,
    pub size: u64,
    /// `None` where this system has none.
    pub mode: Option<u32>,
    pub is_link: bool,
    pub edited_ms: i64,
}

/// What this machine has.
#[derive(Default)]
pub struct Here {
    pub files: BTreeMap<String, Local>,
    pub seen: BTreeMap<String, Seen>,
    /// What is there and was not read, or a folder of which that is so.
    unread: Vec<String>,
    /// This machine lost them otherwise, for nobody deletes them all.
    pub has_settings: bool,
}

impl Here {
    /// Whether it can be told what this machine has at `name`, or that it has nothing.
    #[must_use]
    pub fn knows(&self, name: &str) -> bool {
        let is_in = |unread: &String| {
            let below = name.strip_prefix(&**unread);
            below.is_some_and(|below| below.is_empty() || below.starts_with(['/', '#']))
        };
        !self.unread.iter().any(is_in)
    }
}

struct Scan<'a> {
    place: &'a Place,
    before: BTreeMap<String, Seen>,
    here: Here,
}

/// All shared files. `before`: what was in them the last time.
#[must_use]
pub fn scan(place: &Place, before: BTreeMap<String, Seen>) -> Here {
    let here = Here::default();
    let scan = Scan {
        place,
        before,
        here,
    };
    scan.run()
}

fn local(at: &Path, sha: String, size: u64) -> Local {
    let edited = fs::symlink_metadata(at).and_then(|is| is.modified());
    Local {
        sha,
        size,
        mode: cfg!(unix).then(|| fsx::mode_or(at, 0o644)),
        is_link: fsx::is_link(at),
        edited_ms: edited.map_or(0, of_file),
    }
}

impl Scan<'_> {
    fn run(mut self) -> Here {
        self.settings();
        self.file("CLAUDE.md");
        let mut folders: Vec<String> = TREES.map(ToOwned::to_owned).to_vec();
        let projects = self.names_in("projects").into_iter();
        folders.extend(projects.map(|project| format!("{project}/memory")));
        while let Some(folder) = folders.pop() {
            for name in self.names_in(&folder) {
                let at = self.at(&name);
                if fs::symlink_metadata(at).is_ok_and(|is| is.is_dir()) {
                    folders.push(name);
                } else {
                    self.file(&name);
                }
            }
        }
        self.here
    }

    fn at(&self, name: &str) -> std::path::PathBuf {
        self.place.root.join(self.place.home.name_here(name))
    }

    fn not_read(&mut self, name: &str, why: &io::Error) {
        tracing::warn!(%why, file = name, "a shared file is not read, so it stays as it is");
        self.here.unread.push(name.to_owned());
    }

    /// The names of what is in a folder, of which there may be none.
    fn names_in(&mut self, folder: &str) -> Vec<String> {
        let read = fs::read_dir(self.at(folder)).and_then(Iterator::collect);
        let entries: Vec<fs::DirEntry> = match read {
            Ok(entries) => entries,
            Err(why) => {
                let is_none = [io::ErrorKind::NotFound, io::ErrorKind::NotADirectory];
                if !is_none.contains(&why.kind()) {
                    self.not_read(folder, &why);
                }
                return Vec::new();
            }
        };
        let names = entries.iter().filter_map(|entry| {
            let name = entry.file_name().into_string().ok()?;
            let name = format!("{folder}/{name}");
            Some(self.place.home.name_everywhere(&name))
        });
        names
            .filter(|name| folder == "projects" || is_shared(name))
            .collect()
    }

    fn settings(&mut self) {
        let all = match self.place.settings() {
            Ok(all) => all,
            Err(why) => return self.not_read(SETTINGS, &why),
        };
        self.here.has_settings = all.is_some();
        for (key, value) in all.unwrap_or_default() {
            let content = self.place.setting_everywhere(&key, &value);
            // Nothing but this machine's logins.
            let is_shared =
                content != b"{}" || value.as_object().is_none_or(serde_json::Map::is_empty);
            if is_shared && !key.is_empty() {
                let name = format!("{SETTINGS}#{key}");
                let local = local(&self.at(SETTINGS), hash(&content), content.len() as u64);
                self.here.files.insert(name, local);
            }
        }
    }

    fn file(&mut self, name: &str) {
        let Some(at) = self.place.file(name) else {
            return;
        };
        if fsx::is_link(&at)
            && let Err(why) = fsx::mend_link(&at)
        {
            tracing::warn!(%why, file = name, "a link to a folder stays as it is");
        }
        match self.read(name, &at) {
            Ok(Some(seen)) => {
                let local = local(&at, seen.sha.clone(), seen.size);
                self.here.files.insert(name.to_owned(), local);
                self.here.seen.insert(name.to_owned(), seen);
            }
            Ok(None) => {}
            Err(why) => self.not_read(name, &why),
        }
    }

    fn read(&mut self, name: &str, at: &Path) -> io::Result<Option<Seen>> {
        // Before it is read: what changes meanwhile is seen the next time.
        let mark = mark(at);
        let before = self.before.remove(name);
        let same = before.filter(|seen| mark.is_some() && seen.mark == mark && !fsx::is_link(at));
        if same.is_some() {
            return Ok(same);
        }
        let content = self.place.content(name)?;
        Ok(content.map(|content| Seen {
            mark,
            sha: hash(&content),
            size: content.len() as u64,
        }))
    }
}
