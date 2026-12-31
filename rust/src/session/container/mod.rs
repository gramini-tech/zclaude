//! A session's worker in a container. The process that the daemon starts stays outside: it starts
//! the container, holds the session as long as that runs, hands the worker inside the ticket, and
//! starts what only it can ([`wire`]). The container has the project, the session's own folder, a
//! way to the daemon, and what the project's `[box]` asks of the machine ([`wants`], [`gives`]). No
//! login and no token are in it.

pub mod gives;
pub mod image;
mod led;
pub mod person;
pub mod roots;
pub mod wants;
pub mod wire;

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{ExitStatus, Stdio};
use std::sync::Arc;

use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::sync::mpsc::UnboundedSender;

use super::event::{Fault, Opened};
use super::ids::SessionId;
use super::log;
use super::worker::Dial;
use crate::fleet::variables;
use crate::harness::plan;
use crate::model::env::Env;
use crate::model::paths::Home;
use crate::model::pool::blocking;
use crate::native::boot::Places;
use crate::native::gate::trust;
use crate::native::tools::shell::ShellEnv;
pub use led::led;
pub use wants::{NONE, Room};

/// What podman calls the machine it runs on.
const HOST: &str = "host.containers.internal";
/// Where the program is inside, whatever the image has.
pub const PROGRAM: &str = "/usr/local/bin/cdeck";

/// The files of cdeck's own folder that a session reads.
const SET: [&str; 3] = ["settings", "models.json", "model-overrides.json"];

/// Run the session's worker in its container until it ends. A fault: the container did not start.
/// `tell` hears what takes long.
pub async fn lead(
    home: &Home,
    opened: &Opened,
    dial: &Dial,
    env: &Env,
    tell: UnboundedSender<String>,
) -> anyhow::Result<Option<Fault>> {
    // A lock on a file is not seen from the other side where podman runs a machine of its own,
    // so this side holds one too.
    let _here = log::hold_outside(home, &opened.id)?;
    let dial = way_in(home, dial);
    let wanted = Wanted {
        home: home.clone(),
        env: env.clone(),
        vars: crate::native::shell_env::whole(env).await,
        id: opened.id.clone(),
        socket: dial.socket.clone(),
    };
    let made = blocking(move || wanted.made(&tell));
    let Made {
        podman,
        place,
        image,
        inner,
    } = match made.await? {
        Ok(made) => made,
        Err(fault) => return Ok(Some(fault)),
    };
    let mut podman = tokio::process::Command::from(podman);
    podman
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = match podman.spawn() {
        Ok(child) => child,
        Err(error) => return Ok(Some(image::missing(&error))),
    };
    let (Some(mut stdin), Some(stdout), Some(mut stderr)) =
        (child.stdin.take(), child.stdout.take(), child.stderr.take())
    else {
        anyhow::bail!("the container's pipes are missing");
    };
    let ticket = format!("{}\n", serde_json::to_string(&dial)?);
    let ran = async {
        // One that ended at once says why below.
        let _ = stdin.write_all(ticket.as_bytes()).await;
        wire::serve(stdout, stdin, &place).await
    };
    let mut said = Vec::new();
    let (ran, _) = tokio::join!(ran, stderr.read_to_end(&mut said));
    let ended = child.wait().await?;
    let _ = std::fs::remove_dir(inner);
    verdict(ended, ran, String::from_utf8_lossy(&said).trim(), &image)
}

/// What a container is started with.
struct Made {
    podman: std::process::Command,
    place: plan::Place,
    image: String,
    /// The session's folder in the container's own copy of cdeck's.
    inner: PathBuf,
}

/// For whom a container is wanted.
struct Wanted {
    home: Home,
    env: Env,
    /// The person's variables, as their shell sets them.
    vars: Vec<(OsString, OsString)>,
    id: SessionId,
    socket: Option<PathBuf>,
}

impl Wanted {
    /// Make ready what the container needs: its image may have to be fetched or built.
    fn made(&self, tell: &UnboundedSender<String>) -> std::io::Result<Result<Made, Fault>> {
        let Some(room) = Room::read(&self.home, &self.id) else {
            return Ok(Err(Fault::new(
                "What this session's container was given is not known any more.",
            )
            .with_next("Move the session, or start a new one.")));
        };
        let rig = Rig {
            home: &self.home,
            room: &room,
            env: &self.env,
            vars: &self.vars,
        };
        let tell = |text: &str| {
            let _ = tell.send(text.to_owned());
        };
        let podman = match rig.podman(Some(&self.id), self.socket.as_deref(), &tell) {
            Ok(podman) => podman,
            Err(fault) => return Ok(Err(fault)),
        };
        Ok(Ok(Made {
            podman,
            place: rig.place(&self.id)?,
            inner: rig.own().join("cdeck/sessions").join(&self.id.0),
            image: room.image.clone(),
        }))
    }
}

