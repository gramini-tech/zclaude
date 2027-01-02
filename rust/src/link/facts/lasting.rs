//! What a machine has that does not change from one minute to the next.

use std::time::Duration;

use super::github;
use crate::harness::{self, Place};
use crate::model::env::Env;
use crate::model::kept::Kept;
use crate::native::shell_env;

/// Looked at again after this long: a program may have been installed.
const KEPT: Duration = Duration::from_hours(1);
/// What work asks for by name, where a machine has it.
const PROGRAMS: [&str; 20] = [
    "bun",
    "cargo",
    "clang",
    "cmake",
    "docker",
    "ffmpeg",
    "flutter",
    "gcc",
    "gh",
    "git",
    "go",
    "java",
    "ninja",
    "nvcc",
    "podman",
    "python3",
    "swift",
    "uv",
    "wsl",
    "xcodebuild",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Lasting {
    /// It has no battery, so nobody closes its lid.
    pub is_always_on: bool,
    pub programs: Vec<&'static str>,
    /// The harnesses that can work here.
    pub harnesses: Vec<&'static str>,
    /// Under which names it may make a repository on GitHub.
    pub github: Vec<String>,
}

impl Lasting {
    /// How old what a graphics driver said may be: with a battery, asking wakes the card.
    pub const fn spares_the_card(&self) -> Duration {
        Duration::from_secs(if self.is_always_on { 10 } else { 300 })
    }
}

pub fn read() -> Lasting {
    static LAST: Kept<Lasting> = Kept::new();
    LAST.within(KEPT, look)
}

fn look() -> Lasting {
    let env = Env::process();
    let has = |name: &&str| shell_env::program(&env, name).is_some();
    let works = |one: &&&dyn harness::Harness| one.ready(Place::Headless, &env).is_ok();
    // A test reaches nobody outside.
    let gh = shell_env::program(&env, "gh").filter(|_| !cfg!(test));
    let harnesses = harness::all().iter().filter(works);
    Lasting {
        is_always_on: !has_battery(),
        programs: PROGRAMS.into_iter().filter(has).collect(),
        harnesses: harnesses.map(|one| one.id()).collect(),
        github: gh.map_or_else(Vec::new, |gh| github::names(&gh)),
    }
}

#[cfg(target_os = "macos")]
fn has_battery() -> bool {
    let mut command = std::process::Command::new("/usr/bin/pmset");
    let said = crate::model::proc::output(command.args(["-g", "batt"]), Duration::from_secs(5));
    let said = said.ok().flatten().unwrap_or_default();
    String::from_utf8_lossy(&said).contains("InternalBattery")
}

/// A mouse has a battery too; its scope says whose it is.
#[cfg(target_os = "linux")]
fn has_battery() -> bool {
    let read = |path: std::path::PathBuf| std::fs::read_to_string(path).unwrap_or_default();
    let supplies = std::fs::read_dir("/sys/class/power_supply");
    let mut supplies = supplies.into_iter().flatten().flatten();
    supplies.any(|one| {
        let one = one.path();
        read(one.join("type")).trim() == "Battery" && read(one.join("scope")).trim() != "Device"
    })
}

#[cfg(windows)]
fn has_battery() -> bool {
    cdeck_win::has_battery()
}

#[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
const fn has_battery() -> bool {
    false
}
