//! What a machine of a fleet has to be sound for: every login and key lies on it, its accounts go by
//! the fleet's logins, and it reaches the others.

use std::path::Path;

use serde_json::Value;

use super::{Probe, check};
use crate::accounts::copies::{Way, way_of};
use crate::fleet::store;
use crate::model::api::Api;
use crate::model::paths::Home;
use crate::model::registry::Registry;
use crate::model::route_table::is_in_wsl;
use crate::model::runner::{Ran, Run};
use crate::model::time::now_ms;

/// Whether whoever takes the machine's disk can read it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Disk {
    Sealed,
    Open,
    Unknown,
}

fn mac(ran: &Ran) -> Disk {
    // It says "On" while it is still at work on the first pass, too.
    if ran.stdout.contains("FileVault is On") {
        Disk::Sealed
    } else if ran.stdout.contains("FileVault is Off") {
        Disk::Open
    } else {
        Disk::Unknown
    }
}

/// The kinds of what the folder's disk rests on, one a line, down to the drive itself.
fn linux(ran: &Ran) -> Disk {
    let mut kinds = ran.stdout.split_whitespace().peekable();
    if !ran.ok || kinds.peek().is_none() {
        Disk::Unknown
    } else if kinds.any(|kind| kind == "crypt") {
        Disk::Sealed
    } else {
        Disk::Open
    }
}

/// Windows Explorer's own property for a drive's lock, which needs no administrator.
fn windows(ran: &Ran) -> Disk {
    match ran.stdout.trim() {
        "1" | "3" | "5" => Disk::Sealed,
        "0" | "2" => Disk::Open,
        _ => Disk::Unknown,
    }
}

fn disk_of(root: &Path, run: &dyn Run, os: &str) -> Disk {
    let root = root.display().to_string();
    match os {
        "macos" => mac(&run.run("fdesetup", &["status"], None)),
        "linux" => {
            let from = run.run("findmnt", &["-no", "SOURCE", "--target", &root], None);
            // A part of a file system stands in brackets behind its device.
            let device = from.stdout.split(['[', '\n']).next().unwrap_or_default();
            linux(&run.run("lsblk", &["-nso", "TYPE", device.trim()], None))
        }
        "windows" => {
            let drive: String = root.chars().take(2).collect();
            let ask = format!(
                "(New-Object -ComObject Shell.Application).NameSpace('{drive}').Self.ExtendedProperty('System.Volume.BitLockerProtection')"
            );
            let args = ["-NoProfile", "-NonInteractive", "-Command", &ask];
            windows(&run.run("powershell", &args, None))
        }
        _ => Disk::Unknown,
    }
}

fn cure(os: &str) -> &'static str {
    match os {
        "macos" => {
            "Every login and key of the fleet lies here. Turn on FileVault: System Settings, Privacy & Security."
        }
        "windows" => {
            "Every login and key of the fleet lies here. Turn on Device encryption or BitLocker in Settings."
        }
        _ => {
            "Every login and key of the fleet lies here. A disk is encrypted when the system is installed (LUKS); until then keep the machine where nobody can take it."
        }
    }
}

fn disk(home: &Home, run: &dyn Run, os: &str) -> Value {
    let found = if is_in_wsl() {
        Disk::Unknown
    } else {
        disk_of(home.root(), run, os)
    };
    match found {
        Disk::Sealed => check("disk", "ok", "encrypted", None),
        Disk::Open => check("disk", "warn", "not encrypted", Some(cure(os))),
        Disk::Unknown => check("disk", "ok", "not known whether it is encrypted", None),
    }
}

/// Whether what the fleet has in common opens here: keys, sign-ins and settings.
fn secrets(home: &Home) -> Value {
    match store::now(home) {
        Ok(_) => check(
            "secrets",
            "ok",
            format!(
                "in {}, sealed; {} opens it",
                home.fleet().display(),
                home.keys().display()
            ),
            None,
        ),
        Err(trouble) => check(
            "secrets",
            "fail",
            trouble.to_string(),
            trouble.cure().as_deref(),
        ),
    }
}

/// The accounts with a login in their folder, and what is wrong with it there.
fn ways(home: &Home) -> Vec<Option<String>> {
    let (registry, _) = Registry::read(&home.registry(), home.root());
    let now = now_ms();
    let ways = registry.profiles.iter().filter_map(|profile| {
        let name = &profile.name;
        Some(match way_of(profile.dir()?, now)? {
            Way::Fleets => None,
            Way::Ended => Some(format!("{name}'s token has ended")),
            Way::Own => Some(format!("{name} goes by a login of its own")),
        })
    });
    ways.collect()
}

/// Whether Claude Code finds the fleet's login in each account's folder.
fn logins(home: &Home) -> Value {
    let ways = ways(home);
    let fine = format!("{} by the fleet's logins", ways.len());
    let bad: Vec<String> = ways.into_iter().flatten().collect();
    let hint = "Close the windows of these accounts; the next one starts with the fleet's login. `cdeck fleet sign-in` is for an account whose sign-in has ended.";
    match &bad[..] {
        [] => check("logins", "ok", fine, None),
        bad => check("logins", "warn", bad.join(", "), Some(hint)),
    }
}

