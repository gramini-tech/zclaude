//! The write fence: a command, and every program it starts, can write only in the project, in
//! the folders the person declared, in temporary folders and in the caches of tools; and it
//! cannot read where logins are kept. The system itself refuses the rest, whatever program
//! tries. It prevents accidents: it is no locked box, and the network stays open.
//!
//! Windows has none: [`WINDOWS`] says why, and there the gate asks before each command.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};
use std::sync::Arc;
use std::time::Duration;

use serde::Deserialize as _;
use serde_json::Value;
use tokio::sync::SetOnce;

use super::boot::Places;
use super::boot::settings::Settings;
use super::gate::act::real;
use crate::model::env::Env;
use crate::model::paths::Home;
use crate::model::proc::{self, Ran};

#[cfg(target_os = "linux")]
mod landlock;
#[cfg(any(target_os = "macos", test))]
mod seatbelt;

/// Set within a fence, by us and by the write fence of `ai-rules`: a second one is not put up.
pub const MARK: &str = "AI_RULES_FENCED";
/// How long the person's own fence may take to say which folders it leaves open.
const LIMIT: Duration = Duration::from_secs(3);
/// What Claude Code keeps in its folder and hooks write to.
const STATE: [&str; 5] = [
    "projects",
    "plans",
    "hooks/state",
    "shell-snapshots",
    "session-env",
];
/// What tools keep for themselves, from the home folder.
const CACHES: [&str; 20] = [
    ".cache",
    ".npm",
    ".bun/install/cache",
    ".yarn",
    ".config/configstore",
    ".local/share/pnpm",
    ".local/share/uv",
    ".local/state",
    ".cargo/registry",
    ".cargo/git",
    ".cargo/.package-cache",
    ".cargo/.package-cache-mutate",
    ".cargo/.global-cache",
    "go/pkg",
    ".gradle",
    ".m2",
    ".ssh/known_hosts",
    "Library/Caches",
    "Library/pnpm",
    "Library/Developer/Xcode/DerivedData",
];

/// Variables by which the person says where a tool keeps what it can fetch or build again.
const NAMED_CACHES: [&str; 10] = [
    "XDG_CACHE_HOME",
    "UV_CACHE_DIR",
    "PIP_CACHE_DIR",
    "npm_config_cache",
    "YARN_CACHE_FOLDER",
    "GOCACHE",
    "GOMODCACHE",
    "CARGO_TARGET_DIR",
    "CCACHE_DIR",
    "SCCACHE_DIR",
];
/// Folders that a tool makes at its first run. Landlock opens only what is there already.
#[cfg(any(target_os = "linux", test))]
const FIRST_FOLDERS: [(&str, &str); 10] = [
    ("sh", ".cache"),
    ("npm", ".npm"),
    ("yarn", ".yarn"),
    ("pnpm", ".local/share/pnpm"),
    ("uv", ".local/share/uv"),
    ("cargo", ".cargo/registry"),
    ("cargo", ".cargo/git"),
    ("go", "go/pkg"),
    ("gradle", ".gradle"),
    ("mvn", ".m2"),
];
/// And files; cargo takes empty ones.
#[cfg(any(target_os = "linux", test))]
const FIRST_FILES: [(&str, &str); 3] = [
    ("cargo", ".cargo/.package-cache"),
    ("cargo", ".cargo/.package-cache-mutate"),
    ("cargo", ".cargo/.global-cache"),
];

/// Tried in December 2026 on Windows 11 with the one means that needs no administrator, a
/// write-restricted token: Windows lets only the person's own account write to the pipes that a
/// program makes for its children, and such a token cannot tell those from the person's files. Git
/// Bash then does not start, and Node cannot start anything. Admitting the account opens it all.
#[cfg_attr(not(windows), allow(dead_code))]
const WINDOWS: &str = "Windows has no write fence that bash and Node can run in";

/// Who refuses a write.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum How {
    /// macOS: `sandbox-exec`.
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    Seatbelt,
    /// Linux: this program puts it up around itself and becomes the command.
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    Own,
    /// The session is in a container, or within a fence already.
    Around,
    /// Nobody, for this reason.
    Missing(&'static str),
}

