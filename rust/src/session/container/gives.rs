//! What of the machine a session's container is given: devices, and the repository of a second working
//! copy.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use super::wants::Wants;
use crate::session::event::Fault;

/// Where the makers' tools put what describes an Nvidia card to a container.
const CARDS: [&str; 4] = [
    "/etc/cdi/nvidia.yaml",
    "/etc/cdi/nvidia.json",
    "/var/run/cdi/nvidia.yaml",
    "/var/run/cdi/nvidia.json",
];
/// The devices, as podman is told of them.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Hardware {
    pub args: Vec<OsString>,
    /// Some are for a group that the person is in, which podman's `runc` does not carry over.
    pub by_group: bool,
}

/// `there` says whether a path is on the machine that the containers run on.
pub fn hardware(
    wants: &Wants,
    is_linux: bool,
    there: &dyn Fn(&str) -> bool,
) -> Result<Hardware, Fault> {
    let mut given = Hardware::default();
    if !is_linux {
        if wants.usb || !wants.devices.is_empty() {
            return Err(Fault::new(
                "Containers on this system run in a machine of their own, which has none of its devices.",
            )
            .with_next("Start the session with `--in none`, or on a Linux machine."));
        }
        if wants.gpu {
            given.args.push("--device=/dev/dri".into());
        }
        return Ok(given);
    }
    if wants.usb {
        // All of it, so that what is plugged in later is there too. What the person may not open
        // stays shut. The terminals in it are the container's own.
        given.args.extend(
            [
                "--volume=/dev:/dev:dev,rslave",
                "--mount=type=devpts,destination=/dev/pts",
            ]
            .map(Into::into),
        );
        given.by_group = true;
    }
    if wants.gpu {
        cards(&mut given, wants.usb, there)?;
    }
    for device in &wants.devices {
        given.args.push(format!("--device={device}").into());
        given.by_group |= device.starts_with('/');
    }
    if given.by_group {
        given.args.push("--group-add=keep-groups".into());
    }
    Ok(given)
}

const WSL_SMI: &str = "/usr/lib/wsl/lib/nvidia-smi";

fn cards(given: &mut Hardware, has_all: bool, there: &dyn Fn(&str) -> bool) -> Result<(), Fault> {
    let mut found = false;
    if CARDS.iter().any(|at| there(at)) {
        given.args.push("--device=nvidia.com/gpu=all".into());
        found = true;
    } else if there("/dev/dxg") {
        // Windows' own driver, as its Linux subsystem has it.
        given.args.extend(
            [
                "--device=/dev/dxg",
                "--volume=/usr/lib/wsl:/usr/lib/wsl:ro",
                "--env=LD_LIBRARY_PATH=/usr/lib/wsl/lib",
            ]
            .map(Into::into),
        );
        // By which everybody looks for a card, and which no image finds in Windows' folder.
        if there(WSL_SMI) {
            let smi = format!("--volume={WSL_SMI}:/usr/local/bin/nvidia-smi:ro");
            given.args.push(smi.into());
        }
        found = true;
    } else if there("/dev/nvidiactl") {
        return Err(
            Fault::new("This machine's Nvidia card is not described to containers yet.")
                .with_next("Run once: sudo nvidia-ctk cdi generate --output=/etc/cdi/nvidia.yaml"),
        );
    }
    // Beside a card that was found, the screen's own is no card to work with, unless it can compute.
    let is_other = !found || there("/dev/kfd");
    for at in ["/dev/kfd", "/dev/dri"] {
        if is_other && there(at) {
            if !has_all {
                given.args.push(format!("--device={at}").into());
            }
            given.by_group = true;
            found = true;
        }
    }
    if found {
        Ok(())
    } else {
        Err(Fault::new("The project's box asks for a GPU, and this machine has none.")
            .with_next("Start the session on a machine that has one, or put `gpu = false` in this machine's box.toml; `cdeck box` says where that is."))
    }
}

