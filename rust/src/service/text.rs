//! The text of every service file cdeck writes: the launchd plists, the
//! systemd units and the crontab line. Pure, and byte for byte what Node's
//! daemon.js and renew/schedule.js write for the same inputs, so a service
//! Node installed compares equal to the one Rust would write and is only
//! rewritten when its command really changed.

use std::fmt::Write as _;

/// Apple's DTD identifier, which every plist carries verbatim.
const PLIST_DTD: &str = "http://www.apple.com/DTDs/PropertyList-1.0.dtd";

fn xml(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

fn program_arguments(parts: &[String]) -> String {
    let mut out = String::new();
    for part in parts {
        let _ = write!(out, "\n    <string>{}</string>", xml(part));
    }
    out
}

fn plist_head(label: &str, parts: &[String]) -> String {
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"{PLIST_DTD}\">\n<plist version=\"1.0\">\n<dict>\n  <key>Label</key><string>{label}</string>\n  <key>ProgramArguments</key>\n  <array>{}\n  </array>\n",
        program_arguments(parts)
    )
}

/// A long-running service: restarted on an unsuccessful exit only, so a crash
/// comes back and a clean exit stays down.
#[must_use]
pub fn service_plist(label: &str, parts: &[String], log_file: &str) -> String {
    let log = xml(log_file);
    let head = plist_head(label, parts);
    format!(
        "{head}  <key>RunAtLoad</key><true/>\n  <key>KeepAlive</key>\n  <dict><key>SuccessfulExit</key><false/></dict>\n  <key>ThrottleInterval</key><integer>5</integer>\n  <key>StandardOutPath</key><string>{log}</string>\n  <key>StandardErrorPath</key><string>{log}</string>\n  <key>ProcessType</key><string>Interactive</string>\n</dict>\n</plist>\n"
    )
}

/// A service unit. Only the service itself is stopped with it: a session's worker, which the
/// daemon started, works on while the daemon restarts. `ExecStart` quotes only a part with whitespace, as Node's `unitFor` does.
#[must_use]
pub fn service_unit(description: &str, parts: &[String]) -> String {
    let exec: Vec<String> = parts
        .iter()
        .map(|part| {
            if part.chars().any(char::is_whitespace) {
                format!("\"{part}\"")
            } else {
                part.clone()
            }
        })
        .collect();
    format!(
        "[Unit]\nDescription={description}\n\n[Service]\nExecStart={}\nKillMode=process\nRestart=on-failure\nRestartSec=5\n\n[Install]\nWantedBy=default.target\n",
        exec.join(" ")
    )
}

/// The renewal's plist: a start interval, not kept alive. With no log directory it writes to /dev/null.
#[must_use]
pub fn renew_plist(
    label: &str,
    parts: &[String],
    interval_secs: u64,
    log_file: Option<&str>,
) -> String {
    let log = xml(log_file.unwrap_or("/dev/null"));
    let head = plist_head(label, parts);
    format!(
        "{head}  <key>StartInterval</key><integer>{interval_secs}</integer>\n  <key>RunAtLoad</key><true/>\n  <key>StandardOutPath</key><string>{log}</string>\n  <key>StandardErrorPath</key><string>{log}</string>\n  <key>ProcessType</key><string>Background</string>\n</dict>\n</plist>\n"
    )
}

/// systemd's `ExecStart` quoting for the renewal: whitespace, a quote or a backslash puts the part in double quotes.
fn systemd_arg(part: &str) -> String {
    if part
        .chars()
        .any(|c| c.is_whitespace() || c == '"' || c == '\\')
    {
        format!("\"{}\"", part.replace('\\', "\\\\").replace('"', "\\\""))
    } else {
        part.to_owned()
    }
}

/// The renewal's oneshot service and its timer.
#[must_use]
pub fn renew_units(parts: &[String], interval_secs: u64) -> (String, String) {
    let exec: Vec<String> = parts.iter().map(|p| systemd_arg(p)).collect();
    let service = format!(
        "[Unit]\nDescription=Keep cdeck profile logins alive\n\n[Service]\nType=oneshot\nExecStart={}\n",
        exec.join(" ")
    );
    let timer = format!(
        "[Unit]\nDescription=Keep cdeck profile logins alive\n\n[Timer]\nOnBootSec=10min\nOnUnitActiveSec={interval_secs}s\nPersistent=true\n\n[Install]\nWantedBy=timers.target\n"
    );
    (service, timer)
}

/// POSIX shell quoting for the crontab line.
fn shell_arg(part: &str) -> String {
    let plain = !part.is_empty()
        && part
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "_./:=@%+-".contains(c));
    if plain {
        part.to_owned()
    } else {
        crate::model::proc::sh_quote(part)
    }
}

/// Windows quoting for one argument of a command line (`CommandLineToArgvW`'s rules), for the
/// simple arguments a service has: a part with whitespace or a quote is put in double quotes.
#[must_use]
pub(crate) fn windows_arg(part: &str) -> String {
    // A part already wrapped in quotes is `cmd /s /c`'s own command: its quotes are cmd's.
    if part.len() > 1 && part.starts_with('"') && part.ends_with('"') {
        return part.to_owned();
    }
    if part.is_empty() || part.chars().any(|c| c.is_whitespace() || c == '"') {
        format!("\"{}\"", part.replace('"', "\\\""))
    } else {
        part.to_owned()
    }
}