#[derive(Debug, Clone)]
pub struct Fence {
    how: How,
    /// This program.
    program: PathBuf,
    /// Declared by the project and the person: worth a word to the model.
    named: Vec<PathBuf>,
    /// Temporary folders and caches.
    quiet: Vec<PathBuf>,
    /// What the person's own fence leaves open, once it has said so.
    theirs: Arc<SetOnce<Vec<PathBuf>>>,
    /// Never read by a tool or a command.
    hidden: Vec<PathBuf>,
    /// Never written by a command, wherever it is.
    home: PathBuf,
    /// Inside the roots, and still not for this session to write.
    shut: Vec<PathBuf>,
}

impl Fence {
    /// One that lets everything through, for a session without a gate.
    #[cfg(test)]
    #[must_use]
    pub fn none() -> Self {
        Self {
            how: How::Around,
            program: PathBuf::new(),
            named: vec![PathBuf::from("/")],
            quiet: vec![],
            theirs: Arc::new(SetOnce::new_with(Some(vec![]))),
            hidden: vec![],
            home: PathBuf::from("/nowhere"),
            shut: vec![],
        }
    }

    /// Without the temporary folders, where tests live.
    #[cfg(test)]
    pub fn only_named(&mut self) {
        self.quiet.clear();
    }

    /// As on a machine that has none.
    #[cfg(test)]
    pub fn take_away(&mut self) {
        self.how = How::Missing(WINDOWS);
    }

    #[must_use]
    pub fn new(
        places: &Places,
        settings: &Settings,
        home: &Home,
        env: &Env,
        program: &Path,
        contained: bool,
    ) -> Self {
        let own = std::env::home_dir().unwrap_or_default();
        let user = |path: &str| match path.strip_prefix("~/") {
            Some(rest) => own.join(rest),
            None => places.root.join(path),
        };
        let mut named = vec![places.root.clone(), places.cwd.clone()];
        for key in [
            "/permissions/additionalDirectories",
            "/sandbox/filesystem/allowWrite",
        ] {
            // Claude Code writes a path from the root of the disk with two slashes there.
            let paths = settings.names(key).into_iter();
            named.extend(paths.map(|p| {
                user(
                    p.strip_prefix('/')
                        .filter(|p| p.starts_with('/'))
                        .unwrap_or(&p),
                )
            }));
        }
        let mut quiet: Vec<PathBuf> = temporary();
        quiet.extend(STATE.iter().map(|name| places.config.join(name)));
        quiet.extend(CACHES.iter().map(|name| own.join(name)));
        let kept = [own.as_path(), home.root()];
        quiet.extend(named_caches(env, &kept));
        let mut hidden = logins(home, places);
        let denied = settings.names("/sandbox/filesystem/denyRead").into_iter();
        hidden.extend(denied.map(|p| user(&p)));
        let whole = |mut paths: Vec<PathBuf>| {
            for path in &mut paths {
                *path = real(path);
            }
            paths.sort();
            paths.dedup();
            paths
        };
        let how = if contained || std::env::var_os(MARK).is_some() {
            How::Around
        } else {
            found()
        };
        #[cfg(target_os = "linux")]
        if how == How::Own {
            make_first(&own, env, &kept);
        }
        Self {
            how,
            program: program.to_owned(),
            named: whole(named),
            quiet: whole(quiet),
            theirs: ask_theirs(places, settings, env),
            hidden: whole(hidden).into_iter().filter(|p| p.exists()).collect(),
            home: real(home.root()),
            shut: vec![],
        }
    }

    /// Keep commands out of `path`, though it is inside a folder that they may write. Landlock can
    /// only open folders, so on Linux it is the gate alone that keeps them out.
    pub fn shut(&mut self, path: &Path) {
        self.shut.push(real(path));
    }

    /// Whether commands are held.
    #[must_use]
    pub fn holds(&self) -> bool {
        !matches!(self.how, How::Missing(_))
    }

