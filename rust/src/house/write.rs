//! Step 4, by code: the form of a note, the check that keeps private text out of `.cdeck/`, the
//! sizes, single files written whole with what they were kept for going back, and the commit of
//! `.cdeck/` alone.

use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::LazyLock;
use std::time::Duration;

use regex::Regex;

use crate::native::boot::front::Page;
use crate::native::boot::taught::Entry;
use crate::native::boot::{Places, project};
use crate::session::event::{Touched, Was};
use crate::session::pile::Piles;

/// What the rules without a `when` take together, in bytes: some 500 tokens.
pub const ALWAYS: usize = 2000;
/// Files at most, rules and memory together.
pub const FILES: usize = 200;
/// A name is this long at most.
const NAME: usize = 60;
const GIT: Duration = Duration::from_secs(60);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
/// Who a note comes from, its `from` field.
pub enum Origin {
    You,
    Failures,
    Code,
}

impl Origin {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::You => "you",
            Self::Failures => "failures",
            Self::Code => "code",
        }
    }

    /// A note that does not say is the person's: it is then never retired or overruled.
    #[must_use]
    pub fn parse(text: &str) -> Self {
        match text {
            "failures" => Self::Failures,
            "code" => Self::Code,
            _ => Self::You,
        }
    }
}

/// One rule or one fact, as a file holds it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Note {
    pub name: String,
    pub about: String,
    /// When its subject comes up; a rule without one is always in force.
    pub when: Option<String>,
    /// The line of the harness's text it stands in for.
    pub replaces: Option<String>,
    /// What a breach of it holds, so that code sees one.
    pub sign: Option<String>,
    /// The person made a gate of its sign. The house keeps the mark and never sets it.
    pub refuses: bool,
    /// It holds by its sign alone: its text is told no more.
    pub is_silent: bool,
    pub from: Origin,
    /// The day it was written, `YYYY-MM-DD`.
    pub since: String,
    pub body: String,
}

/// A value of the head on one line, without what would make it a list or a block there.
fn head(text: &str) -> String {
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    line.trim_start_matches(['[', '|', '>', '"', '\''])
        .to_owned()
}

impl Note {
    #[must_use]
    pub fn render(&self) -> String {
        let mut out = format!(
            "---\nname: {}\ndescription: {}\n",
            self.name,
            head(&self.about)
        );
        if let Some(when) = &self.when {
            let _ = writeln!(out, "when: {}", head(when));
        }
        if let Some(replaces) = &self.replaces {
            let _ = writeln!(out, "replaces: {}", head(replaces));
        }
        if let Some(sign) = &self.sign {
            let _ = writeln!(out, "sign: {}", head(sign));
        }
        for (key, is_set) in [("refuse", self.refuses), ("silent", self.is_silent)] {
            if is_set {
                let _ = writeln!(out, "{key}: yes");
            }
        }
        let _ = write!(
            out,
            "from: {}\nsince: {}\n---\n{}\n",
            self.from.as_str(),
            self.since,
            self.body.trim()
        );
        out
    }

    /// The note in a file; the name it is filed under is its own.
    #[must_use]
    pub fn parse(text: &str, name: &str) -> Self {
        let page = Page::of(text);
        let entry = Entry::of(name.to_owned(), &page, PathBuf::new());
        Self {
            name: entry.name,
            about: entry.about,
            when: entry.when,
            replaces: entry.replaces,
            sign: entry.sign,
            refuses: entry.refuses,
            is_silent: entry.is_silent,
            from: Origin::parse(&page.text("from").unwrap_or_default()),
            since: page.text("since").unwrap_or_default(),
            body: entry.body,
        }
    }
}

/// Whether this can be a file's name: what a model proposes becomes part of a path.
#[must_use]
pub fn is_name(name: &str) -> bool {
    (1..=NAME).contains(&name.len())
        && name.starts_with(|c: char| c.is_ascii_lowercase() || c.is_ascii_digit())
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

/// A file's name from the first words of a text.
#[must_use]
pub fn slug(text: &str) -> String {
    let lower = text.to_lowercase();
    let mut out: String = lower
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|w| !w.is_empty())
        .take(5)
        .collect::<Vec<_>>()
        .join("-");
    out.truncate(NAME);
    if out.is_empty() {
        "note".to_owned()
    } else {
        out
    }
}

