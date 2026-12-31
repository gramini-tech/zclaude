//! The keys that every session's commands find among their variables, such as `GH_TOKEN`: given once,
//! on any machine. A variable that the person's own shell sets goes before one of these.

use std::ffi::{OsStr, OsString};

use super::entries::Kind;
use super::store::now;
use crate::model::env::Env;
use crate::model::logger;
use crate::model::paths::Home;

/// Names those of a box, whose worker has no store to look into.
const GIVEN: &str = "CDECK_KEYS";
/// The one that GitHub's own program takes, and what makes git sign in with it where nothing else
/// of the person's does: git asks this last.
const GITHUB: &str = "GH_TOKEN";
const ASKED_BY_GIT: [(&str, &str); 2] = [
    ("KEY", "credential.https://github.com.helper"),
    (
        "VALUE",
        r#"!f() { test "$1" = get && printf 'username=x-access-token\npassword=%s\n' "$GH_TOKEN"; }; f"#,
    ),
];
const GIT_HAS: &str = "GIT_CONFIG_COUNT";
/// What programs run by. As a key they would break every session.
const NEVER: [&str; 5] = ["PATH", "HOME", "SHELL", "USER", GIT_HAS];
const NEVER_BEGINS: [&str; 5] = ["ANTHROPIC_", "CLAUDE", "CDECK_", "LD_", "DYLD_"];

/// What is wrong with a name for a key.
#[must_use]
pub fn fault_in(name: &str) -> Option<String> {
    let is_word = |c: char| c.is_ascii_alphanumeric() || c == '_';
    let begins = name.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_');
    if !begins || !name.chars().all(is_word) {
        return Some("The name of a key is one word, such as GH_TOKEN.".to_owned());
    }
    let upper = name.to_ascii_uppercase();
    let is_ours =
        NEVER.contains(&&*upper) || NEVER_BEGINS.iter().any(|with| upper.starts_with(with));
    is_ours.then(|| format!("{name} decides how the programs themselves run, so it is no key."))
}

/// The keys of the fleet, by name.
fn all(home: &Home) -> Vec<(String, String)> {
    // A machine that never had one, such as a box, does not begin a fleet for this.
    let held = home.fleet().is_dir().then(|| now(home).ok()).flatten();
    let all = held.map(|held| {
        let all = held.entries.all::<String>(Kind::Var);
        all.map(|(name, value)| (name.to_owned(), value)).collect()
    });
    let all: Vec<_> = all.unwrap_or_default();
    let values = all.iter().map(|(_, value)| value);
    values.for_each(|value| logger::keep_out(value));
    all
}

/// What a session's variables lack of the keys. `has`: those that are set.
#[must_use]
pub fn lacking(home: &Home, has: &dyn Fn(&str) -> Option<String>) -> Vec<(String, String)> {
    let mut add = all(home);
    add.retain(|(name, _)| has(name).is_none());
    if add.iter().any(|(name, _)| name == GITHUB) {
        let known: usize = has(GIT_HAS).and_then(|n| n.parse().ok()).unwrap_or(0);
        let one =
            |(part, value): (&str, &str)| (format!("GIT_CONFIG_{part}_{known}"), value.into());
        add.extend(ASKED_BY_GIT.map(one));
        add.push((GIT_HAS.to_owned(), (known + 1).to_string()));
    }
    add
}

/// `vars` with the keys. Blocks.
pub fn add_to(vars: &mut Vec<(OsString, OsString)>, env: &Env) {
    let Ok(home) = Home::from_env(env) else {
        return;
    };
    let has = |name: &str| {
        let mut all = vars.iter().filter(|(is, _)| is == OsStr::new(name));
        all.next()
            .map(|(_, value)| value.to_string_lossy().into_owned())
    };
    let add = lacking(&home, &has);
    vars.retain(|(name, _)| add.iter().all(|(new, _)| name != OsStr::new(new)));
    vars.extend(
        add.into_iter()
            .map(|(name, value)| (name.into(), value.into())),
    );
}

