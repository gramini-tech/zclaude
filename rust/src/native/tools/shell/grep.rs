//! `grep` as a session's commands have it: a search of a whole folder passes over what package managers
//! fill, unless the search names it. In a project with its packages installed that is most of the files:
//! a plain `grep -r word .` took two minutes there, and its hits in packages are not what is looked for.

use std::borrow::Cow;

/// A function of bash with that name. A search that says itself what to leave out is left as it is.
const GREP: &str = r#"grep() { case " $* " in *--exclude-dir*|*node_modules*|*.venv*|*".git "*|*".git/"*) command grep "$@";; *) command grep --exclude-dir=.git --exclude-dir=.venv --exclude-dir=node_modules "$@";; esac; }; "#;

/// `run` as bash is given it. In front of its first line, so that the lines that bash names are its own.
pub fn ahead(run: &str) -> Cow<'_, str> {
    if run.contains("grep -") {
        Cow::Owned(format!("{GREP}{run}"))
    } else {
        Cow::Borrowed(run)
    }
}

#[cfg(all(test, unix))]
mod tests {
    use std::process::Command;

    use super::*;

    #[test]
    fn a_search_of_a_folder_passes_over_packages_unless_it_names_them() {
        let dir = tempfile::tempdir().unwrap();
        for folder in ["src", "src/node_modules/a", ".git", ".venv/lib", ".github"] {
            std::fs::create_dir_all(dir.path().join(folder)).unwrap();
            std::fs::write(dir.path().join(folder).join("f"), "word\n").unwrap();
        }
        let found = |run: &str| {
            let out = Command::new("bash")
                .args(["-o", "pipefail", "-c", &ahead(run)])
                .current_dir(dir.path())
                .output()
                .unwrap();
            let out = String::from_utf8(out.stdout).unwrap();
            let mut lines: Vec<_> = out.lines().map(str::to_owned).collect();
            lines.sort();
            lines.join(" ")
        };
        let ours = "./.github/f ./src/f";
        assert_eq!(found("grep -rl word ."), ours);
        assert_eq!(found("cd src; cd ..\ngrep -r -l 'word' . | cat"), ours);
        assert_eq!(found("grep -rl word .github src"), ".github/f src/f");
        assert_eq!(
            found("grep -rl word src/node_modules .venv"),
            ".venv/lib/f src/node_modules/a/f"
        );
        assert_eq!(found("grep -rl word .git"), ".git/f");
        assert_eq!(found("printf 'a\\nb\\n' | grep -c b"), "1");
        assert_eq!(
            found("grep -rl --exclude-dir=src word . | grep -c node_modules; echo done"),
            "0 done"
        );
        assert_eq!(ahead("echo grep"), "echo grep");
    }
}