static SECRET: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(r"(\bsk-[A-Za-z0-9_-]{8,}|gh[pousr]_[A-Za-z0-9]{10,}|github_pat_|AKIA[0-9A-Z]{12,}|xox[abprs]-|-----BEGIN [A-Z ]*PRIVATE KEY|(?i:password|passwd|secret|token|api[_-]?key)\s*[:=]\s*[A-Za-z0-9_/+.-]{8,})").ok()
});
static MAIL: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"[A-Za-z0-9._%+-]+@[A-Za-z0-9.-]+\.[A-Za-z]{2,}").ok());
static HOME: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r#"(~/|/(Users|home)/[^/\s`"']+|[A-Za-z]:\\Users\\)"#).ok());

/// A pattern that did not build refuses everything: the check fails closed.
fn found(pattern: &LazyLock<Option<Regex>>, text: &str) -> bool {
    pattern.as_ref().is_none_or(|p| p.is_match(text))
}

/// Eight words in a row, lower case, as they are looked for.
fn eight_grams(text: &str) -> Vec<String> {
    let lower = text.to_lowercase();
    let words: Vec<&str> = lower
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect();
    words.windows(8).map(|w| w.join(" ")).collect()
}

/// Whether a text is long enough to count as the person's own words.
#[must_use]
pub fn is_quotation(text: &str) -> bool {
    !eight_grams(text).is_empty()
}

/// Whether `word` stands alone in `text`, whatever its case; it may have hyphens in it.
fn has_word(text: &str, word: &str) -> bool {
    let (text, word) = (text.to_lowercase(), word.to_lowercase());
    text.match_indices(&word).any(|(at, _)| {
        let before = text.get(..at).and_then(|t| t.chars().next_back());
        let after = text.get(at + word.len()..).and_then(|t| t.chars().next());
        !before.is_some_and(char::is_alphanumeric) && !after.is_some_and(char::is_alphanumeric)
    })
}

/// What may not go into a committed file.
pub struct Private {
    names: Vec<String>,
    homes: Vec<String>,
    machine: String,
    projects: Vec<String>,
    said: BTreeSet<String>,
}

impl Private {
    #[must_use]
    pub fn new(
        names: &[String],
        homes: &[PathBuf],
        machine: &str,
        projects: &[String],
        said: impl IntoIterator<Item = String>,
    ) -> Self {
        Self {
            names: names
                .iter()
                .flat_map(|n| n.split(|c: char| !c.is_alphanumeric()))
                .filter(|w| w.len() >= 3)
                .map(str::to_owned)
                .collect(),
            homes: homes
                .iter()
                .map(|h| h.to_string_lossy().into_owned())
                .filter(|h| h.len() > 1)
                .collect(),
            machine: machine.split('.').next().unwrap_or_default().to_owned(),
            projects: projects.iter().filter(|p| p.len() >= 3).cloned().collect(),
            said: said.into_iter().flat_map(|s| eight_grams(&s)).collect(),
        }
    }

    /// Why the text may not be committed; `None` when it may.
    #[must_use]
    pub fn refuses(&self, text: &str) -> Option<&'static str> {
        if crate::model::logger::redact(text) != text || found(&SECRET, text) {
            Some("a secret")
        } else if found(&MAIL, text) {
            Some("a mail address")
        } else if found(&HOME, text) || self.homes.iter().any(|h| text.contains(h.as_str())) {
            Some("a home path")
        } else if self.names.iter().any(|n| has_word(text, n)) {
            Some("a name of the owner")
        } else if self.machine.len() >= 4 && has_word(text, &self.machine) {
            Some("this machine's name")
        } else if self.projects.iter().any(|p| has_word(text, p)) {
            Some("another project's name")
        } else if eight_grams(text).iter().any(|g| self.said.contains(g)) {
            Some("eight words in a row of the owner")
        } else {
            None
        }
    }
}

/// What the rules that are always in force take, in bytes.
#[must_use]
pub fn always_bytes<'a>(rules: impl IntoIterator<Item = &'a Entry>) -> usize {
    rules
        .into_iter()
        .filter(|r| r.when.is_none() && !r.is_silent)
        .map(|r| r.about.len() + r.body.len() + 4)
        .sum()
}

/// Where a project's notes live.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Seat {
    /// `.cdeck/` in the project; `commits` unless the project says that agents do not.
    Project { root: PathBuf, commits: bool },
    /// Where the person has no commit: kept for the project under cdeck's own folder.
    Kept(PathBuf),
}

