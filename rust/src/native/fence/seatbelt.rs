//! macOS's own sandbox. Everything is allowed but writing, and writing only where it is.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

pub const PROGRAM: &str = "/usr/bin/sandbox-exec";

/// Runs outside the fence, by its exact path: it is set-user-id, which macOS lets no fenced
/// process run. It writes no file that its caller names.
const FREE: [&str; 1] = ["/bin/ps"];

/// The terminals that are open now. Another program of the same account can read what is typed into
/// one, a password too. What opens a terminal for itself gets a new one and goes on working.
pub fn terminals() -> Vec<PathBuf> {
    let there = std::fs::read_dir("/dev").into_iter().flatten().flatten();
    let named = there.map(|entry| entry.path()).filter(|path| {
        let name = path.file_name().and_then(|name| name.to_str());
        let number = name.and_then(|name| name.strip_prefix("ttys"));
        number.is_some_and(|n| n.len() == 3 && n.bytes().all(|b| b.is_ascii_digit()))
    });
    named.collect()
}

/// The rules; of two that fit, the later counts. Paths have their links resolved: the system
/// judges the real path.
#[must_use]
pub fn profile(write: &[&PathBuf], shut: &[PathBuf], hidden: &[PathBuf], home: &Path) -> String {
    let mut out = String::from("(version 1)\n(allow default)\n(deny file-write*)\n");
    let mut rule = |what: &str, kind: &str, path: &Path| {
        let path = path.to_string_lossy();
        let path = path.replace('\\', "\\\\").replace('"', "\\\"");
        let _ = writeln!(out, "({what} ({kind} \"{path}\"))");
    };
    for path in write {
        rule("allow file-write*", "subpath", path);
    }
    for path in shut {
        rule("deny file-write*", "subpath", path);
    }
    rule("deny file-write*", "subpath", home);
    for path in hidden {
        rule("deny file-read-data file-write*", "subpath", path);
    }
    for path in FREE {
        rule(
            "allow process-exec (with no-sandbox)",
            "literal",
            Path::new(path),
        );
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_path_cannot_end_its_own_rule() {
        let odd = PathBuf::from("/a\")(allow file-write* (subpath \"/");
        let text = profile(&[&odd], &[], &[], Path::new("/h"));
        assert!(text.contains(r#"(subpath "/a\")(allow file-write* (subpath \"/")"#));
    }
}
