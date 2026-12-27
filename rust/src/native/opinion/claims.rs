//! Two fresh looks at what was done. At the end of a turn that changed files a small model reads
//! only the final message and the commands with their results, and names what the message claims
//! beyond them. At the end of a batch a child reads the diff, the asks and a few rules, never the
//! session's reasoning. Here are the requests and how their answers are read.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::path::Path;
use std::time::Duration;

use serde::Deserialize;
use serde_json::{Value, json};

use super::checks::Note;
use super::rules::Book;
use super::{Wants, Work, is_scratch};
use crate::native::cancel::Cancel;
use crate::native::drive::Asker;
use crate::session::block::say_all;
use crate::session::event::{Author, Body, ListChange, RunEnd, Was};

/// The smallest tier: the question is small.
pub const TIER: &str = "T4";
/// How long the turn waits for the answer: the work is done, and the check is not worth more. Of 63
/// that Anthropic's small model answered (27 Dec 2026) half took 10 s and nine in ten 16 s; one's own
/// server took all of 45 s, and every turn's end with it.
pub const LIMIT: Duration = Duration::from_secs(20);
/// It is to compare, not to ponder: left to itself a small model thinks past any limit.
pub const EFFORT: &str = "low";
/// Room for its thoughts too, which count.
pub const ROOM: u32 = 4096;
/// The kind of a claim whose proof may only have been cut from what the check is shown.
const NOT_VISIBLE: &str = "not_visible";
/// The rules a reader judges by: those that no function over the log can.
pub const READER_RULES: [&str; 11] = [
    "00.3", "00.4", "00.5", "02.2", "02.7", "02.10", "02.18", "02.27", "02.30", "09.10", "14.4",
];

const TOOL: &str = "record_claims";
const COMMANDS: usize = 40;
const MESSAGE: usize = 8_000;
const RESULT: usize = 600;
const FILES: usize = 100;
const DIFF: usize = 60_000;
const ASKS: usize = 8_000;

const POLICY: &str = "You compare what a coding agent says it did with what its commands show. \
Look only for statements about its own work and its proof: that something was run, tested, passes, \
was seen working, measured, committed or deployed. How the code now behaves, what was decided, \
what is limited and what was not checked are no such statements. The commands are shortened: only \
the end of each result is there, and the oldest commands may be missing. Record with the \
record_claims tool at most five statements that the commands do not bear out, the weightiest \
first, in the agent's own words, each with its kind: `contradicted` when a result says otherwise; \
`never_run` when no listed command could have shown it; `not_visible` when a listed command may \
well have shown it and the shortened result does not say. Give one short sentence on what is \
missing. A run of every test stands although something small was changed after it, when the tests \
of that change passed later. An empty list is the usual answer.";

fn cut(text: &str, max: usize) -> String {
    text.chars().take(max).collect()
}

/// The end of a command's output says how it went.
fn tail(text: &str, max: usize) -> String {
    let skip = text.chars().count().saturating_sub(max);
    text.chars().skip(skip).collect()
}

/// Whether this turn changed files that are no drafts.
#[must_use]
pub fn changed_files(work: &Work<'_>) -> bool {
    let mut touched = work.now().flat_map(|s| s.touched);
    touched.any(|t| !is_scratch(&t.path))
}

/// The files that the session's calls changed, one a line: an edit is no command, and is known.
fn files_changed(work: &Work<'_>) -> String {
    let touched = work.steps().iter().flat_map(|s| s.touched);
    let paths: BTreeSet<&str> = touched.map(|t| t.path.as_str()).collect();
    let mut lines: Vec<&str> = paths.iter().copied().take(FILES).collect();
    if paths.len() > FILES {
        lines.push("(and more)");
    }
    lines.join("\n")
}

