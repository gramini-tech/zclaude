//! `web`: a page as text, or a search. The search is done by whichever account's provider offers
//! one; the pages it finds are read with `fetch`. Or what the registries have of packages.

use std::path::Path;
use std::sync::OnceLock;
use std::time::Duration;

use futures_util::future::BoxFuture;
use serde::Deserialize;
use serde_json::{Value, json};

use super::look::media_type;
use super::{Cx, Done, Tool, Touch, kept};
use crate::model::web;
use crate::native::drive::Asker;
use crate::native::gate::act::Act;
use crate::native::gate::hooks::LONGEST;
use crate::session::block::{Block, Ref};
use crate::session::event::RunEnd;

/// What is shown of a page; all of it is a pile.
const SHOWN: usize = 24 * 1024;
const PAGE_MAX: usize = 10 * 1024 * 1024;
const LIMIT: Duration = Duration::from_secs(60);

mod packages;
mod search;

use search::search;

pub struct Web;

/// The way out.
#[derive(Debug, Default)]
pub struct Net {
    client: OnceLock<Result<reqwest::Client, String>>,
    /// Who has a provider search.
    asker: Option<Asker>,
}

impl Net {
    #[must_use]
    pub const fn new(asker: Asker) -> Self {
        Self {
            client: OnceLock::new(),
            asker: Some(asker),
        }
    }

    fn client(&self) -> Result<&reqwest::Client, String> {
        let client = self.client.get_or_init(|| {
            web::client()
                .user_agent(concat!("cdeck/", env!("CARGO_PKG_VERSION")))
                .redirect(reqwest::redirect::Policy::limited(5))
                .connect_timeout(Duration::from_secs(15))
                .timeout(LIMIT)
                .build()
                .map_err(|error| {
                    format!(
                        "The web cannot be reached: {}",
                        crate::model::api::reason(&error)
                    )
                })
        });
        client.as_ref().map_err(Clone::clone)
    }

    /// Send JSON to an address of the person's; its status and what it answered.
    pub async fn post(
        &self,
        url: &str,
        headers: Vec<(String, String)>,
        body: &str,
    ) -> Result<(u16, String), String> {
        let reason = |error: reqwest::Error| crate::model::api::reason(&error);
        let mut request = self.client()?.post(url).timeout(LONGEST);
        for (name, value) in headers {
            request = request.header(name, value);
        }
        let request = request.header("content-type", "application/json");
        let answer = request.body(body.to_owned()).send().await.map_err(reason)?;
        let status = answer.status().as_u16();
        Ok((status, answer.text().await.map_err(reason)?))
    }
}

#[derive(Debug, Deserialize)]
struct Input {
    fetch: Option<String>,
    search: Option<String>,
    #[serde(default)]
    packages: Vec<String>,
}

impl Tool for Web {
    fn name(&self) -> &'static str {
        "web"
    }

    fn about(&self) -> &'static str {
        "`fetch` gives a web page as text, `search` results with their addresses, `packages` (`npm:name`, `cargo:name@1.2`) the newest version of each and its known faults. Never put anything private into it."
    }

    fn input(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "fetch": { "type": "string" },
                "search": { "type": "string" },
                "packages": { "type": "array", "items": { "type": "string" } }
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
            _ => {
                let packages = input.get("packages").cloned().unwrap_or_default();
                let packages: Vec<String> = serde_json::from_value(packages).unwrap_or_default();
                let reached = packages::addresses(&packages);
                reached.iter().map(|url| Act::reach(url)).collect()
            }
        }
    }

    fn run<'a>(&'a self, input: &'a Value, cx: &'a Cx) -> BoxFuture<'a, Done> {
        Box::pin(async move {
            tokio::select! {
                done = found(input, cx) => done.unwrap_or_else(Done::failed),
                () = cx.cancel.cancelled() => Done::stopped(),
            }
        })
    }
}

async fn found(input: &Value, cx: &Cx) -> Result<Done, String> {
    match serde_json::from_value(input.clone()) {
        Ok(Input {
            fetch: Some(at),
            search: None,
            packages,
        }) if packages.is_empty() => fetch(&at, cx).await,
        Ok(Input {
            fetch: None,
            search: Some(query),
            packages,
        }) if packages.is_empty() => search(&query, cx).await,
        Ok(Input {
            fetch: None,
            search: None,
            packages,
        }) => {
            let known = packages::known(cx.net.client()?, packages::FROM, &packages).await?;
            Ok(Done::ok(vec![Block::text(known)]))
        }
        Ok(_) => Err("Give `fetch`, `search` or `packages`, one of them.".to_owned()),
        Err(error) => Err(error.to_string()),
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
        .client()?
        .get(url)
        .header("accept", "text/markdown, text/html;q=0.9, */*;q=0.5")
        .send()
        .await
        .map_err(|error| format!("{at}: {}", crate::model::api::reason(&error)))?;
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
        .map_err(|error| format!("{at}: {}", crate::model::api::reason(&error)))?
    {
        bytes.extend_from_slice(&chunk);
        if bytes.len() > PAGE_MAX {
            return Err(format!("{at} is over 10 MB: fetch it with a command."));
        }
    }
    let mut done = cx
        .blocking(move |cx| read(&bytes, &kind, landed, cx))
        .await?;
    if !status.is_success() {
        done.how = RunEnd::Failed { exit: None };
        done.shown
            .insert(0, Block::text(format!("It answered {status}.")));
    }
    Ok(done)
}

/// What was fetched, as it is shown; `kind` is what it was said to be.
fn read(bytes: &[u8], kind: &str, landed: String, cx: &Cx) -> Result<Done, String> {
    Ok(if media_type(bytes).is_some() {
        let pile = cx.piles.keep(bytes).map_err(|e| e.to_string())?;
        Done::ok(vec![Block::Image { pile, alt: landed }])
    } else if bytes.iter().take(8192).any(|b| *b == 0) || kind.contains("pdf") {
        let pile = cx.piles.keep(bytes).map_err(|e| e.to_string())?;
        let path = cx.piles.path(&pile).unwrap_or_default();
        Done::ok(vec![Block::text(format!(
            "{landed} is no text ({kind}, {} bytes). It is in {}.",
            bytes.len(),
            path.display()
        ))])
    } else {
        let text = String::from_utf8_lossy(bytes);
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
    })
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
        let done = Web.run(&json!({"fetch": format!("{url}/a")}), &cx).await;
        assert!(say_all(&done.shown).contains("plain words"));
        let done = Web.run(&json!({"fetch": format!("{url}/gone")}), &cx).await;
        assert_eq!(done.how, RunEnd::Failed { exit: None });
        let done = Web.run(&json!({"fetch": "file:///etc/passwd"}), &cx).await;
        assert!(say_all(&done.shown).contains("only http"));
    }
}
