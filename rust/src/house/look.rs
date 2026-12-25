//! Step 1, by code and for free: what is wrong with the notes of a project, from the files and
//! the logs alone. Nothing here asks a model, and nothing is written.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use regex::RegexSet;

use super::Source;
use crate::native::boot::front::Page;
use crate::native::boot::taught::{self, Entry};
use crate::native::gate::mark;
use crate::native::opinion::signs::{LEFT_OUT, SHORTEST, UNTOLD, holds};
use crate::native::opinion::{FIRED, is_prose};
use crate::session::event::{Body, Level, ListChange, RunEnd};

/// A day in milliseconds.
pub const DAY: u64 = 24 * 60 * 60 * 1000;
/// A rule of failures that was told in no session for this long goes.
pub const QUIET_DAYS: u64 = 60;
/// So many windows without a rule, and no breach, show that its text is not needed.
const CLEAN: u32 = 10;
/// Files looked into for a name, and bytes of them.
const FILES: usize = 3000;
const BYTES: u64 = 64 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    DeadPath,
    DeadCommand,
    DeadSymbol,
    DeadLink,
    /// The very words of another note.
    Doubled,
    /// Nearly the words of another: they may clash.
    Alike,
    Unindexed,
    /// Told in no session for `QUIET_DAYS`.
    NeverTold,
    /// Broken more often than followed.
    Overruled,
    /// Windows went without its text and nobody broke it: its sign is enough.
    Unneeded,
    /// The line of the harness's text it stands in for is gone or changed.
    Baseline,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finding {
    pub kind: Kind,
    /// The note it is about: its file name.
    pub note: String,
    pub what: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Counts {
    pub told: u32,
    pub followed: u32,
    pub broken: u32,
    /// Windows that went without its text while its subject came up, and in which nothing broke it.
    pub clean: u32,
    /// The same, and it was broken.
    pub missed: u32,
}

/// What is looked over.
pub struct Look<'a> {
    pub root: &'a Path,
    pub rules: &'a [Entry],
    pub memory: &'a [Entry],
    /// The person's memory folder: its index and its notes, whose text the house never edits.
    pub index: &'a str,
    pub notes: &'a [PathBuf],
    /// The notes there that were sorted out: they stay on disk and in no index.
    pub sorted_out: &'a BTreeSet<String>,
    /// The harness's own text, and the marks of its lines when they were last looked at.
    pub system: &'a str,
    pub baseline: &'a BTreeMap<String, String>,
    pub told: &'a BTreeMap<String, Counts>,
    /// Where a command is looked for.
    pub path: &'a [PathBuf],
    /// The oldest event of the logs that `told` was counted from.
    pub oldest_ms: u64,
    pub now_ms: u64,
}

/// Everything that is wrong, by code.
#[must_use]
pub fn over(look: &Look<'_>) -> Vec<Finding> {
    let all: Vec<&Entry> = look.rules.iter().chain(look.memory).collect();
    let mut out = Vec::new();
    out.extend(names(look.root, look.path, &all));
    out.extend(links(look, &all));
    out.extend(doubled(&all));
    for path in look.notes {
        let Some(name) = path.file_name().map(|name| name.to_string_lossy()) else {
            continue;
        };
        let is_out = look.sorted_out.contains(name.trim_end_matches(".md"));
        if name != "MEMORY.md" && !is_out && !look.index.contains(&*name) {
            out.push(Finding {
                kind: Kind::Unindexed,
                what: format!("not in the index; a line for it: `[{name}]({name})`"),
                note: name.into_owned(),
            });
        }
    }
    out.extend(counted(look, &all));
    out.extend(baseline(look));
    out
}

