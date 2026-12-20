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

#[test]
fn yes_and_y_confirm_and_anything_else_declines() {
    for (typed, want) in [
        ("y\n", true),
        ("YES\n", true),
        (" yes \n", true),
        ("n\n", false),
        ("\n", false),
        ("sure\n", false),
    ] {
        assert_eq!(
            with_pending(typed.as_bytes()).confirm("Delete?"),
            want,
            "{typed:?}"
        );
    }
}