/// A word as `cmd` reads it back outside quotes: `conhost` hands a command on with its inner
/// quotes changed, so none are used.
#[must_use]
pub(crate) fn cmd_word(word: &str) -> String {
    word.chars()
        .flat_map(|c| [" &|<>^()".contains(c).then_some('^'), Some(c)])
        .flatten()
        .collect()
}

/// The command line after the program: every part but the first, Windows-quoted.
#[must_use]
pub(crate) fn windows_arguments(parts: &[String]) -> String {
    parts
        .iter()
        .skip(1)
        .map(|p| windows_arg(p))
        .collect::<Vec<_>>()
        .join(" ")
}

/// A long-running service's task (Windows): started when this user signs in, run in their
/// session with their own rights, with no time limit, and started again only by hand once it
/// exits cleanly. `user`, when known, is the account's SID, and it is in the trigger too: a task
/// for every account's sign-in may be made by an administrator alone, and the daemon is none.
#[must_use]
pub fn service_task(description: &str, parts: &[String], user: Option<&str>) -> String {
    let head = task_head(description, user);
    let user = user_id(user);
    format!(
        "{head}  <Triggers>\n    <LogonTrigger>\n      <Enabled>true</Enabled>\n{user}      <Delay>PT10S</Delay>\n    </LogonTrigger>\n  </Triggers>\n{SETTINGS}  <Actions Context=\"Author\">\n    <Exec>\n      <Command>{}</Command>\n      <Arguments>{}</Arguments>\n    </Exec>\n  </Actions>\n</Task>\n",
        xml(parts.first().unwrap_or(&String::new())),
        xml(&windows_arguments(parts))
    )
}

/// The settings every cdeck task shares: one instance, however long it takes, on batteries too.
const SETTINGS: &str = "  <Settings>\n    <MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>\n    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>\n    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>\n    <AllowHardTerminate>true</AllowHardTerminate>\n    <StartWhenAvailable>true</StartWhenAvailable>\n    <AllowStartOnDemand>true</AllowStartOnDemand>\n    <Enabled>true</Enabled>\n    <ExecutionTimeLimit>PT0S</ExecutionTimeLimit>\n  </Settings>\n";

fn user_id(user: Option<&str>) -> String {
    user.map(|sid| format!("      <UserId>{}</UserId>\n", xml(sid)))
        .unwrap_or_default()
}

fn task_head(description: &str, user: Option<&str>) -> String {
    let user = user_id(user);
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-16\"?>\n<Task version=\"1.2\" xmlns=\"http://schemas.microsoft.com/windows/2004/02/mit/task\">\n  <RegistrationInfo>\n    <Description>{}</Description>\n  </RegistrationInfo>\n  <Principals>\n    <Principal id=\"Author\">\n{user}      <LogonType>InteractiveToken</LogonType>\n      <RunLevel>LeastPrivilege</RunLevel>\n    </Principal>\n  </Principals>\n",
        xml(description)
    )
}

/// The crontab fallback for a machine without systemd; `marker` ends the line so it can be found again.
#[must_use]
pub fn cron_line(parts: &[String], interval_secs: u64, marker: &str) -> String {
    let hours = ((interval_secs + 1800) / 3600).max(1);
    let command: Vec<String> = parts.iter().map(|p| shell_arg(p)).collect();
    format!(
        "0 */{hours} * * * {} >/dev/null 2>&1 {marker}",
        command.join(" ")
    )
}

