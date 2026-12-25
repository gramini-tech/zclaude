//! What a machine is and how much room it has now: what a person looks at before giving it work.
//! What cannot be told is left out, never written as zero.

use std::sync::{LazyLock, Mutex, PoisonError};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

/// Read again at most this often, whoever asks.
const KEPT: Duration = Duration::from_secs(10);

static LAST: LazyLock<Mutex<Option<(Instant, Facts)>>> = LazyLock::new(Mutex::default);

/// Bytes of memory: all of it, and what a new program could have.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Memory {
    pub total: u64,
    pub free: u64,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Facts {
    pub load: Option<f64>,
    pub memory: Option<Memory>,
    pub cores: Option<usize>,
}

#[must_use]
pub fn read() -> Facts {
    let mut last = LAST.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some((at, is)) = &*last
        && at.elapsed() < KEPT
    {
        return *is;
    }
    let (load, memory) = room();
    let cores = std::thread::available_parallelism();
    let is = Facts {
        load,
        memory,
        cores: cores.ok().map(std::num::NonZero::get),
    };
    *last = Some((Instant::now(), is));
    is
}

impl Facts {
    /// As the API gives it.
    #[must_use]
    pub fn said(&self) -> Value {
        json!({
            "api": super::API,
            "version": env!("CARGO_PKG_VERSION"),
            "os": std::env::consts::OS,
            "arch": std::env::consts::ARCH,
            "cores": self.cores,
            "load": self.load,
            "memory": self.memory.map(|m| json!({ "total": m.total, "free": m.free })),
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

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn room() -> (Option<f64>, Option<Memory>) {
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

    #[cfg(unix)]
    #[test]
    fn this_machine_can_tell() {
        let is = read().said();
        assert!(is["memory"]["total"].as_u64() > Some(1 << 20), "{is}");
        assert!(is["memory"]["free"].as_u64() <= is["memory"]["total"].as_u64());
        assert!(is["load"].is_f64() && is["cores"].is_u64(), "{is}");
    }
}
