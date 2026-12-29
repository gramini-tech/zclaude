//! The variables in what a shell printed.

use std::ffi::{OsStr, OsString};

/// Printed before them: a start-up file may print something of its own.
pub const MARK: &str = "cdeck-env-begins";

/// `env`'s lines after the mark; a value that has line breaks takes the lines that follow it.
#[must_use]
pub fn parse(text: &str) -> Option<Vec<(OsString, OsString)>> {
    let (_, text) = text.split_once(&format!("\n{MARK}\n"))?;
    let mut all: Vec<(String, String)> = Vec::new();
    for line in text.lines() {
        let named = line.split_once('=').filter(|(name, _)| {
            !name.is_empty() && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
        });
        match (named, all.last_mut()) {
            (Some((name, value)), _) => all.push((name.to_owned(), value.to_owned())),
            (None, Some((_, value))) => {
                value.push('\n');
                value.push_str(line);
            }
            (None, None) => {}
        }
    }
    let mine = |name: &str| ["SHLVL", "PWD", "OLDPWD", "_"].contains(&name);
    let all: Vec<(OsString, OsString)> = all
        .into_iter()
        .filter(|(name, _)| !mine(name))
        .map(|(name, value)| (name.into(), value.into()))
        .collect();
    all.iter()
        .any(|(name, _)| name == OsStr::new("PATH"))
        .then_some(all)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_a_start_up_file_prints_is_not_a_variable() {
        let said = format!("hello A=1\n\n{MARK}\nPATH=/a:/b\nTWO=x\ny z\nSHLVL=2\n");
        let env = parse(&said).unwrap();
        assert_eq!(
            env,
            [("PATH", "/a:/b"), ("TWO", "x\ny z")].map(|(k, v)| (k.into(), v.into()))
        );
        assert_eq!(parse("PATH=/a\n"), None);
    }
}
