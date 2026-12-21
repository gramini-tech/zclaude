//! Asking the system to run the renewal on a timer (Node's renew/schedule.js):
//! a `LaunchAgent` on macOS (it runs in the logged-in session, the one that
//! reads the Keychain without a prompt), a systemd user timer on Linux with a
//! marked crontab line where systemd is not in charge, and a Task Scheduler task
//! every few hours on Windows (the command to run by hand where the Task Scheduler
//! does not answer). Everything written is removable by name.

use std::path::PathBuf;
use std::time::SystemTime;

use crate::service::defs::{
    RENEW_ARGS, RENEW_INTERVAL_SECS, RENEW_LABEL, RENEW_SERVICE, RENEW_TIMER,
};
use crate::service::manager::{Manager, Platform, said, write_file};
use crate::service::text;

/// How an install ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Scheduled {
    pub installed: bool,
    pub mechanism: &'static str,
    pub path: Option<PathBuf>,
    pub detail: Option<String>,
    /// Windows: the command to schedule by hand.
    pub manual: Option<String>,
}

/// The schedule as it stands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScheduleStatus {
    pub installed: bool,
    pub mechanism: &'static str,
    pub path: Option<PathBuf>,
    pub loaded: Option<bool>,
    /// The file runs the command this installation would write.
    pub current: bool,
    /// When the schedule file was last written, ISO: how long a job that never ran has waited.
    pub since: Option<String>,
}

fn written_at(path: &std::path::Path) -> Option<String> {
    let modified = std::fs::metadata(path).ok()?.modified().ok()?;
    let ms = modified
        .duration_since(SystemTime::UNIX_EPOCH)
        .ok()?
        .as_millis();
    #[allow(clippy::cast_precision_loss)]
    Some(crate::model::time::iso_js(ms as f64))
}

