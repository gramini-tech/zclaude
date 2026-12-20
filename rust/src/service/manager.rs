//! Installing, starting, refreshing and removing the services (Node's
//! daemon.js `defineService` and os-service.js). Everything that touches
//! launchd or systemd goes through [`Run`], so tests drive a fake and never
//! load anything; nothing here is ever run against a real `com.zclaude` job
//! outside an explicit `setup services`.

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use crate::service::defs::Def;
use crate::service::names::Place;
use crate::service::text;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Platform {
    Darwin,
    Linux,
    /// No service manager zclaude drives (Windows).
    Other,
}

impl Platform {
    #[must_use]
    pub const fn current() -> Self {
        if cfg!(target_os = "macos") {
            Self::Darwin
        } else if cfg!(windows) {
            Self::Other
        } else {
            Self::Linux
        }
    }
}

/// What one command said; a service manager's answer is data, never an error.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Ran {
    pub ok: bool,
    pub code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
}

/// Runs a command; injectable so tests never reach launchd or systemd.
pub trait Run {
    fn run(&self, program: &str, args: &[&str], input: Option<&str>) -> Ran;
}

const COMMAND_TIMEOUT: Duration = Duration::from_secs(15);

/// The real one: the command from `PATH`, a 15 s limit.
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemRun;

impl Run for SystemRun {
    fn run(&self, program: &str, args: &[&str], input: Option<&str>) -> Ran {
        let failed = |why: String| Ran {
            stderr: why,
            ..Ran::default()
        };
        let Ok(mut child) = Command::new(program)
            .args(args)
            .stdin(if input.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
        else {
            return failed(format!("{program} could not be started"));
        };
        if let (Some(text), Some(mut stdin)) = (input, child.stdin.take()) {
            let _ = stdin.write_all(text.as_bytes());
        }
        let out = drain(child.stdout.take());
        let err = drain(child.stderr.take());
        let started = Instant::now();
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break status,
                Ok(None) if started.elapsed() < COMMAND_TIMEOUT => {
                    std::thread::sleep(Duration::from_millis(20));
                }
                _ => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return failed(format!("{program} timed out"));
                }
            }
        };
        Ran {
            ok: status.success(),
            code: status.code(),
            stdout: out.join().unwrap_or_default(),
            stderr: err.join().unwrap_or_default(),
        }
    }
}

fn drain(pipe: Option<impl std::io::Read + Send + 'static>) -> std::thread::JoinHandle<String> {
    std::thread::spawn(move || {
        let mut text = String::new();
        if let Some(mut pipe) = pipe {
            let _ = pipe.read_to_string(&mut text);
        }
        text
    })
}

/// How an install ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Installed {
    pub installed: bool,
    pub mechanism: &'static str,
    pub path: Option<PathBuf>,
    pub detail: Option<String>,
    /// Already loaded with this very file: left running.
    pub unchanged: bool,
}

/// What a refresh (after an install or update) did to one service.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refresh {
    /// Not on this machine; a refresh never installs.
    Absent,
    Current,
    Restarted,
    Rewritten,
    Failed,
}

/// One service as it stands on the machine.
#[allow(clippy::struct_excessive_bools)] // independent facts about one service
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Status {
    pub name: &'static str,
    pub label: String,
    pub mechanism: &'static str,
    /// Its file is on the machine, loaded or not.
    pub installed: bool,
    /// The manager has it loaded.
    pub loaded: bool,
    pub running: bool,
    /// The file is what this installation would write now.
    pub current: bool,
    pub path: Option<PathBuf>,
}

/// The service manager of this machine, for one zclaude home.
pub struct Manager<'a> {
    pub place: &'a Place,
    pub run: &'a dyn Run,
    pub platform: Platform,
    pub uid: u32,
    pub log_dir: PathBuf,
    /// The installed zclaude binary the services run.
    pub binary: PathBuf,
    /// The wait between launchd bootstrap retries.
    pub retry: Duration,
}

