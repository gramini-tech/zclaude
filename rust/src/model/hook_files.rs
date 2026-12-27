//! The files that a person's hooks name: one that is not on the machine is told and left out, as
//! Claude Code passes over it, and a container is given those that are.

use std::path::{Path, PathBuf};

use serde_json::Value;

/// The words of a shell command, as far as spaces and quotes make them.
fn words(command: &str) -> Vec<String> {
    let mut all = vec![String::new()];
    let mut quote = None;
    for c in command.chars() {
        match quote {
            Some(open) if c == open => quote = None,
            None if c == '"' || c == '\'' => quote = Some(c),
            None if c.is_whitespace() => all.push(String::new()),
            _ => all.last_mut().into_iter().for_each(|word| word.push(c)),
        }
    }
    all.retain(|word| !word.is_empty());
    all
}

/// The program that a hook starts, where it is named by its whole path and is not there. The
/// session asks once, at its start: one that goes away later has failed, and refuses.
#[must_use]
pub fn missing(command: &str, has_args: bool) -> Option<PathBuf> {
    let program = if has_args {
        Some(command.to_owned())
    } else {
        words(command).into_iter().next()
    };
    let program = PathBuf::from(program?);
    // What the shell itself has yet to fill in is not known here.
    let is_plain = !program
        .to_string_lossy()
        .contains(['$', '*', '`', ';', '&']);
    (is_plain && program.is_absolute() && !program.exists()).then_some(program)
}

/// The files outside `folder` that the hooks of these settings name by their whole path.
#[must_use]
pub fn named(settings: &Value, folder: &Path) -> Vec<PathBuf> {
    let events = settings.get("hooks").and_then(Value::as_object);
    let groups = events
        .into_iter()
        .flat_map(|events| events.values().filter_map(Value::as_array).flatten());
    let hooks = groups.filter_map(|group| group.get("hooks")?.as_array());
    let mut all: Vec<PathBuf> = hooks.flatten().flat_map(files).collect();
    all.retain(|file| !file.starts_with(folder));
    all.sort();
    all.dedup();
    all
}

fn files(hook: &Value) -> Vec<PathBuf> {
    let args = hook.get("args").and_then(Value::as_array);
    let args = args.into_iter().flatten().filter_map(Value::as_str);
    let command = hook.get("command").and_then(Value::as_str);
    let all = command.map(words).into_iter().flatten();
    all.chain(args.map(str::to_owned))
        .map(PathBuf::from)
        .filter(|path| path.is_absolute() && path.is_file())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn only_a_program_named_by_its_whole_path_is_known_to_be_missing() {
        let dir = tempfile::tempdir().unwrap();
        let there = dir.path().join("a guard");
        std::fs::write(&there, "x").unwrap();
        let there = there.display();
        let gone = dir.path().join("gone").display().to_string();
        assert_eq!(
            missing(&format!("{gone} --quick"), false),
            Some(PathBuf::from(&gone))
        );
        assert_eq!(
            missing(&format!("\"{gone}\""), false),
            Some(PathBuf::from(&gone))
        );
        assert_eq!(missing(&gone, true), Some(PathBuf::from(&gone)));
        for known in [
            format!("'{there}' x"),
            format!("python3 {gone}"),
            format!("{gone}$SUFFIX"),
            "guard".to_owned(),
            String::new(),
        ] {
            assert_eq!(missing(&known, false), None, "{known}");
        }
    }

    #[test]
    fn the_files_of_hooks_outside_the_folder_are_found_once() {
        let dir = tempfile::tempdir().unwrap();
        let own = dir.path().join("own");
        std::fs::create_dir(&own).unwrap();
        let [inside, outside] = [own.join("a.py"), dir.path().join("b.py")];
        for file in [&inside, &outside] {
            std::fs::write(file, "x").unwrap();
        }
        let run = |command: String| json!({ "type": "command", "command": command });
        let settings = json!({ "hooks": {
            "PreToolUse": [{ "hooks": [run(format!("python3 {}", inside.display())), run(format!("python3 '{}'", outside.display()))] }],
            "Stop": [{ "hooks": [{ "command": "python3", "args": [outside] }, run("/nowhere/c.py".to_owned())] }],
        }});
        assert_eq!(named(&settings, &own), [outside]);
    }
}