/// The names in backticks that lead nowhere.
pub(super) fn names(root: &Path, on: &[PathBuf], all: &[&Entry]) -> Vec<Finding> {
    let mut found = Vec::new();
    let mut symbols: BTreeSet<String> = BTreeSet::new();
    for entry in all {
        let text = format!("{} {}", entry.about, entry.body);
        for name in names_in(&text) {
            match classify(name) {
                Named::Skip => {}
                Named::Path(path) => {
                    if !root.join(&path).exists() {
                        found.push(Finding {
                            kind: Kind::DeadPath,
                            note: entry.name.clone(),
                            what: format!("`{path}` is not in the project"),
                        });
                    }
                }
                Named::Command(command) => {
                    if !on_path(&command, on) {
                        found.push(Finding {
                            kind: Kind::DeadCommand,
                            note: entry.name.clone(),
                            what: format!("`{command}` is on no path of this machine"),
                        });
                    }
                }
                Named::Symbol(symbol) => {
                    symbols.insert(symbol);
                }
            }
        }
    }
    let there = find_symbols(root, &symbols);
    for entry in all {
        let text = format!("{} {}", entry.about, entry.body);
        for name in names_in(&text) {
            if let Named::Symbol(symbol) = classify(name)
                && !there.contains(&symbol)
            {
                found.push(Finding {
                    kind: Kind::DeadSymbol,
                    note: entry.name.clone(),
                    what: format!("`{symbol}` is in no file of the project"),
                });
            }
        }
    }
    found
}

/// The text between backticks, on one line.
pub fn names_in(text: &str) -> impl Iterator<Item = &str> {
    text.split('`')
        .skip(1)
        .step_by(2)
        .map(str::trim)
        .filter(|n| {
            !n.is_empty()
                && n.len() <= 200
                && !n.contains(['\n', '<', '>', '{', '}', '*', '|', '$'])
        })
}

enum Named {
    Path(String),
    Command(String),
    Symbol(String),
    Skip,
}

/// What a name in backticks is: a path, the program of a command, or a name in the code.
fn classify(name: &str) -> Named {
    let first = name
        .split_whitespace()
        .next()
        .unwrap_or("")
        .trim_matches(['(', ')', ',', ';', ':']);
    if name.contains("://") || first.is_empty() || first.starts_with('-') {
        return Named::Skip;
    }
    let is_tool = crate::native::tools::find(first).is_some();
    if first.len() != name.len() {
        return if first.contains('/') {
            Named::Path(first.to_owned())
        } else if is_tool {
            Named::Skip
        } else {
            Named::Command(first.to_owned())
        };
    }
    let first = first.strip_suffix("()").unwrap_or(first);
    if is_tool {
        Named::Skip
    } else if first.contains('/') || first.starts_with(['.', '~']) {
        Named::Path(first.to_owned())
    } else if first.len() >= 3
        && first
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == ':')
        && !first.starts_with(':')
        && !first.starts_with(|c: char| c.is_ascii_digit())
    {
        Named::Symbol(first.to_owned())
    } else {
        Named::Skip
    }
}

fn on_path(program: &str, path: &[PathBuf]) -> bool {
    path.iter().any(|dir| is_program(&dir.join(program)))
}