impl Manager<'_> {
    fn renew_command(&self) -> Vec<String> {
        self.command(&RENEW_ARGS)
    }

    fn renew_log(&self) -> String {
        self.log_dir
            .join("renew.log")
            .to_string_lossy()
            .into_owned()
    }

    fn renew_plist(&self) -> String {
        text::renew_plist(
            &self.place.label(RENEW_LABEL),
            &self.renew_command(),
            RENEW_INTERVAL_SECS,
            Some(&self.renew_log()),
        )
    }

    fn renew_unit_paths(&self) -> (PathBuf, PathBuf) {
        (
            self.place.unit_path(RENEW_SERVICE),
            self.place.unit_path(RENEW_TIMER),
        )
    }

    fn cron_lines(&self) -> Option<Vec<String>> {
        let ran = self.run.run("crontab", &["-l"], None);
        ran.ok
            .then(|| ran.stdout.lines().map(str::to_owned).collect())
    }

    fn is_ours(&self, line: &str) -> bool {
        line.trim_end().ends_with(&self.place.cron_marker())
    }

    /// Ask the system to run the renewal every few hours.
    pub fn install_renewal(&self) -> Scheduled {
        let command = self.renew_command();
        match self.platform {
            Platform::Darwin => {
                let path = self.place.agent_path(RENEW_LABEL);
                let result = self
                    .make_log_dir()
                    .and_then(|()| write_file(&path, &self.renew_plist()))
                    .map_err(|e| e.to_string())
                    .and_then(|()| self.load_agent(&self.place.label(RENEW_LABEL), &path));
                Scheduled {
                    installed: result.is_ok(),
                    mechanism: "launchd",
                    path: Some(path),
                    detail: result.err(),
                    manual: None,
                }
            }
            Platform::Windows if self.has_tasks() => self.install_task_schedule(&command),
            Platform::Windows => Scheduled {
                installed: false,
                mechanism: "task scheduler",
                path: None,
                detail: None,
                manual: Some(format!(
                    "schtasks /create /tn \"zclaude renew\" /tr \"{}\" /sc hourly /mo {}",
                    command
                        .iter()
                        .map(|p| if p.contains(char::is_whitespace) {
                            format!("\\\"{p}\\\"")
                        } else {
                            p.clone()
                        })
                        .collect::<Vec<_>>()
                        .join(" "),
                    RENEW_INTERVAL_SECS / 3600
                )),
            },
            Platform::Linux if self.has_systemd() => self.install_timer(&command),
            Platform::Linux => self.install_cron(&command),
        }
    }

    fn install_timer(&self, command: &[String]) -> Scheduled {
        let (service_path, timer_path) = self.renew_unit_paths();
        let (service, timer) = text::renew_units(command, RENEW_INTERVAL_SECS);
        let written =
            write_file(&service_path, &service).and_then(|()| write_file(&timer_path, &timer));
        let made = |installed, detail| Scheduled {
            installed,
            mechanism: "systemd",
            path: Some(timer_path.clone()),
            detail,
            manual: None,
        };
        if let Err(error) = written {
            return made(false, Some(error.to_string()));
        }
        let _ = self.systemctl(&["daemon-reload"]);
        let enabled = self.systemctl(&["enable", "--now", &self.place.unit(RENEW_TIMER)]);
        made(enabled.ok, (!enabled.ok).then_some(enabled.stderr))
    }

    /// `schtasks /create /sc hourly /mo N`: one task, run in this user's session, however
    /// long since the last one was missed.
    fn install_task_schedule(&self, command: &[String]) -> Scheduled {
        let task = self.task(RENEW_TIMER);
        let line = command
            .iter()
            .map(|p| text::windows_arg(p))
            .collect::<Vec<_>>()
            .join(" ");
        let created = self.schtasks(&[
            "/create",
            "/tn",
            task.as_str(),
            "/tr",
            line.as_str(),
            "/sc",
            "hourly",
            "/mo",
            &((RENEW_INTERVAL_SECS / 3600).to_string()),
        ]);
        Scheduled {
            installed: created.ok,
            mechanism: "task scheduler",
            path: None,
            detail: (!created.ok).then(|| said(&created)),
            manual: None,
        }
    }

    fn install_cron(&self, command: &[String]) -> Scheduled {
        let mut lines: Vec<String> = self
            .cron_lines()
            .unwrap_or_default()
            .into_iter()
            .filter(|l| !self.is_ours(l) && !l.is_empty())
            .collect();
        lines.push(text::cron_line(
            command,
            RENEW_INTERVAL_SECS,
            &self.place.cron_marker(),
        ));
        let written = self
            .run
            .run("crontab", &["-"], Some(&format!("{}\n", lines.join("\n"))));
        Scheduled {
            installed: written.ok,
            mechanism: "cron",
            path: None,
            detail: (!written.ok).then_some(written.stderr),
            manual: None,
        }
    }

    /// Remove whatever was installed; what was removed, by name. Safe when nothing was.
    pub fn remove_renewal(&self) -> Vec<String> {
        let mut removed = Vec::new();
        match self.platform {
            Platform::Darwin => {
                let path = self.place.agent_path(RENEW_LABEL);
                if path.is_file() {
                    self.unload_agent(&self.place.label(RENEW_LABEL));
                    let _ = std::fs::remove_file(&path);
                    removed.push(path.to_string_lossy().into_owned());
                }
            }
            Platform::Linux => {
                let (service, timer) = self.renew_unit_paths();
                if timer.is_file() {
                    let _ = self.systemctl(&["disable", "--now", &self.place.unit(RENEW_TIMER)]);
                    let _ = std::fs::remove_file(&timer);
                    let _ = std::fs::remove_file(&service);
                    let _ = self.systemctl(&["daemon-reload"]);
                    removed.push(timer.to_string_lossy().into_owned());
                }
                if let Some(lines) = self
                    .cron_lines()
                    .filter(|l| l.iter().any(|x| self.is_ours(x)))
                {
                    let kept: Vec<String> = lines
                        .into_iter()
                        .filter(|l| !l.is_empty() && !self.is_ours(l))
                        .collect();
                    let body = if kept.is_empty() {
                        String::new()
                    } else {
                        format!("{}\n", kept.join("\n"))
                    };
                    let _ = self.run.run("crontab", &["-"], Some(&body));
                    removed.push("crontab line".to_owned());
                }
            }
            Platform::Windows => {
                let task = self.task(RENEW_TIMER);
                if self.task_registered(&task).ok {
                    let _ = self.schtasks(&["/end", "/tn", &task]);
                    let _ = self.schtasks(&["/delete", "/tn", &task, "/f"]);
                    removed.push(task);
                }
            }
        }
        removed
    }

    /// Whether a schedule is in place, and where it lives.
    #[must_use]
    pub fn renewal_status(&self) -> ScheduleStatus {
        let absent = |mechanism| ScheduleStatus {
            installed: false,
            mechanism,
            path: None,
            loaded: None,
            current: false,
            since: None,
        };
        match self.platform {
            Platform::Darwin => {
                let path = self.place.agent_path(RENEW_LABEL);
                let Ok(plist) = std::fs::read_to_string(&path) else {
                    return absent("launchd");
                };
                let listed = self.launchctl(&["list", &self.place.label(RENEW_LABEL)]);
                ScheduleStatus {
                    installed: true,
                    mechanism: "launchd",
                    loaded: Some(listed.ok),
                    current: plist == self.renew_plist(),
                    since: written_at(&path),
                    path: Some(path),
                }
            }
            Platform::Windows => {
                let task = self.task(RENEW_TIMER);
                let registered = self.task_registered(&task);
                if !registered.ok {
                    return absent("task scheduler");
                }
                ScheduleStatus {
                    installed: true,
                    mechanism: "task scheduler",
                    path: None,
                    loaded: Some(true),
                    // The stored definition is compared by the program it runs: `schtasks`
                    // rewrites its own XML, so the text is not zclaude's to compare.
                    current: self
                        .schtasks(&["/query", "/xml", "/tn", &task])
                        .stdout
                        .contains(&self.binary.to_string_lossy().to_string()),
                    since: None,
                }
            }
            Platform::Linux => {
                let (service_path, timer_path) = self.renew_unit_paths();
                if let Ok(timer) = std::fs::read_to_string(&timer_path) {
                    let (want_service, want_timer) =
                        text::renew_units(&self.renew_command(), RENEW_INTERVAL_SECS);
                    let service = std::fs::read_to_string(&service_path).unwrap_or_default();
                    return ScheduleStatus {
                        installed: true,
                        mechanism: "systemd",
                        loaded: Some(
                            self.systemctl(&["is-enabled", &self.place.unit(RENEW_TIMER)])
                                .ok,
                        ),
                        current: timer == want_timer && service == want_service,
                        since: written_at(&timer_path),
                        path: Some(timer_path),
                    };
                }
                let ours = self
                    .cron_lines()
                    .and_then(|lines| lines.into_iter().find(|l| self.is_ours(l)));
                match ours {
                    Some(line) => ScheduleStatus {
                        installed: true,
                        mechanism: "cron",
                        path: None,
                        loaded: Some(true),
                        current: line
                            == text::cron_line(
                                &self.renew_command(),
                                RENEW_INTERVAL_SECS,
                                &self.place.cron_marker(),
                            ),
                        since: None,
                    },
                    None => absent("cron"),
                }
            }
        }
    }

    /// After an install or update: rewrite a schedule that is in place but runs another command.
    pub fn refresh_renewal(&self) -> (crate::service::manager::Refresh, Option<String>) {
        use crate::service::manager::Refresh;
        let status = self.renewal_status();
        if !status.installed {
            return (Refresh::Absent, None);
        }
        if status.current {
            return (Refresh::Current, None);
        }
        let result = self.install_renewal();
        if result.installed {
            (Refresh::Rewritten, None)
        } else {
            (Refresh::Failed, result.detail)
        }
    }
}
