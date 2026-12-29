//! What the head of a skill or a role says in YAML: tables, lists, quoted and plain words, blocks of
//! text. Anchors, tags and several documents in one are in none of them, and are not read.

use serde_json::{Map, Value};

struct Line<'a> {
    /// How far in it begins.
    at: usize,
    text: &'a str,
}

struct Reader<'a> {
    lines: Vec<Line<'a>>,
    next: usize,
}

/// The whole text; a line that makes no sense where it stands is passed over.
#[must_use]
pub fn read(text: &str) -> Value {
    let lines = text.lines().filter_map(|line| {
        let words = line.trim();
        let is_said = !words.is_empty() && !words.starts_with('#');
        let at = line.len() - line.trim_start().len();
        is_said.then_some(Line { at, text: words })
    });
    let mut reader = Reader {
        lines: lines.collect(),
        next: 0,
    };
    reader.block(0)
}

impl<'a> Reader<'a> {
    fn peek(&self) -> Option<&Line<'a>> {
        self.lines.get(self.next)
    }

    /// What stands at least this far in.
    fn block(&mut self, least: usize) -> Value {
        match self.peek() {
            Some(line) if line.at >= least => {
                let at = line.at;
                if entry_of(line.text).is_some() {
                    self.list(at)
                } else {
                    self.table(at)
                }
            }
            _ => Value::Null,
        }
    }

    fn list(&mut self, at: usize) -> Value {
        let mut all = Vec::new();
        while let Some(line) = self.lines.get_mut(self.next).filter(|line| line.at == at)
            && let Some(rest) = entry_of(line.text)
        {
            if rest.is_empty() {
                self.next += 1;
                all.push(self.block(at + 1));
            } else if key_of(rest).is_some() {
                // A table that begins beside the dash.
                line.at += line.text.len() - rest.len();
                line.text = rest;
                let inside = line.at;
                all.push(self.table(inside));
            } else {
                self.next += 1;
                all.push(value_of(rest));
            }
        }
        Value::Array(all)
    }

    fn table(&mut self, at: usize) -> Value {
        let mut all = Map::new();
        while let Some(line) = self.peek().filter(|line| line.at >= at) {
            let (is_ours, text) = (line.at == at, line.text);
            self.next += 1;
            if let Some((key, rest)) = key_of(text).filter(|_| is_ours) {
                let value = self.after(rest, at);
                all.insert(key.to_owned(), value);
            }
        }
        Value::Object(all)
    }

    /// The value of a key at `at`, whose line goes on with `rest`.
    fn after(&mut self, rest: &str, at: usize) -> Value {
        match rest {
            "|" | "|-" | "|+" => Value::String(self.words(at, "\n")),
            ">" | ">-" | ">+" => Value::String(self.words(at, " ")),
            // A list may stand no further in than its key.
            "" if self
                .peek()
                .is_some_and(|l| l.at == at && entry_of(l.text).is_some()) =>
            {
                self.list(at)
            }
            "" => self.block(at + 1),
            _ => match value_of(rest) {
                // Plain words may go on in the lines below, further in.
                Value::String(first) => {
                    let more = self.words(at, " ");
                    Value::String([first, more].join(" ").trim_end().to_owned())
                }
                value => value,
            },
        }
    }

    /// The lines further in than `at`, as text.
    fn words(&mut self, at: usize, between: &str) -> String {
        let mut all = Vec::new();
        while let Some(line) = self.peek().filter(|line| line.at > at) {
            all.push(line.text);
            self.next += 1;
        }
        all.join(between)
    }
}

/// What follows the dash of an entry.
fn entry_of(text: &str) -> Option<&str> {
    let rest = text.strip_prefix('-')?;
    (rest.is_empty() || rest.starts_with(' ')).then(|| rest.trim_start())
}

