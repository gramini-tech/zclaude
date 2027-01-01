//! The machines of the fleet and what their main agents do, in words for a main agent.

use std::fmt::Write as _;

use super::facts::Gpu;
use super::inbox::Sign;
use super::roster::{Machine, Note, Session};
use crate::model::disk::Room;
use crate::model::time::span;
use crate::phone::notices::AT_A_SCREEN_MS;
use crate::session::fleet::Around;

/// As many sessions of a machine are named; the ones active last come first.
const NAMED: usize = 8;

fn room(room: Option<Room>, what: &str) -> Option<String> {
    Some(format!("{what} {} free", room?))
}

fn gpu(gpu: &Gpu) -> String {
    let own = room(gpu.memory, &format!("{}:", gpu.name));
    own.unwrap_or_else(|| {
        let how = if gpu.shares {
            "works in the machine's memory"
        } else {
            "memory unknown"
        };
        format!("{}: {how}", gpu.name)
    })
}

/// What a machine is and has to spare; for one that is away, as it said last.
pub(super) fn has(machine: &Machine) -> String {
    let is = &machine.is;
    let cores = is.cores.map(|cores| {
        let load = is
            .load
            .map_or_else(String::new, |load| format!(" (load {load:.1})"));
        format!("{cores} cores{load}")
    });
    let mut all: Vec<String> = [
        (!is.os.is_empty()).then(|| format!("{} {}", is.os, is.arch)),
        cores,
        room(is.memory, "memory"),
        room(is.disk, "disk"),
    ]
    .into_iter()
    .flatten()
    .collect();
    all.extend(is.gpus.iter().map(gpu));
    if is.room == Some(0) {
        all.push("full: another session waits its turn".to_owned());
    }
    all.join("; ")
}

/// What a machine is, without what is free on it now.
fn is(machine: &Machine) -> String {
    let is = &machine.is;
    let gpu = |gpu: &Gpu| {
        let of = gpu.memory.map(|room| format!(" ({} GB)", room.total_gb()));
        format!("{}{}", gpu.name, of.unwrap_or_default())
    };
    let known = [
        (!is.os.is_empty()).then(|| format!("{} {}", is.os, is.arch)),
        is.cores.map(|cores| format!("{cores} cores")),
        is.memory
            .map(|room| format!("{} GB of memory", room.total_gb())),
    ];
    let mut all: Vec<String> = known.into_iter().flatten().collect();
    all.extend(is.gpus.iter().map(gpu));
    if all.is_empty() {
        all.push("not heard of yet".to_owned());
    }
    all.extend(machine.note.as_ref().map(rule));
    all.join("; ")
}

fn rule(note: &Note) -> String {
    let shared = if note.shared {
        "Others use it too. "
    } else {
        ""
    };
    format!("the user says: {shared}{}", note.text)
}

/// The machines in words that hold for days.
pub(super) fn lasting(all: &[Machine]) -> Around {
    let here = all.iter().find(|machine| machine.me);
    let others = all.iter().filter(|machine| !machine.me);
    Around {
        here: here.map_or_else(String::new, |me| format!("{} ({})", me.label, is(me))),
        others: others.map(|one| (one.label.clone(), is(one))).collect(),
        ..Around::default()
    }
}

fn session(machine: &Machine, one: &Session, now_ms: i64) -> String {
    let now = &one.now;
    let ago = now_ms.saturating_sub(now.at_ms).unsigned_abs();
    let mut line = format!(
        "  {} {} (last heard {} ago) in {}",
        machine.name_of(one),
        now.state,
        span(ago),
        one.opened.cwd.display()
    );
    if !now.title.is_empty() {
        let _ = write!(line, ": {:?}", now.title);
    }
    for more in [&now.item, &now.status].into_iter().flatten() {
        let _ = write!(line, "; {more}");
    }
    if let Some(begun) = &one.opened.begun {
        let _ = write!(line, "; started by {}", begun.by.name);
    }
    line
}

fn stands(machine: &Machine, now_ms: i64) -> String {
    let seen = machine
        .seen_ms
        .map(|at| now_ms.saturating_sub(at).unsigned_abs());
    match (machine.me, machine.up, seen) {
        (true, ..) => "this machine".to_owned(),
        (_, true, _) => "up".to_owned(),
        (_, _, Some(ago)) => format!("asleep or off, last seen {} ago", span(ago)),
        _ => "asleep or off".to_owned(),
    }
}

