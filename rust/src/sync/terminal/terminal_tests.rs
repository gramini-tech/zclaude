use std::sync::atomic::AtomicBool;

use super::*;

fn with_pending(bytes: &[u8]) -> Input {
    Input {
        pending: bytes.to_vec(),
        ended: false,
    }
}

#[test]
fn lines_come_out_one_at_a_time_without_their_newline() {
    let never = AtomicBool::new(false);
    let mut input = with_pending(b"first\r\nsecond\nthird");
    assert_eq!(input.line(&never).as_deref(), Some("first"));
    assert_eq!(input.line(&never).as_deref(), Some("second"));
    input.ended = true;
    assert_eq!(
        input.line(&never),
        None,
        "an unfinished last line is not a line"
    );
}

#[test]
fn a_stopped_read_returns_at_once_and_leaves_what_it_has() {
    let stop = AtomicBool::new(true);
    let mut input = with_pending(b"partial");
    assert_eq!(input.line(&stop), None);
    assert_eq!(input.pending, b"partial");
    let go = AtomicBool::new(false);
    input.pending.extend_from_slice(b" line\n");
    assert_eq!(input.line(&go).as_deref(), Some("partial line"));
}

#[test]
fn a_passphrase_typed_where_there_is_no_terminal_is_one_line() {
    let never = AtomicBool::new(false);
    let mut input = with_pending("pässwörd one\nnext\n".as_bytes());
    assert_eq!(
        input.secret("Sync passphrase", &never),
        Ok(Some("pässwörd one".to_owned()))
    );
    assert_eq!(input.line(&never).as_deref(), Some("next"));
}

/// Told to stop, a wait for input ends though nobody types and the input stays open: this is how an
/// approval ends the question for the passphrase. The test runs itself as a child, whose stdin is
/// a pipe that is never written to.
#[test]
fn a_wait_for_input_ends_when_it_is_told_to_though_nothing_is_typed() {
    const CHILD: &str = "CDECK_TEST_WAITS_FOR_INPUT";
    if std::env::var_os(CHILD).is_some() {
        let stop = AtomicBool::new(false);
        std::thread::scope(|scope| {
            scope.spawn(|| {
                std::thread::sleep(std::time::Duration::from_millis(300));
                stop.store(true, Ordering::Relaxed);
            });
            assert_eq!(Input::new().line(&stop), None);
        });
        return;
    }
    let mut child = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "sync::terminal::terminal_tests::a_wait_for_input_ends_when_it_is_told_to_though_nothing_is_typed",
        ])
        .env(CHILD, "1")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let started = std::time::Instant::now();
    let ended = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break Some(status);
        }
        if started.elapsed() > std::time::Duration::from_secs(20) {
            let _ = child.kill();
            break None;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    };
    assert!(ended.is_some_and(|status| status.success()));
}
