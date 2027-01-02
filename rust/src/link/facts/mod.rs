//! What a machine is and how much room it has now: what a person looks at before giving it work.
//! What cannot be told is left out, never written as zero.

use std::path::Path;
use std::time::Duration;

use serde_json::{Value, json};

mod github;
mod gpu;
mod lasting;
pub(super) mod looks;
mod wrong;

pub use crate::model::disk::Room as Memory;
use crate::model::disk::{self, Room};
use crate::model::kept::Kept;
pub use gpu::Gpu;
use lasting::Lasting;
pub use wrong::{Grade, Wrong, say_who_is_behind};

/// Read again at most this often, whoever asks.
const KEPT: Duration = Duration::from_secs(10);

/// What a team needs to work at all.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Facts {
    pub load: Option<f64>,
    pub memory: Option<Memory>,
    pub cores: Option<usize>,
}

/// All that a machine tells of itself.
#[derive(Debug, Clone, PartialEq)]
pub struct Whole {
    pub facts: Facts,
    pub lasting: Lasting,
    gpus: Vec<Gpu>,
    /// The disk of the person's own folder.
    disk: Option<Room>,
}

#[must_use]
pub fn read() -> Facts {
    static LAST: Kept<Facts> = Kept::new();
    LAST.within(KEPT, || {
        let (load, memory) = room();
        let cores = std::thread::available_parallelism();
        Facts {
            load,
            memory,
            cores: cores.ok().map(std::num::NonZero::get),
        }
    })
}

/// Takes some seconds the first time.
#[must_use]
pub fn whole(folder: &Path) -> Whole {
    static GPUS: Kept<Vec<Gpu>> = Kept::new();
    let lasting = lasting::read();
    Whole {
        facts: read(),
        gpus: GPUS.within(lasting.spares_the_card(), gpu::read),
        disk: disk::room(folder),
        lasting,
    }
}

impl Whole {
    /// What is wrong with it, as far as its own gauges tell.
    #[must_use]
    pub fn wrong(&self) -> Vec<Wrong> {
        let disk = self.disk.and_then(wrong::of_disk);
        let memory = self.facts.memory.and_then(wrong::of_memory);
        disk.into_iter().chain(memory).collect()
    }

    /// As the API gives it; `room`: how many more teams it takes.
    #[must_use]
    pub fn said(&self, room: Option<u64>, wrong: &[Wrong]) -> Value {
        let os = std::env::consts::OS;
        json!({
            "api": super::API,
            "version": env!("CARGO_PKG_VERSION"),
            "os": os,
            "arch": std::env::consts::ARCH,
            "cores": self.facts.cores,
            "load": self.facts.load,
            "memory": self.facts.memory,
            "gpus": self.gpus,
            "disk": self.disk,
            "always_on": self.lasting.is_always_on,
            "programs": self.lasting.programs,
            "harnesses": self.lasting.harnesses,
            "github": self.lasting.github,
            "room": room,
            "wrong": wrong,
            "looks": looks::of(os, !self.gpus.is_empty()),
        })
    }
}

#[cfg(target_os = "linux")]
fn room() -> (Option<f64>, Option<Memory>) {
    let read = |path: &str| std::fs::read_to_string(path).unwrap_or_default();
    (
        read("/proc/loadavg")
            .split_whitespace()
            .next()
            .and_then(|n| n.parse().ok()),
        of_meminfo(&read("/proc/meminfo")),
    )
}

#[cfg(target_os = "macos")]
fn room() -> (Option<f64>, Option<Memory>) {
    let said = crate::model::proc::run(
        std::process::Command::new("/usr/sbin/sysctl").args([
            "-n",
            "hw.memsize",
            "kern.memorystatus_level",
            "vm.loadavg",
        ]),
        None,
        Duration::from_secs(2),
    );
    said.map_or((None, None), |said| of_sysctl(&said.stdout))
}

/// Windows counts no load.
#[cfg(windows)]
fn room() -> (Option<f64>, Option<Memory>) {
    let memory = cdeck_win::memory().map(|(total, free)| Memory { total, free });
    (None, memory)
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
const fn room() -> (Option<f64>, Option<Memory>) {
    (None, None)
}

/// The kernel's own estimate of what can be had without swapping (`MemAvailable`).
#[cfg(any(target_os = "linux", test))]
fn of_meminfo(text: &str) -> Option<Memory> {
    let kilobytes = |name: &str| {
        text.lines()
            .find_map(|line| line.strip_prefix(name)?.strip_prefix(':'))
            .and_then(|rest| rest.split_whitespace().next()?.parse::<u64>().ok())
    };
    Some(Memory {
        total: kilobytes("MemTotal")? * 1024,
        free: kilobytes("MemAvailable")? * 1024,
    })
}

/// The size, the percentage that is available, and `{ 1.05 1.30 1.49 }`, a line each.
#[cfg(any(target_os = "macos", test))]
fn of_sysctl(text: &str) -> (Option<f64>, Option<Memory>) {
    let lines: Vec<&str> = text.lines().map(str::trim).collect();
    let [size, percent, load, ..] = lines.as_slice() else {
        return (None, None);
    };
    let load = load
        .trim_start_matches('{')
        .split_whitespace()
        .next()
        .and_then(|n| n.parse().ok());
    let memory = size
        .parse::<u64>()
        .ok()
        .zip(percent.parse::<u64>().ok())
        .map(|(total, percent)| Memory {
            total,
            free: total / 100 * percent.min(100),
        });
    (load, memory)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_room_of_both_systems_is_read_and_what_is_missing_is_not_zero() {
        let linux = "MemTotal:       65536 kB\nMemFree:  10 kB\nMemAvailable:   1024 kB\n";
        let memory = of_meminfo(linux).unwrap();
        assert_eq!((memory.total, memory.free), (65536 * 1024, 1024 * 1024));
        assert_eq!(of_meminfo("MemTotal: 5 kB\n"), None);
        let (load, memory) = of_sysctl("6800\n25\n{ 1.05 1.30 1.49 }\n");
        assert_eq!(load, Some(1.05));
        assert_eq!(
            memory.unwrap(),
            Memory {
                total: 6800,
                free: 1700
            }
        );
        assert_eq!(of_sysctl(""), (None, None));
    }

    #[test]
    fn this_machine_can_tell() {
        let is = whole(Path::new(".")).said(None, &[]);
        for what in ["memory", "disk"] {
            let (total, free) = (is[what]["total"].as_u64(), is[what]["free"].as_u64());
            assert!(total > Some(1 << 20) && free <= total, "{is}");
        }
        assert!(is["load"].is_f64() || cfg!(windows), "{is}");
        assert!(is["cores"].is_u64() && is["always_on"].is_boolean(), "{is}");
        let programs = is["programs"].as_array().unwrap();
        assert!(programs.contains(&json!("git")), "{is}");
    }
}
