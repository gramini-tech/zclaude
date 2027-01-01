//! The run log layer: events in, redacted JSON lines out; filters and switches.

use super::*;
use tracing::dispatcher::{self, Dispatch};

fn layer_to(dir: &Path, level: usize, include: Option<Vec<String>>) -> (Dispatch, Guard, PathBuf) {
    let path = dir.join("run.log");
    let (inbox, outbox) = channel();
    let layer = RunLog {
        inbox: Mutex::new(inbox.clone()),
        level,
        include,
        exclude: vec!["http".to_owned()],
        started: Instant::now(),
        seq: AtomicU64::new(0),
        stderr: None,
        live: AtomicBool::new(true),
    };
    let writer = Writer {
        path: path.clone(),
        file: None,
        failed: false,
    };
    std::thread::spawn(move || run_writer(writer, &outbox, None));
    let guard = Guard { inbox };
    (Dispatch::new(Registry::default().with(layer)), guard, path)
}

#[test]
fn tracing_events_land_as_redacted_json_lines() {
    keep_out("logger-test-secret-77");
    let dir = tempfile::tempdir().unwrap();
    let (dispatch, guard, path) = layer_to(&dir.path().join("nested"), 3, None);
    dispatcher::with_default(&dispatch, || {
        tracing::info!(target: "auth", key = "****abcd", token = "Bearer logger-test-secret-77", n = 3_u64, "credential resolved");
        tracing::debug!(target: "cdeck::router::server", status = 200_i64, "response");
        tracing::trace!(target: "auth", "below the level");
        tracing::info!(target: "http", "excluded category");
        tracing::info!(target: "hyper::proto", "another crate");
    });
    guard.flush();
    let entries = read_log(&path).unwrap();
    assert_eq!(entries.len(), 2);
    let first = entries.first().unwrap();
    assert_eq!(first.get("cat").unwrap(), "auth");
    assert_eq!(first.get("msg").unwrap(), "credential resolved");
    assert_eq!(first.get("seq").unwrap(), 1);
    assert_eq!(first.get("token").unwrap(), "Bearer ****t-77");
    assert_eq!(first.get("n").unwrap(), 3);
    let second = entries.get(1).unwrap();
    assert_eq!(second.get("cat").unwrap(), "router");
    assert_eq!(second.get("level").unwrap(), "debug");
    assert!(
        !std::fs::read_to_string(&path)
            .unwrap()
            .contains("logger-test-secret-77")
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
}

#[test]
fn include_filters_and_categories_parse_as_node_does() {
    let dir = tempfile::tempdir().unwrap();
    let (dispatch, guard, path) = layer_to(dir.path(), 4, Some(vec!["auth".into()]));
    dispatcher::with_default(&dispatch, || {
        tracing::error!(target: "auth", "kept");
        tracing::error!(target: "cli", "not included");
    });
    guard.flush();
    assert_eq!(read_log(&path).unwrap().len(), 1);
    assert_eq!(
        parse_categories(" a, -b ,!c,,"),
        (
            Some(vec!["a".to_owned()]),
            vec!["b".to_owned(), "c".to_owned()]
        )
    );
    assert_eq!(parse_categories(""), (None, Vec::new()));
}

#[test]
fn levels_parse_with_off_meaning_no_log() {
    assert_eq!(parse_level(Some("warn"), 3), Some(1));
    assert_eq!(parse_level(Some(" TRACE "), 3), Some(4));
    assert_eq!(parse_level(Some("bogus"), 3), Some(3));
    assert_eq!(parse_level(None, 3), Some(3));
    for off in ["off", "none", "silent"] {
        assert_eq!(parse_level(Some(off), 3), None);
    }
}

#[test]
fn logging_can_be_turned_off_four_ways() {
    let on = Env::from_pairs([]);
    let base = Options::default();
    assert!(!logging_off(&on, &base, Some(3)));
    assert!(logging_off(
        &on,
        &Options {
            disabled: true,
            ..Options::default()
        },
        Some(3)
    ));
    assert!(logging_off(
        &Env::from_pairs([("CDECK_NO_LOG", "1")]),
        &base,
        Some(3)
    ));
    assert!(logging_off(
        &Env::from_pairs([("CDECK_LOG", "Off")]),
        &base,
        Some(3)
    ));
    assert!(logging_off(&on, &base, None));
}

#[test]
fn the_file_is_explicit_named_by_the_environment_or_a_new_run_log() {
    let env = Env::from_pairs([("CDECK_HOME", "/h")]);
    let (path, prune) = target_file(&env, &Options::default()).unwrap();
    assert!(path.starts_with("/h/logs"));
    assert!(prune.is_some());
    let named = Env::from_pairs([("CDECK_LOG", "/x/y.log")]);
    assert_eq!(
        target_file(&named, &Options::default()).unwrap(),
        (PathBuf::from("/x/y.log"), None)
    );
    let flag = Options {
        file: Some("/z.log".into()),
        ..Options::default()
    };
    assert_eq!(
        target_file(&named, &flag).unwrap().0,
        PathBuf::from("/z.log")
    );
}

#[test]
fn a_command_line_decides_whether_its_run_logs() {
    let parse = |line: &str| {
        crate::model::cli::parse(
            &line
                .split_whitespace()
                .map(str::to_owned)
                .collect::<Vec<_>>(),
        )
        .unwrap()
    };
    let for_line = |line: &str| Options::for_command(&parse(line), &[], "1").disabled;
    assert!(for_line("self log"));
    assert!(for_line("usage --no-log"));
    assert!(!for_line("usage"));
}

#[test]
fn a_run_with_logging_off_returns_at_once() {
    // A guard made and dropped with no writer thread waited forever on its flush: every
    // call of the editor's (its log is off) hung until killed.
    let (done, finished) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let options = Options {
            disabled: true,
            ..Options::default()
        };
        let _ = done.send(init(&Env::from_pairs([]), &options).is_none());
    });
    let returned = finished.recv_timeout(std::time::Duration::from_secs(5));
    assert_eq!(
        returned,
        Ok(true),
        "init with logging off must return None at once"
    );
}

