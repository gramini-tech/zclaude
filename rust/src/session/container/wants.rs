//! What a project's sessions work in: the `[box]` of its `project.toml`, which everybody who has the
//! project shares, and the file in which this machine adds to it. Which one a session got is kept
//! out of its container's reach: a program in there could rewrite the project's word and the log.

use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};

use crate::model::env::Env;
use crate::model::paths::{Home, hex};
use crate::native::boot::{Places, project};
use crate::session::ids::SessionId;

/// Said in place of an image: on the machine itself.
pub const NONE: &str = "none";
const TABLE: &str = "box";
const FILE: &str = "box.toml";

/// A folder of the machine that is no part of the project.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Shared {
    pub at: PathBuf,
    pub write: bool,
}

/// What the container is to have. Without `[box]`, all of it is as closed as it can be.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Wants {
    /// The recipe it is built from.
    pub file: Option<PathBuf>,
    pub gpu: bool,
    /// Every device that the person may open, also those plugged in later.
    pub usb: bool,
    pub devices: Vec<String>,
    pub memory: Option<String>,
    pub cpus: Option<String>,
    pub network: bool,
    pub mounts: Vec<Shared>,
}

/// The container of one session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Room {
    pub cwd: PathBuf,
    /// The project, which it gets whole.
    pub root: PathBuf,
    /// An image that is here, or the name of the one that is built.
    pub image: String,
    #[serde(default)]
    pub built: bool,
    #[serde(default)]
    pub wants: Wants,
}

/// The two files together, before it is known what to run.
#[derive(Debug, Default)]
struct Told {
    image: Option<String>,
    off: bool,
    wants: Wants,
}

/// The folder in which this machine keeps what belongs to a project's containers.
#[must_use]
pub fn folder(home: &Home, places: &Places) -> PathBuf {
    let name = places.kept();
    let name = name.file_name().unwrap_or_default();
    home.boxes().join(name)
}

/// Where this machine adds to what the project says.
#[must_use]
pub fn machine_file(home: &Home, places: &Places) -> PathBuf {
    folder(home, places).join(FILE)
}

impl Room {
    /// Where a session in `cwd` works; `None` is the machine itself. `asked`: an image, `none`, or
    /// what the project says.
    pub fn of(
        home: &Home,
        env: &Env,
        cwd: &Path,
        asked: Option<&str>,
    ) -> Result<Option<Self>, String> {
        if asked == Some(NONE) {
            return Ok(None);
        }
        let places = Places::of(cwd, home, env);
        let Some(told) = told(home, &places)? else {
            return Ok(asked.map(|image| Self {
                cwd: places.cwd,
                root: places.root,
                image: image.to_owned(),
                built: false,
                wants: Wants::default(),
            }));
        };
        if told.off && asked.is_none() {
            return Ok(None);
        }
        let mut wants = told.wants;
        let built = built_name(&places.root, wants.file.is_some());
        let image = match (asked, told.image) {
            (Some(image), _) if image != built => Some(image.to_owned()),
            (_, image) => image,
        };
        if image.is_some() {
            wants.file = None;
        }
        Ok(Some(Self {
            built: image.is_none(),
            image: image.unwrap_or(built),
            cwd: places.cwd,
            root: places.root,
            wants,
        }))
    }

    /// What this side keeps for a session, which its container never has.
    #[must_use]
    pub fn folder(home: &Home, id: &SessionId) -> PathBuf {
        home.boxes().join(".rooms").join(&id.0)
    }

    fn at(home: &Home, id: &SessionId) -> PathBuf {
        Self::folder(home, id).join("room.json")
    }

    pub fn keep(&self, home: &Home, id: &SessionId) -> io::Result<()> {
        let text = serde_json::to_string(self)?;
        crate::model::store::write_text_atomic(&Self::at(home, id), &text, 0o600)
    }

    #[must_use]
    pub fn read(home: &Home, id: &SessionId) -> Option<Self> {
        serde_json::from_slice(&std::fs::read(Self::at(home, id)).ok()?).ok()
    }

    /// The session is gone.
    pub fn forget(home: &Home, id: &SessionId) {
        let _ = std::fs::remove_dir_all(Self::folder(home, id));
    }
}

/// What the image of a project is called that has a recipe, or that of all which have none.
fn built_name(root: &Path, own: bool) -> String {
    if !own {
        return "localhost/cdeck-box/plain".to_owned();
    }
    let name = root.file_name().unwrap_or_default().to_string_lossy();
    let name: String = name
        .to_lowercase()
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .collect();
    let mark = hex(&Sha256::digest(root.as_os_str().as_encoded_bytes()));
    let mark: String = mark.chars().take(8).collect();
    format!("localhost/cdeck-box/p{name}-{mark}")
}

