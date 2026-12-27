//! `more`: what is there beyond the fixed tools, found by searching: the tools of MCP servers and
//! the person's skills. Their definitions never enter the frozen prefix. A server starts when one
//! of its tools is used and stops when nobody has used it for a while; what it offers is known
//! from the last time it ran.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, RwLock, Weak};
use std::time::Duration;

use base64::Engine as _;
use futures_util::future::BoxFuture;
use serde::Deserialize;
use serde_json::{Value, json};

use super::shell::{Keeper, ShellEnv};
use super::{Cx, Done, Tool, Touch, kept};
use crate::model::pool::blocking;
use crate::native::boot::roles::Role;
use crate::native::boot::skills::{Skill, first_sentence};
use crate::native::cancel::Cancel;
use crate::native::gate::act::{Act, real};
use crate::native::mcp::{Card, Client, McpError, Offer, Server};
use crate::native::opinion::playbook;
use crate::native::{files, shell_env};
use crate::session::block::Block;
use crate::session::event::RunEnd;

/// A server that nobody has asked for this long is stopped.
const IDLE: Duration = Duration::from_secs(600);
/// How often that is looked at.
const LOOK: Duration = Duration::from_secs(30);
/// Tools that a search shows with how to call them.
const FOUND: usize = 8;
/// What is shown of a result; all of it is a pile.
const SHOWN: usize = 16 * 1024;
/// A definition longer than this is shown without its descriptions.
const SCHEMA: usize = 4 * 1024;

pub struct More;

#[derive(Debug, Default, Deserialize)]
struct Input {
    find: Option<String>,
    #[serde(rename = "use")]
    tool: Option<String>,
    #[serde(default, rename = "input")]
    args: Value,
    skill: Option<String>,
}

impl Tool for More {
    fn name(&self) -> &'static str {
        "more"
    }

    fn about(&self) -> &'static str {
        "What there is beyond these tools. `find` searches the tools of connected MCP servers and the skills by words, and gives each tool's input; with an empty search it lists all by name. `use` calls such a tool, as server.tool, with `input`. `skill` opens a skill: its text is then yours to follow."
    }

    fn input(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "find": { "type": "string" },
                "use": { "type": "string", "description": "server.tool" },
                "input": { "type": "object", "description": "For `use`" },
                "skill": { "type": "string", "description": "A skill's name" }
            }
        })
    }

    fn touch(&self, input: &Value) -> Touch {
        // What another program's tool does, nobody here knows.
        if input.get("use").is_some() {
            Touch::Run
        } else {
            Touch::Read
        }
    }

    fn acts(&self, input: &Value, _: &Path) -> Vec<Act> {
        let input: Input = serde_json::from_value(input.clone()).unwrap_or_default();
        match (input.tool, input.skill) {
            (Some(tool), _) => {
                // As hooks and rules know it.
                let name = format!("mcp__{}", tool.replacen('.', "__", 1));
                let given = if input.args.is_null() {
                    json!({})
                } else {
                    input.args
                };
                vec![Act::other(&name, given)]
            }
            (None, Some(skill)) => vec![Act::harmless("Skill", json!({ "skill": skill }))],
            _ => vec![],
        }
    }

    fn run<'a>(&'a self, input: &'a Value, cx: &'a Cx) -> BoxFuture<'a, Done> {
        Box::pin(async move {
            let input: Input = match serde_json::from_value(input.clone()) {
                Ok(input) => input,
                Err(error) => return Done::failed(error.to_string()),
            };
            match (input.tool, input.skill, input.find) {
                (Some(tool), _, _) => cx.more.call(&tool, &input.args, cx).await,
                (None, Some(skill), _) => cx.more.open(&skill, cx).await,
                (None, None, Some(words)) => Done::ok(vec![Block::text(cx.more.find(&words))]),
                (None, None, None) => Done::failed("Give `find`, `use` or `skill`."),
            }
        })
    }
}

/// How servers are started.
#[derive(Debug, Clone)]
struct Way {
    keeper: Keeper,
    env: Arc<ShellEnv>,
    cwd: PathBuf,
}

/// Everything a session can reach through `more`.
#[derive(Default)]
pub struct Shelf {
    /// Servers used for the first time, whose own words are to be passed on.
    met: Mutex<Vec<String>>,
    skills: RwLock<Arc<Vec<Skill>>>,
    /// What a child can be.
    roles: RwLock<Arc<Vec<Role>>>,
    servers: RwLock<Vec<Arc<Slot>>>,
    /// How to start one; none for a shelf that stays empty.
    way: Option<(Way, PathBuf)>,
}

