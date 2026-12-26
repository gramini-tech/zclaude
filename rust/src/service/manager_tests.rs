//! The service manager against a scripted launchd, systemd and crontab: what
//! each install, refresh, restart and removal runs and writes. A fake stands in
//! for every command, so nothing is ever loaded; the file texts are Node's.

use std::path::PathBuf;
use std::time::Duration;

use crate::service::defs::{self, KEYS, ROUTER};
use crate::service::manager::fake::Fake;
use crate::service::manager::{Manager, Platform};
use crate::service::names::Place;

const GOLDEN_SCOPE: &str = "9da23ec5";

struct Bed {
    dir: tempfile::TempDir,
    fake: Fake,
    place: Place,
}

impl Bed {
    /// A scratch cdeck home (so scoped names), whose HOME is a temp directory.
    fn scratch() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let place = Place::new(
            "/tmp/zc-golden/home",
            "/Users/node-account",
            dir.path(),
            Some(dir.path().join("xdg")),
        );
        Self {
            dir,
            fake: Fake::default(),
            place,
        }
    }

    /// The account's own home: bare names, as the live services have.
    fn own() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let place = Place::new(
            dir.path().join(".cdeck"),
            dir.path(),
            dir.path(),
            Some(dir.path().join("xdg")),
        );
        Self {
            dir,
            fake: Fake::default(),
            place,
        }
    }

    fn manager(&self, platform: Platform) -> Manager<'_> {
        Manager {
            place: &self.place,
            run: &self.fake,
            platform,
            uid: 501,
            log_dir: self.logs(),
            binary: PathBuf::from("/Users/u/.cdeck/bin/cdeck"),
            retry: Duration::ZERO,
            pin: Vec::new(),
        }
    }

    /// A real directory, so an install can make it; plists are compared with it said as Node's goldens say it.
    fn logs(&self) -> PathBuf {
        self.dir.path().join(".cdeck/logs")
    }

    /// The goldens say the temp directory as a POSIX path; Windows joins it with backslashes.
    fn as_node(&self, text: &str) -> String {
        // The goldens say the temp directory as `/Users/u`; Windows joins it with backslashes.
        let said = self.dir.path().to_string_lossy().replace('\\', "/");
        let plain = text.replace('\\', "/");
        plain.replace(&said, "/Users/u")
    }

    fn agent(&self, base: &str) -> PathBuf {
        self.place.agent_path(base)
    }
}

#[test]
fn a_launchd_install_writes_nodes_plist_then_reloads_under_the_scoped_label() {
    let bed = Bed::scratch();
    let result = bed.manager(Platform::Darwin).install(&ROUTER);
    assert!(result.installed && !result.unchanged);
    let path = bed.agent("dev.cdeck.router");
    assert_eq!(
        bed.as_node(&std::fs::read_to_string(&path).unwrap()),
        include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/goldens/service/router.scratch.plist"
        ))
    );
    let posix = path.to_string_lossy().replace('\\', "/");
    assert!(posix.ends_with(&format!(
        "Library/LaunchAgents/dev.cdeck.router.{GOLDEN_SCOPE}.plist"
    )));
    let label = format!("dev.cdeck.router.{GOLDEN_SCOPE}");
    assert_eq!(
        bed.fake.log(),
        [
            format!("launchctl print gui/501/{label}"),
            format!("launchctl bootout gui/501/{label}"),
            format!("launchctl bootstrap gui/501 {}", path.display()),
        ]
    );
}

#[test]
fn a_scratch_home_can_never_name_the_live_services() {
    // 19 Dec 2026: a scratch-home test booted out the live router through the bare label.
    let bed = Bed::scratch();
    let manager = bed.manager(Platform::Darwin);
    for def in defs::SERVICES {
        manager.install(def);
        manager.restart(def);
        manager.start(def);
        manager.uninstall(def);
    }
    manager.install_renewal();
    manager.remove_renewal();
    for call in bed.fake.log() {
        for bare in [
            "dev.cdeck.router",
            "dev.cdeck.sync",
            "dev.cdeck.keys",
            "dev.cdeck.renew",
        ] {
            for at in call.match_indices(bare).map(|(i, _)| i) {
                let rest = &call[at + bare.len()..];
                assert!(rest.starts_with(&format!(".{GOLDEN_SCOPE}")), "{call}");
            }
        }
    }
    let own = Bed::own();
    own.manager(Platform::Darwin).install(&ROUTER);
    assert!(
        own.fake
            .log()
            .iter()
            .any(|c| c.ends_with("gui/501/dev.cdeck.router")),
        "the account's own home keeps the bare label"
    );
}

