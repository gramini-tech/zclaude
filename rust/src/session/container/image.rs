//! The image that a session's container runs: one named, fetched when it is not here yet, or one
//! built from the project's recipe, or from ours, once and again when the recipe changes.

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
/// A build or a download that takes longer waits for something that does not come.
const LONG: Duration = Duration::from_hours(1);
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

/// The image to run, fetched or built when it is not here. `ours`: an empty folder of cdeck's own. `tell` is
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
        return named(&room.image, vars, tell);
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
        proc::run(&mut recipe, Some(&text), LONG).map_err(|error| not(&error.to_string()))?;
    if !built.ok {
        let file = room.wants.file.as_deref().map(Path::display);
        let next = file.map(|file| format!("Correct {file}, then say anything to try again."));
        return Err(not(&end(&built.stderr, 8))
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

/// The last lines of what podman said.
fn end(said: &str, lines: usize) -> String {
    let all: Vec<&str> = said.trim().lines().collect();
    let from = all.len().saturating_sub(lines);
    all.get(from..).unwrap_or_default().join("\n")
}

/// Whether a name says which registry it comes from. One that does not is never looked for: what
/// a stranger has put somewhere under the same short name is not what was meant.
fn has_registry(image: &str) -> bool {
    image
        .split_once('/')
        .is_some_and(|(first, _)| first != "localhost" && first.contains(['.', ':']))
}

/// An image that the project or the person names, fetched with the person's own registry logins
/// when it is not on this machine.
fn named(image: &str, vars: &[(OsString, OsString)], tell: &dyn Fn(&str)) -> Result<String, Fault> {
    let ask = |args: &[&str], limit| {
        proc::run(podman(vars).args(args), None, limit).map_err(|error| missing(&error))
    };
    if ask(&["image", "exists", image], ASK)?.ok {
        return Ok(image.to_owned());
    }
    if !has_registry(image) {
        return Err(Fault::new(format!("This machine has no image {image:?}.")).with_next(
            "Build it with podman, or give its whole name, such as `docker.io/library/debian:stable-slim`, and it is fetched.",
        ));
    }
    tell(&format!(
        "The image {image} is being fetched. That is done once."
    ));
    let fetched = ask(&["pull", "--quiet", image], LONG)?;
    if fetched.ok {
        return Ok(image.to_owned());
    }
    let why = if fetched.timed_out {
        "It took more than an hour.".to_owned()
    } else {
        end(&fetched.stderr, 4)
    };
    Err(
        Fault::new(format!("The image {image} could not be fetched. {why}")).with_next(
            "Check its name and the network, or sign in with `podman login`, then say anything to try again.",
        ),
    )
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

    /// A podman that writes down what it is asked, and has an image once it was pulled.
    #[cfg(unix)]
    fn stand_in(dir: &Path, pull: &str) -> Vec<(OsString, OsString)> {
        use std::os::unix::fs::PermissionsExt as _;
        let at = dir.join("podman");
        let text = format!(
            "#!/bin/sh\necho \"$*\" >> '{0}/asked'\ncase \"$1\" in\nimage) [ -e '{0}/here' ];;\npull) {pull};;\nesac\n",
            dir.display()
        );
        std::fs::write(&at, text).unwrap();
        std::fs::set_permissions(&at, std::fs::Permissions::from_mode(0o755)).unwrap();
        let path = format!("{}:/usr/bin:/bin", dir.display());
        vec![("PATH".into(), path.into())]
    }

    #[cfg(unix)]
    #[test]
    fn a_named_image_that_is_not_here_is_fetched_once_and_said() {
        let dir = tempfile::tempdir().unwrap();
        let vars = stand_in(
            dir.path(),
            &format!("touch '{}/here'", dir.path().display()),
        );
        let said = std::cell::RefCell::new(Vec::new());
        let tell = |text: &str| said.borrow_mut().push(text.to_owned());
        let image = "docker.io/library/debian:stable-slim";
        for _ in 0..2 {
            assert_eq!(named(image, &vars, &tell).unwrap(), image);
        }
        let asked = std::fs::read_to_string(dir.path().join("asked")).unwrap();
        let exists = format!("image exists {image}");
        let pull = format!("pull --quiet {image}");
        assert_eq!(
            asked.lines().collect::<Vec<_>>(),
            [exists.as_str(), &pull, &exists]
        );
        assert_eq!(said.borrow().len(), 1);
        assert!(said.borrow()[0].contains(image));
    }

    #[cfg(unix)]
    #[test]
    fn an_image_that_cannot_be_fetched_says_why_and_a_short_name_is_never_looked_for() {
        let dir = tempfile::tempdir().unwrap();
        let vars = stand_in(dir.path(), "echo 'manifest unknown' >&2; exit 125");
        let fault = named("quay.io/shop/tools:1", &vars, &|_| {}).unwrap_err();
        assert!(fault.to_string().contains("manifest unknown"), "{fault}");
        for short in ["tools", "shop/tools", "localhost/tools:1"] {
            let fault = named(short, &vars, &|_| {}).unwrap_err();
            assert!(fault.to_string().contains("has no image"), "{fault}");
        }
        let asked = std::fs::read_to_string(dir.path().join("asked")).unwrap();
        assert_eq!(asked.matches("pull").count(), 1, "{asked}");
    }
}
