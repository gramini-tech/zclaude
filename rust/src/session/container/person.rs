//! What of the person a session's container is given: the files that say how they work. A path is the
//! same inside as outside, so that it means the same in the log, in a hook and on the screen.

use std::path::{Path, PathBuf};

use crate::model::hook_files;
use crate::native::boot::Places;

/// The parts of Claude Code's folder that say how a session works.
const SAID: [&str; 11] = [
    "CLAUDE.md",
    "settings.json",
    "settings.local.json",
    "rules",
    "skills",
    "commands",
    "agents",
    "hooks",
    "plugins",
    "output-styles",
    "statusline.sh",
];
/// Never given, whatever names them: logins, and what was said in other projects.
const KEPT: [&str; 4] = [
    ".credentials.json",
    "projects",
    "history.jsonl",
    "file-history",
];

/// What of the person's own is given to read: how they work, never a login or what they said elsewhere.
#[must_use]
pub fn of_the_person(at: &Places, person: Option<&Path>) -> Vec<PathBuf> {
    let texts: String = ["CLAUDE.md", "settings.json", "settings.local.json"]
        .iter()
        .filter_map(|name| std::fs::read_to_string(at.config.join(name)).ok())
        .collect();
    let mut all: Vec<PathBuf> = Vec::new();
    let mut give = |path: PathBuf| {
        if !all.iter().any(|given| path.starts_with(given)) {
            all.push(path);
        }
    };
    for path in entries(&at.config) {
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        let is_kept = KEPT.contains(&&*name);
        if !is_kept && (SAID.contains(&&*name) || is_named(&texts, &name)) {
            give(path.clone());
        }
    }
    linked(at, person).into_iter().for_each(&mut give);
    if let Some(person) = person {
        of_hooks(at, person).into_iter().for_each(&mut give);
        let of_git = [person.join(".gitconfig"), person.join(".config/git/config")];
        let of_git = of_git.into_iter().filter(|path| path.is_file());
        of_git.for_each(&mut give);
    }
    all
}

/// Where what is linked in Claude Code's folder is kept: a skill is often such a link.
fn linked(at: &Places, person: Option<&Path>) -> Vec<PathBuf> {
    let folders = ["skills", "commands", "agents", "rules"];
    let all = folders
        .iter()
        .flat_map(|name| entries(&at.config.join(name)));
    let links = all.filter(|path| path.is_symlink());
    let targets = links.filter_map(|path| crate::model::spelling::real(path).ok());
    let given = targets.filter_map(|target| {
        let within = target.strip_prefix(&at.config).ok();
        match within.and_then(|inside| inside.iter().next()) {
            Some(first) if KEPT.iter().any(|kept| first == *kept) => None,
            Some(first) => Some(at.config.join(first)),
            None => (!holds_logins(&target, at, person)).then_some(target),
        }
    });
    given.collect()
}

/// The programs that the person's hooks name elsewhere in their home. One of the system is the
/// image's to have, and what is in the project is there.
fn of_hooks(at: &Places, person: &Path) -> Vec<PathBuf> {
    let files = ["settings.json", "settings.local.json"].map(|name| at.config.join(name));
    let texts = files
        .iter()
        .filter_map(|file| std::fs::read_to_string(file).ok());
    let settings = texts.filter_map(|text| crate::model::jsonc::parse(&text));
    let named = settings.flat_map(|all| hook_files::named(&all, &at.config));
    let is_theirs = |file: &PathBuf| {
        file.starts_with(person) && ![&at.home, &at.root].iter().any(|own| file.starts_with(own))
    };
    named.filter(is_theirs).collect()
}

fn entries(folder: &Path) -> Vec<PathBuf> {
    let all = std::fs::read_dir(folder).into_iter().flatten().flatten();
    let mut all: Vec<PathBuf> = all.map(|entry| entry.path()).collect();
    all.sort();
    all
}

/// Whether the texts name that entry of Claude Code's folder.
fn is_named(texts: &str, name: &str) -> bool {
    let mention = format!(".claude/{name}");
    texts.match_indices(&mention).any(|(at, _)| {
        let next = texts
            .get(at + mention.len()..)
            .and_then(|rest| rest.chars().next());
        next.is_none_or(|c| !(c.is_alphanumeric() || c == '-' || c == '_'))
    })
}

/// Whether a folder has the person's logins in it.
#[must_use]
pub fn holds_logins(folder: &Path, at: &Places, person: Option<&Path>) -> bool {
    let real = |path: &Path| crate::model::spelling::real(path).unwrap_or_else(|_| path.to_owned());
    let (folder, home) = (real(folder), real(&at.home));
    folder.starts_with(&home)
        || home.starts_with(&folder)
        || real(&at.config).starts_with(&folder)
        || person.is_some_and(|person| real(person).starts_with(&folder))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_persons_ways_come_along_and_their_logins_do_not() {
        let dir = tempfile::tempdir().unwrap();
        let person = crate::model::spelling::real(dir.path()).unwrap();
        let config = person.join(".claude");
        let make = |at: &str| {
            std::fs::create_dir_all(person.join(at).parent().unwrap()).unwrap();
            std::fs::write(person.join(at), "x").unwrap();
        };
        for at in [
            ".claude/.credentials.json",
            ".claude/projects/p/talk.jsonl",
            ".claude/history.jsonl",
            ".claude/cache/x",
            ".claude/kit/hooks/guard.py",
            ".claude/kit-old/x",
            ".claude/skills/own/SKILL.md",
            ".claude/linked/SKILL.md",
            "elsewhere/skill/SKILL.md",
            ".cdeck/profiles.json",
            ".gitconfig",
            "work/shop/a",
            "tools/status",
        ] {
            make(at);
        }
        let hook = |at: &str| serde_json::json!({ "command": person.join(at) });
        let system = serde_json::json!({ "command": std::env::current_exe().unwrap() });
        let settings = serde_json::json!({
            "note": "python3 ~/.claude/kit/hooks/guard.py ~/.claude/projects/p",
            "hooks": { "Stop": [{ "hooks": [hook("tools/status"), hook("work/shop/a"), hook(".cdeck/profiles.json"), system] }] },
        });
        std::fs::write(config.join("settings.json"), settings.to_string()).unwrap();
        #[cfg(unix)]
        for (to, name) in [
            ("elsewhere/skill", "a"),
            (".claude/linked", "b"),
            (".cdeck", "c"),
        ] {
            std::os::unix::fs::symlink(person.join(to), config.join("skills").join(name)).unwrap();
        }
        let at = Places {
            cwd: person.join("work/shop"),
            root: person.join("work/shop"),
            login_file: person.join(".claude.json"),
            home: person.join(".cdeck"),
            added: vec![],
            given: None,
            config,
        };
        let given = of_the_person(&at, Some(&person));
        let given: Vec<String> = given
            .iter()
            .map(|p| {
                p.strip_prefix(&person)
                    .unwrap()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        #[cfg(unix)]
        assert_eq!(
            given,
            [
                ".claude/kit",
                ".claude/settings.json",
                ".claude/skills",
                "elsewhere/skill",
                ".claude/linked",
                "tools/status",
                ".gitconfig"
            ]
        );
        #[cfg(not(unix))]
        assert!(given.len() == 5, "{given:?}");
    }
}
