//! What a server asks the person while it works, put to them as any question of the session is.

use futures_util::future::BoxFuture;
use serde_json::{Map, Value, json};
use url::Url;

use super::super::{Answer, hear};
use super::Cx;
use super::form::{fields, text};
use crate::native::gate::hooks::{ANSWERED, ASKS, Heard};
use crate::native::gate::person::notice;
use crate::native::mcp::Person;
use crate::session::ask::{Ask, Grant, Scope, Stops, Verdict, Want};
use crate::session::block::Block;
use crate::session::ids::AskId;

/// The person, as the server `name` reaches them through a call.
pub struct Questions<'a> {
    name: &'a str,
    cx: &'a Cx,
}

impl<'a> Questions<'a> {
    pub const fn new(name: &'a str, cx: &'a Cx) -> Self {
        Self { name, cx }
    }

    /// A hook may answer in the person's place, and look at their answer before the server has it.
    async fn by_hooks_or_person(&self, params: &Value) -> Value {
        let kind = text(params, "mode").unwrap_or("form");
        let about = || {
            json!({
                "mcp_server_name": self.name, "message": params.get("message"), "mode": kind,
                "url": params.get("url"), "elicitation_id": params.get("elicitationId"),
                "requested_schema": params.get("requestedSchema"),
            })
        };
        let gate = &self.cx.gate;
        let heard = gate.told(ASKS, self.name, about, self.cx).await;
        let said = match instead(&heard) {
            Some(said) => said,
            None => self.asked(params).await,
        };
        let about = || {
            json!({
                "mcp_server_name": self.name, "mode": kind, "action": said.get("action"),
                "content": said.get("content"), "elicitation_id": params.get("elicitationId"),
            })
        };
        let heard = gate.told(ANSWERED, self.name, about, self.cx).await;
        instead(&heard).unwrap_or(said)
    }

    async fn asked(&self, params: &Value) -> Value {
        let want = match text(params, "mode") {
            Some("url") => page(params),
            _ => Some((form(params), vec![])),
        };
        let Some((want, mut why)) = want else {
            return json!({ "action": "decline" });
        };
        let message = text(params, "message").unwrap_or_default();
        if !message.is_empty() {
            why.insert(0, Block::text(message));
        }
        let ask = Ask {
            id: AskId::fresh(),
            from: self.cx.journal.opened().id.clone(),
            about: None,
            title: format!("The MCP server {} asks", self.name),
            why,
            want,
            recommended: None,
            undoable: false,
            stops: Stops::All,
            until_ms: None,
        };
        notice("elicitation_dialog", ask.title.clone(), self.cx);
        match hear(ask.clone(), self.cx).await {
            Ok(Answer::Given(answer)) => answered(&ask, answer),
            Ok(Answer::Nobody | Answer::Late | Answer::Stopped) => json!({ "action": "cancel" }),
            Err(error) => {
                tracing::error!(%error, "a server's question is not asked");
                json!({ "action": "cancel" })
            }
        }
    }
}

impl Person for Questions<'_> {
    fn answer<'a>(&'a self, params: &'a Value) -> BoxFuture<'a, Value> {
        Box::pin(self.by_hooks_or_person(params))
    }
}

/// The answer that a hook gives in the person's place.
fn instead(heard: &Heard) -> Option<Value> {
    if heard.denies() {
        return Some(json!({ "action": "decline" }));
    }
    let action = heard.word("action")?;
    let content = heard.own("content").cloned();
    Some(match content.filter(|_| action == "accept") {
        Some(content) => json!({ "action": action, "content": content }),
        None => json!({ "action": action }),
    })
}

/// Yes or no.
fn permit(label: &str, what: &str) -> Want {
    Want::Permit {
        grants: vec![Grant {
            label: label.to_owned(),
            what: what.to_owned(),
            scope: Scope::Once,
        }],
    }
}

/// A page to be opened. It is shown whole and never fetched here; the person opens it or does not.
fn page(params: &Value) -> Option<(Want, Vec<Block>)> {
    let address = text(params, "url")?;
    let url = Url::parse(address).ok()?;
    let host = url
        .host_str()
        .filter(|_| matches!(url.scheme(), "https" | "http"))?;
    let mut why = vec![Block::text(format!(
        "It wants you to open a page of {host}:\n\n{url}"
    ))];
    if host.split('.').any(|part| part.starts_with("xn--")) {
        why.push(Block::text(
            "Careful: this address is written with letters of another script, and may look like one that you know.",
        ));
    }
    Some((permit("I have opened it", url.as_str()), why))
}