    #[must_use]
    pub const fn missing(&self) -> Option<&'static str> {
        match self.how {
            How::Missing(why) => Some(why),
            _ => None,
        }
    }

    /// Until the person's own fence has said its folders, or will not. Whoever judges a path or puts
    /// the fence up waits for this first.
    pub async fn ready(&self) {
        let said = tokio::time::timeout(LIMIT, self.theirs.wait()).await;
        if said.is_err() {
            // Nobody waits for it a second time.
            let _ = self.theirs.set(vec![]);
        }
    }

    fn theirs(&self) -> &[PathBuf] {
        self.theirs.get().map_or(&[], Vec::as_slice)
    }

    /// The folders that commands may write in.
    pub fn roots(&self) -> impl Iterator<Item = &PathBuf> {
        let own = self.named.iter().chain(&self.quiet);
        own.chain(self.theirs())
    }

    /// The folders that the model is told of.
    #[must_use]
    pub fn named(&self) -> &[PathBuf] {
        &self.named
    }

    /// Whether `path`, with links resolved, may be written without asking.
    #[must_use]
    pub fn may_write(&self, path: &Path) -> bool {
        !path.starts_with(&self.home)
            && !self.shut.iter().any(|shut| path.starts_with(shut))
            && self.roots().any(|root| path.starts_with(root))
    }

    /// Whether `path` is one that nobody here reads.
    #[must_use]
    pub fn hides(&self, path: &Path) -> bool {
        self.hidden.iter().any(|h| path.starts_with(h))
    }

    /// The command line that runs `command` within the fence.
    #[must_use]
    pub fn around(&self, command: Vec<OsString>) -> Vec<OsString> {
        let mut all: Vec<OsString> = match self.how {
            How::Around | How::Missing(_) => return command,
            #[cfg(any(target_os = "macos", test))]
            How::Seatbelt => {
                let roots: Vec<&PathBuf> = self.roots().collect();
                vec![
                    seatbelt::PROGRAM.into(),
                    "-p".into(),
                    seatbelt::profile(&roots, &self.shut, &self.hidden, &self.home).into(),
                ]
            }
            #[cfg(not(any(target_os = "macos", test)))]
            How::Seatbelt => return command,
            How::Own => {
                let mut all: Vec<OsString> = vec![self.program.clone().into(), "fence".into()];
                for root in self.roots() {
                    all.extend(["--write".into(), root.clone().into()]);
                }
                for path in &self.hidden {
                    all.extend(["--hide".into(), path.clone().into()]);
                }
                all.push("--".into());
                all
            }
        };
        all.extend(command);
        all
    }

    /// Whether output looks like that of a program that ran into the fence.
    #[must_use]
    pub fn was_hit(&self, output: &str) -> bool {
        let says = if cfg!(target_os = "macos") {
            "Operation not permitted"
        } else {
            "ermission denied"
        };
        matches!(self.how, How::Seatbelt | How::Own) && output.contains(says)
    }
}

/// What this system has.
fn found() -> How {
    #[cfg(target_os = "macos")]
    return if Path::new(seatbelt::PROGRAM).exists() {
        How::Seatbelt
    } else {
        How::Missing("this macOS has no sandbox-exec")
    };
    #[cfg(target_os = "linux")]
    return if landlock::is_there() {
        How::Own
    } else {
        How::Missing("this kernel has no Landlock")
    };
    #[cfg(windows)]
    return How::Missing(WINDOWS);
    #[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
    return How::Missing("there is none for this system");
}

fn temporary() -> Vec<PathBuf> {
    let mut all = vec![std::env::temp_dir()];
    if cfg!(unix) {
        all.extend(["/tmp", "/var/tmp", "/dev"].map(PathBuf::from));
    }
    if cfg!(target_os = "macos") {
        all.push("/private/var/folders".into());
    }
    all
}

/// The caches that the person's variables name. One that would open all of a folder in `kept` is
/// not a cache.
fn named_caches(env: &Env, kept: &[&Path]) -> Vec<PathBuf> {
    let named = NAMED_CACHES.iter().filter_map(|name| env.get(name));
    let named = named.map(PathBuf::from).filter(|p| p.is_absolute());
    named
        .filter(|path| !kept.iter().any(|kept| real(kept).starts_with(real(path))))
        .collect()
}

