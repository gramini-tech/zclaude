//! Installing, starting, refreshing and removing the services (Node's
//! daemon.js `defineService` and os-service.js). Everything that touches
//! launchd or systemd goes through [`Run`], so tests drive a fake and never
//! load anything; nothing here is ever run against a real `dev.cdeck` job
//! outside an explicit `setup services`.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use crate::service::defs::{self, Def};
use crate::service::names::Place;
use crate::service::text;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Platform {
    Darwin,
    Linux,
    /// Windows: the Task Scheduler, a task per service that starts at this user's sign-in.
    /// Chosen over a Windows user service, which only an administrator can create (its template
    /// is a machine-wide service); a task registered for the account it runs as needs no
    /// elevation, and runs in that account's own session, where Claude Code's sessions are.
    Windows,
}

impl Platform {
    #[must_use]
    pub const fn current() -> Self {
        if cfg!(target_os = "macos") {
            Self::Darwin
        } else if cfg!(windows) {
            Self::Windows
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
        match crate::model::proc::run(Command::new(program).args(args), input, COMMAND_TIMEOUT) {
            Err(_) => Ran {
                stderr: format!("{program} could not be started"),
                ..Ran::default()
            },
            Ok(ran) if ran.timed_out => Ran {
                stderr: format!("{program} timed out"),
                ..Ran::default()
            },
            Ok(ran) => Ran {
                ok: ran.ok,
                code: ran.code,
                stdout: ran.stdout,
                stderr: ran.stderr,
            },
        }
    }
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

/// The service manager of this machine, for one cdeck home.
pub struct Manager<'a> {
    pub place: &'a Place,
    pub run: &'a dyn Run,
    pub platform: Platform,
    pub uid: u32,
    pub log_dir: PathBuf,
    /// The installed cdeck binary the services run.
    pub binary: PathBuf,
    /// The wait between launchd bootstrap retries.
    pub retry: Duration,
    /// The environment the services must run with ([`Place::pinned_env`]); empty for the
    /// account's own home.
    pub pin: Vec<(String, String)>,
}

/// What a service manager's failed call said: its stderr, else its stdout.
pub(crate) fn said(ran: &Ran) -> String {
    let text = if ran.stderr.trim().is_empty() {
        &ran.stdout
    } else {
        &ran.stderr
    };
    text.trim().to_owned()
}

/// launchd's answer while the job it is booting out is still going: exit 5, or its message.
fn still_going(ran: &Ran) -> bool {
    ran.code == Some(5) || ran.stderr.contains("5: Input/output error")
}

impl Manager<'_> {
    fn domain(&self) -> String {
        format!("gui/{}", self.uid)
    }

