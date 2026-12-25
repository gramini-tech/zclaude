//! A session's worker in a container. The process that the daemon starts stays outside: it starts
//! the container, holds the session as long as that runs, and hands the worker inside the ticket.
//! The container has the project's folder, the session's own folder and a way to the daemon; no
//! login, no token and none of the person's other files are in it.

use std::ffi::OsString;
use std::io::Write as _;
use std::path::Path;
use std::process::{Command, Stdio};

use super::event::{Fault, Opened};
use super::log;
use super::worker::Dial;
use crate::model::env::Env;
use crate::model::paths::Home;

/// The home folder inside; it goes with the container.
const INSIDE_HOME: &str = "/home/cdeck";
/// What podman calls the machine it runs on.
const HOST: &str = "host.containers.internal";

/// Run the session's worker in `image` until it ends. A fault: the container did not start.
pub fn lead(
    home: &Home,
    opened: &Opened,
    image: &str,
    dial: &Dial,
    env: &Env,
) -> anyhow::Result<Option<Fault>> {
    // A lock on a file is not seen from the other side where podman runs a machine of its own,
    // so this side holds one too.
    let _here = log::hold_outside(home, &opened.id)?;
    if cfg!(windows) {
        return Ok(Some(Fault::new(
            "Sessions in a container do not run on Windows yet.",
        )));
    }
    let dial = way_in(home, dial);
    let vars = crate::native::shell_env::whole(env);
    let mut podman = Command::new("podman");
    podman
        .args(arguments(home, opened, image, dial.socket.as_deref()))
        .env_clear()
        .envs(vars)
        // The image is here or it is not. Without this, a registry login that has run out stops
        // podman before it looks.
        .env("REGISTRY_AUTH_FILE", home.root().join("no-registries"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = match podman.spawn() {
        Ok(child) => child,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(Some(
                Fault::new("podman is not installed, and this session works in a container.")
                    .with_next("Install podman, or start a session without `--in`."),
            ));
        }
        Err(error) => return Err(error.into()),
    };
    if let Some(mut stdin) = child.stdin.take() {
        // One that ended at once says why below.
        let _ = stdin.write_all(serde_json::to_string(&dial)?.as_bytes());
    }
    let ended = child.wait_with_output()?;
    let said = String::from_utf8_lossy(&ended.stderr);
    let said = said.trim();
    match (ended.status.success(), ended.stdout.is_empty()) {
        (true, _) => Ok(None),
        // Podman's own failure, or a program that is not in the image or cannot run there.
        (false, true) => Ok(Some(
            Fault::new(format!("The container did not start. {}", said_last(said)))
                .with_next(format!("The image is {image:?}; it needs `cdeck` in it.")),
        )),
        (false, false) => anyhow::bail!("the container ended with {}: {said}", ended.status),
    }
}

/// Said by the worker inside once it runs: a container that ends without it did not start.
pub fn say_it_runs() -> std::io::Result<()> {
    std::io::stdout().write_all(b"runs\n")
}

fn said_last(said: &str) -> &str {
    said.lines().last().unwrap_or("It said nothing about why.")
}

/// How the daemon is reached from inside: by its socket, so that the container needs no network;
/// where podman runs a machine of its own a socket does not reach into, by name.
fn way_in(home: &Home, dial: &Dial) -> Dial {
    let mut dial = dial.clone();
    if cfg!(target_os = "linux") {
        dial.socket = Some(home.socket());
    } else {
        dial.daemon = dial.daemon.replace("127.0.0.1", HOST);
    }
    dial
}

fn arguments(home: &Home, opened: &Opened, image: &str, socket: Option<&Path>) -> Vec<OsString> {
    // Under the same name inside, so that a path means the same in the log and on the screen.
    let mount = |path: &Path, how: &str| {
        let mut mount = path.as_os_str().to_owned();
        mount.push(":");
        mount.push(path);
        mount.push(how);
        mount
    };
    let mut all: Vec<OsString> = [
        "run",
        "--rm",
        "--interactive",
        "--pull=never",
        // One that lost its process out here is of no use to anybody.
        "--replace",
        "--userns=keep-id",
        "--cap-drop=all",
        "--security-opt=no-new-privileges",
        "--security-opt=label=disable",
        "--read-only",
        "--init",
    ]
    .map(Into::into)
    .to_vec();
    all.push(format!("--name=cdeck-{}", opened.id).into());
    // Empty, and the session's to write in: an image may have a folder there with an owner of its own.
    all.push(format!("--tmpfs={INSIDE_HOME}:mode=1777,notmpcopyup").into());
    all.push(format!("--env=HOME={INSIDE_HOME}").into());
    let mut at = OsString::from("--env=CDECK_HOME=");
    at.push(home.root());
    all.push(at);
    all.push("--volume".into());
    all.push(mount(&opened.cwd, ""));
    all.push("--volume".into());
    all.push(mount(&home.sessions().join(opened.id.as_str()), ""));
    if let Some(folder) = socket.and_then(Path::parent) {
        all.push("--network=none".into());
        // Its folder: a daemon that starts again makes a new socket there.
        all.push("--volume".into());
        all.push(mount(folder, ":ro"));
    }
    all.push("--workdir".into());
    all.push(opened.cwd.clone().into());
    all.push(image.into());
    all.extend(["cdeck", "session", opened.id.as_str(), "--inside"].map(Into::into));
    all
}

/// Why a session cannot work in this folder in a container, if it cannot: what is in the folder
/// is in the container, and what podman would read as something else is refused.
#[must_use]
pub fn refusal(home: &Home, person: Option<&Path>, cwd: &Path, image: &str) -> Option<String> {
    let is_plain = |text: &str| !text.is_empty() && !text.contains(char::is_whitespace);
    if !is_plain(image) || image.starts_with('-') {
        return Some(format!("{image:?} is no image's name."));
    }
    let real = |path: &Path| path.canonicalize().unwrap_or_else(|_| path.to_owned());
    let folder = real(cwd);
    if [Some(home.root()), person]
        .into_iter()
        .flatten()
        .any(|kept| real(kept).starts_with(&folder) || folder.starts_with(real(home.root())))
    {
        return Some(format!(
            "{} holds your logins, so it is not given to a container. Start in the project's folder.",
            cwd.display()
        ));
    }
    if cwd.to_string_lossy().contains(':') || home.root().to_string_lossy().contains(':') {
        return Some("podman cannot take a folder with a colon in its name.".to_owned());
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::log::testkit::opened;

    #[test]
    fn a_container_gets_the_project_the_session_and_the_way_in() {
        let home = Home::at("/h/.cdeck");
        let opened = Opened {
            cwd: "/h/work/shop".into(),
            ..opened("s1")
        };
        let words = |socket: Option<&Path>| {
            let all: Vec<String> = arguments(&home, &opened, "tools", socket)
                .into_iter()
                .map(|a| a.into_string().unwrap())
                .collect();
            all.join(" ")
        };
        let said = words(Some(&home.socket()));
        let volumes: Vec<&str> = said
            .split("--volume ")
            .skip(1)
            .filter_map(|v| v.split(' ').next())
            .collect();
        assert_eq!(
            volumes,
            [
                "/h/work/shop:/h/work/shop",
                "/h/.cdeck/sessions/s1:/h/.cdeck/sessions/s1",
                "/h/.cdeck/run:/h/.cdeck/run:ro",
            ],
            "nothing else of the machine is in it"
        );
        assert!(said.contains("--network=none"));
        assert!(said.contains("--tmpfs=/home/cdeck:mode=1777,notmpcopyup "));
        assert!(said.ends_with("tools cdeck session s1 --inside"), "{said}");
        assert!(!words(None).contains("--network"));
    }

    #[test]
    fn a_folder_with_logins_and_a_name_that_is_an_option_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::at(dir.path().join(".cdeck"));
        let work = dir.path().join("work");
        std::fs::create_dir_all(&work).unwrap();
        std::fs::create_dir_all(home.sessions()).unwrap();
        let refused = |cwd: &Path, image: &str| refusal(&home, Some(dir.path()), cwd, image);
        assert_eq!(refused(&work, "localhost/tools:1"), None);
        for cwd in [dir.path(), Path::new("/"), home.root(), &home.sessions()] {
            assert!(refused(cwd, "tools").is_some(), "{}", cwd.display());
        }
        for image in ["", "--privileged", "a b"] {
            assert!(refused(&work, image).is_some(), "{image:?}");
        }
    }
}