/// Make what the tools of this machine would make at their first run, and could not within the
/// fence. What cannot be made is as it was: the tool says so.
#[cfg(any(target_os = "linux", test))]
fn make_first(own: &Path, env: &Env, kept: &[&Path]) {
    let is_missing = |tool: &str, path: &Path| !path.exists() && env.program(tool).is_some();
    let folders = FIRST_FOLDERS
        .iter()
        .map(|(tool, name)| (*tool, own.join(name)));
    let folders = folders.filter(|(tool, path)| is_missing(tool, path));
    for path in folders.map(|(_, path)| path).chain(named_caches(env, kept)) {
        let _ = std::fs::create_dir_all(path);
    }
    for (tool, name) in FIRST_FILES {
        let path = own.join(name);
        if is_missing(tool, &path) {
            let _ = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(path);
        }
    }
}

/// Where cdeck and Claude Code keep logins, and what opens the router.
fn logins(home: &Home, places: &Places) -> Vec<PathBuf> {
    let root = home.root();
    let mut all = vec![
        root.join("launch.env"),
        home.router_dir().join("token"),
        home.router_dir().join("state.json"),
        places.config.join(".credentials.json"),
    ];
    let profiles = std::fs::read_dir(root.join("profiles"));
    for entry in profiles.into_iter().flatten().flatten() {
        let folder = entry.path();
        for inner in [folder.join("home"), folder] {
            all.push(inner.join(".credentials.json"));
        }
    }
    all
}

/// The folders that the write fence of the person's `ai-rules` leaves open: one list, which that
/// file keeps. Asked beside everything else, since it is a program that has to start.
fn ask_theirs(places: &Places, settings: &Settings, env: &Env) -> Arc<SetOnce<Vec<PathBuf>>> {
    let prefix = settings
        .env()
        .into_iter()
        .find(|(name, _)| name == PREFIX)
        .map(|(_, value)| value)
        .or_else(|| env.get(PREFIX).map(str::to_owned));
    let near = places
        .config
        .join("claude-skills/ai-rules/hooks")
        .join(FILE);
    let script = prefix
        .map(PathBuf::from)
        .into_iter()
        .chain([near])
        .find(|p| p.file_name().is_some_and(|n| n == FILE) && p.is_file());
    let Some(script) = script else {
        return Arc::new(SetOnce::new_with(Some(vec![])));
    };
    let slot: Arc<SetOnce<Vec<PathBuf>>> = Arc::default();
    let (theirs, cwd) = (Arc::clone(&slot), places.cwd.clone());
    tokio::spawn(async move {
        let _ = theirs.set(roots_by(&script, &cwd).await);
    });
    slot
}

/// The folders that this script names.
async fn roots_by(script: &Path, cwd: &Path) -> Vec<PathBuf> {
    let mut command = Command::new(PYTHON);
    command.arg(script).arg("--roots").current_dir(cwd);
    roots_in(script, proc::awaited(command, None, LIMIT).await)
}

fn roots_in(script: &Path, ran: std::io::Result<Ran>) -> Vec<PathBuf> {
    let said = ran.ok().filter(|ran| ran.ok);
    let said = said.and_then(|ran| serde_json::from_str::<Value>(&ran.stdout).ok());
    let named = said.and_then(|said| Vec::<PathBuf>::deserialize(said.get("write")?).ok());
    let mut roots = named.unwrap_or_default();
    roots.retain(|root| root.is_absolute());
    if roots.is_empty() {
        tracing::warn!(script = %script.display(), "the write fence did not say its folders");
    }
    roots
}

/// Claude Code runs commands through the program that this names.
const PREFIX: &str = "CLAUDE_CODE_SHELL_PREFIX";
const FILE: &str = "write_fence.py";
const PYTHON: &str = if cfg!(windows) { "python" } else { "python3" };

