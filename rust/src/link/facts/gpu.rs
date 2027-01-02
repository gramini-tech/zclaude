//! The graphics processors, each with the memory that is free on it now.

use std::path::Path;
use std::process::Command;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::Room;
use crate::model::proc;

/// A driver that hangs is not waited for.
const LIMIT: Duration = Duration::from_secs(10);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Gpu {
    pub name: String,
    /// Its own memory; `None` where it cannot be told, or where it has none of its own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory: Option<Room>,
    /// It works in the memory of the machine.
    pub shares: bool,
    /// How much of the last moment it worked, of 100.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub busy: Option<u8>,
}

fn said(program: &str, args: &[&str]) -> Option<String> {
    let out = proc::output(Command::new(program).args(args), LIMIT).ok()??;
    String::from_utf8(out).ok()
}

#[must_use]
pub fn read() -> Vec<Gpu> {
    if cfg!(target_os = "macos") {
        let said = said(
            "/usr/sbin/system_profiler",
            &["-json", "SPDisplaysDataType"],
        );
        return said.map_or_else(Vec::new, |said| of_profiler(&said));
    }
    let query = [
        "--query-gpu=memory.total,memory.free,utilization.gpu,name",
        "--format=csv,noheader,nounits",
    ];
    let mut all = said("nvidia-smi", &query).map_or_else(Vec::new, |said| of_nvidia(&said));
    all.extend(of_drm(Path::new("/sys/class/drm")));
    all
}

/// A line for each: `49140, 9538, 12, NVIDIA RTX A6000`, in MiB and percent. What the driver cannot say is `[N/A]`.
fn of_nvidia(said: &str) -> Vec<Gpu> {
    let one = |line: &str| {
        let mut parts = line.splitn(4, ',').map(str::trim);
        let mut number = || parts.next().map(|n| n.parse::<u64>().ok());
        let (total, free, busy) = (number()?, number()?, number()?);
        let memory = total.zip(free).map(|(total, free)| Room {
            total: total << 20,
            free: free << 20,
        });
        Some(Gpu {
            name: parts.next()?.to_owned(),
            memory,
            shares: memory.is_none(),
            busy: busy.and_then(percent),
        })
    };
    said.lines().filter_map(one).collect()
}

fn percent(of: u64) -> Option<u8> {
    u8::try_from(of).ok().filter(|of| *of <= 100)
}

/// AMD's on Linux: files of the driver, in bytes.
fn of_drm(cards: &Path) -> Vec<Gpu> {
    let number = |path: &Path, name: &str| {
        let text = std::fs::read_to_string(path.join(name)).ok()?;
        text.trim().parse::<u64>().ok()
    };
    let one = |card: std::fs::DirEntry| {
        let device = card.path().join("device");
        let total = number(&device, "mem_info_vram_total")?;
        let used = number(&device, "mem_info_vram_used")?;
        Some(Gpu {
            name: format!("AMD {}", card.file_name().to_string_lossy()),
            memory: Some(Room {
                total,
                free: total.saturating_sub(used),
            }),
            shares: false,
            busy: number(&device, "gpu_busy_percent").and_then(percent),
        })
    };
    let cards = std::fs::read_dir(cards).into_iter().flatten().flatten();
    // `card1-DP-1` is a plug of `card1`, and `renderD128` the same card once more.
    let is_card = |name: &str| {
        let number = name.strip_prefix("card").unwrap_or_default();
        number.parse::<u32>().is_ok()
    };
    let cards = cards.filter(|card| is_card(&card.file_name().to_string_lossy()));
    let mut all: Vec<Gpu> = cards.filter_map(one).collect();
    all.sort_by(|a, b| a.name.cmp(&b.name));
    all
}

/// A Mac's: they work in the memory of the machine.
fn of_profiler(said: &str) -> Vec<Gpu> {
    let said: Value = serde_json::from_str(said).unwrap_or_default();
    let all = said.get("SPDisplaysDataType").and_then(Value::as_array);
    let one = |gpu: &Value| {
        let word = |key: &str| gpu.get(key).and_then(Value::as_str);
        let name = word("sppci_model").or_else(|| word("_name"))?;
        let cores = word("sppci_cores");
        let cores = cores.map(|cores| format!(", {cores} cores"));
        Some(Gpu {
            name: format!("{name}{}", cores.unwrap_or_default()),
            memory: None,
            shares: true,
            busy: None,
        })
    };
    all.into_iter().flatten().filter_map(one).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_makers_word_is_read_and_what_it_does_not_say_is_unknown() {
        let said = "49140, 9538, 12, NVIDIA RTX A6000\n[N/A], [N/A], [N/A], NVIDIA GH200\nFailed\n";
        let all = of_nvidia(said);
        let memory = Room {
            total: 49140 << 20,
            free: 9538 << 20,
        };
        assert_eq!(all[0].memory, Some(memory));
        assert_eq!(all[0].name, "NVIDIA RTX A6000");
        assert_eq!((all[1].memory, all[1].shares, all.len()), (None, true, 2));
        assert_eq!((all[0].busy, all[1].busy), (Some(12), None));

        let mac = r#"{"SPDisplaysDataType":[{"_name":"Apple M5 Pro","sppci_cores":"20"}]}"#;
        let all = of_profiler(mac);
        assert_eq!(all[0].name, "Apple M5 Pro, 20 cores");
        assert!(all[0].shares && all[0].memory.is_none());
        assert_eq!(of_profiler("no JSON"), []);

        let dir = tempfile::tempdir().unwrap();
        for (name, total, used) in [
            ("card0", "2147483648\n", "96624640\n"),
            ("card0-DP-1", "", ""),
            ("renderD128", "2147483648\n", "96624640\n"),
        ] {
            let device = dir.path().join(name).join("device");
            std::fs::create_dir_all(&device).unwrap();
            std::fs::write(device.join("mem_info_vram_total"), total).unwrap();
            std::fs::write(device.join("mem_info_vram_used"), used).unwrap();
        }
        let all = of_drm(dir.path());
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].memory.unwrap().free, 2_147_483_648 - 96_624_640);
    }
}