/// launchd's answer while the job it is booting out is still going: exit 5, or its message.
fn still_going(ran: &Ran) -> bool {
    ran.code == Some(5) || ran.stderr.contains("5: Input/output error")
}

impl Manager<'_> {
    fn domain(&self) -> String {
        format!("gui/{}", self.uid)
    }

    /// The command a service runs: the installed binary, then its arguments.
    #[must_use]
    pub fn command(&self, args: &[&str]) -> Vec<String> {
        std::iter::once(self.binary.to_string_lossy().into_owned())
            .chain(args.iter().map(|a| (*a).to_owned()))
            .collect()
    }

    pub(crate) fn launchctl(&self, args: &[&str]) -> Ran {
        self.run.run("launchctl", args, None)
    }

    pub(crate) fn systemctl(&self, args: &[&str]) -> Ran {
        let mut all = vec!["--user"];
        all.extend_from_slice(args);
        self.run.run("systemctl", &all, None)
    }

    pub(crate) fn has_systemd(&self) -> bool {
        self.platform == Platform::Linux && self.systemctl(&["--version"]).ok
    }

    pub(crate) fn print(&self, label: &str) -> Ran {
        self.launchctl(&["print", &format!("{}/{label}", self.domain())])
    }

    /// Load a `LaunchAgent`, replacing whatever was loaded under its label: a
    /// changed plist is only read on a fresh bootstrap. bootout returns before
    /// launchd has finished, and a bootstrap in that window is refused with
    /// error 5, which is tried again for a few seconds (19 Dec 2026: this left
    /// the router down after a restart); any other refusal is final.
    pub(crate) fn load_agent(&self, label: &str, path: &Path) -> Result<(), String> {
        let _ = self.launchctl(&["bootout", &format!("{}/{label}", self.domain())]);
        let path = path.to_string_lossy();
        let domain = self.domain();
        let mut loaded = self.launchctl(&["bootstrap", &domain, &path]);
        for _ in 1..20 {
            if loaded.ok || !still_going(&loaded) {
                break;
            }
            std::thread::sleep(self.retry);
            loaded = self.launchctl(&["bootstrap", &domain, &path]);
        }
        if loaded.ok {
            Ok(())
        } else {
            Err(loaded.stderr)
        }
    }

    pub(crate) fn unload_agent(&self, label: &str) {
        let _ = self.launchctl(&["bootout", &format!("{}/{label}", self.domain())]);
    }

    fn path_of(&self, def: &Def) -> PathBuf {
        match self.platform {
            Platform::Darwin => self.place.agent_path(def.label),
            _ => self.place.unit_path(def.unit),
        }
    }

    /// The file text this installation would write for `def`.
    #[must_use]
    pub fn want(&self, def: &Def) -> String {
        let parts = self.command(def.args);
        match self.platform {
            Platform::Darwin => text::service_plist(
                &self.place.label(def.label),
                &parts,
                &self.log_dir.join(def.log_name).to_string_lossy(),
            ),
            _ => text::service_unit(def.description, &parts),
        }
    }

    /// Install the service and start it. Idempotent: a loaded service whose
    /// file is unchanged is left running (a reload restarts it, which for the
    /// daemon cuts every reply it streams); one that exited cleanly is
    /// started, since nothing else brings it back; a changed command is
    /// rewritten and reloaded.
    pub fn install(&self, def: &Def) -> Installed {
        let want = self.want(def);
        let path = self.path_of(def);
        match self.platform {
            Platform::Darwin => self.install_launchd(def, &path, &want),
            Platform::Linux if self.has_systemd() => self.install_systemd(def, &path, &want),
            _ => Installed {
                installed: false,
                mechanism: "none",
                path: None,
                detail: Some(format!(
                    "no service manager here; run `zclaude {}` yourself",
                    def.args.join(" ")
                )),
                unchanged: false,
            },
        }
    }

    fn install_launchd(&self, def: &Def, path: &Path, want: &str) -> Installed {
        let label = self.place.label(def.label);
        let status = self.print(&label);
        let held = |detail| Installed {
            installed: true,
            mechanism: "launchd",
            path: Some(path.to_owned()),
            detail,
            unchanged: true,
        };
        if status.ok && std::fs::read_to_string(path).is_ok_and(|have| have == want) {
            // Loaded, but it may have exited 0 and stayed down: start it without a reload.
            if status.stdout.contains("state = not running") {
                self.start(def);
            }
            return held(None);
        }
        let result = write_file(path, want)
            .map_err(|e| e.to_string())
            .and_then(|()| self.load_agent(&label, path));
        tracing::info!(%label, ok = result.is_ok(), "service loaded");
        Installed {
            installed: result.is_ok(),
            mechanism: "launchd",
            path: Some(path.to_owned()),
            detail: result.err(),
            unchanged: false,
        }
    }

    fn install_systemd(&self, def: &Def, path: &Path, want: &str) -> Installed {
        let unit = self.place.unit(def.unit);
        let active = self.systemctl(&["is-active", &unit]).ok;
        let made = |installed, detail, unchanged| Installed {
            installed,
            mechanism: "systemd",
            path: Some(path.to_owned()),
            detail,
            unchanged,
        };
        if active && std::fs::read_to_string(path).is_ok_and(|have| have == want) {
            return made(true, None, true);
        }
        if let Err(error) = write_file(path, want) {
            return made(false, Some(error.to_string()), false);
        }
        let _ = self.systemctl(&["daemon-reload"]);
        let started = self.systemctl(&["enable", "--now", &unit]);
        let _ = self.systemctl(&["restart", &unit]);
        made(started.ok, (!started.ok).then_some(started.stderr), false)
    }

    /// Stop and start the service if it is running, so it runs the code on disk now.
    /// Whether a running service was restarted.
    pub fn restart(&self, def: &Def) -> bool {
        match self.platform {
            Platform::Darwin => {
                let label = self.place.label(def.label);
                let status = self.print(&label);
                status.ok
                    && status.stdout.contains("state = running")
                    && self
                        .launchctl(&["kickstart", "-k", &format!("{}/{label}", self.domain())])
                        .ok
            }
            Platform::Linux => {
                self.systemctl(&["try-restart", &self.place.unit(def.unit)])
                    .ok
            }
            Platform::Other => false,
        }
    }

    /// Start the installed service again after it exited cleanly.
    pub fn start(&self, def: &Def) -> bool {
        match self.platform {
            Platform::Darwin => {
                let label = self.place.label(def.label);
                self.launchctl(&["kickstart", &format!("{}/{label}", self.domain())])
                    .ok
            }
            Platform::Linux => self.systemctl(&["start", &self.place.unit(def.unit)]).ok,
            Platform::Other => false,
        }
    }

    /// Whether the service's file is on the machine, loaded or not.
    #[must_use]
    pub fn installed(&self, def: &Def) -> bool {
        self.platform != Platform::Other && self.path_of(def).is_file()
    }

    /// Take the service out entirely; whether there was one.
    pub fn uninstall(&self, def: &Def) -> bool {
        let path = self.path_of(def);
        let present = path.is_file();
        match self.platform {
            Platform::Darwin => {
                self.unload_agent(&self.place.label(def.label));
                let _ = std::fs::remove_file(&path);
                return present;
            }
            Platform::Linux if present => {
                let _ = self.systemctl(&["disable", "--now", &self.place.unit(def.unit)]);
                let _ = std::fs::remove_file(&path);
                let _ = self.systemctl(&["daemon-reload"]);
            }
            _ => {}
        }
        present
    }

    /// After an install or update: rewrite the service's file if it is on the
    /// machine and no longer what this installation would write (an older
    /// binary path), and reload it. A service not installed stays so, and one
    /// whose file is current is left as it is: a refresh never starts what was down.
    pub fn refresh(&self, def: &Def) -> (Refresh, Option<String>) {
        if !self.installed(def) {
            return (Refresh::Absent, None);
        }
        if std::fs::read_to_string(self.path_of(def)).is_ok_and(|have| have == self.want(def)) {
            if def.restart_on_update {
                self.restart(def);
                return (Refresh::Restarted, None);
            }
            return (Refresh::Current, None);
        }
        let result = self.install(def);
        if result.installed {
            (Refresh::Rewritten, None)
        } else {
            (Refresh::Failed, result.detail)
        }
    }

    /// The service as it stands.
    #[must_use]
    pub fn status(&self, def: &Def) -> Status {
        let path = self.path_of(def);
        let installed = self.installed(def);
        let current =
            installed && std::fs::read_to_string(&path).is_ok_and(|have| have == self.want(def));
        let (mechanism, loaded, running) = match self.platform {
            Platform::Darwin => {
                let printed = self.print(&self.place.label(def.label));
                (
                    "launchd",
                    printed.ok,
                    printed.ok && printed.stdout.contains("state = running"),
                )
            }
            Platform::Linux if installed => {
                let unit = self.place.unit(def.unit);
                (
                    "systemd",
                    self.systemctl(&["is-enabled", &unit]).ok,
                    self.systemctl(&["is-active", &unit]).ok,
                )
            }
            Platform::Linux => ("systemd", false, false),
            Platform::Other => ("none", false, false),
        };
        Status {
            name: def.name,
            label: match self.platform {
                Platform::Darwin => self.place.label(def.label),
                _ => self.place.unit(def.unit),
            },
            mechanism,
            installed,
            loaded,
            running,
            current,
            path: installed.then_some(path),
        }
    }
}