#[cfg(unix)]
fn is_program(at: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt as _;
    std::fs::metadata(at).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

#[cfg(not(unix))]
fn is_program(at: &Path) -> bool {
    at.is_file() || at.with_extension("exe").is_file()
}

/// The project's files that are not ignored, the first `FILES` of them.
pub(super) fn files(root: &Path) -> Vec<PathBuf> {
    let walker = ignore::WalkBuilder::new(root)
        .standard_filters(true)
        .max_filesize(Some(2_000_000))
        .build();
    let mut files = Vec::new();
    let mut bytes = 0u64;
    for entry in walker.flatten() {
        if !entry.file_type().is_some_and(|t| t.is_file()) {
            continue;
        }
        let Some(size) = entry.metadata().ok().map(|m| m.len()) else {
            continue;
        };
        bytes += size;
        if files.len() < FILES && bytes <= BYTES {
            files.push(entry.into_path());
        }
    }
    files
}

/// The one file of the project with this name, when there is exactly one.
pub(super) fn where_named(root: &Path, name: &str) -> Option<PathBuf> {
    let all: Vec<PathBuf> = files(root)
        .into_iter()
        .filter(|p| p.file_name().is_some_and(|n| n == name))
        .collect();
    if all.len() == 1 {
        all.into_iter().next()
    } else {
        None
    }
}

/// Which of `wanted` the project has: in a file's name or in a file's text.
fn find_symbols(root: &Path, wanted: &BTreeSet<String>) -> BTreeSet<String> {
    if wanted.is_empty() {
        return BTreeSet::new();
    }
    let list: Vec<&String> = wanted.iter().collect();
    let Ok(set) = RegexSet::new(list.iter().map(|w| regex::escape(w))) else {
        // Too many to look for: none is called dead.
        return wanted.clone();
    };
    let mut found = BTreeSet::new();
    for path in files(root) {
        let text = std::fs::read_to_string(&path).unwrap_or_default();
        for hits in [set.matches(&path.to_string_lossy()), set.matches(&text)] {
            found.extend(
                hits.iter()
                    .filter_map(|n| list.get(n).map(|w| (*w).clone())),
            );
        }
        if found.len() == wanted.len() {
            break;
        }
    }
    found
}

/// Links from one note that lead nowhere.
fn links(look: &Look<'_>, all: &[&Entry]) -> Vec<Finding> {
    let mut out = Vec::new();
    for entry in all {
        for target in entry
            .body
            .split("](")
            .skip(1)
            .filter_map(|t| t.split(')').next())
        {
            let target = target.split('#').next().unwrap_or("").trim();
            if target.contains("://") || target.is_empty() {
                continue;
            }
            let at = entry.path.with_file_name(target);
            if !at.exists() {
                out.push(Finding {
                    kind: Kind::DeadLink,
                    note: entry.name.clone(),
                    what: format!("its link to `{target}` leads nowhere"),
                });
            }
        }
        for name in entry
            .body
            .split("[[")
            .skip(1)
            .filter_map(|t| t.split("]]").next())
        {
            let file = format!("{name}.md");
            let at = [
                entry.path.with_file_name(&file),
                look.root.join(".cdeck/rules").join(&file),
                look.root.join(".cdeck/memory").join(&file),
            ];
            if !at.iter().any(|p| p.exists()) {
                out.push(Finding {
                    kind: Kind::DeadLink,
                    note: entry.name.clone(),
                    what: format!("its link to `[[{name}]]` leads nowhere"),
                });
            }
        }
        for target in entry
            .body
            .split(".cdeck/")
            .skip(1)
            .filter_map(|t| t.split_whitespace().next())
        {
            let target = target.trim_matches(['`', ')', ',', '.']);
            if super::write::is_markdown(target) && !look.root.join(".cdeck").join(target).exists()
            {
                out.push(Finding {
                    kind: Kind::DeadLink,
                    note: entry.name.clone(),
                    what: format!("`.cdeck/{target}` is not there"),
                });
            }
        }
    }
    out
}

/// The words of a text, lower case, of three letters or more.
pub(super) fn words_of(text: &str) -> BTreeSet<String> {
    text.to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| w.len() >= 3 || w.chars().any(|c| c.is_ascii_digit()))
        .map(str::to_owned)
        .collect()
}

/// Notes that say nearly the same: the second of each pair, and the first it says it of.
fn doubled(all: &[&Entry]) -> Vec<Finding> {
    let sets: Vec<BTreeSet<String>> = all
        .iter()
        .map(|e| words_of(&format!("{} {}", e.about, e.body)))
        .collect();
    let mut out = Vec::new();
    for (at, (one, first)) in sets.iter().zip(all).enumerate() {
        for (two, second) in sets.iter().zip(all).skip(at + 1) {
            let same = one.intersection(two).count();
            if one.len() >= 4 && two.len() >= 4 && same * 5 >= one.union(two).count() * 4 {
                out.push(Finding {
                    kind: if one == two {
                        Kind::Doubled
                    } else {
                        Kind::Alike
                    },
                    note: second.name.clone(),
                    what: format!("says what `{}` says", first.name),
                });
            }
        }
    }
    out
}

/// Rules nobody needed, and rules that were broken more than followed.
fn counted(look: &Look<'_>, all: &[&Entry]) -> Vec<Finding> {
    let mut out = Vec::new();
    // Silence means something only where the logs tell of this kind of delivery and reach
    // back far enough.
    let logged = |when: bool| {
        look.rules
            .iter()
            .any(|r| r.when.is_some() == when && look.told.get(&r.name).is_some_and(|c| c.told > 0))
    };
    let long = look.now_ms.saturating_sub(look.oldest_ms) > QUIET_DAYS * DAY;
    for entry in all {
        let counts = look.told.get(&entry.name).cloned().unwrap_or_default();
        let page = std::fs::read_to_string(&entry.path)
            .map(|t| Page::of(&t))
            .unwrap_or_default();
        let from = page.text("from").unwrap_or_default();
        if counts.clean >= CLEAN && counts.missed == 0 && !entry.is_silent {
            out.push(Finding {
                kind: Kind::Unneeded,
                note: entry.name.clone(),
                what: format!(
                    "nothing broke it in {} windows that were not told it",
                    counts.clean
                ),
            });
        } else if counts.broken > counts.followed && counts.broken >= 2 {
            out.push(Finding {
                kind: Kind::Overruled,
                note: entry.name.clone(),
                what: format!(
                    "broken {} times and followed {}",
                    counts.broken, counts.followed
                ),
            });
        } else if counts.told == 0
            && !entry.is_silent
            && from == "failures"
            && long
            && logged(entry.when.is_some())
        {
            let since = page
                .text("since")
                .and_then(|s| chrono::NaiveDate::parse_from_str(&s, "%Y-%m-%d").ok())
                .and_then(|d| d.and_hms_opt(0, 0, 0))
                .map(|t| t.and_utc().timestamp_millis().unsigned_abs());
            if since.is_some_and(|s| look.now_ms.saturating_sub(s) > QUIET_DAYS * DAY) {
                out.push(Finding {
                    kind: Kind::NeverTold,
                    note: entry.name.clone(),
                    what: "from failures, told in no session for 60 days".to_owned(),
                });
            }
        }
    }
    out
}