#[test]
fn a_loaded_service_with_this_very_file_is_left_running_and_a_clean_exit_is_started_again() {
    let bed = Bed::scratch();
    let manager = bed.manager(Platform::Darwin);
    manager.install(&ROUTER);
    bed.fake.answer(&["print"], Fake::ok("state = running\n"));
    let log_before = bed.fake.log().len();
    let again = manager.install(&ROUTER);
    assert!(again.unchanged && again.installed);
    assert!(
        bed.fake.log()[log_before..]
            .iter()
            .all(|c| c.contains(" print ")),
        "no reload: a reload would cut every streamed reply"
    );
    let exited = Bed::scratch();
    exited.manager(Platform::Darwin).install(&ROUTER);
    exited
        .fake
        .answer(&["print"], Fake::ok("state = not running\n"));
    exited.manager(Platform::Darwin).install(&ROUTER);
    assert!(
        exited
            .fake
            .log()
            .last()
            .unwrap()
            .contains("kickstart gui/501/dev.cdeck.router"),
        "{:?}",
        exited.fake.log()
    );
}

#[test]
fn a_bootstrap_refused_while_the_old_job_is_going_is_retried_and_any_other_refusal_is_final() {
    let bed = Bed::scratch();
    bed.fake.script(
        &["bootstrap"],
        vec![
            Fake::failed(5, "Bootstrap failed: 5: Input/output error"),
            Fake::failed(5, ""),
            Fake::ok(""),
        ],
    );
    let result = bed.manager(Platform::Darwin).install(&ROUTER);
    assert!(result.installed);
    assert_eq!(
        bed.fake
            .log()
            .iter()
            .filter(|c| c.contains("bootstrap"))
            .count(),
        3
    );
    let refused = Bed::scratch();
    refused.fake.answer(
        &["bootstrap"],
        Fake::failed(113, "Could not find specified service"),
    );
    let result = refused.manager(Platform::Darwin).install(&ROUTER);
    assert!(!result.installed);
    assert_eq!(
        result.detail.as_deref(),
        Some("Could not find specified service")
    );
    assert_eq!(
        refused
            .fake
            .log()
            .iter()
            .filter(|c| c.contains("bootstrap"))
            .count(),
        1
    );
    let stuck = Bed::scratch();
    stuck
        .fake
        .answer(&["bootstrap"], Fake::failed(5, "5: Input/output error"));
    assert!(!stuck.manager(Platform::Darwin).install(&ROUTER).installed);
    assert_eq!(
        stuck
            .fake
            .log()
            .iter()
            .filter(|c| c.contains("bootstrap"))
            .count(),
        20,
        "a bounded wait"
    );
}

/// 25 Dec 2026: systemd ended the daemon of a machine without a screen with its last sign-in.
#[test]
fn a_systemd_service_is_let_run_with_nobody_signed_in_or_says_how() {
    let bed = Bed::own();
    bed.fake.answer(&["is-active"], Fake::failed(3, ""));
    assert_eq!(bed.manager(Platform::Linux).install(&ROUTER).detail, None);
    // One that was installed before this was known is let run too.
    bed.fake.answer(&["is-active"], Fake::ok("active"));
    bed.fake
        .answer(&["enable-linger"], Fake::failed(1, "Access denied"));
    let again = bed.manager(Platform::Linux).install(&ROUTER);
    assert!(again.installed && again.unchanged);
    let detail = again.detail.unwrap();
    assert!(
        detail.contains("Access denied") && detail.contains("sudo loginctl enable-linger"),
        "{detail}"
    );
    // Refused, and on all the same: root did it.
    bed.fake.answer(&["show-user"], Fake::ok("Linger=yes\n"));
    assert_eq!(bed.manager(Platform::Linux).install(&ROUTER).detail, None);
}

