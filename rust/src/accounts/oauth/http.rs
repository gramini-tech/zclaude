//! The one blocking call every flow here makes, with a timeout and cdeck's own name on it.
//! Nothing below reads a credential or names one in an error.

use std::sync::OnceLock;
use std::time::Duration;

use serde_json::Value;

use super::Fault;
use crate::model::web;

/// What came back: the status, the headers and the body as text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reply {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: String,
}

impl Reply {
    /// A 2xx status.
    #[must_use]
    pub fn ok(&self) -> bool {
        (200..300).contains(&self.status)
    }

    /// The body as JSON, when it is a JSON value.
    #[must_use]
    pub fn json(&self) -> Option<Value> {
        serde_json::from_str(self.body.trim()).ok()
    }

    /// One header, whatever its case.
    #[must_use]
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }
}

/// What goes out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Body(pub Vec<(String, String)>);

/// The two kinds of body that are sent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Content {
    /// What token endpoints take.
    Form(Body),
    /// What a server takes that registers clients, and an MCP server.
    Json(String),
}

impl Content {
    /// Its type, and how it is sent.
    fn written(&self) -> (&'static str, String) {
        match self {
            Self::Form(Body(pairs)) => {
                let text = url::form_urlencoded::Serializer::new(String::new())
                    .extend_pairs(pairs)
                    .finish();
                ("application/x-www-form-urlencoded", text)
            }
            Self::Json(text) => ("application/json", text.clone()),
        }
    }
}

impl Body {
    /// A form, as every OAuth token endpoint takes it.
    #[must_use]
    pub fn form(pairs: &[(&str, &str)]) -> Self {
        Self(
            pairs
                .iter()
                .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
                .collect(),
        )
    }
}

/// One request: where, with what headers, and which body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Request<'a> {
    pub method: &'a str,
    pub url: &'a str,
    pub headers: Vec<(String, String)>,
    /// `None` for a GET.
    pub body: Option<Content>,
}

impl<'a> Request<'a> {
    /// A GET with these headers.
    #[must_use]
    pub fn get(url: &'a str, headers: &[(&str, &str)]) -> Self {
        Self {
            method: "GET",
            url,
            headers: owned(headers),
            body: None,
        }
    }

    /// A POST of a form.
    #[must_use]
    pub fn post_form(url: &'a str, body: Body) -> Self {
        Self {
            method: "POST",
            url,
            headers: Vec::new(),
            body: Some(Content::Form(body)),
        }
    }

    /// A POST of a JSON value.
    #[must_use]
    pub fn post_json(url: &'a str, body: &Value) -> Self {
        Self {
            method: "POST",
            url,
            headers: Vec::new(),
            body: Some(Content::Json(body.to_string())),
        }
    }

    /// The same request with one more header.
    #[must_use]
    pub fn with(mut self, name: &str, value: &str) -> Self {
        self.headers.push((name.to_owned(), value.to_owned()));
        self
    }
}

fn owned(headers: &[(&str, &str)]) -> Vec<(String, String)> {
    headers
        .iter()
        .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
        .collect()
}

/// How long one token or user call may take.
pub const CALL: Duration = Duration::from_secs(20);
/// How long connecting alone may take.
const CONNECT: Duration = Duration::from_secs(8);

/// The one client of all of them, so that a call finds the line that the one before it opened.
fn client() -> Result<&'static reqwest::blocking::Client, Fault> {
    static CLIENT: OnceLock<Result<reqwest::blocking::Client, String>> = OnceLock::new();
    let made = CLIENT.get_or_init(|| {
        let client = web::waiting()
            .connect_timeout(CONNECT)
            // A token endpoint that answers with a redirect would send the body on: never follow one.
            .redirect(reqwest::redirect::Policy::none());
        client.build().map_err(|why| why.to_string())
    });
    let failed = |why: &String| Fault::Later(format!("No HTTP client could be made: {why}"));
    made.as_ref().map_err(failed)
}