/// Whether the other machines are in reach.
fn machines(daemon: Option<&dyn Api>, os: &str) -> Option<Value> {
    let told = daemon?.get("machines").ok()?;
    let is = |row: &Value, key: &str| row.get(key) == Some(&Value::Bool(true));
    let rows = told.get("machines")?.as_array()?;
    let others: Vec<&Value> = rows.iter().filter(|row| !is(row, "me")).collect();
    let up = others.iter().filter(|row| is(row, "up")).count();
    let detail = format!("{up} of {} other machines in reach", others.len());
    let hint = if os == "macos" {
        "If they are on, macOS may keep cdeck from your network: System Settings, Privacy & Security, Local Network."
    } else {
        "If they are on, something keeps cdeck's port 34317 closed between you and them."
    };
    let is_alone = up == 0 && !others.is_empty();
    let status = if is_alone { "warn" } else { "ok" };
    Some(check("fleet", status, detail, is_alone.then_some(hint)))
}

/// Whether the fleet could be picked up if all its machines were off or lost.
fn copy(daemon: Option<&dyn Api>) -> Option<Value> {
    let told = daemon?.get("fleet").ok()?;
    let why = told.pointer("/copy/fault")?.as_str()?;
    let has_ended = told.pointer("/copy/has_ended") == Some(&Value::Bool(true));
    let at = told.pointer("/copy/at").and_then(Value::as_str);
    let cure = at.filter(|_| has_ended);
    let cure =
        cure.map(|at| format!("Sign in to Google again, once for all machines: cdeck fleet {at}"));
    let detail = format!("nothing new is kept there: {why}");
    Some(check("fleet copy", "warn", detail, cure.as_deref()))
}

pub fn all(home: &Home, probe: &Probe<'_>) -> Vec<Value> {
    let os = std::env::consts::OS;
    let sure = [secrets(home), disk(home, probe.run, os), logins(home)];
    let asked = machines(probe.daemon, os)
        .into_iter()
        .chain(copy(probe.daemon));
    sure.into_iter().chain(asked).collect()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    /// What the system's own programs say, by their name.
    struct Says(Vec<(&'static str, &'static str)>);

    impl Run for Says {
        fn run(&self, program: &str, _: &[&str], _: Option<&str>) -> Ran {
            let said = self.0.iter().find(|(name, _)| *name == program);
            Ran {
                ok: said.is_some(),
                stdout: said.map_or_else(String::new, |(_, said)| (*said).to_owned()),
                ..Ran::default()
            }
        }
    }

    #[test]
    fn a_disk_that_anybody_can_read_is_told_and_one_that_cannot_be_asked_is_not_called_open() {
        let root = Path::new("C:/Users/x/.cdeck");
        let of = |os: &str, says: &[(&'static str, &'static str)]| {
            disk_of(root, &Says(says.to_vec()), os)
        };
        let source = ("findmnt", "/dev/mapper/root[/home]\n");
        assert_eq!(
            of("macos", &[("fdesetup", "FileVault is On.\n")]),
            Disk::Sealed
        );
        assert_eq!(
            of("macos", &[("fdesetup", "FileVault is Off.\n")]),
            Disk::Open
        );
        assert_eq!(
            of("linux", &[source, ("lsblk", "lvm\ncrypt\npart\ndisk\n")]),
            Disk::Sealed
        );
        assert_eq!(
            of("linux", &[source, ("lsblk", "part\ndisk\n")]),
            Disk::Open
        );
        assert_eq!(of("windows", &[("powershell", "1\r\n")]), Disk::Sealed);
        assert_eq!(of("windows", &[("powershell", "2\r\n")]), Disk::Open);
        for os in ["macos", "linux", "windows", "freebsd"] {
            assert_eq!(of(os, &[]), Disk::Unknown, "{os}");
        }
    }

    #[test]
    fn a_copy_at_google_that_is_not_kept_is_told_with_its_cure() {
        let seen = |copied: Value| {
            let api = move |_: &str, _: &str, _: Option<&Value>| Ok(json!({ "copy": copied }));
            copy(Some(&api))
        };
        let ended =
            seen(json!({ "at": "drive", "fault": "the sign-in has ended", "has_ended": true }))
                .unwrap();
        assert_eq!(ended["status"], "warn");
        assert!(ended["hint"].as_str().unwrap().contains("fleet drive"));
        let full = seen(json!({ "fault": "it is full", "has_ended": false })).unwrap();
        assert!(full["detail"].as_str().unwrap().contains("full") && full["hint"].is_null());
        assert!(seen(json!({ "fault": null })).is_none() && seen(Value::Null).is_none());
    }

    #[test]
    fn a_fleet_of_which_nobody_is_in_reach_names_what_may_keep_it_apart() {
        let row = |me: bool, up: bool| json!({ "me": me, "up": up });
        let seen = |rows: Value, os: &str| {
            let api = move |_: &str, _: &str, _: Option<&Value>| Ok(json!({ "machines": rows }));
            machines(Some(&api), os).unwrap()
        };
        let apart = seen(json!([row(true, true), row(false, false)]), "macos");
        assert_eq!(
            (&apart["status"], &apart["detail"]),
            (&json!("warn"), &json!("0 of 1 other machines in reach"))
        );
        assert!(apart["hint"].as_str().unwrap().contains("Local Network"));
        let one_is_off = json!([row(true, true), row(false, false), row(false, true)]);
        for fine in [json!([row(true, true)]), one_is_off] {
            assert_eq!(seen(fine, "linux")["status"], "ok");
        }
    }
}