/// The lines of the harness's text that a rule may stand in for, by the id `Taught::applied`
/// gives them.
#[must_use]
pub fn baseline_ids(system: &str) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    let (mut section, mut n) = ("", 0);
    for line in system.lines() {
        if let Some(title) = line.strip_prefix("# ") {
            section = taught::section_of(title);
            n = 0;
        } else if line.starts_with("- ") && !section.is_empty() {
            n += 1;
            out.insert(format!("{section}.{n}"), line.to_owned());
        }
    }
    out
}

fn baseline(look: &Look<'_>) -> Vec<Finding> {
    let ids = baseline_ids(look.system);
    look.rules
        .iter()
        .filter_map(|rule| {
            let id = rule.replaces.as_ref()?;
            let what = match (ids.get(id), look.baseline.get(id)) {
                (None, _) => format!("`{id}` is gone from the harness's text; drop `replaces`"),
                (Some(line), Some(was)) if *was != mark([line.as_bytes()]) => {
                    format!("the harness's `{id}` changed under it")
                }
                _ => return None,
            };
            Some(Finding {
                kind: Kind::Baseline,
                note: rule.name.clone(),
                what,
            })
        })
        .collect()
}

/// How often each rule was told, followed and broken, where the project's logs say: a session
/// was told a rule when a `Told` event names its file; it broke it when a refusal there names
/// the file or its sign was seen, and followed it when it did not and its work was proven.
/// Beside that, how the windows went that were not told a rule to see whether it is needed.
#[must_use]
pub fn told(sources: &[Source], rules: &[Entry]) -> BTreeMap<String, Counts> {
    let always: BTreeSet<&String> = rules
        .iter()
        .filter(|r| r.when.is_none())
        .map(|r| &r.name)
        .collect();
    let mut out: BTreeMap<String, Counts> = BTreeMap::new();
    for source in sources {
        let mut names = BTreeSet::new();
        let mut broken = BTreeSet::new();
        // Of the window that is being read: the rules it went without, and those seen broken.
        let (mut without, mut seen) = (BTreeSet::new(), BTreeSet::new());
        for event in &source.events {
            match &event.body {
                Body::Told { key, .. } if key.starts_with(FIRED) => {
                    let names = named(key);
                    seen.extend(names.iter().cloned());
                    broken.extend(names);
                }
                Body::Told { key, value, .. } if value == LEFT_OUT => without.extend(named(key)),
                // One that always holds has its subject at any time.
                Body::Told { key, .. } if key.starts_with(UNTOLD) => {
                    without.extend(named(key).into_iter().filter(|name| always.contains(name)));
                }
                Body::Window { .. } => trial(&mut out, &mut without, &mut seen),
                Body::Told { key, value, .. } => names.extend(named(&format!("{key}{value}"))),
                Body::Ran {
                    how: RunEnd::Denied(why),
                    ..
                } => broken.extend(named(why)),
                _ => {}
            }
        }
        trial(&mut out, &mut without, &mut seen);
        for name in &names {
            let counts = out.entry(name.clone()).or_default();
            counts.told += 1;
            if !broken.contains(name) && proven(source) {
                counts.followed += 1;
            }
        }
        for name in broken {
            out.entry(name).or_default().broken += 1;
        }
    }
    out
}