fn verdict(ended: ExitStatus, ran: bool, said: &str, image: &str) -> anyhow::Result<Option<Fault>> {
    match (ended.success(), ran) {
        (true, _) => Ok(None),
        // Podman's own failure, or a program that is not in the image or cannot run there.
        (false, false) => Ok(Some(
            Fault::new(format!("The container did not start. {}", said_last(said))).with_next(
                format!("The image is {image:?}. `cdeck box` in the project's folder says what is missing."),
            ),
        )),
        (false, true) => anyhow::bail!("the container ended with {ended}: {said}"),
    }
}

/// What a container is made of.
#[derive(Debug, Clone, Copy)]
pub struct Rig<'a> {
    pub home: &'a Home,
    pub room: &'a Room,
    pub env: &'a Env,
    /// The person's own variables.
    pub vars: &'a [(OsString, OsString)],
}

fn said_last(said: &str) -> &str {
    said.lines().last().unwrap_or("It said nothing about why.")
}

/// How the daemon is reached from inside: by its socket, so that the container needs no network;
/// where podman runs a machine of its own a socket does not reach into, by name.
fn way_in(home: &Home, dial: &Dial) -> Dial {
    let mut dial = dial.clone();
    if cfg!(target_os = "linux") {
        dial.socket = Some(home.socket());
    } else {
        dial.daemon = dial.daemon.replace("127.0.0.1", HOST);
    }
    dial
}

/// A folder or file that is inside where it is outside.
fn same(at: PathBuf, write: bool) -> Mount {
    Mount {
        to: at.clone(),
        at,
        write,
    }
}

/// How cdeck is set, what is known of the models, and its plugins.
fn how_it_is_set(home: &Home, places: &Places) -> impl Iterator<Item = Mount> {
    let set = SET.map(|name| home.root().join(name));
    let all = set.into_iter().chain(places.of_plugins());
    all.filter(|at| at.exists()).map(|at| same(at, false))
}

/// The program that leaves the person's groups to a box; podman's own drops them.
fn that_keeps_groups(env: &Env) -> Result<PathBuf, Fault> {
    let lacks = "The devices of the project's box are open to a group of yours, which podman's runc leaves behind.";
    let crun = env.program("crun");
    crun.ok_or_else(|| Fault::new(lacks).with_next("Install crun; podman then takes it."))
}

/// The keys of the fleet by their names: on podman's command line everybody here could read them.
fn give_the_keys(podman: &mut std::process::Command, home: &Home) {
    for (name, value) in variables::for_a_box(home) {
        podman.arg(format!("--env={name}")).env(name, value);
    }
}