/// One server: what it offers, and the program when it runs.
struct Slot {
    server: Server,
    way: Way,
    /// Where what it offers is remembered.
    remembered: PathBuf,
    card: Mutex<Option<Card>>,
    /// Held while it starts, so that it starts once.
    client: tokio::sync::Mutex<Option<Arc<Client>>>,
    trouble: Mutex<Option<McpError>>,
}

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Shelf {
    /// `cache` is where what servers offer is remembered, by what their configuration is. One
    /// that was never seen starts at once, beside everything else. Called within the runtime.
    #[must_use]
    pub fn new(
        servers: Vec<Server>,
        skills: Vec<Skill>,
        cache: &std::path::Path,
        keeper: Keeper,
        env: Arc<ShellEnv>,
        cwd: PathBuf,
    ) -> Self {
        let way = Way { keeper, env, cwd };
        let shelf = Self {
            met: Mutex::default(),
            skills: RwLock::new(Arc::new(skills)),
            roles: RwLock::default(),
            servers: RwLock::default(),
            way: Some((way, cache.to_owned())),
        };
        shelf.set_servers(servers);
        shelf
    }

    /// Have these from now on. One that stays as it was goes on running.
    pub fn set_servers(&self, servers: Vec<Server>) {
        let Some((way, cache)) = &self.way else {
            return;
        };
        let had = self.slots();
        let slots = servers.into_iter().map(|server| {
            let same =
                |s: &&Arc<Slot>| s.server.name == server.name && s.server.mark() == server.mark();
            if let Some(slot) = had.iter().find(same) {
                return Arc::clone(slot);
            }
            Slot::new(server, way.clone(), cache)
        });
        let slots = slots.collect();
        *self.servers.write().unwrap_or_else(PoisonError::into_inner) = slots;
    }

    fn slots(&self) -> Vec<Arc<Slot>> {
        let servers = self.servers.read().unwrap_or_else(PoisonError::into_inner);
        servers.clone()
    }

    pub fn skills(&self) -> Arc<Vec<Skill>> {
        Arc::clone(&self.skills.read().unwrap_or_else(PoisonError::into_inner))
    }

    pub fn set_skills(&self, skills: Vec<Skill>) {
        *self.skills.write().unwrap_or_else(PoisonError::into_inner) = Arc::new(skills);
    }

    pub fn roles(&self) -> Arc<Vec<Role>> {
        Arc::clone(&self.roles.read().unwrap_or_else(PoisonError::into_inner))
    }

    pub fn set_roles(&self, roles: Vec<Role>) {
        *self.roles.write().unwrap_or_else(PoisonError::into_inner) = Arc::new(roles);
    }

    /// How each server stands, in words that change only when something did.
    #[must_use]
    pub fn stands(&self) -> BTreeMap<String, String> {
        self.slots()
            .iter()
            .map(|slot| (slot.server.name.clone(), slot.stands()))
            .collect()
    }

    /// What servers that were just used for the first time say about how to use them.
    pub fn met(&self) -> Vec<(String, String)> {
        std::mem::take(&mut *locked(&self.met))
            .into_iter()
            .filter_map(|name| {
                let words = locked(&self.slot(&name)?.card)
                    .as_ref()?
                    .instructions
                    .clone();
                (!words.trim().is_empty()).then_some((name, words))
            })
            .collect()
    }

    fn slot(&self, name: &str) -> Option<Arc<Slot>> {
        self.slots().into_iter().find(|s| s.server.name == name)
    }

    async fn open(&self, name: &str, cx: &Cx) -> Done {
        let skills = self.skills();
        let name = name.trim().trim_start_matches('/');
        let Some(skill) = skills.iter().find(|s| s.name == name) else {
            return Done::failed(format!(
                "There is no skill {name:?}. There is: {}.",
                names(skills.iter().filter(|s| s.offered).map(|s| &*s.name))
            ));
        };
        let whole = || {
            let text = skill.text("");
            text.map_err(|error| format!("{}: {error}", skill.path.display()))
        };
        match playbook::open(skill, None, cx).await.unwrap_or_else(whole) {
            Ok(text) => Done::ok(vec![Block::text(text)]),
            Err(why) => Done::failed(why),
        }
    }

    fn find(&self, words: &str) -> String {
        use std::fmt::Write as _;
        let skills = self.skills();
        let words: Vec<String> = words
            .split(|c: char| !c.is_alphanumeric())
            .filter(|w| w.len() > 1)
            .map(str::to_lowercase)
            .collect();
        if words.is_empty() {
            return self.list(&skills);
        }
        let score = |name: &str, about: &str| -> usize {
            let (name, about) = (name.to_lowercase(), about.to_lowercase());
            let of =
                |w: &String| 3 * usize::from(name.contains(w)) + usize::from(about.contains(w));
            words.iter().map(of).sum()
        };
        let cards = self.cards();
        let mut tools: Vec<(usize, &str, &Offer)> = cards
            .iter()
            .flat_map(|(server, card)| card.tools.iter().map(move |t| (server.as_str(), t)))
            .map(|(server, t)| (score(&format!("{server} {}", t.name), &t.about), server, t))
            .filter(|(score, ..)| *score > 0)
            .collect();
        tools.sort_by_key(|(score, ..)| std::cmp::Reverse(*score));
        let mut out = String::new();
        for (_, server, tool) in tools.iter().take(FOUND) {
            let _ = writeln!(
                out,
                "{server}.{}: {}\n  input: {}",
                tool.name,
                tool.about.trim(),
                schema(&tool.input)
            );
        }
        if tools.len() > FOUND {
            let _ = writeln!(out, "[{} more tools match]", tools.len() - FOUND);
        }
        let offered = skills.iter().filter(|s| s.offered);
        for skill in offered.filter(|s| score(&s.name, &s.about) > 1).take(FOUND) {
            let _ = writeln!(
                out,
                "skill {}: {}",
                skill.name,
                first_sentence(&skill.about, 300)
            );
        }
        for (name, stand) in self.stands() {
            if !cards.contains_key(&name) {
                let _ = writeln!(out, "{name}: {stand}");
            }
        }
        if out.is_empty() {
            return format!("Nothing matches. {}", self.list(&skills));
        }
        out
    }

    fn cards(&self) -> BTreeMap<String, Card> {
        self.slots()
            .iter()
            .filter_map(|s| Some((s.server.name.clone(), locked(&s.card).clone()?)))
            .collect()
    }

    fn list(&self, skills: &[Skill]) -> String {
        use std::fmt::Write as _;
        let mut out = String::new();
        let cards = self.cards();
        for (name, stand) in self.stands() {
            let _ = match cards.get(&name) {
                Some(card) => writeln!(
                    out,
                    "{name}: {}",
                    names(card.tools.iter().map(|t| &*t.name))
                ),
                None => writeln!(out, "{name}: {stand}"),
            };
        }
        let _ = writeln!(
            out,
            "skills: {}",
            names(skills.iter().filter(|s| s.offered).map(|s| &*s.name))
        );
        out
    }

    async fn call(&self, name: &str, input: &Value, cx: &Cx) -> Done {
        let found = name
            .split_once('.')
            .and_then(|(server, tool)| Some((self.slot(server)?, tool)));
        let Some((slot, tool)) = found else {
            return Done::failed(format!(
                "There is no {name:?}: name it as server.tool. The servers are: {}.",
                names(self.slots().iter().map(|s| &*s.server.name))
            ));
        };
        let input = if input.is_null() {
            json!({})
        } else {
            input.clone()
        };
        // One that has ended since is started again, once.
        let mut result = slot.call(tool, &input, &cx.cancel).await;
        if matches!(result, Err(McpError::Gone(_))) && !cx.cancel.is_cancelled() {
            result = slot.call(tool, &input, &cx.cancel).await;
        }
        locked(&self.met).push(slot.server.name.clone());
        match result {
            Ok(result) => shown(&result, cx),
            Err(McpError::Stopped) => Done::stopped(),
            Err(McpError::Said { message, .. }) => {
                let known = locked(&slot.card).as_ref().and_then(|card| {
                    let tool = card.tools.iter().find(|t| t.name == tool)?;
                    Some(format!("\nIts input: {}", schema(&tool.input)))
                });
                Done::failed(format!("{name}: {message}{}", known.unwrap_or_default()))
            }
            Err(error) => Done::failed(format!("{}: {error}.", slot.server.name)),
        }
    }
}