impl Seat {
    #[must_use]
    pub fn of(at: &Places) -> Self {
        if at.root.join(".cdeck").is_dir() || has_commit(&at.root) {
            Self::Project {
                root: real(&at.root),
                commits: project::find(at, "commit").as_deref() != Some("false"),
            }
        } else {
            Self::Kept(real(&at.kept()))
        }
    }

    #[must_use]
    pub fn folder(&self) -> PathBuf {
        match self {
            Self::Project { root, .. } => root.join(".cdeck"),
            Self::Kept(folder) => folder.clone(),
        }
    }

    /// Where its files are named from in the log.
    #[must_use]
    pub fn root(&self) -> &Path {
        match self {
            Self::Project { root, .. } | Self::Kept(root) => root,
        }
    }
}

fn git(root: &Path, args: &[&str]) -> Result<crate::model::proc::Ran, String> {
    let mut command = Command::new("git");
    command.current_dir(root).args(args);
    crate::model::proc::run(&mut command, None, GIT).map_err(|e| format!("git did not run: {e}"))
}

/// Whether the person here has made a commit in this repository.
fn has_commit(root: &Path) -> bool {
    let Ok(mail) = git(root, &["config", "user.email"]) else {
        return false;
    };
    let author = format!("--author={}", mail.stdout.trim());
    mail.ok
        && git(
            root,
            &["log", "-1", "--format=%h", "--fixed-strings", &author],
        )
        .is_ok_and(|ran| ran.ok && !ran.stdout.trim().is_empty())
}

/// What a file is now, kept so that it can be put back; an error leaves the file alone.
fn keep(path: &Path, piles: &Piles) -> io::Result<Was> {
    match std::fs::read(path) {
        Ok(bytes) => piles.keep(&bytes).map(Was::Kept),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Was::Absent),
        Err(error) => Err(error),
    }
}

fn touched(path: &Path, root: &Path, before: Was, after: Was) -> Touched {
    Touched {
        path: path
            .strip_prefix(root)
            .unwrap_or(path)
            .display()
            .to_string(),
        before,
        after,
    }
}

/// Replace a file by `text` in one step.
pub fn put(path: &Path, text: &str, piles: &Piles, root: &Path) -> io::Result<Touched> {
    let before = keep(path, piles)?;
    let after = Was::Kept(piles.keep(text.as_bytes())?);
    crate::native::files::write(path, text.as_bytes())?;
    Ok(touched(path, root, before, after))
}

/// Remove a file, when what it was could be kept.
pub fn take(path: &Path, piles: &Piles, root: &Path) -> io::Result<Touched> {
    let before = keep(path, piles)?;
    crate::native::files::remove(path)?;
    Ok(touched(path, root, before, Was::Absent))
}

/// Commit what differs of these files of `.cdeck/`: what the house wrote, and neither a file that
/// the person has open there nor what was staged elsewhere. Waits for nobody: when git is busy
/// the next run commits.
pub fn commit(root: &Path, files: &BTreeSet<String>) -> Result<Option<String>, String> {
    let ours = files.iter().filter(|f| f.starts_with(".cdeck/"));
    let ours: Vec<&str> = ours.map(String::as_str).collect();
    if ours.is_empty() {
        return Ok(None);
    }
    let all = |args: &[&'static str], files: &[&str]| {
        let args: Vec<&str> = args.iter().chain(files).copied().collect();
        git(root, &args)
    };
    let status = ["status", "--porcelain", "-z", "--no-renames", "-uall", "--"];
    let dirty = all(&status, &ours)?;
    let rows = dirty
        .stdout
        .split('\0')
        .filter_map(|row| row.split_at_checked(3));
    let rows: Vec<(&str, &str)> = rows.collect();
    if !dirty.ok || rows.is_empty() {
        return Ok(None);
    }
    let busy = ["index.lock", "MERGE_HEAD", "rebase-merge", "rebase-apply"];
    if busy.iter().any(|n| root.join(".git").join(n).exists()) {
        return Err("git is busy; the commit waits for the next run".to_owned());
    }
    let count = |of: &[char]| rows.iter().filter(|(how, _)| how.contains(of)).count();
    let (added, retired) = (count(&['?', 'A']), count(&['D']));
    let message = format!(
        "cdeck: house, {added} added, {} changed, {retired} retired",
        rows.len().saturating_sub(added + retired)
    );
    let paths: Vec<&str> = rows.iter().map(|(_, path)| *path).collect();
    let ran = all(&["add", "-A", "--"], &paths)?;
    if !ran.ok {
        return Err(format!("git add failed: {}", ran.text()));
    }
    let ran = git(
        root,
        &[
            &["commit", "--only", "-m", &message, "--"],
            paths.as_slice(),
        ]
        .concat(),
    )?;
    if !ran.ok {
        return Err(format!("git commit failed: {}", ran.text()));
    }
    Ok(git(root, &["rev-parse", "--short", "HEAD"])
        .ok()
        .map(|ran| ran.stdout.trim().to_owned()))
}

