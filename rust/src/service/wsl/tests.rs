//! What `cdeck setup wsl` does on a machine in each state, against a scripted `wsl`.

use std::cell::RefCell;
use std::path::Path;
use std::time::Duration;
#[cfg(unix)]
use std::time::Instant;

use super::host::{self, Growth, Host};
use super::windows::{Ready, Windows};
use super::{Kept, hold, ini, look, usb};
use crate::model::cli::CliError;
use crate::model::paths::Home;
use crate::service::manager::fake::Fake;

/// As WSL prints it on a German Windows; `wsl.exe` older than its UTF-8 switch puts a zero after each byte.
const LIST: &str = "  NAME              STATUS           VERSION\r\n* Debian            Beendet          2\r\n  Old               Wird ausgeführt  1\r\n  docker-desktop    Beendet          2\r\n";
const FIT: &str = "user=ada\nuid=1000\nsystemd=yes\nlinger=yes\nhas=curl\nhas=git\nhas=podman\nhas=crun\nhas=bus\ngpu=yes\nmemory=25165824\nprocessors=14\ndisk=157286400\ncdeck=cdeck 9.9.9\nend=yes\n";
/// 32 GB, 16 processors, a drive of 500 GB with 200 free; the distribution takes 1 of it.
const HOST: &str = "memory=34359738368\r\nprocessors=16\r\ndrive=536870912000\r\nfree=214748364800\r\ndisk=1073741824\r\n";
/// Its disk as WSL makes it: a terabyte.
const HUGE: &str = "disk=1055762868";

/// A machine where Debian is fit and nothing runs.
fn machine() -> (Fake, tempfile::TempDir) {
    let fake = Fake::default();
    fake.answer(&["--list --verbose"], Fake::ok(LIST));
    fake.answer(
        &["--list --running"],
        Fake::failed(-1, "Es werden keine Distributionen ausgeführt."),
    );
    fake.answer(&["powershell"], Fake::ok(HOST));
    fake.answer(&["-d Debian --exec sh -s"], Fake::ok(FIT));
    (fake, tempfile::tempdir().unwrap())
}

fn bring(
    fake: &Fake,
    folder: &Path,
    wanted: Option<&str>,
    restart: bool,
) -> Result<Ready, CliError> {
    let told = RefCell::new(Vec::new());
    let side = Windows {
        run: fake,
        folder,
        tell: &|line| told.borrow_mut().push(line.to_owned()),
    };
    side.bring_up(wanted, restart)
}

fn hint(error: &CliError) -> String {
    format!(
        "{} {}",
        error.message,
        error.hint.clone().unwrap_or_default()
    )
}

fn count(fake: &Fake, words: &str) -> usize {
    fake.log()
        .iter()
        .filter(|call| call.contains(words))
        .count()
}

#[test]
fn a_fit_distribution_is_taken_as_it_is_and_windows_keeps_its_share() {
    let (fake, folder) = machine();
    let ready = bring(&fake, folder.path(), None, false).unwrap();
    assert_eq!(ready.distribution, "Debian");
    assert!(ready.notes.is_empty(), "{:?}", ready.notes);
    let file = folder.path().join(".wslconfig");
    assert_eq!(
        std::fs::read_to_string(&file).unwrap(),
        "[wsl2]\nprocessors=14\nmemory=24GB\n"
    );
    // Nothing ran, so the limit counts at once.
    assert_eq!(count(&fake, "--shutdown"), 1);
    assert_eq!(count(&fake, "-u root"), 0);
    assert!(ready.lines.contains(&("memory", "24 GB".to_owned())));
    assert!(ready.lines.contains(&("cores", "14".to_owned())));
    assert!(ready.lines.contains(&("disk", "up to 150 GB".to_owned())));

    let again = bring(&fake, folder.path(), Some("debian"), true).unwrap();
    assert_eq!(again.distribution, "Debian");
    assert_eq!(
        count(&fake, "--shutdown"),
        1,
        "nothing changed the second time"
    );
}