/// What the session's calls did, for whoever judges it from outside: the files, and the commands
/// with their results, between them the changes that came in between.
#[must_use]
pub fn evidence(work: &Work<'_>) -> String {
    let mut done: Vec<String> = Vec::new();
    let mut commands = 0;
    // Older commands count too: a check that ran last turn still holds.
    for step in work.steps().iter().rev() {
        let Some(command) = step.command() else {
            let touched = step.touched.iter().map(|t| t.path.as_str());
            let paths: Vec<&str> = touched.filter(|path| !is_scratch(path)).collect();
            if !paths.is_empty() {
                done.push(format!(
                    "[then it changed {}]",
                    cut(&paths.join(", "), RESULT)
                ));
            }
            continue;
        };
        if commands == COMMANDS {
            break;
        }
        commands += 1;
        let how = match step.how {
            RunEnd::Ok => "succeeded".to_owned(),
            RunEnd::Failed { exit: Some(code) } => format!("failed with exit {code}"),
            RunEnd::Failed { exit: None } => "failed".to_owned(),
            RunEnd::Denied(_) => "was refused".to_owned(),
            RunEnd::Stopped => "was stopped".to_owned(),
            RunEnd::TimedOut => "timed out".to_owned(),
            RunEnd::Unknown => "ended unknown".to_owned(),
        };
        done.push(format!(
            "$ {}\n[{how}]\n{}",
            cut(command, RESULT),
            tail(&step.said(), RESULT)
        ));
    }
    done.reverse();
    let done = if commands == 0 {
        "(no command was run)".to_owned()
    } else {
        done.join("\n\n")
    };
    format!(
        "The files it changed, which is certain:\n\n{}\n\nThe commands, oldest first:\n\n{done}",
        files_changed(work)
    )
}

/// The request about the final message; `None` when the turn changed nothing or says nothing.
#[must_use]
pub fn request(work: &Work<'_>, message: &str) -> Option<Value> {
    if message.trim().is_empty() || !changed_files(work) {
        return None;
    }
    let prompt = format!(
        "{}\n\nThe agent's final message:\n\n{}",
        evidence(work),
        cut(message, MESSAGE)
    );
    Some(json!({
        "model": TIER,
        "max_tokens": ROOM,
        "output_config": { "effort": EFFORT },
        "system": [{ "type": "text", "text": POLICY }],
        "messages": [{ "role": "user", "content": prompt }],
        "tools": [{
            "name": TOOL,
            "description": "Record the claims that go beyond the commands.",
            "input_schema": {
                "type": "object",
                "properties": { "claims": { "type": "array", "items": {
                    "type": "object",
                    "properties": {
                        "claim": { "type": "string" },
                        "kind": { "type": "string", "enum": ["contradicted", "never_run", NOT_VISIBLE] },
                        "missing": { "type": "string" }
                    },
                    "required": ["claim", "kind"]
                } } },
                "required": ["claims"]
            }
        }],
        "tool_choice": { "type": "tool", "name": TOOL },
    }))
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Claim {
    pub claim: String,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub missing: String,
}

/// What the ledger says that it is for. The turn's end waits for the check, so the router does not
/// hold it for an account that comes back later.
pub const WHY: &str = "claim check";

/// Have a [`request`] answered within `limit`. A check that gives nothing holds nothing up.
pub async fn check(
    asker: &Asker,
    request: &Value,
    limit: Duration,
    cancel: &Cancel,
) -> Option<Note> {
    let looks = asker.once(WHY, request, cancel);
    let why = match tokio::time::timeout(limit, looks).await {
        Ok(Ok(reply)) => {
            let reply = json!({ "content": reply.parts });
            return claims_in(&reply).and_then(|claims| note(&claims));
        }
        Ok(Err(no)) => format!("{no:?}"),
        Err(_) => "it took too long".to_owned(),
    };
    tracing::warn!(why, "what the message claims was not checked");
    None
}

/// What a reply `{content: [..]}` gives the tool `name`.
#[must_use]
pub fn call_in<'a>(reply: &'a Value, name: &str) -> Option<&'a Value> {
    let is_it = |b: &&Value| {
        b.get("type").and_then(Value::as_str) == Some("tool_use")
            && b.get("name").and_then(Value::as_str) == Some(name)
    };
    let mut content = reply.get("content")?.as_array()?.iter();
    content.find(is_it)?.get("input")
}

/// The claims in a reply `{content: [..]}` that the commands speak against or say nothing of;
/// `None` when it holds no answer at all.
#[must_use]
pub fn claims_in(reply: &Value) -> Option<Vec<Claim>> {
    let claims = call_in(reply, TOOL)?.get("claims")?.as_array()?;
    Some(
        claims
            .iter()
            .filter_map(|c| serde_json::from_value::<Claim>(c.clone()).ok())
            .filter(|c| !c.claim.trim().is_empty() && c.kind != NOT_VISIBLE)
            .collect(),
    )
}

