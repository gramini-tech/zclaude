//! 07.25: no build starts on a disk that has less free than `min_free_gib` of `.cdeck/space.toml`.

use std::path::Path;

use super::Held;
use super::builds::is_build;
use super::line::Run;
use crate::model::disk;
use crate::native::boot::project;

const MIN_FREE_GIB: f64 = 10.0;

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

/// The free space of the disk that holds the folder `at`.
#[allow(clippy::cast_precision_loss)] // it is shown with one digit
pub(super) fn free_gib(at: &Path) -> Option<f64> {
    disk::room(at).map(|room| (room.free >> 20) as f64 / 1024.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_free_space_of_this_disk_is_read() {
        assert!(free_gib(Path::new(".")).is_some_and(|free| free > 0.0));
    }
}