#[test]
fn a_limit_that_a_person_set_stays() {
    let (fake, folder) = machine();
    let file = folder.path().join(".wslconfig");
    std::fs::write(&file, "[wsl2]\nmemory=6GB\nprocessors=4\n").unwrap();
    bring(&fake, folder.path(), None, true).unwrap();
    assert_eq!(
        std::fs::read_to_string(&file).unwrap(),
        "[wsl2]\nmemory=6GB\nprocessors=4\n"
    );
    assert_eq!(count(&fake, "--shutdown"), 0);
}

#[test]
fn what_runs_in_wsl_is_not_ended_without_a_word() {
    let (fake, folder) = machine();
    fake.answer(&["--list --running"], Fake::ok("O\0l\0d\0\r\0\n\0"));
    let ready = bring(&fake, folder.path(), None, false).unwrap();
    assert_eq!(count(&fake, "--shutdown"), 0);
    assert!(
        ready.notes[0].contains("What runs in Old ends then"),
        "{:?}",
        ready.notes
    );

    // What a container program keeps for itself ends too.
    fake.answer(&["--list --running"], Fake::ok("docker-desktop\r\n"));
    fake.answer(
        &["-d Debian --exec sh -s"],
        Fake::ok(&FIT.replace("systemd=yes\n", "")),
    );
    let refused = bring(&fake, folder.path(), None, false).unwrap_err();
    assert!(hint(&refused).contains("--restart"), "{}", hint(&refused));
    assert!(
        hint(&refused).contains("docker-desktop"),
        "{}",
        hint(&refused)
    );
    assert_eq!(count(&fake, "--shutdown"), 0);
}

#[test]
fn a_bare_distribution_gets_systemd_the_programs_and_cdeck() {
    let (fake, folder) = machine();
    let bare = "user=ada\nuid=1000\nmemory=8\nend=yes\n";
    let up = "user=ada\nuid=1000\nsystemd=yes\nhas=git\nmemory=8\nend=yes\n";
    fake.script(
        &["-d Debian --exec sh -s <<\necho \"user="],
        vec![Fake::ok(bare), Fake::ok(up), Fake::ok(FIT)],
    );
    fake.answer(&["cat /etc/wsl.conf"], Fake::ok("[user]\ndefault=ada\n"));
    let ready = bring(&fake, folder.path(), None, false).unwrap();
    assert!(ready.lines.contains(&("cdeck", "cdeck 9.9.9".to_owned())));
    let log = fake.log();
    let at = |words: &str| {
        log.iter()
            .position(|call| call.contains(words))
            .unwrap_or_else(|| panic!("{words} in {log:#?}"))
    };
    let order = [
        at("-u root --exec tee /etc/wsl.conf <<[user]\ndefault=ada\n\n[boot]\nsystemd=true\n"),
        at("--shutdown"),
        at("apt-get install -y"),
        at("-u root --exec loginctl enable-linger ada"),
        at("systemctl --user start dbus.socket"),
        at("https://gramini-tech.github.io/zclaude/install"),
    ];
    assert!(order.is_sorted(), "{order:?}");
    assert!(ready.notes.is_empty(), "{:?}", ready.notes);
    assert!(log[order[2]].contains("-u root"));
    assert!(
        !log[order[4]].contains("-u root"),
        "the bus is the person's"
    );
    assert!(!log[order[5]].contains("-u root"), "cdeck is the person's");
}

/// 25 Dec 2026, in Debian's own image for WSL: the packages bring the bus, and nothing starts it.
#[test]
fn a_session_bus_that_does_not_start_is_told_and_nothing_else_stops() {
    let (fake, folder) = machine();
    fake.answer(
        &["-d Debian --exec sh -s"],
        Fake::ok(&FIT.replace("has=bus\n", "")),
    );
    fake.answer(&["start dbus.socket"], Fake::failed(5, "Unit not found."));
    let ready = bring(&fake, folder.path(), None, true).unwrap();
    assert!(
        ready.notes[0].contains("limits") && ready.notes[0].contains("Unit not found"),
        "{:?}",
        ready.notes
    );
}