/// `fence [--write <path>]... [--hide <path>]... -- <program> <argument>...`: become the program,
/// within the fence. Without a fence it does not run.
pub fn main(args: &[OsString]) -> ExitCode {
    use std::io::Write as _;
    let why = match enter(args) {
        Ok(code) => return code,
        Err(why) => why,
    };
    let _ = writeln!(std::io::stderr(), "cdeck fence: {why}");
    ExitCode::from(126)
}

fn enter(args: &[OsString]) -> Result<ExitCode, String> {
    let (mut write, mut hide) = (Vec::new(), Vec::new());
    let mut rest = args;
    let command = loop {
        match rest {
            [dashes, command @ ..] if dashes == "--" => break command,
            [flag, path, more @ ..] if flag == "--write" => {
                write.push(PathBuf::from(path));
                rest = more;
            }
            [flag, path, more @ ..] if flag == "--hide" => {
                hide.push(PathBuf::from(path));
                rest = more;
            }
            _ => return Err("usage: fence [--write <path>] [--hide <path>] -- <command>".into()),
        }
    };
    let (program, rest) = command.split_first().ok_or("no command")?;
    become_it(&write, &hide, program, rest)
}

#[cfg(target_os = "linux")]
fn become_it(
    write: &[PathBuf],
    hide: &[PathBuf],
    program: &OsString,
    args: &[OsString],
) -> Result<ExitCode, String> {
    use std::os::unix::process::CommandExt as _;
    landlock::enter(write, hide)?;
    let error = Command::new(program).args(args).exec();
    Err(format!("{}: {error}", program.to_string_lossy()))
}