/// What a box is given of them, and the variable by which its worker keeps them out of sight.
#[must_use]
pub fn for_a_box(home: &Home) -> Vec<(String, String)> {
    let mut all = lacking(home, &|_| None);
    let names: Vec<&str> = all.iter().map(|(name, _)| &**name).collect();
    let given = (GIVEN.to_owned(), names.join(","));
    if !all.is_empty() {
        all.push(given);
    }
    all
}

/// In a box: keep what it was given out of everything that is shown.
pub fn hide_what_was_given(env: &Env) {
    let names = env.get(GIVEN).unwrap_or_default().split(',');
    let git = |name: &&str| !name.starts_with("GIT_CONFIG_");
    let values = names.filter(git).filter_map(|name| env.get(name));
    values.for_each(logger::keep_out);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fleet::store::put;
    use crate::model::logger::redact_shown;

    fn keep(home: &Home, name: &str, value: Option<&str>) -> bool {
        put(home, Kind::Var.of(name), value.map(Into::into)).unwrap()
    }

    fn with(keys: &[(&str, &str)]) -> (tempfile::TempDir, Home) {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::at(dir.path());
        for (name, value) in keys {
            assert!(keep(&home, name, Some(value)));
        }
        (dir, home)
    }

    #[test]
    fn a_key_of_the_fleet_is_a_variable_unless_the_person_sets_it() {
        let (_dir, home) = with(&[("MAPS_KEY", "maps-invented-1"), ("OTHER", "other-invented")]);
        let is = lacking(&home, &|name| (name == "OTHER").then(|| "mine".to_owned()));
        assert_eq!(is, [("MAPS_KEY".to_owned(), "maps-invented-1".to_owned())]);
        assert_eq!(redact_shown("it is maps-invented-1"), "it is ****ed-1");
        assert!(keep(&home, "MAPS_KEY", None));
        assert_eq!(lacking(&home, &|_| None).len(), 1);
    }

    #[test]
    fn a_home_without_a_fleet_is_left_as_it_is() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(for_a_box(&Home::at(dir.path())), []);
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
    }

    #[test]
    fn what_programs_run_by_is_no_key() {
        for name in ["GH_TOKEN", "_X1", "maps_key"] {
            assert_eq!(fault_in(name), None, "{name}");
        }
        for name in [
            "",
            "1A",
            "A B",
            "A=B",
            "Path",
            "ANTHROPIC_API_KEY",
            "CLAUDE_CONFIG_DIR",
            "LD_PRELOAD",
        ] {
            assert!(fault_in(name).is_some(), "{name}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn git_signs_in_to_github_with_the_key_after_what_it_has_itself() {
        let (dir, home) = with(&[("GH_TOKEN", "gh-invented-token")]);
        let mut vars = vec![
            ("PATH".into(), std::env::var_os("PATH").unwrap()),
            ("HOME".into(), dir.path().into()),
            ("GIT_CONFIG_COUNT".into(), "1".into()),
            ("GIT_CONFIG_KEY_0".into(), "user.name".into()),
            ("GIT_CONFIG_VALUE_0".into(), "somebody".into()),
        ];
        let root = home.root().to_str().unwrap();
        add_to(&mut vars, &Env::from_pairs([("CDECK_HOME", root)]));
        let asks = |host: &str| {
            let mut git = std::process::Command::new("git");
            git.env_clear().envs(vars.iter().cloned());
            git.env("GIT_TERMINAL_PROMPT", "0")
                .args(["credential", "fill"]);
            let asked = format!("protocol=https\nhost={host}\n\n");
            let limit = std::time::Duration::from_secs(20);
            crate::model::proc::run(&mut git, Some(&asked), limit).unwrap()
        };
        let said = asks("github.com").stdout;
        assert!(
            said.contains("username=x-access-token\npassword=gh-invented-token"),
            "{said}"
        );
        assert!(!asks("example.test").ok, "no other host is given it");
        let name = std::process::Command::new("git")
            .env_clear()
            .envs(vars.iter().cloned())
            .args(["config", "user.name"])
            .output()
            .unwrap();
        assert_eq!(name.stdout, b"somebody\n");
    }
}