/// Node's renewal files as this version writes them: hourly and run at load (21 Dec 2026,
/// `defs::RENEW_INTERVAL_SECS`); every other byte is Node's.
#[cfg(test)]
pub(crate) fn from_node_renewal(node: &str) -> String {
    node.replace(
        "<integer>21600</integer>\n  <key>RunAtLoad</key><false/>",
        "<integer>3600</integer>\n  <key>RunAtLoad</key><true/>",
    )
    .replace("OnUnitActiveSec=21600s", "OnUnitActiveSec=3600s")
    .replace("0 */6 * * * ", "0 */1 * * * ")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plain() -> Vec<String> {
        vec!["/Users/u/.cdeck/bin/cdeck".into()]
    }

    fn with(args: &[&str]) -> Vec<String> {
        plain()
            .into_iter()
            .chain(args.iter().map(|a| (*a).to_owned()))
            .collect()
    }

    fn spaced(args: &[&str]) -> Vec<String> {
        std::iter::once("/Users/u/My Apps & Co/cdeck".to_owned())
            .chain(args.iter().map(|a| (*a).to_owned()))
            .collect()
    }

    const LOGS: &str = "/Users/u/.cdeck/logs";
    const SCRATCH: &str = "9da23ec5";

    #[test]
    fn service_plists_equal_nodes() {
        let router = with(&["router", "serve"]);
        assert_eq!(
            service_plist(
                &format!("dev.cdeck.router.{SCRATCH}"),
                &router,
                &format!("{LOGS}/router.log")
            ),
            include_str!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/goldens/service/router.scratch.plist"
            ))
        );
        assert_eq!(
            service_plist("dev.cdeck.router", &router, &format!("{LOGS}/router.log")),
            include_str!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/goldens/service/router.own.plist"
            ))
        );
        assert_eq!(
            service_plist(
                &format!("dev.cdeck.router.{SCRATCH}"),
                &spaced(&["router", "serve"]),
                &format!("{LOGS}/router.log")
            ),
            include_str!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/goldens/service/router.spaced.plist"
            )),
            "an ampersand is escaped"
        );
        assert_eq!(
            service_plist(
                &format!("dev.cdeck.sync.{SCRATCH}"),
                &with(&["sync", "watch"]),
                &format!("{LOGS}/sync.log")
            ),
            include_str!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/goldens/service/sync.scratch.plist"
            ))
        );
        assert_eq!(
            service_plist(
                "dev.cdeck.keys",
                &with(&["sync", "keys"]),
                &format!("{LOGS}/keys.log")
            ),
            include_str!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/goldens/service/keys.own.plist"
            ))
        );
    }

    #[test]
    fn service_units_equal_nodes() {
        let router_description =
            "cdeck router: leads this machine's sessions and shares its accounts out among them";
        assert_eq!(
            service_unit(router_description, &with(&["router", "serve"])),
            include_str!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/goldens/service/router.own.service"
            ))
        );
        assert_eq!(
            service_unit(router_description, &spaced(&["router", "serve"])),
            include_str!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/goldens/service/router.spaced.service"
            ))
        );
        assert_eq!(
            service_unit(
                "cdeck sync: keeps this machine's profiles in step with your other machines",
                &with(&["sync", "watch"])
            ),
            include_str!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/goldens/service/sync.own.service"
            ))
        );
        assert_eq!(
            service_unit(
                "cdeck keys: sync's Keychain secrets for commands in an SSH session",
                &with(&["sync", "keys"])
            ),
            include_str!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/goldens/service/keys.own.service"
            ))
        );
    }

    #[test]
    fn renewal_files_are_nodes_but_hourly_and_run_at_load() {
        let renew = with(&["self", "renew"]);
        let every = crate::service::defs::RENEW_INTERVAL_SECS;
        let log = format!("{LOGS}/renew.log");
        assert_eq!(
            renew_plist(
                &format!("dev.cdeck.renew.{SCRATCH}"),
                &renew,
                every,
                Some(&log)
            ),
            from_node_renewal(include_str!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/goldens/service/renew.scratch.plist"
            )))
        );
        assert_eq!(
            renew_plist("dev.cdeck.renew", &renew, every, Some(&log)),
            from_node_renewal(include_str!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/goldens/service/renew.own.plist"
            )))
        );
        assert_eq!(
            renew_plist("dev.cdeck.renew", &renew, every, None),
            from_node_renewal(include_str!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/goldens/service/renew.nolog.plist"
            )))
        );
        assert_eq!(
            renew_plist(
                "dev.cdeck.renew",
                &spaced(&["self", "renew"]),
                every,
                Some(&log)
            ),
            from_node_renewal(include_str!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/goldens/service/renew.spaced.plist"
            )))
        );
        let (service, timer) = renew_units(&renew, every);
        assert_eq!(
            service,
            from_node_renewal(include_str!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/goldens/service/renew.own.service"
            )))
        );
        assert_eq!(
            timer,
            from_node_renewal(include_str!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/goldens/service/renew.own.timer"
            )))
        );
        assert_eq!(
            renew_units(&spaced(&["self", "renew"]), every).0,
            from_node_renewal(include_str!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/goldens/service/renew.spaced.service"
            )))
        );
    }

    #[test]
    fn the_crontab_line_is_nodes_but_hourly_and_quotes_for_the_shell() {
        let renew = with(&["self", "renew"]);
        let every = crate::service::defs::RENEW_INTERVAL_SECS;
        assert_eq!(
            format!("{}\n", cron_line(&renew, every, "# cdeck renew")),
            from_node_renewal(include_str!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/goldens/service/renew.own.cron"
            )))
        );
        assert_eq!(
            format!(
                "{}\n",
                cron_line(&renew, every, &format!("# cdeck renew {SCRATCH}"))
            ),
            from_node_renewal(include_str!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/goldens/service/renew.scratch.cron"
            )))
        );
        assert_eq!(
            format!(
                "{}\n",
                cron_line(
                    &spaced(&["self", "renew"]),
                    every,
                    &format!("# cdeck renew {SCRATCH}")
                )
            ),
            from_node_renewal(include_str!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/goldens/service/renew.spaced.cron"
            )))
        );
        assert_eq!(shell_arg("it's"), "'it'\\''s'");
        assert_eq!(
            cron_line(&renew, 600, "#m").split(' ').nth(1),
            Some("*/1"),
            "at least hourly"
        );
    }
}
