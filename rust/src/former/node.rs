//! What the version written in Node (until 0.6.7) leaves in the folder: its program, and on Windows
//! two batch files in the place of the shims. Nothing of ours runs either any more.

use std::fs;
use std::path::{Path, PathBuf};

use crate::model::paths::Home;

/// Windows finds `claude.exe` before `claude.cmd`, but an editor starts the wrapper by its full name.
const BATCH: [&str; 2] = ["claude.cmd", "claude-vscode-wrapper.cmd"];

/// Whether its batch files are still where the shims stand.
#[must_use]
pub fn has_shims(home: &Home) -> bool {
    let bin = home.root().join("bin");
    BATCH.iter().any(|name| bin.join(name).exists())
}

pub fn remove_shims(home: &Home) {
    for name in BATCH {
        let _ = fs::remove_file(home.root().join("bin").join(name));
    }
}

/// Its program, where that is still there.
#[must_use]
pub fn program(home: &Home) -> Option<PathBuf> {
    let app = home.root().join("app");
    app.join("bin/zclaude.js").is_file().then_some(app)
}

/// Remove its program, unless a session that is open runs on it: the next start of the daemon asks
/// again.
pub fn remove_program(home: &Home) {
    let Some(app) = program(home) else {
        return;
    };
    let places = [app.clone(), home.root().with_file_name(".zclaude/app")];
    if runs_from(&commands(), &places) {
        tracing::info!("a session still runs on the Node version; its program stays until then");
        return;
    }
    match fs::remove_dir_all(&app) {
        Ok(()) => tracing::info!(app = %app.display(), "the Node version's program is removed"),
        Err(error) => {
            tracing::warn!(%error, app = %app.display(), "the Node version's program stays");
        }
    }
}

/// Every running command line, one a line. Windows never had the program in this folder.
fn commands() -> String {
    if cfg!(windows) {
        return String::new();
    }
    std::process::Command::new("ps")
        .args(["-axww", "-o", "command="])
        .output()
        .map(|out| String::from_utf8_lossy(&out.stdout).into_owned())
        .unwrap_or_default()
}

fn runs_from(commands: &str, places: &[PathBuf]) -> bool {
    let inside = |place: &Path| format!("{}/", place.display());
    places.iter().any(|place| commands.contains(&inside(place)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn home() -> (tempfile::TempDir, Home) {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::at(dir.path().join(".cdeck"));
        fs::create_dir_all(home.root().join("app/bin")).unwrap();
        (dir, home)
    }

    #[test]
    fn its_program_goes_and_another_folder_of_that_name_stays() {
        let (_dir, home) = home();
        remove_program(&home);
        assert!(home.root().join("app").is_dir(), "it is not that program");
        fs::write(home.root().join("app/bin/zclaude.js"), "").unwrap();
        remove_program(&home);
        assert!(!home.root().join("app").exists());
    }

    #[test]
    fn a_session_that_runs_on_it_keeps_it() {
        let places = [PathBuf::from("/h/.cdeck/app"), "/h/.zclaude/app".into()];
        let open = "/bin/node /h/.zclaude/app/bin/zclaude.js exec --wrapper -- claude\n";
        assert!(runs_from(open, &places));
        assert!(!runs_from("/bin/node /h/.zclaude/apple/x.js\n", &places));
        assert!(!runs_from("", &places));
    }
}