impl Slot {
    fn new(server: Server, way: Way, cache: &Path) -> Arc<Self> {
        let remembered = cache.join(format!("{}.json", server.mark()));
        let card: Option<Card> = std::fs::read(&remembered)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok());
        let is_new = card.is_none();
        let slot = Arc::new(Self {
            server,
            way,
            remembered,
            card: Mutex::new(card),
            client: tokio::sync::Mutex::default(),
            trouble: Mutex::default(),
        });
        if is_new {
            let slot = Arc::clone(&slot);
            tokio::spawn(async move { slot.client().await.map(|_| ()) });
        }
        slot
    }

    fn stands(&self) -> String {
        if let Some(trouble) = &*locked(&self.trouble) {
            return trouble.to_string();
        }
        match &*locked(&self.card) {
            Some(card) => format!("{} tools", card.tools.len()),
            None => "starting".to_owned(),
        }
    }

    /// Call a tool of it. A stop is heard also while it starts.
    async fn call(
        self: &Arc<Self>,
        tool: &str,
        input: &Value,
        cancel: &Cancel,
    ) -> Result<Value, McpError> {
        let client = self.client();
        let client = tokio::select! {
            client = client => client?,
            () = cancel.cancelled() => return Err(McpError::Stopped),
        };
        client.call(tool, input, cancel).await
    }

    /// The running server, started if need be.
    async fn client(self: &Arc<Self>) -> Result<Arc<Client>, McpError> {
        let mut client = self.client.lock().await;
        if let Some(running) = client.as_ref().filter(|c| !c.is_gone()) {
            return Ok(Arc::clone(running));
        }
        *client = None;
        let keep =
            async |program: String, args: Vec<String>| self.way.command(&program, &args).await;
        let started = match Client::start(&self.server, keep).await {
            Ok(started) => Arc::new(started),
            Err(error) => {
                *locked(&self.trouble) = Some(error.clone());
                return Err(error);
            }
        };
        *locked(&self.trouble) = None;
        self.remember(started.card.clone()).await;
        *client = Some(Arc::clone(&started));
        drop(client);
        tokio::spawn(stop_when_idle(Arc::downgrade(self)));
        Ok(started)
    }

    async fn remember(&self, card: Card) {
        if locked(&self.card).as_ref() == Some(&card) {
            return;
        }
        let at = self.remembered.clone();
        *locked(&self.card) = Some(card.clone());
        let write = move || {
            let bytes = serde_json::to_vec(&card)?;
            std::fs::create_dir_all(at.parent().unwrap_or(&at))?;
            files::write(&real(&at), &bytes)
        };
        if let Err(error) = blocking(write).await {
            tracing::debug!(%error, "what a server offers is not remembered");
        }
    }
}

