//! The plain pages that a browser is shown when it comes back from a sign-in.

use std::io::{Read as _, Write as _};
use std::net::{Shutdown, TcpStream};
use std::time::Duration;

/// How long a browser has to take its answer.
const TAKES: Duration = Duration::from_millis(500);

/// Answer one request with a plain page of this `content`.
pub fn page(stream: &TcpStream, status: u16, content: &str) {
    let body = format!("{HEAD}{content}</body></html>");
    let text = format!(
        "HTTP/1.1 {status} X\r\ncontent-type: text/html; charset=utf-8\r\ncache-control: no-store\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
        body.len()
    );
    let mut stream = stream;
    let _ = stream.write_all(text.as_bytes());
    let _ = stream.shutdown(Shutdown::Write);
    // A connection that is closed over something unread takes the answer with it, on Windows above all.
    let _ = stream.set_read_timeout(Some(TAKES));
    let mut rest = [0; 1024];
    while matches!(stream.read(&mut rest), Ok(1..)) {}
}

const HEAD: &str = "<!doctype html><html lang=\"en\"><meta charset=\"utf-8\"><title>cdeck</title><body style=\"font:16px system-ui;max-width:34rem;margin:12vh auto;color:#1a1a1a\">";
pub const NO_REDIRECT: &str = "<h1>Only the browser's redirect is answered here.</h1>";
pub const NOT_FOUND: &str = "<h1>Not found.</h1>";
pub const NOT_MINE: &str = "<h1>This link belongs to a different sign-in.</h1><p>Close this tab. The one you started is still waiting.</p>";
pub const ALREADY: &str = "<h1>This sign-in is already complete.</h1><p>Close this tab.</p>";

pub fn signed_in(label: &str) -> String {
    format!(
        "<h1>Signed in to {}.</h1><p>You can close this tab and go back to cdeck.</p>",
        escape(label)
    )
}

pub fn failed(label: &str, message: &str) -> String {
    let to = if label.is_empty() {
        String::new()
    } else {
        format!(" to {}", escape(label))
    };
    format!(
        "<h1>Sign-in{to} did not finish.</h1><p>{}</p><p>Go back to cdeck and start it again.</p>",
        escape(message)
    )
}

/// Text for an HTML page: `&`, `<`, `>` and both quotes escaped.
#[must_use]
pub fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            other => out.push(other),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_a_service_says_is_shown_as_text() {
        assert_eq!(
            escape("<b a=\"x\">&'</b>"),
            "&lt;b a=&quot;x&quot;&gt;&amp;&#39;&lt;/b&gt;"
        );
    }
}
