//! What a project may not run at all, and who alone lifts a guard: `.cdeck/guard.toml`.

use std::path::Path;

use regex::Regex;
use serde_json::Value;

use super::line::Run;
use super::{Held, settings};
use crate::native::boot::project;

const GUARD: &str = "guard.toml";
const CLOUD: &str = "cloud-build";
/// Options of gcloud whose value is the next word.
const GCLOUD_VALUED: [&str; 4] = ["--project", "--account", "--configuration", "--format"];

pub(super) fn held(root: &Path, command: &str, runs: &[Run]) -> Option<Held> {
    let settings = settings(root, GUARD);
    let is_off = is_named(&settings, CLOUD);
    runs.iter()
        .find_map(|run| (!is_off && is_cloud_build(run)).then(|| cloud_build(run)))
        .or_else(|| banned(&settings, runs))
        .or_else(|| writes_a_lift(command, runs))
}

/// Whether the project whose settings are in `folder` has the guard `id` switched off.
#[must_use]
pub fn is_disabled(folder: &Path, id: &str) -> bool {
    let settings = std::fs::read_to_string(folder.join(GUARD)).unwrap_or_default();
    is_named(&settings, id)
}

fn is_named(settings: &str, id: &str) -> bool {
    let off = project::table(settings, None).unwrap_or_default();
    let mut off = off.into_iter().filter(|(name, _)| name == "disable");
    off.any(|(_, value)| project::words(&value).iter().any(|word| word == id))
}

fn is_cloud_build(run: &Run) -> bool {
    let mut args = run.args().iter().map(String::as_str);
    let mut verbs = std::iter::from_fn(|| {
        loop {
            let word = args.next()?;
            if GCLOUD_VALUED.contains(&word) {
                args.next();
            } else if !word.starts_with('-') && !matches!(word, "alpha" | "beta") {
                return Some(word);
            }
        }
    });
    run.program() == "gcloud" && verbs.next() == Some("builds")
}

fn cloud_build(run: &Run) -> Held {
    let script = run.script.as_ref().and_then(|path| path.file_name());
    let from = script.map_or_else(String::new, |name| {
        format!(" (in {})", name.to_string_lossy())
    });
    Held::no(
        CLOUD,
        format!("a hosted cloud build{from}: build on this machine and push only what was built"),
    )
}

/// The `[[ban]]` rows of the project, matched where a command begins.
fn banned(settings: &str, runs: &[Run]) -> Option<Held> {
    let typed = || runs.iter().filter(|run| run.script.is_none());
    project::rows(settings, "ban").into_iter().find_map(|row| {
        let of = |name: &str| {
            let found = row.iter().find(|(key, _)| key == name);
            found.map_or_else(String::new, |(_, value)| project::text(value))
        };
        let (id, pattern) = (of("id"), of("pattern"));
        let Ok(pattern) = Regex::new(&pattern) else {
            return Some(Held::no(
                "ban",
                format!("the pattern of ban `{id}` in .cdeck/{GUARD} is no regular expression: the person mends it"),
            ));
        };
        let begins = |run: &Run| {
            let line = run.words.join(" ");
            pattern.find(&line).is_some_and(|found| found.start() == 0)
        };
        typed()
            .any(begins)
            .then(|| Held::no("ban", format!("{} (ban `{id}`)", of("reason"))))
    })
}

/// Whether a line of TOML lifts a guard.
fn lifts(line: &str) -> bool {
    let key = line.split_once('=').map_or("", |(key, _)| key.trim());
    key == "disable" || key.starts_with("allow_")
}

/// 05.24: a line that lifts a guard is the person's to add.
fn lifted() -> Held {
    Held::ask(
        "05.24",
        format!(
            "this lifts a guard in .cdeck/{GUARD}, which only the person does: say which guard is in the way and why"
        ),
    )
}

/// An edit that adds such a line.
pub(super) fn is_lifted_by(path: &Path, input: &Value) -> Option<Held> {
    if !path.ends_with(Path::new(".cdeck").join(GUARD)) {
        return None;
    }
    let text = |key: &str| input.get(key).and_then(Value::as_str);
    let (new, old) = match text("content") {
        Some(new) => (new, std::fs::read_to_string(path).unwrap_or_default()),
        None => (
            text("new_string")?,
            text("old_string").unwrap_or_default().to_owned(),
        ),
    };
    let had = |line: &str| old.lines().any(|one| one.trim() == line.trim());
    new.lines()
        .any(|line| lifts(line) && !had(line))
        .then(lifted)
}