async fn stop_when_idle(slot: Weak<Slot>) {
    loop {
        tokio::time::sleep(LOOK).await;
        let Some(slot) = slot.upgrade() else { return };
        let mut client = slot.client.lock().await;
        match client.as_ref() {
            // In use by a call that runs, or used just now.
            Some(c) if Arc::strong_count(c) > 1 || c.idle() < IDLE => {}
            _ => {
                *client = None;
                return;
            }
        }
    }
}

impl Way {
    async fn command(&self, program: &str, args: &[String]) -> Command {
        let mut command = match &self.keeper {
            Keeper::Program(cdeck) => {
                let mut command = Command::new(cdeck);
                command.args(["keep", "--talk", "--", program]);
                command
            }
            #[cfg(test)]
            Keeper::Here => Command::new(program),
        };
        command.args(args).current_dir(&self.cwd);
        if let Some(env) = self.variables().await {
            command.env_clear().envs(env.iter().cloned());
        }
        command
    }

    async fn variables(&self) -> Option<&Vec<(std::ffi::OsString, std::ffi::OsString)>> {
        #[cfg(test)]
        if matches!(self.keeper, Keeper::Here) {
            return None;
        }
        shell_env::wait(&self.env).await
    }
}

fn names<'a>(names: impl Iterator<Item = &'a str>) -> String {
    let all: Vec<&str> = names.collect();
    if all.is_empty() {
        "none".to_owned()
    } else {
        all.join(", ")
    }
}

/// A tool's input for the model: whole, or without its words when they are many.
fn schema(input: &Value) -> String {
    let whole = input.to_string();
    if whole.len() <= SCHEMA {
        return whole;
    }
    let mut bare = input.clone();
    strip(&mut bare);
    let bare = bare.to_string();
    let cut = bare.floor_char_boundary(SCHEMA);
    bare.get(..cut).unwrap_or_default().to_owned()
}

fn strip(value: &mut Value) {
    match value {
        Value::Object(fields) => {
            // A property may itself be called `description`: that one is a table.
            if fields.get("description").is_some_and(Value::is_string) {
                fields.shift_remove("description");
            }
            fields.values_mut().for_each(strip);
        }
        Value::Array(all) => all.iter_mut().for_each(strip),
        _ => {}
    }
}