impl Rig<'_> {
    fn places(&self) -> Places {
        Places::of(&self.room.cwd, self.home, self.env)
    }

    /// What this machine keeps for the project's containers.
    #[must_use]
    pub fn own(&self) -> PathBuf {
        wants::folder(self.home, &self.places())
    }

    fn person(&self) -> PathBuf {
        let home = self.env.get("HOME").map(PathBuf::from);
        home.or_else(std::env::home_dir).unwrap_or_default()
    }

    /// Where a plan's program is started for the session. Its folder is one that the container has
    /// not: a link in there could lead a file that is written here anywhere.
    fn place(&self, id: &SessionId) -> std::io::Result<plan::Place> {
        let env = Arc::new(ShellEnv::new());
        let _ = env.set(self.vars.to_vec());
        Ok(plan::Place {
            cdeck: std::env::current_exe()?,
            env,
            cwd: self.room.cwd.clone(),
            folder: Room::folder(self.home, id),
            id: id.clone(),
            home: self.home.clone(),
        })
    }

    /// `podman run` with all but its pipes: the worker of session `id`, or without one what the
    /// caller adds.
    pub fn podman(
        &self,
        id: Option<&SessionId>,
        socket: Option<&Path>,
        tell: &dyn Fn(&str),
    ) -> Result<std::process::Command, Fault> {
        if cfg!(windows) {
            return Err(Fault::new(ON_WINDOWS).with_next(
                "`cdeck setup wsl` lets this machine's sessions work in its Linux subsystem, where boxes are. Or start the session with `--in none`.",
            ));
        }
        let wants = &self.room.wants;
        let there = |at: &str| Path::new(at).exists();
        let hardware = gives::hardware(wants, cfg!(target_os = "linux"), &there)?;
        let image = image::ready(self.room, &self.own().join("recipe"), self.vars, tell)?;
        let mut podman = image::podman(self.vars);
        // The image is here or it is not. Without this, a registry login that has run out stops
        // podman before it looks.
        podman.env("REGISTRY_AUTH_FILE", self.home.root().join("no-registries"));
        let by_group = hardware.by_group && !image::keeps_groups(self.vars);
        let runtime = if by_group {
            Some(that_keeps_groups(self.env)?)
        } else {
            None
        };
        let folders = self.folders(id, tell).map_err(|error| {
            Fault::new(format!("The box's own folders could not be made: {error}"))
        })?;
        if let Some(runtime) = runtime {
            podman.arg("--runtime").arg(runtime);
        }
        podman.args(self.arguments(id, socket, &folders));
        give_the_keys(&mut podman, self.home);
        podman.args(hardware.args).arg(image);
        if let Some(id) = id {
            podman.args([
                PROGRAM,
                roots::VERB,
                PROGRAM,
                "session",
                id.as_str(),
                "--inside",
            ]);
        }
        Ok(podman)
    }

    /// The same with the terminal that the person sits at.
    #[must_use]
    pub fn with_terminal(&self, podman: &std::process::Command) -> std::process::Command {
        let mut seen = image::podman(self.vars);
        for (name, value) in podman.get_envs() {
            if let Some(value) = value {
                seen.env(name, value);
            }
        }
        let mut args = podman.get_args();
        seen.args(args.next()).arg("--tty").args(args);
        seen
    }

    /// Every folder and file that goes in: where it is, where it is inside, and how.
    fn folders(&self, id: Option<&SessionId>, tell: &dyn Fn(&str)) -> std::io::Result<Vec<Mount>> {
        let (places, own, person) = (self.places(), self.own(), self.person());
        for name in ["home", "cdeck"] {
            let at = own.join(name);
            crate::model::store::make_private_dir(&at)?;
        }
        trust::carry(&places, &own.join("cdeck"));
        let mut all = vec![
            Mount {
                at: own.join("home"),
                to: person.clone(),
                write: true,
            },
            Mount {
                at: own.join("cdeck"),
                to: places.home.clone(),
                write: true,
            },
            same(self.room.root.clone(), true),
        ];
        // What is known about the project, by either harness, and what was said in it.
        let known = places.memory();
        std::fs::create_dir_all(&known)?;
        all.extend(known.parent().map(|known| same(known.to_owned(), true)));
        if !places.root.join(".cdeck").is_dir() {
            std::fs::create_dir_all(places.kept())?;
            all.push(same(places.kept(), true));
        }
        all.extend(how_it_is_set(self.home, &places));
        // Its heavy commands take turns with everybody else's here.
        let turn = self.home.root().join(crate::native::heavy::FILE);
        std::fs::File::options()
            .create(true)
            .append(true)
            .open(&turn)?;
        all.push(same(turn, true));
        all.extend(gives::repository_of(&self.room.root).map(|at| same(at, true)));
        all.extend(id.map(|id| same(self.home.sessions().join(id.as_str()), true)));
        let ways = person::of_the_person(&places, Some(&person));
        all.extend(ways.into_iter().map(|at| same(at, false)));
        let shared = self.room.wants.mounts.iter();
        all.extend(shared.map(|one| same(one.at.clone(), one.write)));
        all.extend(self.program(tell).map(|at| Mount {
            at,
            to: PROGRAM.into(),
            write: false,
        }));
        all.extend(roots::of_the_machine(self.env, &own).map(|at| Mount {
            at,
            to: roots::INSIDE.into(),
            write: false,
        }));
        Ok(all)
    }

    /// The program as a container can run it. Where this machine is no Linux it is one kept beside,
    /// and without that the image has to have it.
    fn program(&self, tell: &dyn Fn(&str)) -> Option<PathBuf> {
        if cfg!(target_os = "linux") {
            return std::env::current_exe().ok().filter(|at| at.is_file());
        }
        let at = linux_program(self.home);
        if !at.is_file() {
            tell(
                "The part of cdeck that runs in containers is being fetched, once for each version.",
            );
            if let Err(error) = crate::admin::release::fetch_for_linux(self.env, &at) {
                tracing::warn!(%error, "no program for containers; the image has to have cdeck");
                return None;
            }
        }
        Some(at)
    }

    fn arguments(
        &self,
        id: Option<&SessionId>,
        socket: Option<&Path>,
        folders: &[Mount],
    ) -> Vec<OsString> {
        let wants = &self.room.wants;
        let mut all: Vec<OsString> = [
            "run",
            "--rm",
            "--interactive",
            "--pull=never",
            "--userns=keep-id",
            "--cap-drop=all",
            "--security-opt=no-new-privileges",
            "--security-opt=label=disable",
            "--read-only",
            "--init",
            // What an image starts by itself is not asked for.
            "--entrypoint=",
            // As on the machine itself: neither has a limit of its own there.
            "--shm-size=0",
            "--pids-limit=-1",
            "--tz=local",
        ]
        .map(Into::into)
        .to_vec();
        if let Some(id) = id {
            // One that lost its process out here is of no use to anybody.
            all.push("--replace".into());
            all.push(format!("--name=cdeck-{id}").into());
        }
        // The machine's own name, as it stands in the log.
        let host = crate::model::router_state::hostname();
        if host
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '.')
        {
            all.push(format!("--hostname={host}").into());
        }
        let (person, config) = (self.person(), self.places().config);
        // Claude Code takes even its usual folder for another one when it is told of it.
        let other = (config != person.join(".claude")).then_some(("CLAUDE_CONFIG_DIR", config));
        let set = [("HOME", person), ("CDECK_HOME", self.home.root().into())];
        for (name, value) in set.into_iter().chain(other) {
            let mut set = OsString::from(format!("--env={name}="));
            set.push(value);
            all.push(set);
        }
        for (name, value) in [("memory", &wants.memory), ("cpus", &wants.cpus)] {
            all.extend(value.iter().map(|value| format!("--{name}={value}").into()));
        }
        for mount in folders {
            all.extend(["--volume".into(), mount.said()]);
        }
        // What the person's hooks count is not this machine's.
        let counted = self.places().config.join("hooks/state");
        if counted.is_dir() {
            let mut tmpfs = OsString::from("--tmpfs=");
            tmpfs.push(counted);
            all.push(tmpfs);
        }
        if let Some(folder) = socket.and_then(Path::parent) {
            if !wants.network {
                all.push("--network=none".into());
            }
            // Its folder: a daemon that starts again makes a new socket there.
            let way = Mount {
                at: folder.to_owned(),
                to: folder.to_owned(),
                write: false,
            };
            all.extend(["--volume".into(), way.said()]);
        }
        all.push("--workdir".into());
        all.push(self.room.cwd.clone().into());
        all
    }
}

