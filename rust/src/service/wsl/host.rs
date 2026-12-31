//! What Windows keeps for itself, so that work in the distribution may use the whole machine and
//! never starve what runs around it.

use crate::model::disk::GIGABYTE as GB;
use crate::model::runner::Run;

/// The machine around the distribution, in bytes; what Windows does not say is `None`.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Host {
    pub memory: Option<u64>,
    pub processors: Option<u64>,
    /// The drive that holds the distribution's disk: its size, and what is free on it.
    pub drive: Option<u64>,
    pub free: Option<u64>,
    /// What that disk takes on it now.
    pub disk: Option<u64>,
}

/// How far a distribution's disk may grow.
#[derive(Debug, PartialEq, Eq)]
pub enum Growth {
    /// The drive has room for all of it.
    Fits,
    /// To this many gigabytes, and Windows keeps its share.
    To(u64),
    /// The drive is close to full as it is.
    NoRoom,
}

impl Host {
    pub fn ask(run: &dyn Run, distribution: &str) -> Self {
        let ran = run.run(
            "powershell",
            &[
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                &question(distribution),
            ],
            None,
        );
        Self::of(&ran.stdout)
    }

    pub fn of(text: &str) -> Self {
        let read = |key: &str| {
            let mut lines = text.lines();
            lines.find_map(|l| l.trim().strip_prefix(key)?.strip_prefix('=')?.parse().ok())
        };
        Self {
            memory: read("memory"),
            processors: read("processors"),
            drive: read("drive"),
            free: read("free"),
            disk: read("disk"),
        }
    }

    /// For `.wslconfig`: three quarters of the memory (the subsystem's own share is a half, and it
    /// gives back what it does not use), and all processors but one in eight.
    pub fn limits(&self) -> Vec<(&'static str, String)> {
        let memory = self
            .memory
            .map(|bytes| ("memory", format!("{}GB", bytes / 4 * 3 / GB)));
        let processors = self
            .processors
            .filter(|all| *all > 2)
            .map(|all| ("processors", (all - (all / 8).max(1)).to_string()));
        memory.into_iter().chain(processors).collect()
    }

    /// `size` is what the distribution takes its disk to be, in kilobytes: a terabyte, whatever the drive has.
    /// Windows keeps a twentieth of the drive, at least 20 GB, and room for the swap file, which
    /// is a quarter of the memory.
    pub fn growth(&self, size: Option<u64>) -> Growth {
        let (Some(size), Some(drive), Some(free), Some(disk)) =
            (size, self.drive, self.free, self.disk)
        else {
            return Growth::Fits;
        };
        if size << 10 <= disk + free {
            return Growth::Fits;
        }
        let keeps = (drive / 20).max(20 * GB) + self.memory.unwrap_or_default() / 4;
        match (disk + free).saturating_sub(keeps) / GB {
            room if room * GB < disk + 20 * GB => Growth::NoRoom,
            room => Growth::To(room),
        }
    }
}

impl Growth {
    /// For a person whose files are on that disk.
    pub fn told(&self, name: &str) -> Option<String> {
        match self {
            Self::Fits => None,
            Self::To(room) => Some(format!(
                "The disk of {name} may outgrow its drive and stop Windows with it. To hold it to {room} GB: `wsl --shutdown`, then `wsl --manage {name} --resize {room}GB`."
            )),
            Self::NoRoom => Some(format!(
                "The drive that holds {name} is close to full, and Windows stops with it when it is."
            )),
        }
    }
}

/// One line without a double quote, so that nothing on the way changes it.
fn question(distribution: &str) -> String {
    format!(
        r"$c = Get-CimInstance Win32_ComputerSystem; 'memory=' + $c.TotalPhysicalMemory; 'processors=' + $c.NumberOfLogicalProcessors; $k = Get-ChildItem HKCU:\Software\Microsoft\Windows\CurrentVersion\Lxss | Where-Object {{ $_.GetValue('DistributionName') -eq '{}' }}; $p = $k.GetValue('BasePath') -replace '^\\\\\?\\', ''; $f = $k.GetValue('VhdFileName'); if (-not $f) {{ $f = 'ext4.vhdx' }}; $d = [IO.DriveInfo]::new([IO.Path]::GetPathRoot($p)); 'drive=' + $d.TotalSize; 'free=' + $d.AvailableFreeSpace; 'disk=' + (Get-Item -LiteralPath (Join-Path $p $f)).Length",
        distribution.replace('\'', "''")
    )
}

/// A name for the account in the distribution, after the person's own folder in Windows.
pub fn account(folder: &std::path::Path) -> String {
    let own = folder.file_name().unwrap_or_default().to_string_lossy();
    let name: String = own
        .chars()
        .map(|c| c.to_ascii_lowercase())
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
        .skip_while(|c| !c.is_ascii_alphabetic())
        .take(30)
        .collect();
    if name.is_empty() {
        "cdeck".to_owned()
    } else {
        name
    }
}