/// A form; without a field it asks for a yes.
fn form(params: &Value) -> Want {
    let fields = fields(params);
    if fields.is_empty() {
        return permit("Yes", text(params, "message").unwrap_or_default());
    }
    Want::Form { fields }
}

/// The answer as a server knows it.
fn answered(ask: &Ask, answer: Value) -> Value {
    if matches!(ask.want, Want::Permit { .. }) {
        return match ask.verdict(&answer) {
            Verdict::Allow(_) => json!({ "action": "accept", "content": {} }),
            Verdict::Deny(_) => json!({ "action": "decline" }),
        };
    }
    let Value::Object(given) = answer else {
        return json!({ "action": "decline" });
    };
    let given: Map<String, Value> = given.into_iter().filter(|(_, v)| !v.is_null()).collect();
    if given.is_empty() {
        return json!({ "action": "decline" });
    }
    json!({ "action": "accept", "content": given })
}

#[cfg(test)]
mod tests {
    use super::super::super::testkit::cx;
    use super::*;
    use crate::session::ask::{FieldKind, allow};
    use crate::session::event::{Author, Body};

    /// Ask with `params` and answer the question that comes of it.
    async fn put(params: Value, answer: Value) -> (Ask, Value) {
        let (_dir, cx) = cx();
        let questions = Questions::new("shop", &cx);
        let journal = std::sync::Arc::clone(&cx.journal);
        let answers = async {
            loop {
                if let Some(asked) = journal.now().asks.into_iter().next() {
                    let by = Author::Owner { at: "here".into() };
                    let given = Body::Answered {
                        ask: asked.ask.id.clone(),
                        by,
                        value: answer.clone(),
                        assumed: false,
                    };
                    journal.append(given).unwrap();
                    return asked.ask;
                }
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            }
        };
        let (said, ask) = tokio::join!(questions.answer(&params), answers);
        (ask, said)
    }

    #[tokio::test]
    async fn a_form_is_asked_field_by_field_and_answered_as_the_server_knows_it() {
        let params = json!({ "message": "Which size?", "requestedSchema": {
            "type": "object", "required": ["size"], "properties": {
                "size": { "type": "string", "oneOf": [{ "const": "s", "title": "Small" }] },
                "count": { "type": "integer", "minimum": 1 },
                "gift": { "type": "boolean", "default": false },
                "day": { "type": "string", "format": "date" },
            },
        } });
        let answer = json!({ "size": "s", "count": 2, "day": null });
        let (ask, said) = put(params, answer).await;
        assert_eq!(ask.title, "The MCP server shop asks");
        let Want::Form { fields } = &ask.want else {
            panic!("{ask:?}")
        };
        let known: Vec<(&str, bool)> = fields.iter().map(|f| (&*f.key, f.required)).collect();
        assert_eq!(
            known,
            [
                ("size", true),
                ("count", false),
                ("gift", false),
                ("day", false)
            ]
        );
        assert!(
            matches!(&fields[0].is, FieldKind::Choice { options, .. } if options[0].label == "Small")
        );
        assert_eq!(fields[3].is, FieldKind::Date);
        assert_eq!(
            said,
            json!({ "action": "accept", "content": { "size": "s", "count": 2 } })
        );
    }

    #[tokio::test]
    async fn a_page_is_shown_whole_and_only_the_person_opens_it() {
        let params = json!({ "mode": "url", "message": "Pay", "url": "https://xn--pple-43d.example/pay?n=1" });
        let (ask, said) = put(params, allow(0)).await;
        let why = crate::session::block::say_all(&ask.why);
        assert!(
            why.contains("https://xn--pple-43d.example/pay?n=1"),
            "{why}"
        );
        assert!(why.contains("another script"), "{why}");
        assert_eq!(said["action"], "accept");
        let (_, said) = put(json!({ "message": "Delete it?" }), json!({ "deny": "" })).await;
        assert_eq!(said, json!({ "action": "decline" }));
        let (_dir, cx) = cx();
        let odd = json!({ "mode": "url", "url": "javascript:alert(1)" });
        let said = Questions::new("shop", &cx).answer(&odd).await;
        assert_eq!(said["action"], "decline", "it is not even shown");
    }
}