    /// The command a service runs: the installed binary, then its arguments. For a home with
    /// a pinned environment the binary is run through `env` (unix) or `cmd.exe` (Windows),
    /// which sets it first. On Windows all of it gets a console without a window: a task runs on
    /// the person's desktop, and whoever closed its window would end the service.
    #[must_use]
    pub fn command(&self, args: &[&str]) -> Vec<String> {
        let binary = self.binary.to_string_lossy().into_owned();
        let plain = || std::iter::once(binary.clone()).chain(args.iter().map(|a| (*a).to_owned()));
        if self.platform == Platform::Windows {
            let head = ["conhost.exe", "--headless"].map(str::to_owned);
            if self.pin.is_empty() {
                return head.into_iter().chain(plain()).collect();
            }
            // `&&` stands right after a value, or the value would end in a blank.
            let sets = self.pin.iter().fold(String::new(), |sets, (name, value)| {
                sets + "set " + name + "=" + &text::cmd_word(value) + "&& "
            });
            let words: Vec<String> = plain().map(|p| text::cmd_word(&p)).collect();
            // `cmd /s` takes off the outer quotes of the last argument and runs what is inside.
            let inner = format!("\"{sets}{}\"", words.join(" "));
            return head
                .into_iter()
                .chain(["cmd.exe", "/d", "/s", "/c"].map(str::to_owned))
                .chain(std::iter::once(inner))
                .collect();
        }
        if self.pin.is_empty() {
            return plain().collect();
        }
        std::iter::once("/usr/bin/env".to_owned())
            .chain(
                self.pin
                    .iter()
                    .map(|(name, value)| format!("{name}={value}")),
            )
            .chain(plain())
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

    pub(crate) fn schtasks(&self, args: &[&str]) -> Ran {
        self.run.run("schtasks", args, None)
    }

    /// Whether the Task Scheduler answers (`schtasks /query` lists tasks).
    pub(crate) fn has_tasks(&self) -> bool {
        self.platform == Platform::Windows && self.schtasks(&["/query", "/fo", "csv", "/nh"]).ok
    }

    /// The Task Scheduler task's name for a unit.
    pub(crate) fn task(&self, unit: &str) -> String {
        self.place.task(unit)
    }

    /// This account's SID, for the task's sign-in trigger (`whoami /user`); `None` when unknown.
    fn sid(&self) -> Option<String> {
        let ran = self
            .run
            .run("whoami", &["/user", "/fo", "csv", "/nh"], None);
        let sid = ran
            .stdout
            .split('"')
            .find(|part| part.starts_with("S-1-"))?;
        Some(sid.trim().to_owned())
    }

    /// Whether the Task Scheduler has the task; its answer, for the status.
    pub(crate) fn task_registered(&self, task: &str) -> Ran {
        self.schtasks(&["/query", "/tn", task, "/fo", "csv", "/nh"])
    }

    /// End a task's running instance and everything it started. `schtasks /end` ends only the
    /// process the task launched: with a pinned environment that is the `cmd.exe` wrapper, and
    /// the service itself is its child, which would go on holding its port with no task left to
    /// stop it. The service is found by its command line (this home's binary and the service's
    /// own arguments, which no other process of this home has) and ended with its tree.
    /// Whether the scheduler had an instance to end.
    pub(crate) fn end_task(&self, def: &Def, task: &str) -> bool {
        let ended = self.schtasks(&["/end", "/tn", task]).ok;
        let binary = self.binary.to_string_lossy().replace('\'', "''");
        let args = def.args.join(" ").replace('\'', "''");
        let script = format!(
            "Get-CimInstance Win32_Process | Where-Object {{ $_.ProcessId -ne $PID -and $_.CommandLine -and $_.CommandLine.Contains('{binary}') -and $_.CommandLine.Contains('{args}') }} | ForEach-Object {{ $_.ProcessId }}"
        );
        let found = self.run.run(
            "powershell",
            &["-NoProfile", "-NonInteractive", "-Command", &script],
            None,
        );
        for pid in found
            .stdout
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty() && l.bytes().all(|b| b.is_ascii_digit()))
        {
            let _ = self.run.run("taskkill", &["/T", "/F", "/PID", pid], None);
        }
        ended
    }

