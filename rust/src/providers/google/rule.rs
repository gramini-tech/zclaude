//! The data rule (owner, 21 Dec 2026): Google uses the traffic of an unpaid (free tier) key
//! for training and its reviewers may read it. So a Free profile takes no repository content;
//! repository work goes to Google only on a billing-enabled key (Credits or Metered), whose
//! traffic Google does not train on, and which has a declared budget.
//!
//! The router asks a driver whether an account may be sent such content
//! ([`takes_code`] for this one), and whether a request has any ([`carries_repository`]).
//!
//! What marks a request as carrying repository content:
//! - any `tool_result` block (a file, a grep, a command's output came from the working tree);
//! - any `tool_use` of a tool that reads or edits files (`Read`, `Grep`, `Glob`, `LS`, `Edit`,
//!   `Write`, `MultiEdit`, `NotebookRead`, `NotebookEdit`), because its result follows;
//! - any message text (not the system prompt) that contains a path under the request's working
//!   directory. Claude Code states it in the system prompt as `Primary working directory:`
//!   (or `Working directory:`), which is where it is read from. When the request names none,
//!   only the first two signs apply, so a request with pasted source and no tools is not seen.
//!
//! A request with none of these (a web or documentation question) is taken by every profile.

use serde_json::Value;

use crate::providers::Billing;

/// Tools whose use means the conversation is reading or changing the working tree.
const FILE_TOOLS: [&str; 9] = [
    "Read",
    "Grep",
    "Glob",
    "LS",
    "Edit",
    "Write",
    "MultiEdit",
    "NotebookRead",
    "NotebookEdit",
];

/// Where Claude Code's system prompt states the working directory.
const CWD_LABELS: [&str; 2] = ["Primary working directory:", "Working directory:"];

/// The text of a content value: a string, or the text blocks of an array.
fn texts(content: &Value) -> Vec<&str> {
    match content {
        Value::String(text) => vec![text.as_str()],
        Value::Array(blocks) => blocks
            .iter()
            .filter(|b| b.get("type").and_then(Value::as_str) == Some("text"))
            .filter_map(|b| b.get("text").and_then(Value::as_str))
            .collect(),
        _ => Vec::new(),
    }
}

/// The working directory the request's system prompt states, if it does.
#[must_use]
pub fn working_dir(body: &Value) -> Option<String> {
    let system = body.get("system")?;
    texts(system).into_iter().find_map(|text| {
        CWD_LABELS.iter().find_map(|label| {
            let rest = text.split_once(label)?.1;
            let line = rest.lines().next()?.trim().trim_end_matches('/');
            // An absolute path: `/` alone would match everything.
            (line.starts_with('/') && line.len() > 1
                || line.get(1..3) == Some(":\\") && line.len() > 3)
                .then(|| line.to_owned())
        })
    })
}

/// Whether the request carries repository content, by the signs above.
#[must_use]
pub fn carries_repository(body: &Value) -> bool {
    let cwd = working_dir(body);
    let Some(messages) = body.get("messages").and_then(Value::as_array) else {
        return false;
    };
    messages.iter().any(|message| {
        let content = message.get("content").unwrap_or(&Value::Null);
        if let Value::Array(blocks) = content {
            for block in blocks {
                match block.get("type").and_then(Value::as_str) {
                    Some("tool_result") => return true,
                    Some("tool_use")
                        if block
                            .get("name")
                            .and_then(Value::as_str)
                            .is_some_and(|n| FILE_TOOLS.contains(&n)) =>
                    {
                        return true;
                    }
                    _ => {}
                }
            }
        }
        cwd.as_deref()
            .is_some_and(|dir| texts(content).iter().any(|text| text.contains(dir)))
    })
}

/// Whether a profile of this billing may be sent repository content.
#[must_use]
pub const fn takes_code(billing: &Billing) -> bool {
    !matches!(billing, Billing::Free)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// Whether a profile of this billing takes this request.
    fn takes(body: &Value, billing: &Billing) -> bool {
        takes_code(billing) || !carries_repository(body)
    }

    const FREE: Billing = Billing::Free;
    const METERED: Billing = Billing::Metered {
        daily_budget_usd: 5.0,
    };
    const CREDITS: Billing = Billing::Credits {
        monthly_usd: 10.0,
        rollover_months: 12,
    };

    fn research() -> Value {
        json!({
            "system": [{"type": "text", "text": "You are an agent.\n Primary working directory: /Users/o/work/app\n Is a git repository: true"}],
            "messages": [{"role": "user", "content": "What changed in the Rust 2024 edition?"}]
        })
    }

    #[test]
    fn a_plain_research_question_goes_to_every_billing() {
        for billing in [&FREE, &METERED, &CREDITS] {
            assert!(takes(&research(), billing));
        }
        assert_eq!(
            working_dir(&research()).as_deref(),
            Some("/Users/o/work/app")
        );
    }

    #[test]
    fn a_tool_result_keeps_a_request_off_a_free_profile_only() {
        let mut body = research();
        body["messages"] = json!([
            {"role": "user", "content": "find it"},
            {"role": "assistant", "content": [{"type": "tool_use", "id": "t1", "name": "Bash", "input": {}}]},
            {"role": "user", "content": [{"type": "tool_result", "tool_use_id": "t1", "content": "fn main() {}"}]},
        ]);
        assert!(!takes(&body, &FREE));
        assert!(takes(&body, &METERED) && takes(&body, &CREDITS));
    }

    #[test]
    fn a_file_tool_in_the_history_counts_even_without_its_result() {
        for tool in ["Read", "Grep", "Glob"] {
            let mut body = research();
            body["messages"] = json!([
                {"role": "assistant", "content": [{"type": "tool_use", "id": "t", "name": tool, "input": {}}]},
            ]);
            assert!(!takes(&body, &FREE), "{tool}");
        }
        let mut web = research();
        web["messages"] = json!([
            {"role": "assistant", "content": [{"type": "tool_use", "id": "t", "name": "WebSearch", "input": {}}]},
        ]);
        assert!(
            takes(&web, &FREE),
            "a web search reads nothing of the repository"
        );
    }

    #[test]
    fn a_path_under_the_working_directory_in_a_message_counts() {
        let mut body = research();
        body["messages"] = json!([
            {"role": "user", "content": [{"type": "text", "text": "why does /Users/o/work/app/src/lib.rs fail?"}]}
        ]);
        assert!(!takes(&body, &FREE));
        body["messages"] = json!([
            {"role": "user", "content": "see /Users/o/work/other/src/lib.rs, a different tree"}
        ]);
        assert!(
            takes(&body, &FREE),
            "a path outside the working directory is not the repository"
        );
    }

    #[test]
    fn the_system_prompt_naming_the_directory_is_not_repository_content() {
        // research() names the directory only in `system`.
        assert!(takes(&research(), &FREE));
        let mut unknown = research();
        unknown["system"] = json!("no directory here");
        unknown["messages"] = json!([{"role": "user", "content": "/Users/o/work/app/x"}]);
        assert!(
            takes(&unknown, &FREE),
            "without a stated directory only tools can mark repository work"
        );
    }
}
