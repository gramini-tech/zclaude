//! `web`: a page as text, or a search. The search is done by whichever account's provider offers
//! one; the pages it finds are read with `fetch`.

use std::path::Path;
use std::sync::OnceLock;
use std::time::Duration;

use serde::Deserialize;
use serde_json::{Value, json};

use super::look::media_type;
use super::{Cx, Done, Tool, Touch, kept};
use crate::harness::Models;
use crate::native::gate::act::Act;
use crate::session::block::{Block, Ref};
use crate::session::event::RunEnd;

/// What is shown of a page; all of it is a pile.
const SHOWN: usize = 24 * 1024;
const PAGE_MAX: usize = 10 * 1024 * 1024;
const LIMIT: Duration = Duration::from_secs(60);
/// The tier that turns a query into a search: the work is the provider's.
const SEARCH_TIER: &str = "T4";

pub struct Web;

/// The way out.
#[derive(Debug, Default)]
pub struct Net {
    client: OnceLock<reqwest::Client>,
    models: Models,
}

impl Net {
    #[must_use]
    pub fn new(models: Models) -> Self {
        Self {
            client: OnceLock::new(),
            models,
        }
    }

    fn client(&self) -> &reqwest::Client {
        self.client.get_or_init(|| {
            reqwest::Client::builder()
                .user_agent(concat!("cdeck/", env!("CARGO_PKG_VERSION")))
                .redirect(reqwest::redirect::Policy::limited(5))
                .connect_timeout(Duration::from_secs(15))
                .timeout(LIMIT)
                .build()
                .unwrap_or_default()
        })
    }
}

#[derive(Debug, Deserialize)]
struct Input {
    fetch: Option<String>,
    search: Option<String>,
}

impl Tool for Web {
    fn name(&self) -> &'static str {
        "web"
    }

    fn about(&self) -> &'static str {
        "The web: `fetch` gives the page at an address as text, `search` gives results with their addresses. Never put anything private into either."
    }

    fn input(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "fetch": { "type": "string", "description": "An address" },
                "search": { "type": "string", "description": "What to look for" }
            }
        })
    }

    fn touch(&self, _: &Value) -> Touch {
        Touch::Reach
    }

    fn acts(&self, input: &Value, _: &Path) -> Vec<Act> {
        let text = |key: &str| input.get(key).and_then(Value::as_str);
        match (text("fetch"), text("search")) {
            (Some(url), _) => vec![Act::reach(url)],
            (None, Some(query)) => {
                vec![Act::harmless("WebSearch", json!({ "query": query }))]
            }
            _ => vec![],
        }
    }

    fn run(&self, input: &Value, cx: &Cx) -> Done {
        let work = async {
            match serde_json::from_value(input.clone()) {
                Ok(Input {
                    fetch: Some(at),
                    search: None,
                }) => fetch(&at, cx).await,
                Ok(Input {
                    fetch: None,
                    search: Some(query),
                }) => search(&query, cx).await,
                Ok(_) => Err("Give `fetch` or `search`, one of them.".to_owned()),
                Err(error) => Err(error.to_string()),
            }
        };
        tokio::runtime::Handle::current().block_on(async {
            tokio::select! {
                done = work => done.unwrap_or_else(Done::failed),
                () = cx.cancel.cancelled() => Done { how: RunEnd::Stopped, ..Done::ok(vec![]) },
            }
        })
    }
}

