//! Taking a job off the system's scheduler that an earlier version had put there: a `LaunchAgent` on
//! macOS, a systemd user timer or a marked crontab line on Linux, a task on Windows.

use crate::service::defs::Schedule;
use crate::service::manager::{Manager, Platform};

impl Manager<'_> {
    fn cron_lines(&self) -> Option<Vec<String>> {
        let ran = self.run.run("crontab", &["-l"], None);
        ran.ok
            .then(|| ran.stdout.lines().map(str::to_owned).collect())
    }

    fn is_line_of(&self, line: &str, schedule: &Schedule) -> bool {
        line.trim_end()
            .ends_with(&self.place.cron_marker(schedule.marker))
    }

    /// Take `schedule` off the machine; what was removed, by name. Safe when nothing was there.
    pub fn remove_schedule(&self, schedule: &Schedule) -> Vec<String> {
        let mut removed = Vec::new();
        match self.platform {
            Platform::Darwin => {
                let path = self.place.agent_path(schedule.label);
                if path.is_file() {
                    self.unload_agent(&self.place.label(schedule.label));
                    let _ = std::fs::remove_file(&path);
                    removed.push(path.to_string_lossy().into_owned());
                }
            }
            Platform::Linux => {
                let (service, timer) = (
                    self.place.unit_path(schedule.service),
                    self.place.unit_path(schedule.timer),
                );
                if timer.is_file() {
                    let _ = self.systemctl(&["disable", "--now", &self.place.unit(schedule.timer)]);
                    let _ = std::fs::remove_file(&timer);
                    let _ = std::fs::remove_file(&service);
                    let _ = self.systemctl(&["daemon-reload"]);
                    removed.push(timer.to_string_lossy().into_owned());
                }
                if let Some(lines) = self
                    .cron_lines()
                    .filter(|l| l.iter().any(|x| self.is_line_of(x, schedule)))
                {
                    let kept: Vec<String> = lines
                        .into_iter()
                        .filter(|l| !l.is_empty() && !self.is_line_of(l, schedule))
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
                let task = self.task(schedule.timer);
                if self.task_registered(&task).ok {
                    let _ = self.schtasks(&["/end", "/tn", &task]);
                    let _ = self.schtasks(&["/delete", "/tn", &task, "/f"]);
                    removed.push(task);
                }
            }
        }
        removed
    }
}
