//! What `wsl` and the distribution say about themselves, and the scripts that run in there.

use crate::model::runner::Ran;
use crate::service::manager;

/// Distributions that a container program keeps for itself.
const NOT_FOR_PEOPLE: [&str; 3] = ["docker-desktop", "podman-", "rancher-desktop"];
/// What a session in there needs beside cdeck: podman for a project's box, crun for its devices.
const NEEDS: [&str; 4] = ["curl", "git", "podman", "crun"];

#[derive(Debug, PartialEq, Eq)]
pub struct Distribution {
    pub name: String,
    pub is_default: bool,
    pub version: u8,
}

impl Distribution {
    /// Whether a person works in it.
    pub fn is_for_people(&self) -> bool {
        !NOT_FOR_PEOPLE.iter().any(|not| self.name.starts_with(not))
    }
}

/// What `wsl` printed, also by one that keeps to UTF-16 (every other byte is then none).
fn plain(text: &str) -> String {
    text.replace(['\0', '\u{feff}'], "")
}

/// What a failed command said, on one line that a person can read.
pub fn said(ran: &Ran) -> String {
    let text = plain(&manager::said(ran));
    text.lines()
        .rev()
        .take(3)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect::<Vec<_>>()
        .join(" ")
}

/// `wsl --list --verbose`: the header and the state are in the system's language, so a line is
/// read by its ends: a star at the default, the name, and last the version.
pub fn distributions(text: &str) -> Vec<Distribution> {
    plain(text)
        .lines()
        .filter_map(|line| {
            let line = line.trim();
            let (is_default, rest) = line
                .strip_prefix('*')
                .map_or((false, line), |rest| (true, rest));
            let mut words = rest.split_whitespace();
            let name = words.next()?;
            let version = words.last()?.parse().ok()?;
            Some(Distribution {
                name: name.to_owned(),
                is_default,
                version,
            })
        })
        .collect()
}

/// Those of them at work now (`wsl --list --running --quiet`, a name a line). With none it says so
/// in a sentence, in the system's language.
pub fn running(ran: &Ran, all: &[Distribution]) -> Vec<String> {
    plain(&ran.stdout)
        .lines()
        .map(str::trim)
        .filter(|line| all.iter().any(|d| d.name == *line))
        .map(str::to_owned)
        .collect()
}

/// Read by [`Facts::of`]; its last line says that it came to its end.
pub const LOOK: &str = r#"
echo "user=$(id -un)"
echo "uid=$(id -u)"
[ -d /run/systemd/system ] && echo systemd=yes
[ -e "/var/lib/systemd/linger/$(id -un)" ] && echo linger=yes
for program in curl git podman crun; do
  command -v "$program" >/dev/null 2>&1 && echo "has=$program"
done
[ -S "/run/user/$(id -u)/bus" ] && echo has=bus
[ -e /dev/dxg ] && echo gpu=yes
while read -r name size _; do
  [ "$name" = MemTotal: ] && echo "memory=$size"
done < /proc/meminfo
echo "processors=$(getconf _NPROCESSORS_ONLN)"
df -Pk / | while read -r _ size _; do echo "disk=$size"; done
[ -x "$HOME/.cdeck/bin/cdeck" ] && echo "cdeck=$("$HOME/.cdeck/bin/cdeck" --version </dev/null 2>/dev/null | head -n 1)"
echo end=yes
"#;

/// As root: the person's account, made where nobody has one yet, with the ranges of ids that
/// podman needs. It has no password: from Windows `wsl -u root` is the administrator in there.
pub fn account(name: &str) -> String {
    format!(
        r#"
set -e
name=
while IFS=: read -r who _ id _; do
  if [ "$id" -ge 1000 ] && [ "$id" -lt 60000 ]; then name=$who; break; fi
done < /etc/passwd
if [ -z "$name" ]; then
  name={name}
  while getent passwd "$name" >/dev/null; do name="${{name}}1"; done
  useradd -m -s /bin/bash "$name" >&2
fi
grep -q "^$name:" /etc/subuid 2>/dev/null ||
  usermod --add-subuids 100000-165535 --add-subgids 100000-165535 "$name" >&2
echo "account=$name"
"#
    )
}

/// As root, with whichever package manager the distribution has.
pub const PACKAGES: &str = r"
if command -v apt-get >/dev/null 2>&1; then
  export DEBIAN_FRONTEND=noninteractive
  apt-get update -q && apt-get install -y -q curl ca-certificates git podman crun uidmap