#[cfg(not(target_os = "linux"))]
fn become_it(
    _: &[PathBuf],
    _: &[PathBuf],
    _: &OsString,
    _: &[OsString],
) -> Result<ExitCode, String> {
    Err("not on this system".to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::native::boot::testkit::scratch;
    use crate::native::tools::testkit::held;

    fn fence(at: &Places, home: &Home) -> Fence {
        let settings = Settings::read(at).unwrap();
        Fence::new(
            at,
            &settings,
            home,
            &Env::from_pairs([]),
            Path::new("/cdeck"),
            false,
        )
    }

    #[test]
    fn the_project_and_what_is_declared_are_open_and_logins_are_not() {
        let at = scratch("");
        let base = at.places.config.parent().unwrap().to_owned();
        let more = base.join("more");
        at.config(
            "settings.json",
            &serde_json::json!({"permissions": {"additionalDirectories": [more]}}).to_string(),
        );
        let home = Home::at(at.places.root.join("deck"));
        std::fs::create_dir_all(home.router_dir()).unwrap();
        std::fs::write(home.router_dir().join("token"), "x").unwrap();
        let mut fence = fence(&at.places, &home);
        // The scratch folder is within the temporary ones.
        fence.only_named();
        assert!(fence.may_write(&at.places.root.join("src/a.rs")));
        assert!(fence.may_write(&more.join("a")));
        assert!(!fence.may_write(&base.join("other")));
        assert!(!fence.may_write(&home.root().join("sessions/s/log.jsonl")));
        assert!(fence.hides(&real(&home.router_dir().join("token"))));
        assert!(!fence.hides(&at.places.root.join("a")));
    }

    #[test]
    fn the_folders_of_the_persons_own_fence_are_open_too() {
        let there = |path| PathBuf::from(crate::model::spelling::whole(path));
        let at = scratch("");
        at.config(
            "claude-skills/ai-rules/hooks/write_fence.py",
            &format!("import json, sys\nprint(json.dumps({{'write': ['{}', 'relative']}}) if sys.argv[1:] == ['--roots'] else '')\n", crate::model::spelling::worded(&there("/data/kept"))),
        );
        let fence = held(async {
            let fence = fence(&at.places, &Home::at(at.places.root.join("deck")));
            fence.ready().await;
            fence
        });
        assert!(fence.may_write(&there("/data/kept/a")));
        assert!(!fence.may_write(&there("/data/other")));
    }

    #[test]
    fn a_cache_that_the_environment_names_is_open_and_a_whole_home_is_not() {
        let at = scratch("");
        let base = at.places.config.parent().unwrap().to_owned();
        let named = |value: &Path| {
            let env = Env::from_pairs([("UV_CACHE_DIR", value.to_str().unwrap())]);
            named_caches(&env, &[&base.join("me"), &base.join("deck")])
        };
        assert_eq!(named(&base.join("cache")), [base.join("cache")]);
        assert_eq!(named(&base.join("me/cache")), [base.join("me/cache")]);
        for wrong in [&base, &base.join("me"), Path::new("cache")] {
            assert_eq!(named(wrong), Vec::<PathBuf>::new(), "{}", wrong.display());
        }
    }

    /// Landlock opens only what is there: `npm` could not make its folder on a new machine.
    #[cfg(unix)]
    #[test]
    fn what_a_tool_makes_at_its_first_run_is_there_before() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = tempfile::tempdir().unwrap();
        let (own, bin) = (dir.path().join("me"), dir.path().join("bin"));
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::create_dir_all(own.join(".cargo/bin")).unwrap();
        for tool in ["npm", "cargo"] {
            std::fs::write(bin.join(tool), "").unwrap();
            let may = std::fs::Permissions::from_mode(0o755);
            std::fs::set_permissions(bin.join(tool), may).unwrap();
        }
        std::fs::write(own.join(".cargo/.global-cache"), "kept").unwrap();
        let uv = dir.path().join("uv");
        let env = Env::from_pairs([
            ("PATH", bin.to_str().unwrap()),
            ("UV_CACHE_DIR", uv.to_str().unwrap()),
        ]);
        make_first(&own, &env, &[&own]);
        assert!(own.join(".npm").is_dir() && uv.is_dir());
        assert!(own.join(".cargo/registry").is_dir());
        assert!(own.join(".cargo/.package-cache").is_file());
        let kept = std::fs::read_to_string(own.join(".cargo/.global-cache"));
        assert_eq!(kept.unwrap(), "kept");
        assert!(!own.join("go").exists(), "no tool of this machine");
    }

    /// The system itself, where this test does not run within a fence already.
    #[cfg(target_os = "macos")]
    #[test]
    fn the_system_refuses_what_is_outside_whatever_writes_it() {
        if std::env::var_os(MARK).is_some() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let base = crate::model::spelling::real(dir.path()).unwrap();
        let (inside, outside, home) = (base.join("in"), base.join("out"), base.join("deck"));
        for folder in [&inside, &outside, &home] {
            std::fs::create_dir_all(folder).unwrap();
        }
        std::fs::write(outside.join("kept"), "kept").unwrap();
        std::fs::write(home.join("token"), "secret").unwrap();
        std::os::unix::fs::symlink(&outside, inside.join("link")).unwrap();
        let fence = Fence {
            how: How::Seatbelt,
            program: PathBuf::new(),
            named: vec![inside.clone(), home.clone()],
            quiet: vec!["/dev".into()],
            theirs: Arc::new(SetOnce::new_with(Some(vec![]))),
            hidden: vec![home.join("token")],
            home,
            shut: vec![inside.join("shut")],
        };
        for (script, may) in [
            ("echo x > in/a", true),
            ("mkdir in/shut", false),
            ("echo x > /dev/null", true),
            ("cat out/kept", true),
            ("ps ax", true),
            ("echo x > out/a", false),
            ("sh -c 'sh -c \"echo x > out/b\"'", false),
            ("echo x > in/link/c", false),
            ("rm -f out/kept", false),
            ("mv out/kept in/kept", false),
            ("cat deck/token", false),
            ("cp deck/token in/t", false),
            ("echo x > deck/log", false),
        ] {
            let line = fence.around(["sh", "-c", script].map(OsString::from).to_vec());
            let (program, args) = line.split_first().unwrap();
            let ran = Command::new(program)
                .args(args)
                .current_dir(&base)
                .output()
                .unwrap();
            assert_eq!(ran.status.success(), may, "{script}: {ran:?}");
        }
        assert_eq!(std::fs::read_dir(&outside).unwrap().count(), 1);
    }
}