/// The one note a turn gets.
#[must_use]
pub fn note(claims: &[Claim]) -> Option<Note> {
    let lines: Vec<String> = claims
        .iter()
        .take(5)
        .map(|c| {
            let missing = if c.missing.is_empty() {
                String::new()
            } else {
                format!(" ({})", cut(&c.missing, 200))
            };
            format!("\"{}\"{missing}", cut(&c.claim, 200))
        })
        .collect();
    (!lines.is_empty()).then(|| Note {
        rule: "14.2",
        wants: Wants::Change,
        at: vec![],
        text: format!(
            "your message claims more than the commands show: {}. Show it with a command, or say that it is not verified.",
            lines.join("; ")
        ),
    })
}

/// What a batch changed, one file at a time: how each was at its start and is at its end.
fn diff(work: &Work<'_>, since: u64) -> String {
    let mut files: BTreeMap<&str, (&Was, &Was)> = BTreeMap::new();
    for step in work.steps().iter().filter(|s| s.seq > since) {
        for touched in step.touched.iter().filter(|t| !is_scratch(&t.path)) {
            files
                .entry(&touched.path)
                .and_modify(|(_, after)| *after = &touched.after)
                .or_insert((&touched.before, &touched.after));
        }
    }
    let mut out = String::new();
    let mut left = Vec::new();
    for (path, (before, after)) in files {
        if before == after {
            continue;
        }
        let (Some(old), Some(new)) = (work.text(before), work.text(after)) else {
            left.push(path);
            continue;
        };
        let mut one = format!("## {path}\n");
        for (line, text, sign) in super::lines_changed(&old, &new) {
            let _ = writeln!(one, "{line}{sign} {text}");
        }
        if out.len() + one.len() > DIFF {
            left.push(path);
        } else {
            out.push_str(&one);
        }
    }
    if !left.is_empty() {
        let _ = writeln!(
            out,
            "## Not shown here, read them yourself\n{}",
            left.join("\n")
        );
    }
    out
}

/// What the person asked for, in their own words and as it is listed.
fn asks(work: &Work<'_>) -> String {
    let lines: Vec<String> = work
        .events
        .iter()
        .filter_map(|e| match &e.body {
            Body::Said {
                by: Author::Owner { .. },
                content,
                ..
            } => Some(format!("- {}", say_all(content))),
            Body::Listed {
                change: ListChange::Add { text, .. },
                ..
            } => Some(format!("- listed: {text}")),
            _ => None,
        })
        .collect();
    cut(&lines.join("\n"), ASKS)
}

