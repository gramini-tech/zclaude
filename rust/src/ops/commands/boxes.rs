//! `cdeck box`: what the sessions of the project in this folder work in, tried out, and a shell in it.

use std::fmt::Write as _;
use std::io::{IsTerminal as _, Write as _};
use std::path::Path;

use crate::model::cli::{self, CliError, Outcome, Parsed, exit};
use crate::model::env::Env;
use crate::model::paths::Home;
use crate::native::boot::Places;
use crate::session::container::{self, Rig, Room, image, wants};
use crate::session::event::Fault;

pub fn run(parsed: &Parsed, env: &Env) -> Outcome {
    let home = super::home(env)?;
    let cwd = std::env::current_dir()
        .and_then(crate::model::spelling::real)
        .map_err(|error| CliError::internal(error.to_string()))?;
    let room = Room::of(&home, env, &cwd, None).map_err(CliError::usage)?;
    let vars = crate::native::shell_env::whole_held(env);
    let rig = |room| Rig {
        home: &home,
        room,
        env,
        vars: &vars,
    };
    match (parsed.arg(0), room) {
        (None, None) => {
            say(&without(&home, env, &cwd));
            Ok(exit::OK)
        }
        (None, Some(room)) => {
            say(&what(&home, env, &room));
            check(&rig(&room))
        }
        (Some("sh"), Some(room)) => shell(&rig(&room), &parsed.passthrough),
        (Some("sh"), None) => Err(CliError::usage("The project in this folder has no box.")
            .with_hint(
                "Add a [box] to .cdeck/project.toml; `cdeck help run` says what it can hold.",
            )),
        (Some(other), _) => Err(CliError::usage(format!("`cdeck box` has no {other}."))
            .with_hint("There are `cdeck box` and `cdeck box sh`.")),
    }
}

fn say(text: &str) {
    let _ = std::io::stdout().write_all(text.as_bytes());
}

fn without(home: &Home, env: &Env, cwd: &Path) -> String {
    let places = Places::of(cwd, home, env);
    format!(
        "Sessions in {} work on this machine itself.\nA [box] in .cdeck/project.toml gives them a container, and {} adds to it on this machine.\n",
        places.root.display(),
        wants::machine_file(home, &places).display()
    )
}

fn what(home: &Home, env: &Env, room: &Room) -> String {
    let wants = &room.wants;
    let mut all = format!(
        "Sessions in {} work in a container of {}.\n",
        room.root.display(),
        image::called(room)
    );
    let mut line = |name: &str, what: &str| {
        let _ = writeln!(all, "  {name:<9} {what}");
    };
    line("network", if wants.network { "open" } else { "closed" });
    let mut devices = wants.devices.clone();
    devices.extend(wants.gpu.then(|| "the GPU".to_owned()));
    devices.extend(
        wants
            .usb
            .then(|| "USB, and all else that you may open".to_owned()),
    );
    if !devices.is_empty() {
        line("devices", &devices.join(", "));
    }
    for (name, limit) in [("memory", &wants.memory), ("cpus", &wants.cpus)] {
        line(name, limit.as_deref().unwrap_or("all of this machine's"));
    }
    for shared in &wants.mounts {
        let how = if shared.write { "" } else { ", to read" };
        line("folder", &format!("{}{how}", shared.at.display()));
    }
    let places = Places::of(&room.cwd, home, env);
    line(
        "here",
        &format!(
            "{} adds to it",
            wants::machine_file(home, &places).display()
        ),
    );
    all
}

fn failed(fault: Fault) -> CliError {
    CliError::new(exit::INTERNAL, fault.what).with_hint(fault.next)
}

fn podman(rig: &Rig<'_>) -> Result<std::process::Command, CliError> {
    if let Some(why) = container::refusal(rig.home, rig.env, rig.room) {
        return Err(CliError::usage(why));
    }
    rig.podman(None, None, &cli::info).map_err(failed)
}

/// Start one and have the program say that it runs there.
fn check(rig: &Rig<'_>) -> Outcome {
    let ran = podman(rig)?
        .args([container::PROGRAM, "--version"])
        .output()
        .map_err(|error| failed(image::missing(&error)))?;
    if ran.status.success() {
        say("It starts here.\n");
        return Ok(exit::OK);
    }
    let said = String::from_utf8_lossy(&ran.stderr);
    Err(CliError::new(
        exit::INTERNAL,
        format!("It does not start here. {}", said.trim()),
    ))
}

fn shell(rig: &Rig<'_>, command: &[String]) -> Outcome {
    let is_seen = std::io::stdin().is_terminal() && std::io::stdout().is_terminal();
    let mut podman = podman(rig)?;
    podman.args([container::PROGRAM, container::roots::VERB]);
    if command.is_empty() {
        podman.args(["sh", "-c", "exec $(command -v bash || echo sh)"]);
    } else {
        podman.args(command);
    }
    if is_seen {
        podman = rig.with_terminal(&podman);
    }
    let ended = podman
        .status()
        .map_err(|error| failed(image::missing(&error)))?;
    Ok(ended.code().unwrap_or(exit::INTERNAL))
}