/// A window is over: how it went for the rules it went without.
fn trial(
    out: &mut BTreeMap<String, Counts>,
    without: &mut BTreeSet<String>,
    seen: &mut BTreeSet<String>,
) {
    for name in std::mem::take(without) {
        let is_broken = seen.contains(&name);
        let counts = out.entry(name).or_default();
        if is_broken {
            counts.missed += 1;
        } else {
            counts.clean += 1;
        }
    }
    seen.clear();
}

/// Whether a text can be the sign of a rule: no file of the project that is not a document holds
/// it, so what holds it from now on is new.
#[must_use]
pub fn is_a_sign(root: &Path, sign: &str) -> bool {
    sign.chars().count() >= SHORTEST
        && !files(root).iter().any(|path| {
            !is_prose(&path.to_string_lossy())
                && std::fs::read_to_string(path).is_ok_and(|text| holds(&text, sign))
        })
}

/// The notes of `.cdeck/` whose files a text names.
fn named(text: &str) -> Vec<String> {
    text.split(".md")
        .filter(|p| p.contains(".cdeck/"))
        .filter_map(|p| p.rsplit('/').next())
        .filter(|n| super::write::is_name(n))
        .map(str::to_owned)
        .collect()
}

/// Whether work of a session was proven: an item of its list closed with evidence that ran.
#[must_use]
pub fn proven(source: &Source) -> bool {
    source.events.iter().any(|event| {
        matches!(
            &event.body,
            Body::Listed {
                change: ListChange::Close { level, .. },
                ..
            } if *level >= Level::Checked
        )
    })
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use serde_json::json;

    use super::*;
    use crate::native::boot::taught::Entry;
    use crate::session::event::{Event, TurnEnd};
    use crate::session::ids::SessionId;

    fn entry(name: &str, text: &str) -> Entry {
        let folder = std::env::temp_dir().join("house-look-tests");
        Entry {
            name: name.to_owned(),
            about: String::new(),
            body: text.to_owned(),
            path: folder.join(format!("{name}.md")),
            ..Entry::of(String::new(), &Page::of(""), PathBuf::new())
        }
    }

    fn look<'a>(root: &'a Path, rules: &'a [Entry], path: &'a [PathBuf]) -> Look<'a> {
        Look {
            root,
            rules,
            memory: &[],
            index: "",
            notes: &[],
            sorted_out: const { &BTreeSet::new() },
            system: "# How to work\n\n- one\n- two\n",
            baseline: const { &BTreeMap::new() },
            told: const { &BTreeMap::new() },
            path,
            oldest_ms: 0,
            now_ms: 0,
        }
    }

    #[test]
    fn a_name_in_backticks_is_a_path_a_command_or_a_symbol_and_each_is_looked_for() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::create_dir_all(root.join("src/store")).unwrap();
        std::fs::write(
            root.join("src/store/mod.rs"),
            "pub fn needs_emulator() {}\n",
        )
        .unwrap();
        let bin = root.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        for program in ["emu", "make"] {
            std::fs::write(bin.join(program), "#!/bin/sh\n").unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt as _;
                let mode = std::fs::Permissions::from_mode(0o755);
                std::fs::set_permissions(bin.join(program), mode).unwrap();
            }
        }
        let rules = [
            entry(
                "a",
                "Run `make emu` then `src/store/mod.rs`; see `needs_emulator`.",
            ),
            entry("b", "Run `make emu` and `emu --fast`; call `list`."),
            entry(
                "c",
                "Open `src/gone/mod.rs`, run `nope --x`, find `vanished_fn`.",
            ),
            entry(
                "d",
                "Use `<name>` at http://x.y/{a} and `a $b`; `v1.2` is fine.",
            ),
        ];
        let path = vec![bin];
        let found = over(&look(root, &rules, &path));
        let kinds = |name: &str| -> Vec<Kind> {
            found
                .iter()
                .filter(|f| f.note == name)
                .map(|f| f.kind)
                .collect()
        };
        assert!(kinds("a").is_empty(), "{found:?}");
        assert!(kinds("b").is_empty(), "{found:?}");
        assert_eq!(
            kinds("c"),
            [Kind::DeadPath, Kind::DeadCommand, Kind::DeadSymbol]
        );
        assert!(kinds("d").is_empty(), "{found:?}");
        let found = over(&look(root, &rules, &[]));
        assert!(
            found
                .iter()
                .any(|f| f.note == "a" && f.kind == Kind::DeadCommand)
        );
    }

    #[test]
    fn a_link_that_leads_nowhere_and_a_note_said_twice_are_found() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::create_dir_all(root.join(".cdeck/rules")).unwrap();
        std::fs::create_dir_all(root.join(".cdeck/memory")).unwrap();
        std::fs::write(root.join(".cdeck/memory/there.md"), "x").unwrap();
        let mut one = entry(
            "one",
            "See [it](../memory/there.md), [[there]] and [gone](../memory/no.md).",
        );
        one.path = root.join(".cdeck/rules/one.md");
        let mut two = entry("two", "See [[nowhere]] and `.cdeck/memory/missing.md`.");
        two.path = root.join(".cdeck/rules/two.md");
        let same = entry(
            "three",
            "Start the emulator first; without it the checks pass on empty data",
        );
        let four = entry(
            "four",
            "start the emulator first, without it the checks pass on EMPTY data.",
        );
        let rules = [one, two, same, four];
        let empty: Vec<PathBuf> = Vec::new();
        let found = over(&look(root, &rules, &empty));
        let what: Vec<&str> = found.iter().map(|f| f.what.as_str()).collect();
        assert!(
            what.contains(&"its link to `../memory/no.md` leads nowhere"),
            "{what:?}"
        );
        assert!(
            what.contains(&"its link to `[[nowhere]]` leads nowhere"),
            "{what:?}"
        );
        assert!(
            what.contains(&"`.cdeck/memory/missing.md` is not there"),
            "{what:?}"
        );
        assert!(
            found
                .iter()
                .any(|f| f.kind == Kind::Doubled && f.note == "four"),
            "{what:?}"
        );
        let pair = [
            entry(
                "a",
                "Webhooks retry 3 times before the checkout gives up and tells",
            ),
            entry(
                "b",
                "Webhooks retry 5 times before the checkout gives up and tells",
            ),
        ];
        let found = over(&look(root, &pair, &empty));
        assert!(
            found.iter().any(|f| f.kind == Kind::Alike),
            "a number apart is no copy: {found:?}"
        );
        assert!(!found.iter().any(|f| f.kind == Kind::Doubled));
    }

    #[test]
    fn a_rule_whose_line_changed_a_rule_nobody_needed_and_an_unindexed_note_are_listed() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::create_dir_all(root.join(".cdeck/rules")).unwrap();
        let write = |name: &str, text: &str| {
            let path = root.join(format!(".cdeck/rules/{name}.md"));
            std::fs::write(&path, text).unwrap();
            Entry {
                name: name.to_owned(),
                about: "d".to_owned(),
                body: "b".to_owned(),
                path,
                ..Entry::of(String::new(), &Page::of(""), PathBuf::new())
            }
        };
        let old = write(
            "old",
            "---\ndescription: d\nfrom: failures\nsince: 2020-01-01\n---\nb",
        );
        let quiet = write(
            "new",
            "---\ndescription: d\nfrom: failures\nsince: 2027-01-01\n---\nb",
        );
        let mut gone = write("gone", "x");
        gone.replaces = Some("work.4".to_owned());
        let mut moved = write("moved", "x");
        moved.replaces = Some("work.2".to_owned());
        let rules = vec![old, quiet, gone, moved];
        let baseline = BTreeMap::from([("work.2".to_owned(), mark([b"- two".as_slice()]))]);
        let mut told: BTreeMap<String, Counts> = BTreeMap::new();
        told.insert("old".to_owned(), Counts::default());
        told.insert(
            "new".to_owned(),
            Counts {
                told: 1,
                followed: 1,
                ..Counts::default()
            },
        );
        let note = root.join("note.md");
        std::fs::write(&note, "x").unwrap();
        let now = chrono::NaiveDate::from_ymd_opt(2027, 3, 1)
            .unwrap()
            .and_hms_opt(0, 0, 0)
            .unwrap()
            .and_utc()
            .timestamp_millis()
            .unsigned_abs();
        let mut looking = look(root, &rules, &[]);
        looking.baseline = &baseline;
        looking.told = &told;
        looking.notes = std::slice::from_ref(&note);
        looking.now_ms = now;
        let found = over(&looking);
        let has = |note: &str, kind: Kind| found.iter().any(|f| f.note == note && f.kind == kind);
        assert!(has("old", Kind::NeverTold), "{found:?}");
        assert!(!has("new", Kind::NeverTold));
        looking.oldest_ms = now - DAY;
        assert!(
            !over(&looking).iter().any(|f| f.kind == Kind::NeverTold),
            "the logs are too young"
        );
        assert!(has("gone", Kind::Baseline));
        assert!(
            !has("moved", Kind::Baseline),
            "an unchanged line is no finding: {found:?}"
        );
        assert!(
            found
                .iter()
                .any(|f| f.kind == Kind::Unindexed && f.note == "note.md")
        );
        told.insert(
            "old".to_owned(),
            Counts {
                told: 3,
                followed: 1,
                broken: 2,
                ..Counts::default()
            },
        );
        let mut looking = look(root, &rules, &[]);
        looking.told = &told;
        looking.now_ms = now;
        assert!(over(&looking).iter().any(|f| f.kind == Kind::Overruled));
    }

    #[test]
    fn the_baseline_ids_are_those_of_the_taught_text() {
        let ids = baseline_ids("# A\n\n- x\n- y\n  more\n\n# How to write\n\n- p\n");
        assert_eq!(ids.keys().collect::<Vec<_>>(), ["write.1"]);
    }

    fn event(seq: u64, body: Body) -> Event {
        Event {
            seq,
            at_ms: seq * 10,
            ms: None,
            body,
        }
    }

    #[test]
    fn a_rule_is_counted_as_told_followed_and_broken_from_what_the_logs_name() {
        let told_it = Body::Told {
            key: "instructions".to_owned(),
            value: json!({"/w/CLAUDE.md": "d", "/w/.cdeck/rules/emulator.md": "abc"}),
            text: String::new(),
            quoted: None,
        };
        let done = Body::Listed {
            item: "i".into(),
            change: ListChange::Close {
                evidence: "c".into(),
                level: Level::Ran,
            },
        };
        let refused = Body::Ran {
            call: "c".into(),
            how: RunEnd::Denied("see /w/.cdeck/rules/emulator.md".to_owned()),
            shown: vec![],
            full: None,
            touched: vec![],
        };
        let source = |bodies: Vec<Body>| Source {
            is_theirs: false,
            id: SessionId::from("s"),
            events: bodies.into_iter().map(|b| event(1, b)).collect(),
        };
        let sources = [
            source(vec![told_it.clone(), done.clone()]),
            source(vec![told_it, refused, done]),
        ];
        let counts = told(&sources, &[]);
        assert_eq!(
            counts.get("emulator"),
            Some(&Counts {
                told: 2,
                followed: 1,
                broken: 1,
                ..Counts::default()
            })
        );
        assert_eq!(counts.len(), 1);
    }

    #[test]
    fn only_work_with_evidence_is_proven() {
        let close = |level: Level| Body::Listed {
            item: "i".into(),
            change: ListChange::Close {
                evidence: "c".into(),
                level,
            },
        };
        let with = Source {
            is_theirs: false,
            id: SessionId::from("s"),
            events: vec![event(1, close(Level::Ran))],
        };
        let without = Source {
            is_theirs: false,
            id: SessionId::from("s"),
            events: vec![event(
                1,
                Body::Ended {
                    said: vec![],
                    how: TurnEnd::Done,
                },
            )],
        };
        let weak = Source {
            is_theirs: false,
            id: SessionId::from("s"),
            events: vec![event(1, close(Level::Compiles))],
        };
        assert!(proven(&with));
        assert!(!proven(&without));
        assert!(!proven(&weak));
    }

    #[test]
    fn three_hundred_notes_are_looked_over_in_two_seconds() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::write(
            root.join("src/lib.rs"),
            "fn here() {} pub mod store; struct Retries;\n",
        )
        .unwrap();
        let rules: Vec<Entry> = (0..300)
            .map(|n| {
                entry(
                    &format!("rule-{n}"),
                    &format!("Note {n}: read `src/lib.rs`, call `here`, `Retries`, `gone_{n}`, `src/x{n}.rs`; see [[rule-{}]].", (n + 1) % 300),
                )
            })
            .collect();
        let empty: Vec<PathBuf> = Vec::new();
        let started = Instant::now();
        let found = over(&look(root, &rules, &empty));
        assert!(started.elapsed().as_secs() < 2, "{:?}", started.elapsed());
        assert_eq!(
            found.iter().filter(|f| f.kind == Kind::DeadSymbol).count(),
            300
        );
    }
}