    /// Whether the task is running now: the third column of `schtasks /query /fo csv` says
    /// `Running` (in the system's language, so on another language this reads as not running).
    pub(crate) fn task_running(registered: &Ran) -> bool {
        registered.stdout.lines().any(|line| {
            line.trim_end()
                .trim_end_matches('"')
                .ends_with(",\"Running")
        })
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
            Platform::Windows => self.place.task_path(def.unit),
            Platform::Linux => self.place.unit_path(def.unit),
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
            Platform::Windows => text::service_task(def.description, &parts, self.sid().as_deref()),
            Platform::Linux => text::service_unit(def.description, &parts),
        }
    }

    /// The directory a launchd job's output goes to (owner only). launchd opens the job's log
    /// files before it runs the job and does not make their directory: without it the job
    /// never starts.
    pub(crate) fn make_log_dir(&self) -> std::io::Result<()> {
        std::fs::create_dir_all(&self.log_dir)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            std::fs::set_permissions(&self.log_dir, std::fs::Permissions::from_mode(0o700))?;
        }
        Ok(())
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
            Platform::Windows if self.has_tasks() => self.install_task(def, &path, &want),
            _ => Installed {
                installed: false,
                mechanism: "none",
                path: None,
                detail: Some(format!(
                    "no service manager here; run `cdeck {}` yourself",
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
        let result = self
            .make_log_dir()
            .and_then(|()| write_file(path, want))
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
            return made(true, self.linger(), true);
        }
        if let Err(error) = write_file(path, want) {
            return made(false, Some(error.to_string()), false);
        }
        let _ = self.systemctl(&["daemon-reload"]);
        let started = self.systemctl(&["enable", "--now", &unit]);
        let _ = self.systemctl(&["restart", &unit]);
        if started.ok {
            made(true, self.linger(), false)
        } else {
            made(false, Some(started.stderr), false)
        }
    }

    /// Without it systemd ends a person's services with their last session, and a machine that
    /// nobody sits at leaves the deck. What to do where it is refused.
    fn linger(&self) -> Option<String> {
        let ran = self.run.run("loginctl", &["enable-linger"], None);
        // It is refused outside a session, where it may be on already (`cdeck setup wsl` does that).
        let is_on = || {
            self.run
                .run(
                    "loginctl",
                    &["show-user", &self.uid.to_string(), "-p", "Linger"],
                    None,
                )
                .stdout
                .contains("Linger=yes")
        };
        (!ran.ok && !is_on()).then(|| {
            format!(
                "It ends when you sign out of this machine ({}). `sudo loginctl enable-linger $USER` keeps it running.",
                said(&ran)
            )
        })
    }

    /// Register the task from its definition file (replacing the one registered before) and
    /// start it. Idempotent: a registered task whose file is unchanged is left alone, so a
    /// reload never cuts what the daemon is streaming; a changed command is registered again,
    /// which ends the instance that ran the old one.
    fn install_task(&self, def: &Def, path: &Path, want: &str) -> Installed {
        let task = self.task(def.unit);
        let registered = self.task_registered(&task).ok;
        let made = |installed, detail, unchanged| Installed {
            installed,
            mechanism: "task scheduler",
            path: Some(path.to_owned()),
            detail,
            unchanged,
        };
        let current = std::fs::read_to_string(path).is_ok_and(|have| have == want);
        if registered && current {
            return made(true, None, true);
        }
        if let Err(error) = write_file(path, want) {
            return made(false, Some(error.to_string()), false);
        }
        if registered {
            // A changed command is registered again: the instance of the old one goes first.
            self.end_task(def, &task);
        }
        let definition = path.to_string_lossy().into_owned();
        let created = self.schtasks(&["/create", "/tn", &task, "/xml", definition.as_str(), "/f"]);
        if !created.ok {
            return made(false, Some(said(&created)), false);
        }
        let started = self.schtasks(&["/run", "/tn", &task]);
        made(started.ok, (!started.ok).then(|| said(&started)), false)
    }

    /// Stop and start the service if it is running, so it runs the code on disk now.
    /// Whether a running service was restarted (one that does not run under the manager
    /// answers false: `try-restart` on a loaded but inactive unit exits 0 without doing anything).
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
                self.running(def)
                    && self
                        .systemctl(&["try-restart", &self.place.unit(def.unit)])
                        .ok
            }
            Platform::Windows => {
                let task = self.task(def.unit);
                self.end_task(def, &task) && self.schtasks(&["/run", "/tn", &task]).ok
            }
        }
    }

    /// Whether the manager has the service running now: the daemon that answers may be one
    /// started by hand, which the manager does not know about.
    pub fn running(&self, def: &Def) -> bool {
        match self.platform {
            Platform::Darwin => {
                let label = self.place.label(def.label);
                let printed = self.print(&label);
                printed.ok && printed.stdout.contains("state = running")
            }
            Platform::Linux => {
                self.systemctl(&["is-active", &self.place.unit(def.unit)])
                    .ok
            }
            Platform::Windows => {
                let task = self.task(def.unit);
                let registered = self.task_registered(&task);
                registered.ok && Self::task_running(&registered)
            }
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
            Platform::Windows => self.schtasks(&["/run", "/tn", &self.task(def.unit)]).ok,
        }
    }

    /// Whether the service's file is on the machine, loaded or not.
    #[must_use]
    pub fn installed(&self, def: &Def) -> bool {
        self.path_of(def).is_file()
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
            Platform::Windows => {
                // The task may outlive its file; deleting it leaves the instance it started
                // running, so that is ended first.
                let task = self.task(def.unit);
                let registered = self.task_registered(&task).ok;
                if registered {
                    self.end_task(def, &task);
                    let _ = self.schtasks(&["/delete", "/tn", &task, "/f"]);
                }
                let _ = std::fs::remove_file(&path);
                return present || registered;
            }
            Platform::Linux => {}
        }
        present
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
            Platform::Windows if installed => {
                // The daemon says itself whether it runs; another service's state is the Task
                // Scheduler's (`schtasks` reports it in the system's language).
                let registered = self.task_registered(&self.task(def.unit));
                let running = if def == &defs::ROUTER {
                    crate::model::router_state::daemon_answers(&crate::model::paths::Home::at(
                        self.place.root(),
                    ))
                } else {
                    registered.ok && Self::task_running(&registered)
                };
                ("task scheduler", registered.ok, running)
            }
            Platform::Windows => ("task scheduler", false, false),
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