async fn fetch(at: &str, cx: &Cx) -> Result<Done, String> {
    let at = at.trim();
    let whole = if at.contains("://") {
        at.to_owned()
    } else {
        format!("https://{at}")
    };
    let url = url::Url::parse(&whole).map_err(|error| format!("{at}: {error}"))?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err(format!("{at}: only http and https are fetched."));
    }
    let mut response = cx
        .net
        .client()
        .get(url)
        .header("accept", "text/markdown, text/html;q=0.9, */*;q=0.5")
        .send()
        .await
        .map_err(|error| format!("{at}: {}", reason(&error)))?;
    let status = response.status();
    let landed = response.url().to_string();
    let kind = response
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
        .to_ascii_lowercase();
    let mut bytes = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|error| format!("{at}: {}", reason(&error)))?
    {
        bytes.extend_from_slice(&chunk);
        if bytes.len() > PAGE_MAX {
            return Err(format!("{at} is over 10 MB: fetch it with a command."));
        }
    }
    let mut done = if media_type(&bytes).is_some() {
        let pile = cx.piles.keep(&bytes).map_err(|e| e.to_string())?;
        Done::ok(vec![Block::Image { pile, alt: landed }])
    } else if bytes.iter().take(8192).any(|b| *b == 0) || kind.contains("pdf") {
        let pile = cx.piles.keep(&bytes).map_err(|e| e.to_string())?;
        let path = cx.piles.path(&pile).unwrap_or_default();
        Done::ok(vec![Block::text(format!(
            "{landed} is no text ({kind}, {} bytes). It is in {}.",
            bytes.len(),
            path.display()
        ))])
    } else {
        let text = String::from_utf8_lossy(&bytes);
        let is_page = kind.contains("html") || text.trim_start().starts_with("<!");
        let text = if is_page {
            page(&text)
        } else {
            text.into_owned()
        };
        let (shown, full) = kept(cx, &text, SHOWN);
        Done {
            full,
            ..Done::ok(vec![Block::Code {
                text: shown,
                lang: None,
                at: Some(Ref::Url { url: landed }),
            }])
        }
    };
    if !status.is_success() {
        done.how = RunEnd::Failed { exit: None };
        done.shown
            .insert(0, Block::text(format!("It answered {status}.")));
    }
    Ok(done)
}

/// An error without the address, which may hold more than the words around it need.
fn reason(error: &reqwest::Error) -> String {
    if error.is_timeout() {
        return "it took too long".to_owned();
    }
    let mut inner: &dyn std::error::Error = error;
    while let Some(source) = inner.source() {
        inner = source;
    }
    inner.to_string()
}

/// The words of a page: of its main part, when it says which that is.
fn page(html: &str) -> String {
    let part = |name: &str| {
        let from = html.find(&format!("<{name}"))?;
        let to = html.rfind(&format!("</{name}>"))?;
        html.get(from..to).filter(|p| p.len() > 1000)
    };
    let main = part("main").or_else(|| part("article")).unwrap_or(html);
    let converter = htmd::HtmlToMarkdown::builder()
        .skip_tags(vec![
            "script", "style", "svg", "noscript", "iframe", "template", "nav", "footer",
        ])
        .build();
    let title = html
        .split_once("<title")
        .and_then(|(_, rest)| rest.split_once('>')?.1.split_once("</title>"))
        .map_or("", |(title, _)| title.trim());
    let text = converter.convert(main).unwrap_or_default();
    // Runs of empty lines say nothing.
    let mut out = String::with_capacity(text.len());
    if !title.is_empty() && !text.contains(title) {
        out.push_str(title);
        out.push_str("\n\n");
    }
    let mut empty = 0;
    for line in text.lines() {
        empty = if line.trim().is_empty() { empty + 1 } else { 0 };
        if empty < 2 {
            out.push_str(line.trim_end());
            out.push('\n');
        }
    }
    out
}

