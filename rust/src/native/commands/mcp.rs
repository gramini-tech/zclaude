//! `/mcp`: the servers, how each stands, and what the person does about one: sign in or out,
//! start it again, have it here or not.

use std::sync::Arc;
use std::time::Duration;

use serde_json::{Value, json};

use super::{At, Line, Shown, reports};
use crate::model::pool::blocking;
use crate::native::boot::servers;
use crate::native::mcp::own;
use crate::native::mcp::{How, Http};
use crate::native::tools::more::Slot;
use crate::session::block::Block;
use crate::session::ids::ItemId;

const TAKES: &str =
    "/mcp takes: login <name>, logout <name>, reconnect <name>, enable <name>, disable <name>.";
/// How often a sign-in is looked at.
const LOOK: Duration = Duration::from_millis(400);
/// A service that has not said by then where one signs in is not going to.
const ADDRESS: Duration = Duration::from_secs(60);

pub async fn does(at: &At, line: &Line) -> Shown {
    let mut words = line.rest.split_whitespace();
    let (Some(what), name) = (words.next(), words.next()) else {
        return Ok(all(at));
    };
    let said = one(at, line, what, name.ok_or(TAKES)?, words.next()).await?;
    Ok(vec![Block::text(said)])
}

/// Do `what` about the server `name`; what to say of it.
async fn one(
    at: &At,
    line: &Line,
    what: &str,
    name: &str,
    address: Option<&str>,
) -> Result<String, String> {
    match what {
        "enable" => return switch(at, name, true).await,
        "disable" => return switch(at, name, false).await,
        _ => {}
    }
    let slot = at.cx.more.slot(name);
    let slot = slot.ok_or_else(|| format!("There is no server {name} here. /mcp lists them."))?;
    match (what, address) {
        ("login", None) => login(at, line, slot).await,
        ("login", Some(address)) => paste(at, &slot, address).await,
        ("logout", _) => logout(at, &slot).await,
        ("reconnect", _) => Ok(again(&slot).await),
        _ => Err(TAKES.to_owned()),
    }
}

fn all(at: &At) -> Vec<Block> {
    let slots = at.cx.more.servers.get();
    if slots.is_empty() {
        return vec![Block::text(
            "No MCP server is set up here. Native reads those of Claude Code and of the project (.mcp.json); `cdeck setup mcp add` puts one on its own list.",
        )];
    }
    let rows = slots.iter().map(|slot| {
        let name = &slot.server.name;
        let help = if slot.wants_sign_in() {
            format!(": /mcp login {name}")
        } else {
            String::new()
        };
        (name.clone(), format!("{}{help}", slot.stands()))
    });
    vec![reports::pairs("MCP servers", "", rows), Block::text(TAKES)]
}

async fn again(slot: &Arc<Slot>) -> String {
    let name = &slot.server.name;
    match slot.again().await {
        Ok(card) => format!("{name} runs, with {} tools.", card.tools.len()),
        Err(error) => format!("{name}: {error}."),
    }
}

async fn switch(at: &At, name: &str, is_on: bool) -> Result<String, String> {
    let (places, env, of) = (at.places(), at.env.clone(), name.to_owned());
    let now = blocking(move || {
        own::switch(&places.home, &places.root, &of, is_on)?;
        servers::of(&places, &env).map_err(|fault| fault.to_string())
    });
    let (servers, _) = now.await?;
    let is_there = servers.iter().any(|server| server.name == name);
    at.cx.more.set_servers(servers);
    at.cx.gate.outdate();
    Ok(match (is_on, is_there) {
        (true, true) => format!("{name} is there in this project from now on."),
        (true, false) => {
            format!("There is no server {name}, or it is off in Claude Code's own settings.")
        }
        (false, _) => format!("{name} is off in this project. /mcp enable {name} brings it back."),
    })
}

fn web(slot: &Slot) -> Result<&Http, String> {
    match &slot.server.how {
        How::Http(http) => Ok(http),
        How::Program { .. } => Err(format!(
            "{} is a program on this machine, which signs in by itself.",
            slot.server.name
        )),
    }
}

/// One step of the login, which the daemon has.
async fn step(at: &At, step: Value) -> Result<Value, String> {
    let own = at.cx.journal.opened().id.clone();
    at.cx.team.server_login(&own, &step).await
}

async fn paste(at: &At, slot: &Slot, address: &str) -> Result<String, String> {
    let url = &web(slot)?.url;
    step(at, json!({ "step": "code", "url": url, "code": address })).await?;
    Ok("Handed over; you hear at once whether it was right.".to_owned())
}

async fn logout(at: &At, slot: &Arc<Slot>) -> Result<String, String> {
    let url = &web(slot)?.url;
    step(at, json!({ "step": "logout", "url": url })).await?;
    Ok(format!("Signed out. {}", again(slot).await))
}

/// Begin a sign-in and show where; what comes of it is shown by itself when it ends.
async fn login(at: &At, line: &Line, slot: Arc<Slot>) -> Result<String, String> {
    let http = web(&slot)?;
    let url = http.url.clone();
    step(
        at,
        json!({ "step": "start", "url": url, "given": http.given }),
    )
    .await?;
    let has_page = |flow: &Value| flow.get("url").is_some_and(Value::is_string);
    let begun = tokio::time::timeout(ADDRESS, until(at, &url, has_page)).await;
    let flow = begun.map_err(|_| "Its service does not say where one signs in.")??;
    let Some(page) = flow.get("url").and_then(Value::as_str) else {
        return Err(outcome(&flow));
    };
    let name = slot.server.name.clone();
    let text = format!(
        "Open this page to sign in to {name}:\n\n{page}\n\nIf your browser runs on another machine than this session, it ends on a page that does not open. Then say `/mcp login {name} <the address of that page>`."
    );
    let (at, later) = (at.clone(), line.asked.clone());
    tokio::spawn(async move {
        let over = until(&at, &url, |_| false).await;
        let text = match over {
            Ok(flow) if flow.pointer("/result/ok") == Some(&Value::Bool(true)) => {
                format!("Signed in. {}", again(&slot).await)
            }
            Ok(flow) => outcome(&flow),
            Err(why) => why,
        };
        let shown = Line {
            id: ItemId::fresh(),
            asked: later,
            name: String::new(),
            rest: String::new(),
        };
        at.say(&shown, text);
    });
    Ok(text)
}

/// How the sign-in stands once `is_so`, or once it is over.
async fn until(at: &At, url: &str, is_so: impl Fn(&Value) -> bool) -> Result<Value, String> {
    loop {
        let mut stands = step(at, json!({ "step": "look", "url": url })).await?;
        let flow = stands.get_mut("flow").map(Value::take).unwrap_or_default();
        let state = flow.get("state").and_then(Value::as_str);
        if !matches!(state, Some("waiting" | "judging")) || is_so(&flow) {
            return Ok(flow);
        }
        tokio::time::sleep(LOOK).await;
    }
}

/// Why a sign-in ended without a login.
fn outcome(flow: &Value) -> String {
    let of = |key: &str| flow.pointer(key).and_then(Value::as_str);
    let why = of("/result/why").unwrap_or("The sign-in was ended.");
    format!("{why} {}", of("/result/fix").unwrap_or_default())
        .trim_end()
        .to_owned()
}