#[test]
fn each_thing_that_only_a_person_can_do_is_said_with_its_command() {
    let (fake, folder) = machine();
    let says = |fake: &Fake, wanted| hint(&bring(fake, folder.path(), wanted, false).unwrap_err());
    assert!(says(&fake, Some("Arch")).contains("One of: Debian, Old."));
    assert!(says(&fake, Some("Old")).contains("wsl --set-version Old 2"));

    fake.answer(
        &["-d Debian --exec sh -s"],
        Fake::failed(1, "W\0S\0L\0 \0b\0r\0o\0k\0e\0"),
    );
    assert!(says(&fake, None).contains("WSL broke"));

    fake.answer(&["wsl --version"], Fake::failed(1, ""));
    assert!(says(&fake, None).contains("wsl --install --no-distribution"));
}

/// 27 Dec 2026, on a laptop where Debian had waited for its first window since it was installed.
#[test]
fn a_distribution_with_root_alone_gets_an_account_and_a_disk_that_the_drive_can_hold() {
    let (fake, _) = machine();
    let folder = tempfile::tempdir().unwrap();
    let folder = folder.path().join("Ada Lovelace");
    std::fs::create_dir(&folder).unwrap();
    let new = format!("user=root\nuid=0\nsystemd=yes\n{HUGE}\nend=yes\n");
    fake.script(
        &["-d Debian --exec sh -s <<\necho \"user="],
        vec![Fake::ok(&new), Fake::ok(FIT)],
    );
    fake.answer(&["useradd"], Fake::ok("account=adalovelace\n"));
    fake.answer(&["cat /etc/wsl.conf"], Fake::ok("[boot]\nsystemd=true\n"));
    let ready = bring(&fake, &folder, None, false).unwrap();
    assert!(ready.notes.is_empty(), "{:?}", ready.notes);
    let log = fake.log();
    let at = |words: &str| {
        log.iter()
            .position(|call| call.contains(words))
            .unwrap_or_else(|| panic!("{words} in {log:#?}"))
    };
    let order = [
        at("  name=adalovelace\n"),
        at("tee /etc/wsl.conf <<[boot]\nsystemd=true\n\n[user]\ndefault=adalovelace\n"),
        at("--shutdown"),
        // 201 GB of room, less 25 of the drive and 8 for the swap file.
        at("--manage Debian --resize 168GB"),
    ];
    assert!(order.is_sorted(), "{order:?}");
    assert!(log[order[0]].contains("-u root"));

    // Where Windows goes on opening it as root, nothing is put into root's home.
    fake.answer(&["-d Debian --exec sh -s"], Fake::ok(&new));
    fake.answer(&["useradd"], Fake::ok("account=adalovelace\n"));
    let refused = hint(&bring(&fake, &folder, None, false).unwrap_err());
    assert!(refused.contains("still opens as root"), "{refused}");
    // An account that could not be made ends it.
    fake.answer(&["useradd"], Fake::failed(1, "useradd: no space left"));
    let refused = hint(&bring(&fake, &folder, None, false).unwrap_err());
    assert!(refused.contains("no space left"), "{refused}");
}

/// The person's files are on it: they are told, and decide.
#[test]
fn a_disk_in_use_that_may_outgrow_its_drive_is_told_and_left() {
    let (fake, folder) = machine();
    let huge = FIT.replace("disk=157286400", HUGE);
    fake.answer(&["-d Debian --exec sh -s"], Fake::ok(&huge));
    let ready = bring(&fake, folder.path(), None, false).unwrap();
    assert!(
        ready.notes[0].contains("wsl --manage Debian --resize 168GB"),
        "{:?}",
        ready.notes
    );
    assert_eq!(count(&fake, "--resize"), 0);
}