/// A tool's result as blocks.
fn shown(result: &Value, cx: &Cx) -> Done {
    if result.get("resultType").and_then(Value::as_str) == Some("input_required") {
        return Done::failed(
            "The tool wants to ask the user something in a form, which cdeck does not pass on. Ask with `ask` and give the answer in the tool's input, if it takes one.",
        );
    }
    let mut blocks = Vec::new();
    let mut words = String::new();
    let content = result.get("content").and_then(Value::as_array);
    for part in content.into_iter().flatten() {
        let text = |pointer: &str| part.pointer(pointer).and_then(Value::as_str);
        if let Some("image") = text("/type") {
            let bytes = text("/data")
                .and_then(|d| base64::engine::general_purpose::STANDARD.decode(d).ok());
            if let Some(pile) = bytes.and_then(|b| cx.piles.keep(&b).ok()) {
                blocks.push(Block::Image {
                    pile,
                    alt: "a picture from the tool".to_owned(),
                });
            }
        } else {
            let said = text("/text")
                .or_else(|| text("/resource/text"))
                .or_else(|| text("/uri"))
                .or_else(|| text("/resource/uri"));
            if let Some(said) = said {
                words.push_str(said);
                words.push('\n');
            }
        }
    }
    if blocks.is_empty()
        && words.trim().is_empty()
        && let Some(data) = result.get("structuredContent")
    {
        words = data.to_string();
    }
    let (words, full) = kept(cx, words.trim_end(), SHOWN);
    if !words.is_empty() {
        blocks.insert(0, Block::text(words));
    }
    let how = if result.get("isError").and_then(Value::as_bool) == Some(true) {
        RunEnd::Failed { exit: None }
    } else {
        RunEnd::Ok
    };
    Done {
        how,
        full,
        ..Done::ok(blocks)
    }
}

#[cfg(test)]
#[cfg(unix)]
mod tests {
    use super::super::testkit::cx;
    use super::*;
    use crate::native::mcp::tests::fake;
    use crate::session::block::say_all;

    fn shelf(dir: &std::path::Path) -> Shelf {
        let skill = Skill {
            name: "plan".into(),
            about: "Writes a plan. Long.".into(),
            path: dir.join("SKILL.md"),
            offered: true,
        };
        std::fs::write(&skill.path, "---\nname: plan\n---\nThink first.").unwrap();
        Shelf::new(
            vec![fake(true)],
            vec![skill],
            &dir.join("cache"),
            Keeper::Here,
            Arc::default(),
            dir.to_owned(),
        )
    }

    #[tokio::test]
    async fn a_new_server_is_learned_once_and_used_when_wanted() {
        let (dir, mut cx) = cx();
        cx.more = Arc::new(shelf(dir.path()));
        let until = std::time::Instant::now() + Duration::from_secs(20);
        while cx.more.stands().values().any(|s| s == "starting") {
            assert!(std::time::Instant::now() < until);
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let run = async |input: Value| {
            let done = More.run(&input, &cx).await;
            (done.how, say_all(&done.shown))
        };
        let (_, found) = run(json!({"find": "say something back"})).await;
        assert!(
            found.contains("fake.echo: Says it back\n  input: {\"type\":\"object\"}"),
            "{found}"
        );
        let (_, all) = run(json!({"find": ""})).await;
        assert_eq!(all, "fake: echo, hang\nskills: plan\n");
        assert_eq!(
            run(json!({"use": "fake.echo"})).await,
            (RunEnd::Ok, "it said it".into())
        );
        let (how, _) = run(json!({"use": "fake.die"})).await;
        assert_ne!(how, RunEnd::Ok);
        let again = run(json!({"use": "fake.echo", "input": {"a": 1}})).await;
        assert_eq!(
            again,
            (RunEnd::Ok, "it said it".into()),
            "it is started again"
        );
        let (_, skill) = run(json!({"skill": "plan"})).await;
        assert!(skill.ends_with("Think first."), "{skill}");
        // The next session knows what it offers without starting it.
        let next = shelf(dir.path());
        assert_eq!(next.stands().get("fake").unwrap(), "2 tools");
        assert!(
            next.slots()
                .iter()
                .all(|s| s.client.try_lock().unwrap().is_none())
        );
    }

    #[test]
    fn a_large_definition_loses_its_words_and_keeps_its_fields() {
        let input = json!({"properties": {
            "description": {"type": "string", "description": "x".repeat(5000)}
        }});
        assert_eq!(
            schema(&input),
            r#"{"properties":{"description":{"type":"string"}}}"#
        );
    }
}