/// Make the call. A transport failure or a timeout is [`Fault::Later`], naming the host only.
pub fn send(request: &Request<'_>, timeout: Duration) -> Result<Reply, Fault> {
    let method = reqwest::Method::from_bytes(request.method.as_bytes())
        .map_err(|_| Fault::Later("Not a request method".to_owned()))?;
    let mut call = client()?.request(method, request.url).timeout(timeout);
    call = call.header("user-agent", crate::providers::wire::USER_AGENT);
    call = call.header("accept", "application/json");
    for (name, value) in &request.headers {
        call = call.header(name.as_str(), value.as_str());
    }
    if let Some(content) = &request.body {
        let (kind, text) = content.written();
        call = call.header("content-type", kind).body(text);
    }
    let response = call.send().map_err(|error| {
        Fault::Later(format!(
            "{} did not answer ({}). Try again later.",
            host(request.url),
            short(&error.to_string())
        ))
    })?;
    let status = response.status().as_u16();
    let headers = response
        .headers()
        .iter()
        .filter_map(|(name, value)| {
            value
                .to_str()
                .ok()
                .map(|value| (name.as_str().to_owned(), value.to_owned()))
        })
        .collect();
    let body = response.text().map_err(|error| {
        Fault::Later(format!(
            "The answer could not be read ({}).",
            short(&error.to_string())
        ))
    })?;
    Ok(Reply {
        status,
        headers,
        body,
    })
}

fn host(url: &str) -> String {
    url::Url::parse(url)
        .ok()
        .and_then(|parsed| parsed.host_str().map(str::to_owned))
        .unwrap_or_else(|| "the service".to_owned())
}

/// A request library's error as one short line: reqwest's wraps its cause in pages of text.
fn short(text: &str) -> String {
    text.lines()
        .next()
        .unwrap_or("")
        .chars()
        .take(160)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::testkit::{Answer, http_server};

    #[test]
    fn a_form_and_its_headers_arrive_as_sent_under_cdecks_name() {
        let (base, seen) = http_server(|_| Answer::ok(&serde_json::json!({ "ok": true })));
        let first = send(
            &Request::post_form(
                &format!("{base}/token"),
                Body::form(&[("grant_type", "x y"), ("client_id", "c&d")]),
            )
            .with("dpop", "proof"),
            CALL,
        )
        .unwrap();
        assert!(first.ok());
        assert_eq!(first.json().unwrap()["ok"], true);
        let asked = seen.lock().unwrap();
        assert_eq!(
            (asked[0].method.as_str(), asked[0].path()),
            ("POST", "/token")
        );
        assert_eq!(asked[0].form("grant_type").as_deref(), Some("x y"));
        assert_eq!(asked[0].form("client_id").as_deref(), Some("c&d"));
        assert_eq!(
            asked[0].header("content-type"),
            Some("application/x-www-form-urlencoded")
        );
        assert_eq!(asked[0].header("dpop"), Some("proof"));
        assert_eq!(asked[0].header("accept"), Some("application/json"));
        assert!(asked[0].header("user-agent").unwrap().starts_with("cdeck/"));
    }

    #[test]
    fn a_failed_status_comes_back_and_a_silent_server_is_try_later() {
        let (base, _) = http_server(|_| Answer::status(503, "busy"));
        let reply = send(
            &Request::get(&format!("{base}/user"), &[("authorization", "Bearer t")]),
            CALL,
        )
        .unwrap();
        assert_eq!((reply.status, reply.body.as_str()), (503, "busy"));
        let (slow, _) = http_server(|_| {
            std::thread::sleep(Duration::from_millis(600));
            Answer::status(200, "{}")
        });
        let fault = send(
            &Request::get(&format!("{slow}/x"), &[]),
            Duration::from_millis(150),
        )
        .unwrap_err();
        assert!(
            matches!(&fault, Fault::Later(text)
                if text.starts_with("127.0.0.1 did not answer (") && text.ends_with("Try again later.")),
            "{fault}"
        );
        let gone = send(&Request::get("http://127.0.0.1:1/x", &[]), CALL).unwrap_err();
        assert!(matches!(gone, Fault::Later(_)));
        assert!(
            !gone.to_string().contains("Bearer"),
            "never a credential in an error"
        );
    }
}
