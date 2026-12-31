//! A search, which a provider makes: a model turns the words into it and says what was found.

use serde_json::{Value, json};

use super::{Cx, Done, LIMIT};
use crate::model::api::reason;
use crate::native::drive::{Asker, SEARCH};
use crate::native::model::{NoReply, WITHOUT};
use crate::native::silent::Asked;
use crate::session::block::Block;
use crate::session::event::Fault;

/// The tier that turns a query into a search: the work is the provider's.
const TIER: &str = "T4";

pub async fn search(query: &str, cx: &Cx) -> Result<Done, String> {
    asked(query, cx)
        .await
        .and_then(|reply| found(&reply))
        .map_err(|why| unsearched(&why))
}

async fn asked(query: &str, cx: &Cx) -> Result<Value, String> {
    let asker = cx.net.asker.as_ref().ok_or("nobody here can be asked")?;
    loop {
        let (plan, said) = match asked_once(query, asker, cx).await? {
            Asked::Answered(reply) => return Ok(reply),
            Asked::ByProgram(plan, said) => (plan, said),
        };
        if !asker.silent.gives_way(&plan, &said) {
            return said.map_err(unmade);
        }
    }
}

/// Why a plan's program searched for nothing.
fn unmade(why: NoReply) -> String {
    match why {
        NoReply::Failed(fault) => fault.what,
        NoReply::Cancelled(_) => "it was stopped".to_owned(),
        _ => "the account cannot be used now".to_owned(),
    }
}

async fn asked_once(query: &str, asker: &Asker, cx: &Cx) -> Result<Asked<Value>, String> {
    let body = json!({
        "model": TIER,
        "max_tokens": 4000,
        "tools": [{ "type": "web_search_20250305", "name": "web_search", "max_uses": 2 }],
        "messages": [{ "role": "user", "content": format!(
            "Search the web for this and report what the results say, briefly, each fact with its address:\n{query}"
        ) }],
    });
    let models = asker.model().at();
    let response = models
        .client()
        .post(format!("{}/v1/messages", models.base))
        .header("anthropic-version", "2023-06-01")
        .header("x-cdeck-token", &models.ticket)
        .header("x-cdeck-why", SEARCH)
        .header(WITHOUT, asker.silent.named().unwrap_or_default())
        .json(&body)
        .timeout(LIMIT * 2)
        .send()
        .await
        .map_err(|error| reason(&error))?;
    let plan = response.headers().get("x-cdeck-program");
    if let Some(plan) = plan.and_then(|name| name.to_str().ok()) {
        let said = by_its_program(asker, plan, &body, query, cx).await;
        return Ok(Asked::ByProgram(plan.to_owned(), said));
    }
    let status = response.status();
    let reply: Value = response.json().await.map_err(|error| reason(&error))?;
    if status.is_success() {
        return Ok(Asked::Answered(reply));
    }
    let why = reply.pointer("/error/message").and_then(Value::as_str);
    Err(why.unwrap_or(status.as_str()).to_owned())
}

/// The search on a plan that only its maker's program may use.
async fn by_its_program(
    asker: &Asker,
    plan: &str,
    request: &Value,
    query: &str,
    cx: &Cx,
) -> Result<Value, NoReply> {
    let search = asker.search(plan.to_owned(), request, query, &cx.cancel);
    let late = |_| NoReply::Failed(Fault::new("nothing came for too long"));
    tokio::time::timeout(LIMIT * 2, search)
        .await
        .map_err(late)?
}

/// A search that was not made is no search that found nothing, and is not to be read as one.
fn unsearched(why: &str) -> String {
    format!(
        "The search was not made: {}. This says nothing of what there is to find. Fetch an address that you know, or look with `more` for an MCP server that searches; else say that it was not looked up.",
        why.trim_end_matches('.')
    )
}

fn text<'a>(of: &'a Value, key: &str) -> Option<&'a str> {
    of.get(key).and_then(Value::as_str)
}

/// The blocks of a kind in a reply.
fn blocks<'a>(reply: &'a Value, kind: &'a str) -> impl Iterator<Item = &'a Value> {
    let all = reply.get("content").and_then(Value::as_array);
    let all = all.into_iter().flatten();
    all.filter(move |block| text(block, "type") == Some(kind))
}

/// The pages that were found, a line each; why there are none when no search was made. Several
/// may be made for one question: some may fail and another find something.
fn pages(reply: &Value) -> Result<Vec<String>, String> {
    let (mut why, mut made) = ("no account here can search the web", None);
    for result in blocks(reply, "web_search_tool_result") {
        match result.get("content") {
            Some(Value::Array(some)) => made.get_or_insert_with(Vec::new).extend(some),
            failed => {
                let code = failed.and_then(|f| text(f, "error_code"));
                why = code.unwrap_or("it failed");
            }
        }
    }
    let line = |page: &Value| {
        Some(format!(
            "- {}: {}",
            text(page, "title")?,
            text(page, "url")?
        ))
    };
    let mut lines: Vec<String> = made
        .ok_or_else(|| why.replace('_', " "))?
        .into_iter()
        .filter_map(line)
        .collect();
    lines.dedup();
    Ok(lines)
}

/// The results and what was said about them; why there are none when no search was made.
fn found(reply: &Value) -> Result<Done, String> {
    let pages = pages(reply)?;
    let pages = match pages.as_slice() {
        [] => "The search was made and found no page.".to_owned(),
        some => some.join("\n"),
    };
    let words: String = blocks(reply, "text")
        .filter_map(|b| text(b, "text"))
        .collect();
    let said = format!("{}\n\n{pages}", words.trim());
    Ok(Done::ok(vec![Block::text(said)]))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::block::say_all;

    #[test]
    fn a_search_that_was_not_made_is_not_an_answer() {
        assert!(found(&json!({"content":[{"type":"text","text":"I think"}]})).is_err());
        let failed = json!({"type":"web_search_tool_result","content":{"type":"web_search_tool_result_error","error_code":"too_many_requests"}});
        let said = json!({"type":"text","text":"There is nothing on it."});
        let why = found(&json!({"content":[failed, said]})).unwrap_err();
        assert_eq!(why, "too many requests");
        assert!(unsearched(&why).contains("was not made: too many requests. This says nothing"));
        let empty = json!({"type":"web_search_tool_result","content":[]});
        let done = found(&json!({"content":[failed, empty]})).unwrap();
        assert!(say_all(&done.shown).contains("found no page"));
        let done = found(&json!({"content":[
            {"type":"server_tool_use","name":"web_search"},
            {"type":"web_search_tool_result","content":[{"type":"web_search_result","title":"A","url":"https://a"}]},
            {"type":"text","text":"It is so."},
        ]}));
        assert_eq!(say_all(&done.unwrap().shown), "It is so.\n\n- A: https://a");
    }
}