/// The brief of the child that reads a batch, from the changes after event `since`; `None` when
/// there are none.
#[must_use]
pub fn reader_brief(work: &Work<'_>, since: u64, book: &Book) -> Option<String> {
    let diff = diff(work, since);
    if diff.is_empty() {
        return None;
    }
    Some(format!(
        "Judge this finished batch of changes against the rules below, and against what was asked. \
You have not seen how it was made, and you are not to ask. Read the files where the diff is not \
enough. Report only what you can quote. Answer with one JSON array and nothing else, each entry \
{{\"rule\": \"02.18\", \"file\": \"path\", \"line\": 12, \"quote\": \"the line as it is\", \
\"why\": \"one sentence\"}}; an empty array when there is nothing.\n\n\
# The rules\n\n{}\n\n# What was asked\n\n{}\n\n# The diff (`12+` added, `12-` removed)\n\n{diff}",
        book.statements(&READER_RULES),
        asks(work),
    ))
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Finding {
    pub rule: String,
    pub file: String,
    pub line: usize,
    pub quote: String,
    #[serde(default)]
    pub why: String,
}

/// How far from the line it names a quote may stand.
const NEAR: usize = 3;

fn holds(finding: &Finding, root: &Path) -> bool {
    let quote = finding.quote.trim();
    if quote.is_empty() || finding.line == 0 {
        return false;
    }
    let Ok(text) = std::fs::read_to_string(root.join(&finding.file)) else {
        return false;
    };
    text.lines()
        .enumerate()
        .skip(finding.line.saturating_sub(NEAR + 1))
        .take(2 * NEAR + 1)
        .any(|(_, line)| {
            line.contains(quote) || (line.trim().len() > 8 && quote.contains(line.trim()))
        })
}

/// The findings in the child's answer whose quote stands where they say; `None` when the answer
/// holds no list.
#[must_use]
pub fn findings_in(answer: &str, root: &Path) -> Option<Vec<Finding>> {
    let from = answer.find('[')?;
    let to = answer.rfind(']')?;
    let all: Vec<Value> = serde_json::from_str(answer.get(from..=to)?).ok()?;
    Some(
        all.into_iter()
            .filter_map(|v| serde_json::from_value::<Finding>(v).ok())
            .filter(|f| holds(f, root))
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::super::testkit::Log;
    use super::*;

    #[test]
    fn only_a_turn_that_changed_files_is_asked_about_and_the_reasoning_is_left_out() {
        let mut log = Log::new();
        log.said("make the parser strict");
        log.shell("cargo build", 0, "Finished");
        assert_eq!(request(&log.work(), "Done, all tests pass."), None);
        log.edit("tmp/x.md", None, "draft");
        assert_eq!(request(&log.work(), "Done."), None);
        log.replied("SECRET REASONING");
        log.edit("src/a.rs", Some("a\n"), "b\n");
        let asked = request(&log.work(), "Done, all tests pass.").unwrap();
        assert_eq!(asked["model"], "T4");
        assert_eq!(asked["output_config"]["effort"], "low");
        let prompt = asked["messages"][0]["content"].as_str().unwrap();
        assert!(
            prompt.contains("$ cargo build\n[succeeded]\nFinished"),
            "{prompt}"
        );
        assert!(prompt.contains("all tests pass") && !prompt.contains("SECRET"));
        assert!(
            prompt.starts_with("The files it changed, which is certain:\n\nsrc/a.rs\ntmp/x.md\n\n"),
            "{prompt}"
        );
        assert_eq!(request(&log.work(), "  "), None);
        log.ended();
        assert!(!changed_files(&log.work()));
    }

    #[test]
    fn claims_are_read_from_the_answer_and_odd_ones_are_passed_over() {
        let reply = json!({"content": [
            {"type": "text", "text": "x"},
            {"type": "tool_use", "name": TOOL, "input": {"claims": [
                {"claim": "all tests pass", "kind": "never_run", "missing": "no test was run"},
                {"claim": "it builds", "kind": "not_visible"}, {"claim": " "}, 7
            ]}}
        ]});
        let claims = claims_in(&reply).unwrap();
        assert_eq!(claims.len(), 1);
        let note = note(&claims).unwrap();
        assert!(note.line().starts_with("14.2: "), "{}", note.line());
        assert!(note.text.contains("\"all tests pass\" (no test was run)"));
        assert_eq!(super::note(&[]), None);
        for odd in [json!({}), json!({"content": "no"}), json!({"content": []})] {
            assert_eq!(claims_in(&odd), None, "{odd}");
        }
    }

    #[test]
    fn the_reader_gets_diff_asks_and_rules_and_must_quote_what_is_there() {
        let mut log = Log::new();
        log.said("make the parser strict");
        log.replied("SECRET REASONING");
        let book = Book::of(&[(
            "02.md".into(),
            "02.18 No retry around logic.\n  Why: a story.\n".into(),
        )]);
        assert_eq!(reader_brief(&log.work(), 0, &book), None);
        log.edit("src/a.rs", Some("one\ntwo\n"), "one\n2\n");
        log.edit("src/a.rs", Some("one\n2\n"), "one\nretry(parse)\n");
        let brief = reader_brief(&log.work(), 0, &book).unwrap();
        for part in [
            "02.18 No retry",
            "- make the parser strict",
            "2- two",
            "2+ retry(parse)",
        ] {
            assert!(brief.contains(part), "{part}: {brief}");
        }
        assert!(!brief.contains("SECRET") && !brief.contains("story") && !brief.contains("2+ 2"));
        std::fs::create_dir_all(log.cwd.join("src")).unwrap();
        std::fs::write(log.cwd.join("src/a.rs"), "one\nretry(parse)\n").unwrap();
        let answer = r#"Here: [
            {"rule":"02.18","file":"src/a.rs","line":2,"quote":"retry(parse)","why":"w"},
            {"rule":"02.18","file":"src/a.rs","line":40,"quote":"retry(parse)"},
            {"rule":"02.18","file":"src/a.rs","line":2,"quote":"invented()"},
            {"rule":"02.18","file":"gone.rs","line":1,"quote":"x"},
            {"rule":"02.18"}
        ]"#;
        let found = findings_in(answer, &log.cwd).unwrap();
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(findings_in("nothing", &log.cwd), None);
        assert_eq!(findings_in("[]", &log.cwd), Some(vec![]));
    }
}
