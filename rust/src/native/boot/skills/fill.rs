//! What is filled into a skill's text before a model reads it: what was written after its name,
//! where things are, and which commands it wants run first.

use std::ops::Range;
use std::path::PathBuf;
use std::sync::LazyLock;

use regex::Regex;

/// The session that a skill is used in, as its text can name it.
#[derive(Debug, Clone, Default)]
pub struct Around {
    pub session: String,
    pub effort: String,
    pub root: PathBuf,
    /// Claude Code's folder.
    pub config: PathBuf,
}

/// `` !`command` `` after a blank or at the start of a line, and a block fenced with `` ```! ``.
static COMMAND: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(
        r"(?ms)^```![^\n]*\n(?P<block>.*?)^```[ \t]*$|(?:^|[ \t])(?P<line>!`(?P<run>[^`\n]+)`)",
    )
    .ok()
});

/// The commands in a text, each with the place that its output takes.
#[must_use]
pub fn commands(text: &str) -> Vec<(Range<usize>, String)> {
    let found = COMMAND.iter().flat_map(|like| like.captures_iter(text));
    let one = |found: regex::Captures<'_>| {
        let (place, run) = match (found.name("block"), found.name("line")) {
            (Some(run), _) => (found.get(0)?, run),
            (None, place) => (place?, found.name("run")?),
        };
        Some((place.range(), run.as_str().trim().to_owned()))
    };
    found.filter_map(one).collect()
}

/// Fill in `$ARGUMENTS`, `$ARGUMENTS[0]`, `$0` and `$name`; whether there was any. `\$` stays a `$`.
#[must_use]
pub fn with_arguments(body: &str, arguments: &str, names: &[String]) -> (String, bool) {
    let given = Given {
        whole: arguments.trim(),
        words: words(arguments),
        names,
    };
    let mut out = String::with_capacity(body.len());
    let mut has_any = false;
    let mut rest = body;
    while let Some((before, after)) = rest.split_once('$') {
        let place = given.place(after);
        let escaped = before.strip_suffix('\\').filter(|_| place.is_some());
        out.push_str(escaped.unwrap_or(before));
        rest = if let Some((value, left)) = place.filter(|_| escaped.is_none()) {
            out.push_str(value);
            has_any = true;
            left
        } else {
            out.push('$');
            after
        };
    }
    out.push_str(rest);
    (out, has_any)
}

/// What was written after a skill's name.
struct Given<'a> {
    whole: &'a str,
    words: Vec<String>,
    names: &'a [String],
}

impl Given<'_> {
    fn word(&self, at: usize) -> &str {
        self.words.get(at).map_or("", String::as_str)
    }

    /// What stands for the place that `after` begins with, behind its `$`, and what follows it.
    fn place<'t>(&self, after: &'t str) -> Option<(&str, &'t str)> {
        let all = self.all(after).or_else(|| self.numbered(after));
        all.or_else(|| self.named(after))
    }

    /// `ARGUMENTS`, or one of them by its number.
    fn all<'t>(&self, after: &'t str) -> Option<(&str, &'t str)> {
        let rest = after.strip_prefix("ARGUMENTS")?;
        let numbered = rest.strip_prefix('[').and_then(|rest| rest.split_once(']'));
        let numbered = numbered.and_then(|(at, left)| Some((self.word(at.parse().ok()?), left)));
        Some(numbered.unwrap_or((self.whole, rest)))
    }

    /// `0` to `9`, and no price such as `10` or `1.50`.
    fn numbered<'t>(&self, after: &'t str) -> Option<(&str, &'t str)> {
        let is_digit = |c: char| c.is_ascii_digit();
        let rest = after.strip_prefix(is_digit)?;
        let is_price = rest.trim_start_matches('.').starts_with(is_digit);
        let at = after.get(..1).filter(|_| !is_price)?.parse().ok()?;
        Some((self.word(at), rest))
    }

    /// The name that the skill has given to one.
    fn named<'t>(&self, after: &'t str) -> Option<(&str, &'t str)> {
        let is_part = |c: char| c.is_alphanumeric() || c == '_' || c == '-';
        let end = after.find(|c| !is_part(c)).unwrap_or(after.len());
        let (name, rest) = after.split_at_checked(end)?;
        let at = self.names.iter().position(|known| known == name)?;
        Some((self.word(at), rest))
    }
}

/// The words of a line as a shell splits it: what is in quotes is one.
fn words(line: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut word: Option<String> = None;
    let mut quote = None;
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        match (quote, c) {
            (Some(open), c) if c == open => quote = None,
            (None, '"' | '\'') => {
                quote = Some(c);
                word.get_or_insert_default();
            }
            (None, c) if c.is_whitespace() => words.extend(word.take()),
            (None | Some('"'), '\\') => word.get_or_insert_default().extend(chars.next()),
            _ => word.get_or_insert_default().push(c),
        }
    }
    words.extend(word);
    words
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arguments_go_where_they_are_named_and_a_price_is_none() {
        let names = ["issue".to_owned(), "branch".to_owned()];
        let fill = |body: &str, given: &str| with_arguments(body, given, &names);
        let given = r#"42 "a branch" x\ y"#;
        let said = fill("$0|$ARGUMENTS[1]|$2|$9|$issue|$branch.", given);
        assert_eq!(said, ("42|a branch|x y||42|a branch.".into(), true));
        assert_eq!(fill("all: $ARGUMENTS", given).0, format!("all: {given}"));
        for kept in ["costs $10 or $1.50", "$HOME and $issues"] {
            assert_eq!(fill(kept, "a"), (kept.into(), false));
        }
        assert_eq!(fill(r"\$0 is $0, \$HOME", "a").0, r"$0 is a, \$HOME");
    }

    #[test]
    fn commands_are_found_where_they_are_meant_to_run() {
        let text =
            "Now: !`git log -3`\nnot!`this` nor `!that`\n```!\ngit status\ngit diff\n```\nend";
        let found = commands(text);
        let runs: Vec<&str> = found.iter().map(|(_, run)| run.as_str()).collect();
        assert_eq!(runs, ["git log -3", "git status\ngit diff"]);
        let places: Vec<&str> = found.iter().map(|(at, _)| &text[at.clone()]).collect();
        assert_eq!(places, ["!`git log -3`", "```!\ngit status\ngit diff\n```"]);
    }
}
