//! The image that a session's container runs: one that is here already, or one built from the
//! project's recipe, or from ours, once and again when the recipe changes.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use sha2::{Digest as _, Sha256};

use super::wants::Room;
use crate::model::paths::hex;
use crate::model::proc;
use crate::session::event::Fault;

const PLAIN: &str = include_str!("../../../assets/box.Containerfile");
/// A build that takes longer waits for something that does not come.
const BUILD: Duration = Duration::from_hours(1);
const ASK: Duration = Duration::from_secs(60);
/// Of an image, the one in use and three before it are kept.
const KEEP: usize = 4;
const RECIPE: &str = "Containerfile";

/// Podman with the person's own variables.
#[must_use]
pub fn podman(vars: &[(OsString, OsString)]) -> Command {
    let mut podman = Command::new("podman");
    podman.env_clear().envs(vars.iter().map(|(k, v)| (k, v)));
    podman
}

/// The recipe's text and the folder it takes files from.
fn recipe(room: &Room, ours: &Path) -> std::io::Result<(String, PathBuf)> {
    if let Some(file) = &room.wants.file {
        let folder = file.parent().unwrap_or(&room.root).to_owned();
        return Ok((std::fs::read_to_string(file)?, folder));
    }
    std::fs::create_dir_all(ours)?;
    Ok((PLAIN.to_owned(), ours.to_owned()))
}

/// A name for the recipe as it is now, with the files that it copies.
fn mark(text: &str, folder: &Path) -> String {
    let mut all = Sha256::new();
    all.update(text);
    let copies = text.lines().map(str::trim).filter(|line| {
        let word = line.split_whitespace().next().unwrap_or_default();
        word.eq_ignore_ascii_case("copy") || word.eq_ignore_ascii_case("add")
    });
    for word in copies.flat_map(str::split_whitespace).skip(1) {
        if let Ok(bytes) = std::fs::read(folder.join(word)) {
            all.update(bytes);
        }
    }
    hex(&all.finalize()).chars().take(12).collect()
}

/// The image to run, built when it is not here. `ours`: an empty folder of cdeck's own. `tell` is
/// told what takes long.
pub fn ready(
    room: &Room,
    ours: &Path,
    vars: &[(OsString, OsString)],
    tell: &dyn Fn(&str),
) -> Result<String, Fault> {
    if !cfg!(target_os = "linux") {
        answers(vars)?;
    }
    if !room.built {
        return Ok(room.image.clone());
    }
    let not = |why: &str| Fault::new(format!("The project's box could not be built. {why}"));
    let (text, folder) = recipe(room, ours).map_err(|error| not(&error.to_string()))?;
    let name = format!("{}:{}", room.image, mark(&text, &folder));
    let ask = |args: &[&str], limit| proc::run(podman(vars).args(args), None, limit);
    if ask(&["image", "exists", &name], ASK)
        .map_err(|error| missing(&error))?
        .ok
    {
        return Ok(name);
    }
    tell("The project's box is being built. That is done once, and again when its recipe changes.");
    let mut recipe = podman(vars);
    recipe
        .args(["build", "--tag", &name, "--file", "-"])
        .arg(&folder);
    let built =
        proc::run(&mut recipe, Some(&text), BUILD).map_err(|error| not(&error.to_string()))?;
    if !built.ok {
        let said = built.stderr.trim();
        let last: Vec<&str> = said.lines().rev().take(8).collect();
        let last: Vec<&str> = last.into_iter().rev().collect();
        let file = room.wants.file.as_deref().map(Path::display);
        let next = file.map(|file| format!("Correct {file}, then say anything to try again."));
        return Err(not(&last.join("\n"))
            .with_next(next.unwrap_or_else(|| "Say anything to try again.".to_owned())));
    }
    let listed = [
        "images",
        "--sort=created",
        "--format={{.Repository}}:{{.Tag}}",
        &room.image,
    ];
    if let Ok(all) = ask(&listed, ASK) {
        for old in all.stdout.lines().skip(KEEP) {
            let _ = ask(&["image", "rm", old], ASK);
        }
    }
    Ok(name)
}

/// Whether podman's own machine is up, where containers need one.
fn answers(vars: &[(OsString, OsString)]) -> Result<(), Fault> {
    let asked = ["version", "--format={{.Server.Version}}"];
    let said = proc::run(podman(vars).args(asked), None, ASK).map_err(|error| missing(&error))?;
    if said.ok {
        return Ok(());
    }
    Err(Fault::new("podman's machine does not answer.")
        .with_next("`podman machine list` names it and `podman machine start <name>` starts it; `podman machine init` makes the first."))
}

/// Podman itself could not be started.
#[must_use]
pub fn missing(error: &std::io::Error) -> Fault {
    if error.kind() == std::io::ErrorKind::NotFound {
        Fault::new("podman is not installed, and this session works in a container.")
            .with_next("Install podman, or start a session with `--in none`.")
    } else {
        Fault::new(format!("podman could not be started: {error}"))
    }
}

/// Whether containers of this machine keep the person's groups, which some devices are open to.
#[must_use]
pub fn keeps_groups(vars: &[(OsString, OsString)]) -> bool {
    let asked = ["info", "--format={{.Host.OCIRuntime.Name}}"];
    let said = proc::run(podman(vars).args(asked), None, ASK);
    said.is_ok_and(|said| said.stdout.trim() == "crun")
}

/// The name that people know a recipe by.
#[must_use]
pub fn called(room: &Room) -> String {
    match (&room.wants.file, room.built) {
        (Some(file), _) => file.display().to_string(),
        (None, true) => format!("cdeck's own {RECIPE}"),
        (None, false) => room.image.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_recipe_is_another_when_it_or_a_file_it_copies_changes() {
        let dir = tempfile::tempdir().unwrap();
        let text = "FROM x\nCOPY needs.txt /\nRUN echo other.txt\n";
        std::fs::write(dir.path().join("needs.txt"), "one").unwrap();
        std::fs::write(dir.path().join("other.txt"), "one").unwrap();
        let first = mark(text, dir.path());
        assert_eq!(first.len(), 12);
        std::fs::write(dir.path().join("other.txt"), "two").unwrap();
        assert_eq!(mark(text, dir.path()), first);
        std::fs::write(dir.path().join("needs.txt"), "two").unwrap();
        assert_ne!(mark(text, dir.path()), first);
        assert_ne!(mark("FROM y\n", dir.path()), mark("FROM x\n", dir.path()));
    }
}