const ON_WINDOWS: &str =
    "A container runs Linux programs, and cdeck starts none on Windows itself.";

#[derive(Debug, Clone, PartialEq, Eq)]
struct Mount {
    at: PathBuf,
    to: PathBuf,
    write: bool,
}

impl Mount {
    fn said(&self) -> OsString {
        let mut said = self.at.clone().into_os_string();
        said.push(":");
        said.push(&self.to);
        if !self.write {
            said.push(":ro");
        }
        said
    }
}

/// Where the program for containers is kept on a machine that is no Linux.
#[must_use]
pub fn linux_program(home: &Home) -> PathBuf {
    home.boxes()
        .join(concat!("cdeck-linux-", env!("CARGO_PKG_VERSION")))
}

/// Why a session cannot work in this folder in a container, if it cannot: what is in the folder
/// is in the container, and what podman would read as something else is refused.
#[must_use]
pub fn refusal(home: &Home, env: &Env, room: &Room) -> Option<String> {
    let (cwd, image) = (&room.root, &room.image);
    let is_plain = |text: &str| !text.is_empty() && !text.contains(char::is_whitespace);
    if !is_plain(image) || image.starts_with('-') {
        return Some(format!("{image:?} is no image's name."));
    }
    let places = Places::of(&room.cwd, home, env);
    let person = env.get("HOME").map(PathBuf::from);
    let shared = room.wants.mounts.iter().map(|one| &one.at);
    for folder in shared.chain([cwd]) {
        if person::holds_logins(folder, &places, person.as_deref()) {
            return Some(format!(
                "{} holds your logins, so it is not given to a container. Start in the project's folder.",
                folder.display()
            ));
        }
        if folder.to_string_lossy().contains(':') || !folder.is_absolute() {
            return Some(format!(
                "podman cannot take the folder {:?}.",
                folder.display().to_string()
            ));
        }
    }
    if home.root().to_string_lossy().contains(':') {
        return Some("podman cannot take a folder with a colon in its name.".to_owned());
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Scratch {
        _dir: tempfile::TempDir,
        person: PathBuf,
        home: Home,
        env: Env,
        room: Room,
    }

    fn scratch() -> Scratch {
        let dir = tempfile::tempdir().unwrap();
        let person = crate::model::spelling::real(dir.path()).unwrap();
        let root = person.join("work/shop");
        std::fs::create_dir_all(root.join(".git")).unwrap();
        std::fs::create_dir_all(root.join("api")).unwrap();
        std::fs::create_dir_all(person.join(".claude/skills")).unwrap();
        std::fs::write(person.join(".claude/.credentials.json"), "x").unwrap();
        let home = Home::at(person.join(".cdeck"));
        std::fs::create_dir_all(home.sessions()).unwrap();
        Scratch {
            env: Env::from_pairs([("HOME", person.to_str().unwrap())]),
            room: Room {
                cwd: root.join("api"),
                root,
                image: "tools".to_owned(),
                built: false,
                wants: wants::Wants::default(),
            },
            home,
            person,
            _dir: dir,
        }
    }

    impl Scratch {
        fn rig(&self) -> Rig<'_> {
            Rig {
                home: &self.home,
                room: &self.room,
                env: &self.env,
                vars: &[],
            }
        }
        fn words(&self, socket: Option<&Path>) -> Vec<String> {
            let id = SessionId::from("s1");
            let rig = self.rig();
            let folders = rig.folders(Some(&id), &|_| {}).unwrap();
            let person = self.person.to_string_lossy().into_owned();
            let all = rig.arguments(Some(&id), socket, &folders).into_iter();
            all.map(|word| word.into_string().unwrap().replace(&person, "~"))
                .collect()
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_container_gets_the_project_the_session_and_the_way_in() {
        let mut at = scratch();
        let words = at.words(Some(&at.home.socket()));
        let volumes: Vec<&str> = words
            .iter()
            .zip(words.iter().skip(1))
            .filter(|(option, _)| *option == "--volume")
            .map(|(_, volume)| volume.as_str())
            .filter(|volume| !volume.contains(":/usr/local/"))
            .collect();
        let slug = crate::harness::slug_of(&at.room.root.to_string_lossy());
        let own = format!("~/.cdeck/boxes/{slug}");
        let same = |at: &str| format!("{at}:{at}");
        assert_eq!(
            volumes,
            [
                format!("{own}/home:~"),
                format!("{own}/cdeck:~/.cdeck"),
                same("~/work/shop"),
                same(&format!("~/.claude/projects/{slug}")),
                same(&format!("~/.cdeck/projects/{slug}")),
                same("~/.cdeck/heavy.lock"),
                same("~/.cdeck/sessions/s1"),
                format!("{}:ro", same("~/.claude/skills")),
                format!("{}:ro", same("~/.cdeck/run")),
            ],
            "nothing else of the machine is in it"
        );
        assert!(words.iter().any(|word| word == "--network=none"));
        assert_eq!(words.last().unwrap(), "~/work/shop/api");
        let starts = words.iter().any(|word| word == "--entrypoint=");
        assert!(
            starts,
            "what the image starts by itself would take our command"
        );

        at.room.wants.network = true;
        at.room.wants.memory = Some("16g".to_owned());
        let words = at.words(Some(&at.home.socket()));
        assert!(!words.iter().any(|word| word == "--network=none"));
        assert!(words.iter().any(|word| word == "--memory=16g"));
    }

    /// On Windows a box is its Linux's, where this holds as on Linux.
    #[cfg(unix)]
    #[test]
    fn a_folder_with_logins_and_a_name_that_is_an_option_are_refused() {
        let at = scratch();
        let refused = |root: &Path, image: &str, shared: Option<&Path>| {
            let mut room = Room {
                root: root.to_owned(),
                image: image.to_owned(),
                ..at.room.clone()
            };
            room.wants.mounts.extend(shared.map(|at| wants::Shared {
                at: at.to_owned(),
                write: false,
            }));
            refusal(&at.home, &at.env, &room)
        };
        let work = &at.room.root;
        assert_eq!(refused(work, "localhost/tools:1", None), None);
        assert_eq!(refused(work, "tools", Some(Path::new("/opt"))), None);
        for folder in [
            &*at.person,
            Path::new("/"),
            at.home.root(),
            &at.home.sessions(),
        ] {
            assert!(
                refused(folder, "tools", None).is_some(),
                "{}",
                folder.display()
            );
            assert!(refused(work, "tools", Some(folder)).is_some());
        }
        for image in ["", "--privileged", "a b"] {
            assert!(refused(work, image, None).is_some(), "{image:?}");
        }
    }
}
