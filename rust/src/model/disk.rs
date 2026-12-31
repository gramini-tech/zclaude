//! The room on a disk.

use std::fmt;
use std::path::Path;

use serde::{Deserialize, Serialize};

/// What there is of something that is used up, in bytes: all of it, and what a new program could have.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Room {
    pub total: u64,
    pub free: u64,
}

/// What a machine's makers and its system call a gigabyte of memory.
pub const GIGABYTE: u64 = 1 << 30;

impl Room {
    /// All of it. A card of 48 has a little less.
    #[must_use]
    pub const fn total_gb(self) -> u64 {
        (self.total + GIGABYTE / 2) / GIGABYTE
    }

    /// What is free, never more than there is.
    #[must_use]
    pub const fn free_gb(self) -> u64 {
        self.free / GIGABYTE
    }
}

impl fmt::Display for Room {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} of {} GB", self.free_gb(), self.total_gb())
    }
}

/// The disk that holds the folder `at`.
#[cfg(windows)]
#[must_use]
pub fn room(at: &Path) -> Option<Room> {
    cdeck_win::disk_room(at).map(|(total, free)| Room { total, free })
}

/// The disk that holds the folder `at`, as `df` tells it.
#[cfg(not(windows))]
#[must_use]
pub fn room(at: &Path) -> Option<Room> {
    let mut command = std::process::Command::new("df");
    command.arg("-Pk").arg(at);
    let limit = std::time::Duration::from_secs(2);
    let out = super::proc::output(&mut command, limit).ok()??;
    of_df(&String::from_utf8_lossy(&out))
}

/// Of the line below the heading: the columns before the share that is used. A name may hold blanks.
#[cfg(not(windows))]
fn of_df(text: &str) -> Option<Room> {
    let mut columns = text.lines().nth(1)?.split_whitespace().rev();
    columns.find(|column| column.ends_with('%'))?;
    let kib: Vec<u64> = columns.map_while(|column| column.parse().ok()).collect();
    let [free, _, total, ..] = kib[..] else {
        return None;
    };
    Some(Room {
        total: total * 1024,
        free: free * 1024,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_room_on_this_disk_is_read() {
        let is = room(Path::new(".")).unwrap();
        assert!(0 < is.free && is.free <= is.total, "{is:?}");
    }

    #[test]
    fn what_is_free_is_never_said_to_be_more_and_a_card_has_what_it_is_sold_as() {
        let of = |total: u64, free: u64| Room { total, free }.to_string();
        assert_eq!(of(51_527_024_640, 10_001_317_888), "9 of 48 GB");
        assert_eq!(of(64 * GIGABYTE, 8 * GIGABYTE - 1), "7 of 64 GB");
    }

    #[cfg(not(windows))]
    #[test]
    fn df_is_read_also_where_a_name_holds_blanks() {
        let text = "Filesystem 1024-blocks Used Available Capacity Mounted on\n//a b/c 100 40 50 45% /x y\n";
        let is = of_df(text).unwrap();
        assert_eq!((is.total, is.free), (100 * 1024, 50 * 1024));
        assert_eq!(of_df("Filesystem\n"), None);
    }
}