elif command -v dnf >/dev/null 2>&1; then
  dnf install -y curl git podman crun
elif command -v zypper >/dev/null 2>&1; then
  zypper --non-interactive install curl git podman crun
elif command -v pacman >/dev/null 2>&1; then
  pacman -S --needed --noconfirm curl git podman crun
else
  echo 'No package manager known here. Install curl, git, podman and crun yourself.' >&2
  exit 1
fi
";

/// As the person. The session bus comes with the packages, and their service manager has been
/// running since before: without this podman keeps no box to its limits until WSL restarts.
pub const BUS: &str = r#"
export XDG_RUNTIME_DIR="/run/user/$(id -u)"
systemctl --user daemon-reload && systemctl --user start dbus.socket
"#;

/// The installer of this very version, in a session that may not have been told where its
/// services answer.
pub fn installer() -> String {
    format!(
        r#"
export XDG_RUNTIME_DIR="${{XDG_RUNTIME_DIR:-/run/user/$(id -u)}}"
export CDECK_INSTALL_REF=v{}
script=$(curl -fsSL https://gramini-tech.github.io/zclaude/install) || exit 1
printf '%s\n' "$script" | bash
"#,
        env!("CARGO_PKG_VERSION")
    )
}

/// The distribution as it is now.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Facts {
    pub user: String,
    pub uid: Option<u32>,
    pub has_systemd: bool,
    pub lingers: bool,
    pub has: Vec<String>,
    pub has_gpu: bool,
    /// In kilobytes.
    pub memory: Option<u64>,
    pub processors: Option<u64>,
    /// How large its disk takes itself to be, in kilobytes.
    pub disk: Option<u64>,
    pub cdeck: Option<String>,
}

impl Facts {
    /// `None` when the script did not come to its end.
    pub fn of(text: &str) -> Option<Self> {
        let mut facts = Self::default();
        let mut is_whole = false;
        for (key, value) in text.lines().filter_map(|line| line.trim().split_once('=')) {
            match key {
                "user" => value.clone_into(&mut facts.user),
                "uid" => facts.uid = value.parse().ok(),
                "systemd" => facts.has_systemd = true,
                "linger" => facts.lingers = true,
                "has" => facts.has.push(value.to_owned()),
                "gpu" => facts.has_gpu = true,
                "memory" => facts.memory = value.parse().ok(),
                "processors" => facts.processors = value.parse().ok(),
                "disk" => facts.disk = value.parse().ok(),
                "cdeck" => facts.cdeck = Some(value.to_owned()),
                "end" => is_whole = true,
                _ => {}
            }
        }
        (is_whole && !facts.user.is_empty()).then_some(facts)
    }

    /// Whether only root has an account in it: nobody has opened it yet.
    pub fn is_new(&self) -> bool {
        self.uid == Some(0)
    }

    /// Whether nothing in it waits for a restart.
    pub fn is_ready(&self) -> bool {
        self.has_systemd && !self.is_new()
    }

    /// Whether the person's session bus is up, over which podman asks systemd for limits.
    pub fn has_bus(&self) -> bool {
        self.has.iter().any(|has| has == "bus")
    }

    pub fn missing(&self) -> Vec<&'static str> {
        NEEDS
            .into_iter()
            .filter(|need| !self.has.iter().any(|has| has == need))
            .collect()
    }

    /// For the person, at the end.
    pub fn lines(&self) -> Vec<(&'static str, String)> {
        let gigabytes = |kilobytes: Option<u64>| {
            kilobytes.map_or_else(
                || "unknown".to_owned(),
                |kilobytes| format!("{} GB", (kilobytes + (1 << 19)) >> 20),
            )
        };
        let processors = self
            .processors
            .map_or_else(|| "unknown".to_owned(), |count| count.to_string());
        let gpu = if self.has_gpu {
            "the machine's own, through Windows' driver"
        } else {
            "none that Windows shares"
        };
        vec![
            ("cdeck", self.cdeck.clone().unwrap_or_default()),
            ("account", self.user.clone()),
            ("cores", processors),
            ("memory", gigabytes(self.memory)),
            ("disk", format!("up to {}", gigabytes(self.disk))),
            ("GPU", gpu.to_owned()),
        ]
    }
}