#[test]
fn a_systemd_install_writes_the_unit_reloads_enables_and_restarts() {
    let bed = Bed::own();
    bed.fake.answer(&["is-active"], Fake::failed(3, ""));
    let result = bed.manager(Platform::Linux).install(&ROUTER);
    assert!(result.installed);
    assert_eq!(
        std::fs::read_to_string(result.path.unwrap()).unwrap(),
        include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/goldens/service/router.own.service"
        ))
    );
    assert_eq!(
        bed.fake.log(),
        [
            "systemctl --user --version",
            "systemctl --user is-active cdeck-router.service",
            "systemctl --user daemon-reload",
            "systemctl --user enable --now cdeck-router.service",
            "systemctl --user restart cdeck-router.service",
            "loginctl enable-linger",
        ]
    );
    let held = Bed::own();
    let manager = held.manager(Platform::Linux);
    held.fake.answer(&["is-active"], Fake::failed(3, ""));
    manager.install(&ROUTER);
    held.fake.answer(&["is-active"], Fake::ok("active"));
    let before = held.fake.log().len();
    let again = manager.install(&ROUTER);
    assert!(again.unchanged);
    assert!(
        held.fake.log()[before..]
            .iter()
            .all(|c| !c.contains("restart") && !c.contains("systemctl --user enable"))
    );
}

#[test]
fn without_a_service_manager_nothing_is_written_and_the_way_by_hand_is_said() {
    let bed = Bed::own();
    bed.fake
        .answer(&["--version"], Fake::failed(127, "not found"));
    let result = bed.manager(Platform::Linux).install(&ROUTER);
    assert!(!result.installed);
    assert_eq!(result.mechanism, "none");
    assert!(
        result
            .detail
            .unwrap()
            .contains("run `cdeck router serve` yourself")
    );
    assert!(!bed.place.unit_path("cdeck-router.service").exists());
    // Windows without an answering Task Scheduler: the one probe, then nothing.
    let windows = Bed::own();
    windows
        .fake
        .answer(&["schtasks"], Fake::failed(1, "not recognized"));
    let manager = windows.manager(Platform::Windows);
    assert!(!manager.install(&ROUTER).installed);
    assert_eq!(
        windows.fake.log(),
        ["whoami /user /fo csv /nh", "schtasks /query /fo csv /nh"],
        "nothing is registered where there is no Task Scheduler"
    );
}

/// A scripted Task Scheduler: every call succeeds, `whoami` names the account, and the task
/// answers once registered.
fn windows_bed() -> Bed {
    let bed = Bed::own();
    bed.fake.answer(
        &["whoami"],
        Fake::ok("\"HOST\\robin\",\"S-1-5-21-1-2-3-4\"\n"),
    );
    bed.fake
        .answer(&["schtasks /query /fo csv /nh"], Fake::ok("\"TaskName\"\n"));
    bed.fake.answer(
        &["schtasks /create"],
        Fake::ok("SUCCESS: The scheduled task \"cdeck-router\" was successfully created.\n"),
    );
    bed.fake.answer(
        &["schtasks /run"],
        Fake::ok("SUCCESS: Attempted to run the scheduled task \"cdeck-router\"."),
    );
    bed.fake.answer(
        &["schtasks /query /tn"],
        Fake::failed(1, "ERROR: The system cannot find the file specified."),
    );
    bed
}