/// Where the person is, by the last sign of them.
fn person(you: &Sign, now_ms: i64) -> String {
    let ago = now_ms.saturating_sub(you.ms);
    if ago <= AT_A_SCREEN_MS {
        return format!("The user is at a screen now ({}).", you.at);
    }
    let ago = span(ago.unsigned_abs());
    format!("The user was last at a screen {ago} ago ({}).", you.at)
}

/// All of them. `own`: what the one that asks is called; `you`: the last sign of the person.
pub(super) fn told(all: &[Machine], (own, you): (&str, Option<&Sign>), now_ms: i64) -> String {
    let mut out = format!("You are {own}.\n");
    if let Some(you) = you {
        let _ = writeln!(out, "{}", person(you, now_ms));
    }
    for machine in all {
        let (stands, has) = (stands(machine, now_ms), has(machine));
        let _ = writeln!(out, "{}: {stands}; {has}", machine.label);
        let programs = machine.is.programs.join(", ");
        if !programs.is_empty() {
            let _ = writeln!(out, "  has {programs}");
        }
        if let Some(note) = &machine.note {
            let _ = writeln!(out, "  {}", rule(note));
        }
        let mains = machine.is.mains().filter(|one| one.now.state != "closed");
        for one in mains.take(NAMED) {
            let _ = writeln!(out, "{}", session(machine, one, now_ms));
        }
        let more = machine.is.mains().count().saturating_sub(NAMED);
        if more > 0 {
            let _ = writeln!(out, "  and {more} older ones");
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use crate::model::disk::GIGABYTE as GB;
    use serde_json::json;

    use super::super::roster;
    use super::*;

    #[test]
    fn a_machine_is_told_with_its_room_its_rule_and_who_works_there() {
        let session = |id: &str, parent: Option<&str>| {
            json!({
                "opened": {
                    "format": 1, "version": "1", "id": id, "root": id, "parent": parent,
                    "machine": "x", "cwd": "/work/shop", "harness": "native",
                    "begun": { "by": { "machine": "m", "session": "p", "name": "den/p" } },
                },
                "now": { "state": "working", "calls": [], "title": "Count \"them\"", "item": "i1 Read",
                    "status": "2 of 4", "at_ms": 60_000 },
            })
        };
        let mut teams: Vec<_> = (0..10)
            .map(|n| session(&format!("{n}23456789"), None))
            .collect();
        teams.insert(1, session("child", Some("023456789")));
        let all = json!({ "machines": [
            { "id": "m", "label": "den", "me": true, "up": true, "is": {} },
            { "id": "l", "label": "lab", "me": false, "up": false, "seen_ms": 0,
              "note": { "text": "Nights only.", "shared": true },
              "is": { "api": 1, "os": "linux", "arch": "x86_64", "cores": 8, "load": 0.25, "room": 0,
                "memory": { "total": 64 * GB, "free": 30 * GB }, "programs": ["git", "podman"],
                "gpus": [
                    { "name": "A6000", "memory": { "total": 48 * GB, "free": 9 * GB }, "shares": false },
                    { "name": "Built in", "shares": true },
                    { "name": "Odd one", "shares": false },
                ], "teams": teams } },
            { "id": "bad", "label": 7 },
        ] });
        let you = Sign {
            ms: 0,
            at: "console".to_owned(),
        };
        let told = told(&roster::of(&all), ("den/01234567", Some(&you)), 120_000);
        for says in [
            "You are den/01234567.\nThe user was last at a screen 2 min ago (console).\nden: this machine; \n",
            "lab: asleep or off, last seen 2 min ago; linux x86_64; 8 cores (load 0.2); memory 30 of 64 GB free; A6000: 9 of 48 GB free; Built in: works in the machine's memory; Odd one: memory unknown; full",
            "  has git, podman\n",
            "  the user says: Others use it too. Nights only.\n",
            "  lab/02345678 working (last heard 60 s ago) in /work/shop: \"Count \\\"them\\\"\"; i1 Read; 2 of 4; started by den/p\n",
            "  and 2 older ones\n",
        ] {
            assert!(told.contains(says), "{says:?} is not in:\n{told}");
        }
        assert!(!told.contains("child"), "{told}");
        let lasting = lasting(&roster::of(&all));
        assert_eq!(lasting.here, "den (not heard of yet)");
        assert_eq!(
            lasting.others["lab"],
            "linux x86_64; 8 cores; 64 GB of memory; A6000 (48 GB); Built in; Odd one; the user says: Others use it too. Nights only."
        );
    }
}