/// Whether a file in `dir` or below it writes to the log.
fn logs(dir: &std::path::Path) -> bool {
    let entries = std::fs::read_dir(dir)
        .unwrap()
        .map(|one| one.unwrap().path());
    let speaks = |text: String| text.contains("tracing::");
    entries.into_iter().any(|at| {
        if at.is_dir() {
            logs(&at)
        } else {
            std::fs::read_to_string(at).is_ok_and(speaks)
        }
    })
}

#[test]
fn every_area_that_writes_to_the_log_can_be_asked_for() {
    let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let dirs = std::fs::read_dir(src)
        .unwrap()
        .map(|one| one.unwrap().path());
    let names = dirs.filter(|at| at.is_dir() && logs(at));
    let names = names.map(|at| at.file_name().unwrap().to_str().unwrap().to_owned());
    let lost: Vec<String> = names
        .filter(|name| category_of(&format!("cdeck::{name}::x")).as_deref() == Some("cli"))
        .collect();
    assert_eq!(lost, [""; 0]);
}

#[test]
fn an_event_is_filed_under_the_area_of_the_module_it_came_from() {
    assert_eq!(
        category_of("cdeck::router::server").as_deref(),
        Some("router")
    );
    assert_eq!(
        category_of("cdeck::mirror::rules::watch").as_deref(),
        Some("mirror")
    );
    assert_eq!(category_of("cdeck::model::store").as_deref(), Some("core"));
    assert_eq!(category_of("cdeck::admin::update").as_deref(), Some("self"));
    assert_eq!(category_of("cdeck").as_deref(), Some("cli"), "the binary");
    assert_eq!(
        category_of("auth").as_deref(),
        Some("auth"),
        "a named category"
    );
    assert_eq!(category_of("hyper::proto"), None, "another crate");
}