/// The repository's own files where `root` is a second working copy of it, which has them elsewhere.
#[must_use]
pub fn repository_of(root: &Path) -> Option<PathBuf> {
    let said = std::fs::read_to_string(root.join(".git")).ok()?;
    let at = root.join(said.trim().strip_prefix("gitdir:")?.trim());
    let at = crate::model::spelling::real(at).ok()?;
    let shared = std::fs::read_to_string(at.join("commondir")).ok();
    let whole = shared.and_then(|to| crate::model::spelling::real(at.join(to.trim())).ok());
    let whole = whole.unwrap_or(at);
    (whole.join("HEAD").is_file() && !whole.starts_with(root)).then_some(whole)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn said(wants: &Wants, there: &[&str]) -> (String, bool) {
        let given = hardware(wants, true, &|at| there.contains(&at)).unwrap();
        let args = given.args.into_iter().map(|a| a.into_string().unwrap());
        (args.collect::<Vec<_>>().join(" "), given.by_group)
    }

    #[test]
    fn each_kind_of_card_comes_in_its_own_way() {
        let gpu = Wants {
            gpu: true,
            ..Wants::default()
        };
        let nvidia = said(
            &gpu,
            &["/etc/cdi/nvidia.yaml", "/dev/nvidiactl", "/dev/dri"],
        );
        assert_eq!(nvidia, ("--device=nvidia.com/gpu=all".to_owned(), false));
        let amd = said(&gpu, &["/dev/kfd", "/dev/dri"]);
        assert_eq!(
            amd,
            (
                "--device=/dev/kfd --device=/dev/dri --group-add=keep-groups".to_owned(),
                true
            )
        );
        let (bare, _) = said(&gpu, &["/dev/dxg"]);
        assert!(bare.contains("/usr/lib/wsl/lib") && !bare.contains("nvidia-smi"));
        let (full, _) = said(&gpu, &["/dev/dxg", WSL_SMI]);
        assert!(full.contains(":/usr/local/bin/nvidia-smi:ro"), "{full}");
        let refused = |there: &[&str]| hardware(&gpu, true, &|at| there.contains(&at)).unwrap_err();
        assert!(refused(&["/dev/nvidiactl"]).next.contains("nvidia-ctk"));
        assert!(refused(&[]).what.contains("has none"));
    }

    #[test]
    fn usb_is_every_device_with_the_containers_own_terminals() {
        let wants = Wants {
            usb: true,
            gpu: true,
            devices: vec!["/dev/ttyS0".to_owned()],
            ..Wants::default()
        };
        let (said, by_group) = said(&wants, &["/dev/dri"]);
        assert_eq!(
            said,
            "--volume=/dev:/dev:dev,rslave --mount=type=devpts,destination=/dev/pts --device=/dev/ttyS0 --group-add=keep-groups"
        );
        assert!(by_group);
        let elsewhere = hardware(&wants, false, &|_| true).unwrap_err();
        assert!(elsewhere.next.contains("--in none"));
    }

    #[test]
    fn a_second_working_copy_brings_its_repository() {
        let dir = tempfile::tempdir().unwrap();
        let at = crate::model::spelling::real(dir.path()).unwrap();
        let own = at.join("main/.git/worktrees/two");
        std::fs::create_dir_all(&own).unwrap();
        std::fs::create_dir_all(at.join("two")).unwrap();
        std::fs::write(at.join("main/.git/HEAD"), "x").unwrap();
        std::fs::write(own.join("commondir"), "../..\n").unwrap();
        std::fs::write(at.join("two/.git"), format!("gitdir: {}\n", own.display())).unwrap();
        assert_eq!(repository_of(&at.join("two")), Some(at.join("main/.git")));
        assert_eq!(repository_of(&at.join("main")), None);
        std::fs::write(at.join("two/.git"), "gitdir: ../../../etc\n").unwrap();
        assert_eq!(repository_of(&at.join("two")), None);
    }
}
