//! A notification of the system, for a person who looks at no deck.

use std::process::{Command, Stdio};

use serde_json::Value;

/// Show `text`. Where there is no notifier, the decks still say it.
pub fn show(text: &str) {
    let started = notifier(text).and_then(|(program, args)| {
        let mut notifier = Command::new(program);
        let quiet = notifier.args(args).stdin(Stdio::null());
        let quiet = quiet.stdout(Stdio::null()).stderr(Stdio::null());
        quiet.spawn().ok()
    });
    if let Some(mut child) = started {
        std::thread::spawn(move || child.wait());
    }
}

/// The program that shows `text` on this system, and what it is given.
fn notifier(text: &str) -> Option<(&'static str, Vec<String>)> {
    match std::env::consts::OS {
        "macos" => {
            // AppleScript quotes a text as JSON does.
            let text = Value::from(text);
            let script = format!("display notification {text} with title \"cdeck\"");
            Some(("/usr/bin/osascript", vec!["-e".to_owned(), script]))
        }
        "linux" => Some(("notify-send", vec!["cdeck".to_owned(), text.to_owned()])),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_text_with_quotes_stays_one_text() {
        let Some((_, args)) = notifier("\"home\" asks") else {
            return;
        };
        let is_whole = args[1] == "\"home\" asks" || args[1].contains(r#"\"home\" asks" with"#);
        assert!(is_whole, "{args:?}");
    }
}