#[test]
fn what_windows_keeps_follows_the_machine() {
    let gigabytes = |n: u64| Some(n << 30);
    let terabyte = Some(1007 << 20);
    let with = |drive, free, disk| Host {
        memory: gigabytes(32),
        processors: Some(4),
        drive: gigabytes(drive),
        free: gigabytes(free),
        disk: gigabytes(disk),
    };
    assert_eq!(with(2000, 1500, 1).growth(terabyte), Growth::Fits);
    // A twentieth of a large drive, 20 GB of a small one, and the swap file's 8.
    assert_eq!(with(1000, 800, 100).growth(terabyte), Growth::To(842));
    assert_eq!(with(200, 100, 10).growth(terabyte), Growth::To(82));
    assert_eq!(with(200, 30, 100).growth(terabyte), Growth::NoRoom);
    assert_eq!(Host::default().growth(terabyte), Growth::Fits, "not known");

    let limits = |processors| {
        let host = Host {
            processors: Some(processors),
            ..Host::default()
        };
        host.limits()
    };
    assert_eq!(limits(4), [("processors", "3".to_owned())]);
    assert_eq!(limits(32), [("processors", "28".to_owned())]);
    assert_eq!(limits(2), []);

    for (folder, name) in [("Ada", "ada"), ("4d.Zoë_x", "dzo_x"), ("李", "cdeck")] {
        assert_eq!(host::account(Path::new(folder)), name);
    }
}

#[test]
fn a_machine_without_a_distribution_gets_one() {
    let (fake, folder) = machine();
    let none = "  NAME  STATE  VERSION\n* docker-desktop Stopped 2\n";
    fake.script(&["--list --verbose"], vec![Fake::ok(none), Fake::ok(LIST)]);
    bring(&fake, folder.path(), None, false).unwrap();
    assert_eq!(count(&fake, "wsl --install -d Debian --no-launch"), 1);

    fake.answer(&["--list --verbose"], Fake::ok(none));
    fake.answer(&["--install -d Arch"], Fake::failed(1, "no network"));
    let refused = hint(&bring(&fake, folder.path(), Some("Arch"), false).unwrap_err());
    assert!(refused.contains("no network"), "{refused}");
}

#[test]
fn an_installer_that_leaves_no_cdeck_is_no_success() {
    let (fake, folder) = machine();
    // As it was on a machine where the newest published release still had another name.
    fake.answer(
        &["-d Debian --exec sh -s"],
        Fake::ok(&FIT.replace("cdeck=cdeck 9.9.9\n", "")),
    );
    let error = hint(&bring(&fake, folder.path(), None, false).unwrap_err());
    assert!(
        error.contains("could not be installed in Debian") && error.contains("published"),
        "{error}"
    );
}

#[test]
fn a_distribution_without_systemd_ends_with_the_reason() {
    let (fake, folder) = machine();
    fake.answer(
        &["-d Debian --exec sh -s"],
        Fake::ok(&FIT.replace("systemd=yes\n", "")),
    );
    fake.answer(&["cat /etc/wsl.conf"], Fake::ok("[boot]\nsystemd = true\n"));
    let error = bring(&fake, folder.path(), None, false).unwrap_err();
    assert!(
        hint(&error).contains("runs without systemd"),
        "{}",
        hint(&error)
    );
    assert_eq!(count(&fake, "tee"), 0);
    assert_eq!(count(&fake, "--shutdown"), 1);
}