/// Write a service file (mode 0644, as Node's `writeFile`), making its directory.
pub(crate) fn write_file(path: &Path, text: &str) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(path, text)
}

#[cfg(test)]
pub(crate) mod fake {
    use std::cell::RefCell;

    use super::{Ran, Run};

    /// A scripted service manager: answers by the latest rule whose words all appear in the
    /// call (a rule with several answers gives them in turn, the last repeating), and records every call.
    #[derive(Default)]
    pub struct Fake {
        calls: RefCell<Vec<String>>,
        rules: RefCell<Vec<(Vec<String>, Vec<Ran>)>>,
    }

    impl Fake {
        pub fn answer(&self, words: &[&str], ran: Ran) {
            self.script(words, vec![ran]);
        }

        pub fn script(&self, words: &[&str], answers: Vec<Ran>) {
            self.rules
                .borrow_mut()
                .push((words.iter().map(|w| (*w).to_owned()).collect(), answers));
        }

        pub fn ok(stdout: &str) -> Ran {
            Ran {
                ok: true,
                code: Some(0),
                stdout: stdout.into(),
                stderr: String::new(),
            }
        }

        pub fn failed(code: i32, stderr: &str) -> Ran {
            Ran {
                ok: false,
                code: Some(code),
                stdout: String::new(),
                stderr: stderr.into(),
            }
        }

        pub fn log(&self) -> Vec<String> {
            self.calls.borrow().clone()
        }
    }

    impl Run for Fake {
        fn run(&self, program: &str, args: &[&str], input: Option<&str>) -> Ran {
            let line = format!(
                "{program} {}{}",
                args.join(" "),
                input.map_or(String::new(), |i| format!(" <<{i}"))
            );
            self.calls.borrow_mut().push(line.clone());
            let mut rules = self.rules.borrow_mut();
            let Some((_, answers)) = rules
                .iter_mut()
                .rev()
                .find(|(words, _)| words.iter().all(|w| line.contains(w.as_str())))
            else {
                return Self::ok("");
            };
            if answers.len() > 1 {
                answers.remove(0)
            } else {
                answers.first().cloned().unwrap_or_default()
            }
        }
    }
}