#[test]
fn a_windows_service_is_a_task_for_this_account_started_at_sign_in() {
    let bed = windows_bed();
    let manager = bed.manager(Platform::Windows);
    let result = manager.install(&ROUTER);
    assert!(result.installed, "{:?}", result.detail);
    assert_eq!(result.mechanism, "task scheduler");
    let path = bed.place.task_path("cdeck-router.service");
    assert_eq!(result.path.as_deref(), Some(path.as_path()));
    let xml = std::fs::read_to_string(&path).unwrap();
    assert!(
        xml.contains("<LogonType>InteractiveToken</LogonType>"),
        "{xml}"
    );
    assert!(xml.contains("<UserId>S-1-5-21-1-2-3-4</UserId>"), "{xml}");
    // For this account's sign-in alone: Windows lets only an administrator make one for all.
    let (_, trigger) = xml.split_once("<LogonTrigger>").unwrap();
    let (trigger, _) = trigger.split_once("</LogonTrigger>").unwrap();
    assert!(
        trigger.contains("<UserId>S-1-5-21-1-2-3-4</UserId>"),
        "{xml}"
    );
    assert!(xml.contains("<RunLevel>LeastPrivilege</RunLevel>"), "{xml}");
    assert!(xml.contains("<Command>conhost.exe</Command>"), "{xml}");
    assert!(
        xml.contains("<Arguments>--headless /Users/u/.cdeck/bin/cdeck router serve</Arguments>"),
        "{xml}"
    );
    assert!(
        xml.contains("<ExecutionTimeLimit>PT0S</ExecutionTimeLimit>"),
        "{xml}"
    );
    assert_eq!(
        bed.fake.log(),
        [
            "whoami /user /fo csv /nh".to_owned(),
            "schtasks /query /fo csv /nh".to_owned(),
            "schtasks /query /tn cdeck-router /fo csv /nh".to_owned(),
            format!(
                "schtasks /create /tn cdeck-router /xml {} /f",
                path.display()
            ),
            "schtasks /run /tn cdeck-router".to_owned(),
        ]
    );
    // Registered again while unchanged: left as it is, started again, never re-registered.
    bed.fake
        .answer(&["schtasks /query /tn"], Fake::ok("TaskName: cdeck-router"));
    bed.fake.answer(
        &["schtasks /create"],
        Fake::failed(1, "should not be called"),
    );
    let again = manager.install(&ROUTER);
    assert!(again.installed && again.unchanged);
    assert!(manager.restart(&ROUTER));
    assert_eq!(
        bed.fake
            .log()
            .iter()
            .skip(5)
            .filter(|c| !c.starts_with("powershell"))
            .cloned()
            .collect::<Vec<_>>(),
        [
            "whoami /user /fo csv /nh",
            "schtasks /query /fo csv /nh",
            "schtasks /query /tn cdeck-router /fo csv /nh",
            "schtasks /end /tn cdeck-router",
            "schtasks /run /tn cdeck-router",
        ]
    );
    assert!(manager.uninstall(&ROUTER));
    assert!(!path.exists());
    assert!(
        bed.fake
            .log()
            .iter()
            .any(|l| l == "schtasks /delete /tn cdeck-router /f")
    );
}

#[test]
fn removal_unloads_before_deleting_and_says_whether_there_was_one() {
    let bed = Bed::scratch();
    let manager = bed.manager(Platform::Darwin);
    assert!(!manager.uninstall(&KEYS), "nothing installed");
    manager.install(&KEYS);
    assert!(manager.uninstall(&KEYS));
    assert!(!bed.agent("dev.cdeck.keys").exists());
    let calls = bed.fake.log();
    let bootout = calls.iter().rposition(|c| c.contains("bootout")).unwrap();
    assert!(bootout + 1 == calls.len(), "{calls:?}");
    let linux = Bed::own();
    let manager = linux.manager(Platform::Linux);
    manager.install(&KEYS);
    assert!(manager.uninstall(&KEYS));
    assert!(
        linux
            .fake
            .log()
            .iter()
            .any(|c| c.ends_with("disable --now cdeck-keys.service"))
    );
    assert!(linux.fake.log().last().unwrap().ends_with("daemon-reload"));
}

#[test]
fn status_reports_loaded_running_and_whether_the_file_is_current() {
    let bed = Bed::scratch();
    let manager = bed.manager(Platform::Darwin);
    bed.fake.answer(&["print"], Fake::failed(113, ""));
    let absent = manager.status(&ROUTER);
    assert!(!absent.installed && !absent.loaded && !absent.running && absent.path.is_none());
    manager.install(&ROUTER);
    bed.fake.answer(&["print"], Fake::ok("state = running\n"));
    let live = manager.status(&ROUTER);
    assert!(live.installed && live.loaded && live.running && live.current);
    assert_eq!(live.label, format!("dev.cdeck.router.{GOLDEN_SCOPE}"));
    std::fs::write(bed.agent("dev.cdeck.router"), "x").unwrap();
    assert!(!manager.status(&ROUTER).current);
}