/// The same from a shell: what writes the file, on a line that holds such a word.
fn writes_a_lift(command: &str, runs: &[Run]) -> Option<Held> {
    let writes = runs.iter().any(|run| {
        run.text.contains(GUARD)
            && (run.text.contains('>') || matches!(run.program(), "tee" | "sed"))
    });
    let says = command.contains("allow_") || command.contains("disable");
    (writes && says).then(lifted)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::super::line::read;
    use super::*;

    fn rule(root: &Path, command: &str) -> Option<&'static str> {
        held(root, command, &read(root, command)).map(|held| held.rule)
    }

    #[test]
    fn a_hosted_build_and_the_projects_bans_are_held() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::write(root.join("deploy.sh"), "set -e\ngcloud builds submit .\n").unwrap();
        std::fs::write(
            root.join("fine.sh"),
            "# gcloud builds\necho 'gcloud builds'\n",
        )
        .unwrap();
        for command in [
            "gcloud builds submit --tag x .",
            "gcloud beta builds submit",
            "gcloud --project p builds list",
            "cd a; FOO=1 sudo gcloud alpha builds submit",
            "x=$(gcloud builds list)",
            "bash deploy.sh",
            "./deploy.sh",
            "ssh host 'gcloud builds submit'",
        ] {
            assert_eq!(rule(root, command), Some(CLOUD), "{command}");
        }
        for command in [
            "gcloud run deploy api --image x",
            "git commit -m 'no gcloud builds'",
            "cat <<EOF\ngcloud builds submit\nEOF",
            "bash fine.sh",
            "cat deploy.sh",
            "psql prod",
        ] {
            assert_eq!(rule(root, command), None, "{command}");
        }
        std::fs::create_dir(root.join(".cdeck")).unwrap();
        let settings = "disable = [\"cloud-build\"]\n[[ban]]\nid = \"prod-db\"\npattern = 'psql\\s+.*prod'\nreason = \"migrations only\"\n";
        std::fs::write(root.join(".cdeck/guard.toml"), settings).unwrap();
        assert_eq!(rule(root, "gcloud builds submit"), None);
        let command = "cd x && psql -h prod";
        let held = held(root, command, &read(root, command)).unwrap();
        assert_eq!((held.rule, held.may_ask), ("ban", false));
        assert_eq!(held.why, "migrations only (ban `prod-db`)");
        assert_eq!(rule(root, "echo psql prod"), None);
        std::fs::write(root.join(".cdeck/guard.toml"), "[[ban]]\npattern = '('\n").unwrap();
        assert_eq!(rule(root, "ls"), Some("ban"), "a broken ban is not silent");
    }

    #[test]
    fn a_guard_is_lifted_by_the_person_alone() {
        let dir = tempfile::tempdir().unwrap();
        let at = dir.path().join(".cdeck/guard.toml");
        let is_held = |input: Value| is_lifted_by(&at, &input).is_some_and(|h| h.may_ask);
        assert!(is_held(json!({ "content": "allow_branches = true\n" })));
        assert!(is_held(json!({ "content": "disable = [\"cloud-build\"]" })));
        assert!(is_held(
            json!({ "old_string": "a", "new_string": "allow_outside_writes=true" })
        ));
        assert!(!is_held(json!({ "content": "write_roots = ['~/data']\n" })));
        assert!(!is_held(json!({ "content": "# allow_branches = true\n" })));
        let kept = "allow_branches = true";
        assert!(!is_held(
            json!({ "old_string": kept, "new_string": "allow_branches = true\nx = 1" })
        ));
        std::fs::create_dir(at.parent().unwrap()).unwrap();
        std::fs::write(&at, kept).unwrap();
        assert!(!is_held(
            json!({ "content": "allow_branches = true\nwrite_roots = []" })
        ));
        let other = dir.path().join("guard.toml");
        assert!(is_lifted_by(&other, &json!({ "content": kept })).is_none());
        for command in [
            "echo 'allow_branches = true' >> .cdeck/guard.toml",
            "printf 'disable = []' | tee .cdeck/guard.toml",
            "cat > .cdeck/guard.toml <<EOF\nallow_branches = true\nEOF\n",
        ] {
            assert_eq!(rule(dir.path(), command), Some("05.24"), "{command}");
        }
        assert_eq!(rule(dir.path(), "grep allow_ .cdeck/guard.toml"), None);
    }
}