#[test]
fn a_persons_wslconfig_keeps_its_lines_and_its_limit() {
    let own = "\u{feff}# mine\r\n[WSL2]\r\nMemory = 6GB\r\nswap=0\r\n";
    assert_eq!(ini::or_else(own, "wsl2", "memory", "24GB"), None);
    assert_eq!(
        ini::set(own, "wsl2", "memory", "24GB").unwrap(),
        "\u{feff}# mine\r\n[WSL2]\r\nmemory=24GB\r\nswap=0\r\n"
    );
    // The same word under another heading is another setting.
    assert_eq!(
        ini::or_else("[experimental]\nmemory=1\n", "wsl2", "memory", "24GB").unwrap(),
        "[experimental]\nmemory=1\n\n[wsl2]\nmemory=24GB\n"
    );
    assert_eq!(
        ini::or_else("[wsl2]\n# memory=4GB\n", "wsl2", "memory", "24GB").unwrap(),
        "[wsl2]\nmemory=24GB\n# memory=4GB\n"
    );
    assert_eq!(
        ini::set("[boot]\nsystemd=TRUE", "boot", "systemd", "true"),
        None
    );
}

#[test]
fn the_scripts_run_in_a_plain_shell() {
    for text in [
        look::LOOK,
        look::PACKAGES,
        look::BUS,
        &look::installer(),
        &look::account("ada"),
    ] {
        let ran = crate::model::proc::run(
            std::process::Command::new("sh").arg("-n"),
            Some(text),
            Duration::from_secs(10),
        );
        // No `sh`, no check: Windows without Git.
        if let Ok(ran) = ran {
            assert!(ran.ok, "{}", ran.stderr);
        }
    }
    if cfg!(unix) {
        let ran = crate::model::proc::run(
            std::process::Command::new("sh")
                .arg("-s")
                .env("HOME", "/nowhere"),
            Some(look::LOOK),
            Duration::from_secs(10),
        )
        .unwrap();
        let facts = look::Facts::of(&ran.stdout).unwrap();
        assert!(facts.uid.is_some() && facts.cdeck.is_none(), "{facts:?}");
        assert!(
            facts.disk.is_some() && facts.processors.is_some(),
            "{facts:?}"
        );
    }
    assert_eq!(look::Facts::of("user=ada\nuid=1000\n"), None, "cut short");
}

/// A cdeck in there is asked in words that a cdeck knows.
#[cfg(unix)]
#[test]
fn the_cdeck_in_a_distribution_says_its_version() {
    use std::os::unix::fs::PermissionsExt as _;

    let asked = |word: &str| {
        crate::model::cli::parse(&[word.to_owned()])
            .unwrap()
            .command
    };
    assert_eq!(asked("--version"), "version");
    let folder = tempfile::tempdir().unwrap();
    let program = folder.path().join(".cdeck/bin/cdeck");
    std::fs::create_dir_all(program.parent().unwrap()).unwrap();
    let text = "#!/bin/sh\n[ \"$*\" = --version ] && printf 'cdeck 9.9.9\\nmore\\n'\n";
    std::fs::write(&program, text).unwrap();
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
    let ran = crate::model::proc::run(
        std::process::Command::new("sh")
            .arg("-s")
            .env("HOME", folder.path()),
        Some(look::LOOK),
        Duration::from_secs(10),
    )
    .unwrap();
    let facts = look::Facts::of(&ran.stdout).unwrap();
    assert_eq!(facts.cdeck.as_deref(), Some("cdeck 9.9.9"));
}

const STATE: &str = r#"{"Devices":[
 {"BusId":"4-4","ClientIPAddress":null,"Description":"USB Serial","InstanceId":"USB\\VID_1A86&PID_7523\\5","IsForced":false,"PersistedGuid":"0d2b7f6e-7c7c-4b07-9a53-6c1ab6a3a7f1","StubInstanceId":null},
 {"BusId":"1-2","ClientIPAddress":null,"Description":"Camera","InstanceId":"USB\\VID_0001&PID_0002\\1","IsForced":false,"PersistedGuid":null,"StubInstanceId":null},
 {"BusId":null,"ClientIPAddress":null,"Description":"Gone","InstanceId":"USB\\VID_0003&PID_0004\\2","IsForced":false,"PersistedGuid":"1d2b7f6e-7c7c-4b07-9a53-6c1ab6a3a7f1","StubInstanceId":null}]}"#;