#[test]
fn the_renewal_schedule_is_nodes_plist_units_or_crontab_line() {
    let bed = Bed::scratch();
    let scheduled = bed.manager(Platform::Darwin).install_renewal();
    assert!(scheduled.installed);
    assert_eq!(
        bed.as_node(&std::fs::read_to_string(scheduled.path.unwrap()).unwrap()),
        crate::service::text::from_node_renewal(include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/goldens/service/renew.scratch.plist"
        )))
    );
    let status = bed.manager(Platform::Darwin).renewal_status();
    assert!(status.installed && status.current && status.since.is_some());

    let linux = Bed::own();
    let scheduled = linux.manager(Platform::Linux).install_renewal();
    assert!(scheduled.installed);
    assert_eq!(
        std::fs::read_to_string(linux.place.unit_path("cdeck-renew.service")).unwrap(),
        include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/goldens/service/renew.own.service"
        ))
    );
    assert_eq!(
        std::fs::read_to_string(scheduled.path.unwrap()).unwrap(),
        crate::service::text::from_node_renewal(include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/goldens/service/renew.own.timer"
        )))
    );
    assert!(
        linux
            .fake
            .log()
            .last()
            .unwrap()
            .ends_with("enable --now cdeck-renew.timer")
    );
    assert!(linux.manager(Platform::Linux).renewal_status().current);

    let cron = Bed::own();
    cron.fake
        .answer(&["--version"], Fake::failed(1, "no systemd"));
    cron.fake.answer(
        &["crontab -l"],
        Fake::ok("MAILTO=me\n0 */1 * * * old >/dev/null 2>&1 # cdeck renew\n"),
    );
    let scheduled = cron.manager(Platform::Linux).install_renewal();
    assert_eq!((scheduled.installed, scheduled.mechanism), (true, "cron"));
    let written = cron
        .fake
        .log()
        .into_iter()
        .find(|c| c.starts_with("crontab - "))
        .unwrap();
    let body = written.strip_prefix("crontab - <<").unwrap();
    assert_eq!(
        body,
        format!(
            "MAILTO=me\n{}",
            crate::service::text::from_node_renewal(include_str!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/goldens/service/renew.own.cron"
            )))
        ),
        "ours replaced, the user's kept"
    );
}

#[test]
fn removing_the_schedule_takes_only_our_crontab_line_and_files() {
    let cron = Bed::scratch();
    cron.fake.answer(
        &["crontab -l"],
        Fake::ok(&format!(
            "MAILTO=me\n{}{}",
            crate::service::text::from_node_renewal(include_str!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/goldens/service/renew.scratch.cron"
            ))),
            "0 1 * * * other # cdeck renew ffffffff\n"
        )),
    );
    let removed = cron.manager(Platform::Linux).remove_renewal();
    assert_eq!(removed, ["crontab line"]);
    let body = cron
        .fake
        .log()
        .into_iter()
        .find(|c| c.starts_with("crontab - "))
        .unwrap();
    assert_eq!(
        body, "crontab - <<MAILTO=me\n0 1 * * * other # cdeck renew ffffffff\n",
        "another scope's line is not ours"
    );
    let nothing = Bed::own();
    assert_eq!(nothing.manager(Platform::Darwin).remove_renewal().len(), 0);
    let bare = Bed::own();
    bare.fake
        .answer(&["schtasks"], Fake::failed(1, "not found"));
    assert_eq!(bare.manager(Platform::Windows).remove_renewal().len(), 0);
    let windows = bare.manager(Platform::Windows).install_renewal();
    assert!(!windows.installed);
    assert_eq!(windows.mechanism, "task scheduler");
    assert!(
        windows
            .manual
            .unwrap()
            .starts_with("schtasks /create /tn \"cdeck renew\" /tr \"")
    );
}

#[test]
fn the_renewal_is_an_hourly_task_on_windows() {
    let bed = windows_bed();
    bed.fake.answer(&["schtasks /create"], Fake::ok("SUCCESS"));
    bed.fake
        .answer(&["schtasks /query /tn"], Fake::ok("TaskName: cdeck-renew"));
    bed.fake.answer(
        &["schtasks /query /xml"],
        Fake::ok("<Command>C:\\Users\\u\\.cdeck\\bin\\cdeck.exe</Command>"),
    );
    let manager = bed.manager(Platform::Windows);
    let scheduled = manager.install_renewal();
    assert!(scheduled.installed, "{:?}", scheduled.detail);
    assert_eq!(scheduled.mechanism, "task scheduler");
    assert!(
        bed.fake.log().iter().any(|l| l.starts_with(
            "schtasks /create /tn cdeck-renew /tr conhost.exe --headless /Users/u/.cdeck/bin/cdeck self renew /sc hourly /mo 1"
        )),
        "{:?}",
        bed.fake.log()
    );
    let status = manager.renewal_status();
    assert!(status.installed && status.loaded == Some(true));
    assert!(
        !status.current,
        "it runs another program than this installation's"
    );
    assert_eq!(manager.remove_renewal(), ["cdeck-renew"]);
}