#[must_use]
pub fn is_markdown(path: &str) -> bool {
    Path::new(path).extension().is_some_and(|end| end == "md")
}

/// A folder of the person's or ours by its real name: a link on the way to it is their own, and
/// writing follows none.
fn real(folder: &Path) -> PathBuf {
    let there = folder.ancestors().find_map(|at| {
        let rest = folder.strip_prefix(at).ok()?;
        Some(std::fs::canonicalize(at).ok()?.join(rest))
    });
    there.unwrap_or_else(|| folder.to_owned())
}

/// The name and the file for a note: its own, or the next one after others that say something else.
#[must_use]
pub fn free(folder: &Path, note: &Note) -> (String, PathBuf) {
    let mut name = note.name.clone();
    let mut n = 1;
    loop {
        let path = folder.join(format!("{name}.md"));
        match std::fs::read_to_string(&path) {
            Ok(old) if Note::parse(&old, &name).body != note.body.trim() => {
                n += 1;
                name = format!("{}-{n}", note.name);
            }
            _ => return (name, path),
        }
    }
}

/// What may not be committed goes to the memory folder that the person's other harness reads
/// too. A note of another text under the same name is not overwritten.
pub fn to_memory(folder: &Path, note: &Note, why: &str, piles: &Piles) -> io::Result<Vec<Touched>> {
    let folder = &real(folder);
    let text = note.render();
    let (name, path) = free(folder, note);
    let mut all = vec![put(&path, &text, piles, folder.parent().unwrap_or(folder))?];
    let index = folder.join("MEMORY.md");
    let mut lines = std::fs::read_to_string(&index).unwrap_or_default();
    let link = format!("]({name}.md)");
    if !lines.contains(&link) {
        if !lines.is_empty() && !lines.ends_with('\n') {
            lines.push('\n');
        }
        let _ = writeln!(lines, "- [{}{link} (kept here: {why})", head(&note.about));
        all.push(put(
            &index,
            &lines,
            piles,
            folder.parent().unwrap_or(folder),
        )?);
    }
    // Paths in full: this folder is not in the project.
    for (one, at) in all.iter_mut().zip([&path, &index]) {
        one.path = at.display().to_string();
    }
    Ok(all)
}

/// Take a note out of the memory folder again, with its line in the index.
pub fn from_memory(folder: &Path, note: &Note, piles: &Piles) -> io::Result<Vec<Touched>> {
    let folder = &real(folder);
    let (_, path) = free(folder, note);
    if !path.is_file() {
        return Ok(vec![]);
    }
    let mut one = take(&path, piles, folder.parent().unwrap_or(folder))?;
    one.path = path.display().to_string();
    let mut all = vec![one];
    all.extend(prune_index(folder, piles)?);
    Ok(all)
}

/// Index lines of the memory folder whose note is not there. Lines with one live link stay.
pub fn prune_index(folder: &Path, piles: &Piles) -> io::Result<Option<Touched>> {
    let at = &real(folder);
    out_of_index(folder, piles, |link| {
        is_markdown(link) && !link.contains("://") && !at.join(link).exists()
    })
}

/// Take the lines out of the memory index that link to nothing but what `goes`.
pub fn out_of_index(
    folder: &Path,
    piles: &Piles,
    goes: impl Fn(&str) -> bool,
) -> io::Result<Option<Touched>> {
    let folder = &real(folder);
    let index = folder.join("MEMORY.md");
    let Ok(text) = std::fs::read_to_string(&index) else {
        return Ok(None);
    };
    let is_dead = |line: &str| {
        let links: Vec<&str> = line
            .split("](")
            .skip(1)
            .filter_map(|t| t.split(')').next())
            .collect();
        !links.is_empty() && links.iter().all(|link| goes(link))
    };
    let left: Vec<&str> = text.lines().filter(|line| !is_dead(line)).collect();
    if left.len() == text.lines().count() {
        return Ok(None);
    }
    let left: String = left.iter().flat_map(|line| [*line, "\n"]).collect();
    let mut one = put(&index, &left, piles, folder)?;
    one.path = index.display().to_string();
    Ok(Some(one))
}