#[test]
fn a_usb_port_is_given_and_taken_back() {
    let folder = tempfile::tempdir().unwrap();
    let home = Home::at(folder.path());
    let fake = Fake::default();
    let restarts = RefCell::new(0);
    let give = |port: Option<&str>, remove: bool| {
        usb::command(&home, &fake, port, remove, &|| {
            *restarts.borrow_mut() += 1;
            Ok(())
        })
    };
    assert!(hint(&give(Some("4-4"), false).unwrap_err()).contains("cdeck setup wsl"));
    let kept = Kept {
        distribution: "Debian".to_owned(),
        usb: Vec::new(),
    };
    kept.write(&home).unwrap();
    fake.answer(&["usbipd state"], Fake::failed(1, ""));
    assert!(hint(&give(None, false).unwrap_err()).contains("winget install"));

    fake.answer(&["usbipd state"], Fake::ok(STATE));
    fake.answer(&["-d Debian --exec sh -s"], Fake::ok(FIT));
    assert!(give(None, false).is_ok());
    assert!(hint(&give(Some("1-2"), false).unwrap_err()).contains("usbipd bind --busid 1-2"));
    assert!(hint(&give(Some("9-9"), false).unwrap_err()).contains("Nothing is plugged in"));
    assert_eq!(*restarts.borrow(), 0);

    give(Some("4-4"), false).unwrap();
    give(Some("4-4"), false).unwrap();
    assert_eq!(Kept::read(&home).unwrap().usb, ["4-4"]);
    assert_eq!(
        count(&fake, "-u root --exec sh -s <<\ncat > /etc/udev/rules.d"),
        2
    );
    assert!(fake.log().iter().any(|call| call.contains("OWNER=\"ada\"")));

    assert!(give(Some("1-2"), true).is_err());
    give(Some("4-4"), true).unwrap();
    assert_eq!(Kept::read(&home).unwrap(), kept);
    assert_eq!(count(&fake, "usbipd detach --busid 4-4"), 1);
    assert_eq!(*restarts.borrow(), 3);
}

#[test]
fn the_service_holds_the_distribution_and_then_each_port() {
    let kept = Kept {
        distribution: "Debian".to_owned(),
        usb: vec!["4-4".to_owned()],
    };
    let commands: Vec<String> = hold::commands(&kept).iter().map(|c| c.join(" ")).collect();
    assert_eq!(
        commands,
        [
            "wsl -d Debian --exec sleep infinity",
            "usbipd attach --wsl=Debian --auto-attach --unplugged --busid=4-4",
        ]
    );
}

#[cfg(unix)]
#[test]
fn what_the_service_holds_is_started_again_after_a_pause() {
    let now = Instant::now();
    let line = |script: &str| {
        hold::Line::new(
            "/bin/sh".into(),
            &["-c"],
            vec![script.to_owned()],
            now + Duration::from_secs(1),
        )
    };
    let mut short = line("exit 0");
    assert!(!short.tend(now), "not before its time");
    assert!(short.tend(now + Duration::from_secs(1)));
    std::thread::sleep(Duration::from_millis(300));
    let seen = now + Duration::from_secs(2);
    assert!(!short.tend(seen), "seen to have ended: a pause first");
    assert!(!short.tend(seen + Duration::from_secs(29)));
    assert!(short.tend(seen + Duration::from_secs(30)));

    // Runs until its input ends, as `cdeck keep` does.
    let mut long = line("read line");
    assert!(long.tend(now + Duration::from_secs(1)));
    std::thread::sleep(Duration::from_millis(100));
    assert!(!long.tend(now + Duration::from_mins(15)), "at work");
}