fn told(home: &Home, places: &Places) -> Result<Option<Told>, String> {
    let of_project = places.own().join(project::FILE);
    let of_machine = machine_file(home, places);
    let read = |at: &Path| std::fs::read_to_string(at).unwrap_or_default();
    let shared = project::table(&read(&of_project), Some(TABLE));
    let here = of_machine
        .is_file()
        .then(|| project::table(&read(&of_machine), None).unwrap_or_default());
    if shared.is_none() && here.is_none() {
        return Ok(None);
    }
    let mut told = Told {
        wants: Wants {
            network: true,
            ..Wants::default()
        },
        ..Told::default()
    };
    for (name, value) in shared.unwrap_or_default() {
        if name == "mounts" {
            return Err(format!(
                "{}: a folder outside the project is for each machine to share, so `mounts` belongs in {}.",
                of_project.display(),
                of_machine.display()
            ));
        }
        told.take(&name, &value, &places.root)
            .map_err(|why| format!("{}, [box]: {why}", of_project.display()))?;
    }
    for (name, value) in here.unwrap_or_default() {
        told.take(&name, &value, &places.root)
            .map_err(|why| format!("{}: {why}", of_machine.display()))?;
    }
    if told.image.is_some() && told.wants.file.is_some() {
        return Err(format!(
            "{}: a box has an `image` or a `file` to build one from, not both.",
            of_project.display()
        ));
    }
    Ok(Some(told))
}

impl Told {
    fn take(&mut self, name: &str, value: &str, root: &Path) -> Result<(), String> {
        let wants = &mut self.wants;
        match name {
            "image" => self.image = Some(word(name, value)?),
            "file" => {
                let at = root.join(word(name, value)?);
                if !at.is_file() {
                    return Err(format!("there is no {}.", at.display()));
                }
                wants.file = Some(at);
            }
            "off" => self.off = switch(name, value)?,
            "gpu" => wants.gpu = switch(name, value)?,
            "usb" => wants.usb = switch(name, value)?,
            "network" => wants.network = switch(name, value)?,
            "devices" => {
                wants.devices = project::words(value);
                let is_device = |one: &String| {
                    let plain = !one.contains("..") && !one.contains(char::is_whitespace);
                    plain && (one.starts_with("/dev/") || is_named(one))
                };
                if let Some(other) = wants.devices.iter().find(|one| !is_device(one)) {
                    return Err(format!(
                        "{other:?} is no device: it is /dev/… or vendor/kind=name."
                    ));
                }
            }
            "memory" => wants.memory = Some(size(value)?),
            "cpus" => {
                let cpus = value.trim_matches('"');
                if !cpus.parse::<f32>().is_ok_and(|n| n.is_finite() && n > 0.0) {
                    return Err(format!("`cpus` is a number, not {value}."));
                }
                wants.cpus = Some(cpus.to_owned());
            }
            "mounts" => {
                wants.mounts = project::words(value)
                    .iter()
                    .map(|one| shared(one))
                    .collect();
            }
            other => {
                return Err(format!(
                    "there is no `{other}`. There are image, file, gpu, usb, devices, memory, cpus, network and off, and for one machine mounts."
                ));
            }
        }
        Ok(())
    }
}

/// A device by the name that its maker's description gives it, as in `nvidia.com/gpu=all`.
fn is_named(device: &str) -> bool {
    device.split_once('=').is_some_and(|(kind, name)| {
        kind.contains('/') && !kind.starts_with(['/', '-']) && !name.is_empty()
    })
}

fn word(name: &str, value: &str) -> Result<String, String> {
    let word = value.trim_matches('"');
    let is_one = value.starts_with('"') && !word.is_empty();
    is_one
        .then(|| word.to_owned())
        .ok_or_else(|| format!("`{name}` is text in quotes, not {value}."))
}

fn switch(name: &str, value: &str) -> Result<bool, String> {
    value
        .parse()
        .map_err(|_| format!("`{name}` is true or false, not {value}."))
}

/// As podman takes it: a number and a unit.
fn size(value: &str) -> Result<String, String> {
    let size = value.trim_matches('"').to_lowercase();
    let number = size.trim_end_matches(['b', 'k', 'm', 'g']);
    let is_size = !number.is_empty()
        && number.chars().all(|c| c.is_ascii_digit())
        && size.len() - number.len() <= 1;
    is_size
        .then_some(size)
        .ok_or_else(|| format!("`memory` is a size such as \"16g\", not {value}."))
}

