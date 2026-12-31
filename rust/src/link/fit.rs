//! Which machine a new session goes to: first whatever it needs has to be there, then the one with
//! the most to spare.

use std::cmp::Reverse;

use super::API;
use super::facts::Gpu;
use super::roster::{Machine, Session};
use crate::model::disk::Room;
use crate::model::time::{now_ms, span};
use crate::session::fleet::Needs;

const GB: u64 = 1 << 30;

/// What there is of something, less what others asked for and may not have taken yet.
struct Left {
    room: Room,
    asked: u64,
    /// Who asked for it.
    by: Vec<String>,
}

impl Left {
    fn of(room: Room, machine: &Machine, need: impl Fn(&Needs) -> Option<u64>) -> Self {
        let mut left = Self {
            room,
            asked: 0,
            by: Vec::new(),
        };
        for session in &machine.is.teams {
            if let Some(gb) = session.holds().and_then(&need) {
                left.asked += gb * GB;
                left.by.push(machine.name_of(session));
            }
        }
        left
    }

    const fn free(&self) -> u64 {
        self.room.free.saturating_sub(self.asked)
    }

    /// Why `gb` do not fit; `what`: "of memory".
    fn lacks(&self, gb: u64, what: &str) -> Option<String> {
        if self.free() >= gb * GB {
            return None;
        }
        let asked = if self.by.is_empty() {
            String::new()
        } else {
            format!(
                ", {} GB of it asked for by {}",
                self.asked / GB,
                self.by.join(", ")
            )
        };
        let (free, total) = (self.room.free / GB, self.room.total / GB);
        Some(format!("{free} of {total} GB {what} free{asked}, not {gb}"))
    }
}

/// The memory that a graphics processor of `machine` works in, and whether it is its own. Of several
/// the one with the most to spare.
fn gpu_of(machine: &Machine) -> Option<(&Gpu, Room, bool)> {
    let gpus = machine.is.gpus.iter();
    let rooms = gpus.filter_map(|gpu| match gpu.memory {
        Some(own) => Some((gpu, own, true)),
        None => Some((gpu, machine.is.memory.filter(|_| gpu.shares)?, false)),
    });
    rooms.max_by_key(|(_, room, is_own)| (*is_own, room.free))
}

fn gpu_left(machine: &Machine) -> Option<(&Gpu, Left, bool)> {
    let (gpu, room, is_own) = gpu_of(machine)?;
    let left = Left::of(room, machine, |needs| needs.gpu_gb);
    Some((gpu, left, is_own))
}

fn lacks_gpu(machine: &Machine, gb: u64) -> Option<String> {
    let Some((gpu, left, _)) = gpu_left(machine) else {
        return Some("no graphics processor whose memory is known".to_owned());
    };
    left.lacks(gb, &format!("on its {}", gpu.name))
}

fn lacks_room(
    machine: &Machine,
    room: Option<Room>,
    what: &str,
    need: impl Fn(&Needs) -> Option<u64>,
    gb: u64,
) -> Option<String> {
    room.map_or_else(
        || Some(format!("nobody knows how much {what} is free")),
        |room| Left::of(room, machine, need).lacks(gb, what),
    )
}

/// Whether the machine has what is called `name`: a program, a harness, a graphics processor.
fn has(machine: &Machine, name: &str) -> bool {
    let is = |one: &String| one.eq_ignore_ascii_case(name);
    let name = name.to_lowercase();
    let mut gpus = machine.is.gpus.iter();
    machine.is.programs.iter().any(is)
        || machine.is.harnesses.iter().any(is)
        || gpus.any(|gpu| gpu.name.to_lowercase().contains(&name))
}

/// Why nothing can be started on the machine at all.
fn is_away(machine: &Machine) -> Option<String> {
    if !machine.up {
        let seen = machine.seen_ms.map_or_else(String::new, |at| {
            let ago = now_ms().saturating_sub(at).unsigned_abs();
            format!(", last seen {} ago", span(ago))
        });
        return Some(format!("asleep or off{seen}"));
    }
    match machine.is.api {
        None => Some("it has not said yet what it is".to_owned()),
        Some(api) if api < API => Some("it needs an update of cdeck".to_owned()),
        Some(_) => None,
    }
}