/// A key and what follows its colon.
fn key_of(text: &str) -> Option<(&str, &str)> {
    if text.starts_with(['"', '\'', '[', '{']) && !text.contains("\":") {
        return None;
    }
    let (key, rest) = text.split_once(':')?;
    (rest.is_empty() || rest.starts_with(' ')).then(|| (unquoted(key.trim()), rest.trim()))
}

/// One value on a line: words, a number, or a list or table within brackets.
fn value_of(text: &str) -> Value {
    let inside = |open: char, close: char| text.strip_prefix(open)?.strip_suffix(close);
    if let Some(inside) = inside('[', ']') {
        let all = split_outside(inside).into_iter();
        return all.filter(|one| !one.is_empty()).map(value_of).collect();
    }
    if let Some(inside) = inside('{', '}') {
        let all = split_outside(inside).into_iter().filter_map(key_of);
        return all
            .map(|(key, rest)| (key.to_owned(), value_of(rest)))
            .collect();
    }
    if text.starts_with(['"', '\'']) {
        let said = serde_json::from_str(text).ok();
        return said.unwrap_or_else(|| unquoted(text).into());
    }
    let plain = text
        .split_once(" #")
        .map_or(text, |(words, _)| words.trim_end());
    let is_plain = matches!(plain, "true" | "false" | "null") || plain.parse::<f64>().is_ok();
    let read = is_plain.then(|| serde_json::from_str(plain).ok()).flatten();
    read.unwrap_or_else(|| plain.into())
}

/// The parts between commas, but not those inside brackets or quotes.
fn split_outside(text: &str) -> Vec<&str> {
    let (mut depth, mut quote) = (0_i32, None);
    let parts = text.split(|c| {
        match (quote, c) {
            (Some(open), c) if open == c => quote = None,
            (None, '"' | '\'') => quote = Some(c),
            (None, '[' | '{' | '(') => depth += 1,
            (None, ']' | '}' | ')') => depth -= 1,
            _ => {}
        }
        c == ',' && depth == 0 && quote.is_none()
    });
    parts.map(str::trim).collect()
}

fn unquoted(text: &str) -> &str {
    let inside = |quote: char| text.strip_prefix(quote)?.strip_suffix(quote);
    inside('"').or_else(|| inside('\'')).unwrap_or(text)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn hooks_and_servers_are_read_as_they_are_written() {
        let text = r#"
name: guard
description: >
  Two lines
  of it: here.
max: 12
tools: [Read, "Bash(git log:*)", 'a, b']
hooks:
  PreToolUse:
    - matcher: "Bash"
      hooks:
        # a comment
        - type: command
          command: "./check.sh \"$X\""
          once: true
  Stop:
  - hooks: [{ type: command, command: ./end.sh }]
mcpServers:
  - github
  - docs:
      type: http
      url: https://docs.example/mcp # theirs
script: |
  one
  two
about: Said on
  two lines.
"#;
        let wanted = json!({
            "name": "guard",
            "description": "Two lines of it: here.",
            "max": 12,
            "tools": ["Read", "Bash(git log:*)", "a, b"],
            "hooks": {
                "PreToolUse": [{ "matcher": "Bash", "hooks": [
                    { "type": "command", "command": "./check.sh \"$X\"", "once": true }
                ] }],
                "Stop": [{ "hooks": [{ "type": "command", "command": "./end.sh" }] }],
            },
            "mcpServers": ["github", { "docs": { "type": "http", "url": "https://docs.example/mcp" } }],
            "script": "one\ntwo",
            "about": "Said on two lines.",
        });
        assert_eq!(read(text), wanted);
    }

    #[test]
    fn what_makes_no_sense_ends_and_says_nothing() {
        for text in [
            "",
            "- ",
            "a",
            ":\n  :",
            "  a: 1\n b: 2\nc",
            "a: [",
            "k:\n    deep: 1\n  less: 2",
        ] {
            let _ = read(text);
        }
        assert_eq!(
            read("url: https://a.example:80/x"),
            json!({ "url": "https://a.example:80/x" })
        );
    }
}