async fn search(query: &str, cx: &Cx) -> Result<Done, String> {
    let none = "No account here can search the web. An MCP server may: look with `more`.";
    let body = json!({
        "model": SEARCH_TIER,
        "max_tokens": 4000,
        "tools": [{ "type": "web_search_20250305", "name": "web_search", "max_uses": 2 }],
        "messages": [{ "role": "user", "content": format!(
            "Search the web for this and report what the results say, briefly, each fact with its address:\n{query}"
        ) }],
    });
    let models = &cx.net.models;
    let response = models
        .client()
        .post(format!("{}/v1/messages", models.base))
        .header("anthropic-version", "2023-06-01")
        .header("x-cdeck-token", &models.ticket)
        .header("x-cdeck-why", "search")
        .json(&body)
        .timeout(LIMIT * 2)
        .send()
        .await
        .map_err(|_| none.to_owned())?;
    if !response.status().is_success() {
        tracing::info!(status = %response.status(), "no web search");
        return Err(none.to_owned());
    }
    let reply: Value = response.json().await.map_err(|e| e.to_string())?;
    found(&reply).ok_or_else(|| none.to_owned())
}

/// The results and what was said about them; `None` when no search was made.
fn found(reply: &Value) -> Option<Done> {
    let blocks = reply.get("content")?.as_array()?;
    let kind = |b: &Value, is: &str| b.get("type").and_then(Value::as_str) == Some(is);
    let text = |v: &Value, key: &str| v.get(key).and_then(Value::as_str).map(str::to_owned);
    let results: Vec<&Value> = blocks
        .iter()
        .filter(|b| kind(b, "web_search_tool_result"))
        .collect();
    if results.is_empty() {
        return None;
    }
    let mut lines: Vec<String> = results
        .iter()
        .filter_map(|r| r.get("content")?.as_array())
        .flatten()
        .filter_map(|r| Some(format!("- {}: {}", text(r, "title")?, text(r, "url")?)))
        .collect();
    lines.dedup();
    let words: String = blocks
        .iter()
        .filter(|b| kind(b, "text"))
        .filter_map(|b| text(b, "text"))
        .collect();
    Some(Done::ok(vec![Block::text(format!(
        "{}\n\n{}",
        words.trim(),
        lines.join("\n")
    ))]))
}

#[cfg(test)]
mod tests {
    use super::super::testkit::cx;
    use super::*;
    use crate::model::testkit::{Answer, http_server};
    use crate::session::block::say_all;

    #[test]
    fn a_page_is_its_words() {
        let filler = "word ".repeat(300);
        let html = format!(
            "<html><head><title>T</title><style>x{{}}</style></head><body><nav>menu</nav><main><h1>Head</h1><script>bad()</script><p>See <a href=\"/a\">this</a>.</p><p>{filler}</p></main><footer>foot</footer></body></html>"
        );
        let text = page(&html);
        assert!(
            text.contains("# Head") && text.contains("[this](/a)"),
            "{text}"
        );
        for gone in ["menu", "bad()", "foot", "x{"] {
            assert!(!text.contains(gone), "{gone}");
        }
    }

    #[test]
    fn a_search_that_was_not_made_is_not_an_answer() {
        assert!(found(&json!({"content":[{"type":"text","text":"I think"}]})).is_none());
        let done = found(&json!({"content":[
            {"type":"server_tool_use","name":"web_search"},
            {"type":"web_search_tool_result","content":[{"type":"web_search_result","title":"A","url":"https://a"}]},
            {"type":"text","text":"It is so."},
        ]}));
        assert_eq!(say_all(&done.unwrap().shown), "It is so.\n\n- A: https://a");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 1)]
    async fn an_address_gives_its_text_and_an_error_says_so() {
        let (url, _) = http_server(|request| {
            if request.target == "/gone" {
                Answer::status(404, "not here")
            } else {
                Answer::status(200, "plain words")
            }
        });
        let (_dir, cx) = cx();
        tokio::task::spawn_blocking(move || {
            let done = Web.run(&json!({"fetch": format!("{url}/a")}), &cx);
            assert!(say_all(&done.shown).contains("plain words"));
            let done = Web.run(&json!({"fetch": format!("{url}/gone")}), &cx);
            assert_eq!(done.how, RunEnd::Failed { exit: None });
            let done = Web.run(&json!({"fetch": "file:///etc/passwd"}), &cx);
            assert!(say_all(&done.shown).contains("only http"));
        })
        .await
        .unwrap();
    }
}