/// What Claude Code reads of a memory index: lines and bytes.
const INDEX: (usize, usize) = (200, 25_000);

/// Give each of these notes a line in the memory index, for as long as there is room. Answers how
/// many had none.
pub fn into_index(
    folder: &Path,
    notes: &[&Entry],
    piles: &Piles,
) -> io::Result<(Option<Touched>, usize)> {
    let folder = &real(folder);
    let index = folder.join("MEMORY.md");
    let was = std::fs::read_to_string(&index).unwrap_or_default();
    let mut text = was.clone();
    if !text.is_empty() && !text.ends_with('\n') {
        text.push('\n');
    }
    let mut left = 0;
    for note in notes {
        let link = format!("]({}.md)", note.name);
        if was.contains(&link) {
            continue;
        }
        let about: String = head(&note.about).chars().take(120).collect();
        let entry = format!("- [{}{link}\n", about.replace(['[', ']'], ""));
        if text.lines().count() < INDEX.0 && text.len() + entry.len() <= INDEX.1 {
            text.push_str(&entry);
        } else {
            left += 1;
        }
    }
    if text.trim_end() == was.trim_end() {
        return Ok((None, left));
    }
    let mut one = put(&index, &text, piles, folder)?;
    one.path = index.display().to_string();
    Ok((Some(one), left))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn note(name: &str, body: &str) -> Note {
        Note {
            name: name.to_owned(),
            about: "Start the emulator first.".to_owned(),
            when: Some("edit store/**".to_owned()),
            replaces: Some("work.4".to_owned()),
            sign: None,
            refuses: false,
            is_silent: false,
            from: Origin::You,
            since: "2027-01-09".to_owned(),
            body: body.to_owned(),
        }
    }

    #[test]
    fn a_note_is_written_as_part_m_shows_it_and_read_back() {
        let one = note(
            "store-needs-the-emulator",
            "Start it with `make emu` first.",
        );
        let text = one.render();
        assert_eq!(
            text,
            "---\nname: store-needs-the-emulator\ndescription: Start the emulator first.\nwhen: edit store/**\nreplaces: work.4\nfrom: you\nsince: 2027-01-09\n---\nStart it with `make emu` first.\n"
        );
        assert_eq!(Note::parse(&text, "store-needs-the-emulator"), one);
        assert_eq!(Note::parse("x", "n").from, Origin::You);
        assert_eq!(
            slug("Store needs the Emulator, always!"),
            "store-needs-the-emulator-always"
        );
        assert_eq!(slug("---"), "note");
        assert!(is_name("a-1") && !is_name("../a") && !is_name(""));
    }

    #[test]
    fn each_forbidden_kind_of_text_is_refused_and_a_plain_rule_is_not() {
        crate::model::logger::register_secret("supersecretvalue123");
        let private = Private::new(
            &["Ada Example".to_owned()],
            &[PathBuf::from("/srv/people/ada")],
            "lab-box.lan",
            &["other-app".to_owned()],
            ["please always run the whole suite twice before pushing anything at all".to_owned()],
        );
        for (text, why) in [
            ("token supersecretvalue123 here", "a secret"),
            ("use key sk-abcdefghijklmnop now", "a secret"),
            ("password = hunter2hunter2", "a secret"),
            ("mail ada@example.com", "a mail address"),
            ("ask Ada first", "a name of the owner"),
            ("run it on lab-box", "this machine's name"),
            ("as other-app does", "another project's name"),
            ("see /Users/someone/work", "a home path"),
            ("see ~/work", "a home path"),
            ("see /srv/people/ada/x", "a home path"),
            (
                "always run the whole suite twice before pushing",
                "eight words in a row of the owner",
            ),
        ] {
            assert_eq!(private.refuses(text), Some(why), "{text}");
        }
        for lawful in [
            "Run `make emu` before the store checks.",
            "name: ask-before-deploys",
        ] {
            assert_eq!(private.refuses(lawful), None, "{lawful}");
        }
    }

    fn run_git(root: &Path, args: &[&str]) -> String {
        let ran = git(root, args).unwrap();
        assert!(ran.ok, "{args:?}: {}", ran.stderr);
        ran.stdout.trim().to_owned()
    }

    #[test]
    fn the_seat_is_the_project_where_the_person_commits_and_the_commit_holds_cdeck_alone() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("work");
        std::fs::create_dir_all(root.join("src")).unwrap();
        let home = crate::model::paths::Home::at(dir.path().join("home"));
        let at = Places::of(&root, &home, &crate::model::env::Env::default());
        assert!(matches!(Seat::of(&at), Seat::Kept(_)));
        run_git(&root, &["init", "-q"]);
        run_git(&root, &["config", "user.name", "Test"]);
        run_git(&root, &["config", "user.email", "test@example.invalid"]);
        run_git(&root, &["config", "commit.gpgsign", "false"]);
        run_git(&root, &["config", "core.hooksPath", "no-hooks"]);
        assert!(matches!(Seat::of(&at), Seat::Kept(_)), "no commit yet");
        std::fs::write(root.join("src/a.txt"), "one\n").unwrap();
        run_git(&root, &["add", "."]);
        run_git(&root, &["commit", "-q", "-m", "first"]);
        assert!(matches!(Seat::of(&at), Seat::Project { commits: true, .. }));
        let ours = BTreeSet::from([".cdeck/rules/x.md".to_owned(), "/elsewhere/y.md".to_owned()]);
        assert_eq!(commit(&root, &ours), Ok(None));
        std::fs::write(root.join("src/a.txt"), "two\n").unwrap();
        run_git(&root, &["add", "src/a.txt"]);
        std::fs::create_dir_all(root.join(".cdeck/rules")).unwrap();
        std::fs::write(
            root.join(".cdeck/rules/x.md"),
            note("x", "Run it.").render(),
        )
        .unwrap();
        std::fs::write(root.join(".git/index.lock"), "").unwrap();
        assert!(commit(&root, &ours).is_err());
        std::fs::remove_file(root.join(".git/index.lock")).unwrap();
        // The person is in the middle of this one.
        std::fs::write(root.join(".cdeck/space.toml"), "half").unwrap();
        assert!(commit(&root, &ours).unwrap().is_some());
        assert_eq!(
            run_git(&root, &["show", "--no-patch", "--format=%s"]),
            "cdeck: house, 1 added, 0 changed, 0 retired"
        );
        assert_eq!(
            run_git(&root, &["show", "--name-only", "--format=", "HEAD"]),
            ".cdeck/rules/x.md"
        );
        assert_eq!(
            run_git(&root, &["diff", "--cached", "--name-only"]),
            "src/a.txt"
        );
        std::fs::write(
            root.join(".cdeck/project.toml"),
            "commit = false # by hand\n",
        )
        .unwrap();
        assert!(matches!(
            Seat::of(&at),
            Seat::Project { commits: false, .. }
        ));
    }

    #[test]
    fn files_are_kept_before_they_change_and_the_memory_folder_loses_no_note() {
        let dir = tempfile::tempdir().unwrap();
        let root = &dir.path().canonicalize().unwrap();
        let piles = Piles::of(root);
        let path = root.join(".cdeck/rules/x.md");
        let first = put(&path, "one", &piles, root).unwrap();
        assert_eq!(
            (first.path.as_str(), first.before),
            (".cdeck/rules/x.md", Was::Absent)
        );
        let second = put(&path, "two", &piles, root).unwrap();
        assert!(matches!(second.before, Was::Kept(ref p) if piles.text(p).unwrap() == "one"));
        assert_eq!(take(&path, &piles, root).unwrap().after, Was::Absent);
        let memory = root.join("memory");
        to_memory(&memory, &note("mine", "Mine."), "a secret", &piles).unwrap();
        to_memory(&memory, &note("mine", "Other."), "a secret", &piles).unwrap();
        to_memory(&memory, &note("mine", "Other."), "a secret", &piles).unwrap();
        let index = std::fs::read_to_string(memory.join("MEMORY.md")).unwrap();
        assert_eq!(index.matches("](mine").count(), 2, "{index}");
        assert!(memory.join("mine-2.md").is_file());
        std::fs::remove_file(memory.join("mine.md")).unwrap();
        assert!(prune_index(&memory, &piles).unwrap().is_some());
        let index = std::fs::read_to_string(memory.join("MEMORY.md")).unwrap();
        assert!(
            !index.contains("](mine.md)") && index.contains("](mine-2.md)"),
            "{index}"
        );
        assert!(prune_index(&memory, &piles).unwrap().is_none());
    }
}