/// `~/data`, to read; `~/data:write`, to write in as well.
fn shared(text: &str) -> Shared {
    let (at, write) = text
        .strip_suffix(":write")
        .map_or((text, false), |at| (at, true));
    let at = match (at.strip_prefix("~/"), std::env::home_dir()) {
        (Some(rest), Some(home)) => home.join(rest),
        _ => at.into(),
    };
    Shared { at, write }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Scratch {
        dir: tempfile::TempDir,
        home: Home,
    }

    impl Scratch {
        fn new(project: &str) -> Self {
            let dir = tempfile::tempdir().unwrap();
            let home = Home::at(dir.path().join(".cdeck"));
            let own = dir.path().join("Shop 2/.cdeck");
            std::fs::create_dir_all(&own).unwrap();
            std::fs::create_dir_all(dir.path().join("Shop 2/.git")).unwrap();
            std::fs::create_dir_all(dir.path().join("Shop 2/api")).unwrap();
            std::fs::write(own.join("project.toml"), project).unwrap();
            Self { dir, home }
        }
        fn cwd(&self) -> PathBuf {
            self.dir.path().join("Shop 2/api")
        }
        fn here(&self, text: &str) {
            let env = Env::default();
            let at = machine_file(&self.home, &Places::of(&self.cwd(), &self.home, &env));
            std::fs::create_dir_all(at.parent().unwrap()).unwrap();
            std::fs::write(at, text).unwrap();
        }
        fn room(&self, asked: Option<&str>) -> Result<Option<Room>, String> {
            Room::of(&self.home, &Env::default(), &self.cwd(), asked)
        }
    }

    #[test]
    fn a_project_without_a_box_works_on_the_machine_or_in_the_image_asked_for() {
        let at = Scratch::new("production = false\n[git]\nimage = \"no\"\n");
        assert_eq!(at.room(None), Ok(None));
        assert_eq!(at.room(Some(NONE)), Ok(None));
        let room = at.room(Some("tools")).unwrap().unwrap();
        assert_eq!((room.image.as_str(), room.built), ("tools", false));
        assert_eq!(room.root, at.dir.path().join("Shop 2"));
        assert_eq!(room.wants, Wants::default(), "and it gets nothing more");
    }

    #[test]
    fn a_projects_box_is_where_its_sessions_work() {
        let at = Scratch::new(
            "[box]\ngpu = true # for the tests\ndevices = [\n  \"/dev/ttyS0\", # the board\n  \"nvidia.com/gpu=0\",\n]\nmemory = \"16G\"\ncpus = 4\n[git]\nusb = true\n",
        );
        let room = at.room(None).unwrap().unwrap();
        assert!(room.built);
        assert_eq!(room.image, "localhost/cdeck-box/plain");
        let wants = &room.wants;
        assert!(wants.gpu && wants.network && !wants.usb);
        assert_eq!(wants.devices, ["/dev/ttyS0", "nvidia.com/gpu=0"]);
        assert_eq!(wants.memory.as_deref(), Some("16g"));
        assert_eq!(wants.cpus.as_deref(), Some("4"));
        assert_eq!(at.room(Some(NONE)), Ok(None), "unless it is told not to");
        let other = at.room(Some("tools")).unwrap().unwrap();
        assert_eq!((other.image.as_str(), other.built), ("tools", false));
        assert!(other.wants.gpu);
    }

    #[test]
    fn a_machine_adds_to_it_and_only_the_machine_shares_folders() {
        let at = Scratch::new("[box]\nimage = \"tools\"\n");
        at.here("usb = true\nmounts = [\"/data/sets\", \"/data/out:write\"]\n");
        let wants = at.room(None).unwrap().unwrap().wants;
        assert!(wants.usb);
        let one = |at: &str, write| Shared {
            at: at.into(),
            write,
        };
        assert_eq!(
            wants.mounts,
            [one("/data/sets", false), one("/data/out", true)]
        );
        at.here("off = true\n");
        assert_eq!(at.room(None), Ok(None));

        let theirs = Scratch::new("[box]\nmounts = [\"/\"]\n");
        assert!(theirs.room(None).unwrap_err().contains("box.toml"));
    }

    #[test]
    fn a_recipe_gives_the_image_a_name_of_its_own() {
        let at = Scratch::new("[box]\nfile = \".cdeck/Containerfile\"\n");
        assert!(at.room(None).unwrap_err().contains("there is no"));
        std::fs::write(
            at.dir.path().join("Shop 2/.cdeck/Containerfile"),
            "FROM x\n",
        )
        .unwrap();
        let room = at.room(None).unwrap().unwrap();
        assert!(room.built && room.wants.file.is_some());
        assert!(room.image.starts_with("localhost/cdeck-box/pshop2-"));
        let again = at.room(Some(&room.image)).unwrap().unwrap();
        assert_eq!(again, room, "asked for by that name it is the same");
    }

    #[test]
    fn what_a_box_does_not_know_is_refused_and_named() {
        for (line, says) in [
            ("gpuu = true", "gpuu"),
            ("gpu = yes", "true or false"),
            ("image = tools", "quotes"),
            ("memory = \"lots\"", "size"),
            ("memory = \"4gg\"", "size"),
            ("cpus = \"-1\"", "number"),
            ("devices = [\"/etc/shadow\"]", "no device"),
            ("devices = [\"/dev/../etc\"]", "no device"),
            ("devices = [\"--privileged=1\"]", "no device"),
        ] {
            let why = Scratch::new(&format!("[box]\n{line}\n"))
                .room(None)
                .unwrap_err();
            assert!(why.contains(says), "{line}: {why}");
        }
    }

    #[test]
    fn a_room_is_kept_beside_the_sessions_and_goes_with_its_own() {
        let at = Scratch::new("[box]\n");
        let room = at.room(None).unwrap().unwrap();
        let id = SessionId::from("s1");
        room.keep(&at.home, &id).unwrap();
        assert_eq!(Room::read(&at.home, &id), Some(room));
        Room::forget(&at.home, &id);
        assert_eq!(Room::read(&at.home, &id), None);
    }
}