#[cfg(unix)]
#[test]
fn a_launchd_install_makes_the_log_directory_its_plist_names() {
    let bed = Bed::scratch();
    assert!(!bed.logs().exists());
    assert!(bed.manager(Platform::Darwin).install(&ROUTER).installed);
    let mode = std::os::unix::fs::PermissionsExt::mode(
        &std::fs::metadata(bed.logs()).unwrap().permissions(),
    );
    assert_eq!(
        mode & 0o777,
        0o700,
        "launchd opens the log before the job runs; owner only"
    );
    std::fs::remove_dir(bed.logs()).unwrap();
    assert!(bed.manager(Platform::Darwin).install_renewal().installed);
    assert!(bed.logs().is_dir(), "the renewal schedule's log too");
}

#[test]
fn a_service_of_a_scratch_home_runs_with_that_home_and_the_account_own_home_needs_nothing() {
    let own = Bed::own();
    assert!(
        own.place.pinned_env().is_empty(),
        "the live home needs nothing pinned"
    );
    let scratch = Bed::scratch();
    let mut pinned = scratch.place.pinned_env();
    if cfg!(windows) {
        assert_eq!(pinned[2].0, "USERPROFILE", "Windows reads it as the home");
        pinned.retain(|(name, _)| name != "USERPROFILE");
    }
    assert_eq!(
        pinned[0],
        ("CDECK_HOME".to_owned(), "/tmp/zc-golden/home".to_owned())
    );
    assert_eq!(pinned[1].0, "HOME");
    let mut manager = scratch.manager(Platform::Linux);
    manager.pin = pinned.clone();
    assert_eq!(
        manager.command(&["router", "serve"]),
        [
            "/usr/bin/env".to_owned(),
            "CDECK_HOME=/tmp/zc-golden/home".to_owned(),
            format!("HOME={}", scratch.dir.path().display()),
            format!(
                "XDG_CONFIG_HOME={}",
                scratch.dir.path().join("xdg").display()
            ),
            "/Users/u/.cdeck/bin/cdeck".to_owned(),
            "router".to_owned(),
            "serve".to_owned(),
        ],
        "without it the unit would run on the live home"
    );
    manager.platform = Platform::Windows;
    manager.pin = vec![("CDECK_HOME".to_owned(), "C:\\Users\\u v\\zh".to_owned())];
    let parts = manager.command(&["router", "serve"]);
    assert_eq!(
        &parts[..6],
        ["conhost.exe", "--headless", "cmd.exe", "/d", "/s", "/c"]
    );
    assert_eq!(
        parts[6],
        "\"set CDECK_HOME=C:\\Users\\u^ v\\zh&& /Users/u/.cdeck/bin/cdeck router serve\""
    );
    let xml = crate::service::text::service_task("d", &parts, None);
    assert!(xml.contains("<Command>conhost.exe</Command>"), "{xml}");
    assert!(
        xml.contains(
            "<Arguments>--headless cmd.exe /d /s /c \"set CDECK_HOME=C:\\Users\\u^ v\\zh&amp;&amp; /Users/u/.cdeck/bin/cdeck router serve\"</Arguments>"
        ),
        "{xml}"
    );
}