/// What `machine` does not have of `needs`, in words.
pub(super) fn lacks(machine: &Machine, needs: &Needs) -> Option<String> {
    let is = &machine.is;
    let os = needs
        .os
        .as_ref()
        .filter(|os| !os.eq_ignore_ascii_case(&is.os));
    let missing = || needs.has.iter().find(|name| !has(machine, name));
    is_away(machine)
        .or_else(|| os.map(|os| format!("{}, not {os}", is.os)))
        .or_else(|| missing().map(|name| format!("no {name}")))
        .or_else(|| needs.gpu_gb.and_then(|gb| lacks_gpu(machine, gb)))
        .or_else(|| {
            let need = |needs: &Needs| needs.memory_gb;
            lacks_room(machine, is.memory, "of memory", need, needs.memory_gb?)
        })
        .or_else(|| {
            let need = |needs: &Needs| needs.disk_gb;
            lacks_room(machine, is.disk, "of disk", need, needs.disk_gb?)
        })
        .or_else(|| {
            let few = needs.cores.filter(|cores| is.cores < Some(*cores))?;
            let has = is.cores.map_or_else(|| "?".to_owned(), |n| n.to_string());
            Some(format!("{has} cores, not {few}"))
        })
}

/// Two sessions that want the same scarce thing are better off apart.
fn wants_the_same(session: &Session, needs: &Needs) -> bool {
    session.holds().is_some_and(|theirs| {
        (theirs.gpu_gb.is_some() && needs.gpu_gb.is_some())
            || (theirs.memory_gb.is_some() && needs.memory_gb.is_some())
    })
}

/// The higher the better.
fn rank(machine: &Machine, needs: &Needs) -> impl Ord + use<> {
    let is = &machine.is;
    let gpu = needs.gpu_gb.and_then(|_| gpu_left(machine));
    let has_own = gpu.as_ref().is_some_and(|(.., is_own)| *is_own);
    let is_shared = machine.note.as_ref().is_some_and(|note| note.shared);
    let is_met = is.teams.iter().any(|one| wants_the_same(one, needs));
    let free = gpu.map_or_else(
        || is.memory.map_or(0, |memory| memory.free),
        |(_, left, _)| left.free(),
    );
    // Of 100 for each core, so that a small machine is not taken for an idle one.
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        clippy::cast_precision_loss
    )]
    let load = is.load.map_or(0, |load| {
        (load * 100.0 / is.cores.unwrap_or(1).max(1) as f64) as u64
    });
    (
        has_own,
        !is_shared,
        is.room != Some(0),
        !is_met,
        free / GB,
        Reverse(load),
        machine.me,
    )
}

/// The machines that have what is needed, the best first; or why there is none.
pub(super) fn choose<'a>(all: &'a [Machine], needs: &Needs) -> Result<Vec<&'a Machine>, String> {
    let is_meant = |machine: &&Machine| {
        let named = needs.machine.as_deref();
        named.is_none_or(|name| machine.id == name || machine.label.eq_ignore_ascii_case(name))
    };
    let meant: Vec<&Machine> = all.iter().filter(is_meant).collect();
    if meant.is_empty() {
        let labels: Vec<&str> = all.iter().map(|machine| machine.label.as_str()).collect();
        return Err(format!(
            "There is no machine {:?}. There are: {}.",
            needs.machine.as_deref().unwrap_or_default(),
            labels.join(", ")
        ));
    }
    let mut fits = Vec::new();
    let mut why = Vec::new();
    for machine in meant {
        match lacks(machine, needs) {
            Some(lacks) => why.push(format!("{}: {lacks}", machine.label)),
            None => fits.push(machine),
        }
    }
    if fits.is_empty() {
        return Err(format!(
            "No machine has what is needed. {}.",
            why.join("; ")
        ));
    }
    fits.sort_by_cached_key(|machine| Reverse(rank(machine, needs)));
    Ok(fits)
}

#[cfg(test)]
#[path = "fit_tests.rs"]
mod tests;
