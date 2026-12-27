//! 07.25: no build starts on a disk that has less free than `min_free_gib` of `.cdeck/space.toml`.

use std::path::Path;
use std::process::Command;
use std::time::Duration;

use super::Held;
use super::builds::is_build;
use super::line::Run;
use crate::native::boot::project;

const MIN_FREE_GIB: f64 = 10.0;
const LIMIT: Duration = Duration::from_secs(2);

/// 07.25.
pub(super) fn full_disk(
    root: &Path,
    settings: &str,
    runs: &[Run],
    free: impl Fn(&Path) -> Option<f64>,
) -> Option<Held> {
    if !runs.iter().any(is_build) {
        return None;
    }
    let top = project::table(settings, None).unwrap_or_default();
    let set = top.iter().find(|(name, _)| name == "min_free_gib");
    let floor = set.and_then(|(_, value)| value.parse().ok());
    let floor: f64 = floor.unwrap_or(MIN_FREE_GIB);
    let free = free(root).filter(|free| *free < floor)?;
    Some(Held::no(
        "07.25",
        format!(
            "the disk has {free:.1} GiB free and a build needs {floor}: free space first (remove what a build writes again), then send it again"
        ),
    ))
}

/// The free space of the disk that holds `at`, as `df` tells it.
pub(super) fn free_gib(at: &Path) -> Option<f64> {
    let mut command = Command::new("df");
    command.arg("-Pk").arg(at);
    let out = crate::model::proc::output(&mut command, LIMIT).ok()??;
    available(&String::from_utf8_lossy(&out))
}

/// The column before the share that is used, of the line below the heading.
fn available(df: &str) -> Option<f64> {
    let mut columns = df.lines().nth(1)?.split_whitespace().rev();
    columns.find(|column| column.ends_with('%'))?;
    let kib: f64 = columns.next()?.parse().ok()?;
    Some(kib / (1024.0 * 1024.0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_free_space_is_read_from_df() {
        let df = "Filesystem 1024-blocks Used Available Capacity Mounted on\nmap auto home 100 90 5242880 95% /System/Volumes/Data/home\n";
        assert_eq!(available(df), Some(5.0));
        assert!(free_gib(Path::new(".")).is_some_and(|free| free > 0.0));
    }
}