#[test]
fn a_windows_task_is_running_when_the_scheduler_says_so_and_is_ended_before_it_is_deleted() {
    let bed = windows_bed();
    let manager = bed.manager(Platform::Windows);
    assert!(manager.install(&KEYS).installed);
    bed.fake.answer(
        &["schtasks /query /tn"],
        Fake::ok("\"\\\\cdeck-keys\",\"N/A\",\"Running\"\n"),
    );
    let status = manager.status(&KEYS);
    assert!(
        status.installed && status.loaded && status.running,
        "{status:?}"
    );
    bed.fake.answer(
        &["schtasks /query /tn"],
        Fake::ok("\"\\\\cdeck-keys\",\"N/A\",\"Ready\"\n"),
    );
    assert!(!manager.status(&KEYS).running, "registered, not running");
    assert!(manager.uninstall(&KEYS));
    let log = bed.fake.log();
    let end = log
        .iter()
        .position(|c| c == "schtasks /end /tn cdeck-keys")
        .unwrap();
    let delete = log
        .iter()
        .position(|c| c == "schtasks /delete /tn cdeck-keys /f")
        .unwrap();
    assert!(
        end < delete,
        "deleting a task leaves its instance running: {log:?}"
    );
}

#[test]
fn ending_a_windows_service_ends_the_cmd_wrapper_and_the_service_it_started() {
    let bed = windows_bed();
    bed.fake
        .answer(&["powershell"], Fake::ok("4242\n4300\nnot a pid\n"));
    let mut manager = bed.manager(Platform::Windows);
    manager.pin = vec![("CDECK_HOME".to_owned(), "C:\\zh".to_owned())];
    assert!(manager.uninstall(&ROUTER) || !manager.installed(&ROUTER));
    manager.install(&ROUTER);
    bed.fake.answer(
        &["schtasks /query /tn"],
        Fake::ok("\"\\\\cdeck-router\",\"N/A\",\"Running\"\n"),
    );
    assert!(manager.uninstall(&ROUTER));
    let log = bed.fake.log();
    let script = log
        .iter()
        .find(|c| c.starts_with("powershell"))
        .expect("the tree is looked up");
    assert!(
        script.contains("Contains('/Users/u/.cdeck/bin/cdeck')")
            && script.contains("Contains('router serve')"),
        "found by this home's binary and the service's own arguments: {script}"
    );
    let at = |needle: &str| {
        log.iter()
            .position(|c| c == needle)
            .unwrap_or_else(|| panic!("{needle}: {log:?}"))
    };
    let (end, find, kill, delete) = (
        at("schtasks /end /tn cdeck-router"),
        log.iter()
            .position(|c| c.starts_with("powershell"))
            .unwrap(),
        at("taskkill /T /F /PID 4242"),
        at("schtasks /delete /tn cdeck-router /f"),
    );
    assert!(end < find && find < kill && kill < delete, "{log:?}");
    assert!(log.iter().any(|c| c == "taskkill /T /F /PID 4300"));
    assert!(
        !log.iter().any(|c| c.contains("not a pid")),
        "only numbers are pids"
    );
}

#[test]
fn a_restart_touches_a_service_only_when_the_manager_runs_it() {
    // Linux: `try-restart` on a loaded, inactive unit exits 0 and does nothing, so a daemon
    // started by hand must not be reported as restarted.
    let bed = Bed::own();
    let manager = bed.manager(Platform::Linux);
    bed.fake.answer(&["is-active"], Fake::failed(3, "inactive"));
    assert!(!manager.running(&ROUTER));
    assert!(!manager.restart(&ROUTER));
    assert!(
        bed.fake.log().iter().all(|c| !c.contains("try-restart")),
        "{:?}",
        bed.fake.log()
    );
    bed.fake.answer(&["is-active"], Fake::ok("active"));
    assert!(manager.running(&ROUTER));
    assert!(manager.restart(&ROUTER));
    assert!(
        bed.fake
            .log()
            .contains(&"systemctl --user try-restart cdeck-router.service".to_owned())
    );

    // macOS: a job launchd does not have running (the daemon was started by hand) is left alone.
    let mac = Bed::own();
    let manager = mac.manager(Platform::Darwin);
    mac.fake.answer(
        &["launchctl print"],
        Fake::failed(113, "Could not find service"),
    );
    assert!(!manager.running(&ROUTER));
    assert!(!manager.restart(&ROUTER));
    assert!(
        mac.fake.log().iter().all(|c| !c.contains("kickstart")),
        "{:?}",
        mac.fake.log()
    );
    mac.fake
        .answer(&["launchctl print"], Fake::ok("state = running"));
    assert!(manager.running(&ROUTER));
}
