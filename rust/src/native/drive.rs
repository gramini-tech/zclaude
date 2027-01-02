//! Where a reply comes from: a model, through the daemon's router; or, where that names a plan
//! which only its maker's own program may use, that program. The loop asks and does not see which.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::cancel::Cancel;
use super::model::{Model, NoReply, Reply};
use super::silent::{Asked, Silent};
use super::window::{Message, Role, Window, fact};
use crate::harness::plan::{PlanProgram, Reach, Wanted};
use crate::session::event::{Fault, Kept};
use crate::session::ids::{CallId, ItemId, RequestId};
use crate::session::journal::OnDisk;
use crate::session::live::{Delta, DeltaOf, Live};

/// What the ledger says that a search of the web was for.
pub const SEARCH: &str = "search";
/// What a plan's program is told to be for it.
const SEARCHES: &str = "You search the web with the one tool that you have.";

/// Who is to answer.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Wish {
    pub tier: String,
    /// How hard it is to think, where that is not left to it.
    pub effort: Option<String>,
}

/// One question of the loop's.
#[derive(Debug)]
pub struct Request<'a> {
    pub wish: &'a Wish,
    /// The tokens of what is asked, as the session counts them.
    pub size: u64,
    /// What the reply may have, in tokens.
    pub limit: u64,
    /// Said at its end, and not kept in the window.
    pub say: Option<&'a str>,
    /// What the ledger says that it was for, when it is no turn.
    pub why: Option<&'static str>,
    pub item: ItemId,
    pub id: RequestId,
    /// What it asks about cannot be lost any more.
    pub on_disk: OnDisk,
}

impl<'a> Request<'a> {
    /// The next one of a turn.
    #[must_use]
    pub fn new(wish: &'a Wish, size: u64, limit: u64, on_disk: OnDisk) -> Self {
        Self {
            on_disk,
            wish,
            size,
            limit,
            say: None,
            why: None,
            item: ItemId::fresh(),
            id: RequestId::fresh(),
        }
    }
}

/// Whoever may ask a model something.
#[derive(Debug, Clone)]
pub struct Asker {
    model: Model,
    /// Who starts a plan's program.
    reach: Option<Reach>,
    /// The person wants no other model where a safeguard flags a request.
    stays: bool,
    /// Plans whose program gave nothing, for everybody who asks in this session.
    pub silent: Silent,
}

impl Asker {
    #[must_use]
    pub fn new(model: Model, reach: Option<Reach>) -> Self {
        Self {
            model,
            reach,
            stays: false,
            silent: Silent::default(),
        }
    }

    /// The same, where the person's `switchModelsOnFlag` is `is_wanted`.
    #[must_use]
    pub const fn switching(mut self, is_wanted: bool) -> Self {
        self.stays = !is_wanted;
        self
    }

    #[must_use]
    pub const fn model(&self) -> &Model {
        &self.model
    }

    /// One question that is no part of a conversation: a request as the router takes it.
    /// `why` is what the ledger says that it was for.
    pub async fn once(
        &self,
        why: &'static str,
        body: &Value,
        cancel: &Cancel,
    ) -> Result<Reply, NoReply> {
        loop {
            let (plan, said) = match asked_once(self, why, body, cancel).await? {
                Asked::Answered(reply) => return Ok(reply),
                Asked::ByProgram(plan, said) => (plan, said),
            };
            if !self.silent.gives_way(&plan, &said) {
                return said;
            }
        }
    }

    /// A search of the web by the program of `plan`: what it found, as a provider's reply.
    pub async fn search(
        &self,
        plan: String,
        request: &Value,
        query: &str,
        cancel: &Cancel,
    ) -> Result<Value, NoReply> {
        let mut wanted = self.wanted(plan, SEARCH, request);
        wanted.system = json!([{ "type": "text", "text": SEARCHES }]).to_string();
        wanted.tools.clear();
        wanted.searches = true;
        let program = self.start(wanted).await?;
        program.search(query, cancel).await
    }

    /// The program of `plan` for the question in `body`.
    fn wanted(&self, plan: String, why: &str, body: &Value) -> Wanted {
        let part = |name: &str| body.get(name).map(Value::to_string).unwrap_or_default();
        let word = |at: &str| body.pointer(at).and_then(Value::as_str).map(str::to_owned);
        Wanted {
            plan,
            wish: Wish {
                tier: word("/model").unwrap_or_default(),
                effort: word("/output_config/effort"),
            },
            system: part("system"),
            tools: part("tools"),
            from: None,
            why: Some(why.to_owned()),
            agent: self.model.agent().cloned(),
            searches: false,
            stays: self.stays,
        }
    }

    async fn start(&self, wanted: Wanted) -> Result<PlanProgram, NoReply> {
        let Some(reach) = &self.reach else {
            let why = format!(
                "There is nobody here to start the program of {}.",
                wanted.plan
            );
            let fault = Fault::new(why).with_next("Start the session on another account.");
            return Err(NoReply::Failed(fault));
        };
        PlanProgram::start(reach, wanted)
            .await
            .map_err(NoReply::Failed)
    }
}

/// A question that is no part of a conversation, asked of whom the router chooses.
async fn asked_once(
    asker: &Asker,
    why: &'static str,
    body: &Value,
    cancel: &Cancel,
) -> Result<Asked<Reply>, NoReply> {
    let (item, id, nobody) = (ItemId::fresh(), RequestId::fresh(), Live::default());
    let mut model = asker.model.clone().for_a(why);
    model.without = asker.silent.named();
    let reply = model.ask(streamed(body), &item, &id, &nobody, cancel);
    match reply.await {
        Err(NoReply::Program(plan)) => {
            let said = by_program(asker, &plan, why, body, cancel).await;
            Ok(Asked::ByProgram(plan, said))
        }
        told => told.map(Asked::Answered),
    }
}

/// A question that is no part of a conversation, answered by the program of `plan`.
async fn by_program(
    asker: &Asker,
    plan: &str,
    why: &str,
    body: &Value,
    cancel: &Cancel,
) -> Result<Reply, NoReply> {
    let wanted = asker.wanted(plan.to_owned(), why, body);
    let mut program = asker.start(wanted).await?;
    program.say(said_in(body));
    let (item, nobody) = (ItemId::fresh(), Live::default());
    program.reply(&item, &nobody, cancel).await
}

/// The request as one whose reply comes in parts: one in one piece is read as one that broke off.
fn streamed(body: &Value) -> String {
    let mut body = body.clone();
    if let Some(fields) = body.as_object_mut() {
        fields.insert("stream".to_owned(), json!(true));
    }
    body.to_string()
}

/// What the one message of a question says.
fn said_in(body: &Value) -> Vec<Value> {
    match body.pointer("/messages/0/content") {
        Some(Value::Array(blocks)) => blocks.clone(),
        Some(Value::String(text)) => vec![json!({ "type": "text", "text": text })],
        _ => vec![],
    }
}

/// The loop's way to a reply, with the program it got the last one from.
pub struct Drive {
    asker: Asker,
    program: Option<PlanProgram>,
}

impl Drive {
    #[must_use]
    pub const fn new(asker: Asker) -> Self {
        Self {
            asker,
            program: None,
        }
    }

    #[must_use]
    pub const fn asker(&self) -> &Asker {
        &self.asker
    }

    pub async fn ask(
        &mut self,
        window: &mut Window,
        request: &Request<'_>,
        live: &Live,
        cancel: &Cancel,
    ) -> Result<Reply, NoReply> {
        if let Some(program) = self.program.take() {
            let (kept, new) = window.since_kept();
            let goes_on =
                program.is_for(request.wish) && kept.is_some_and(|k| program.stands_at(k));
            if goes_on && new.iter().all(|m| m.role == Role::User) {
                let content = content(new, request.say);
                match self.hear(program, content, request, live, cancel).await {
                    // Its plan may be used up: whoever has room now is for the router to say.
                    Err((NoReply::Failed(fault), _)) => again(live, request, &fault),
                    told => return told.map_err(|(why, _)| why),
                }
            }
        }
        self.ask_the_router(window, request, live, cancel).await
    }

    /// Ask whoever the router chooses, and another one where a plan's program gives nothing.
    async fn ask_the_router(
        &mut self,
        window: &mut Window,
        request: &Request<'_>,
        live: &Live,
        cancel: &Cancel,
    ) -> Result<Reply, NoReply> {
        let mut first: Option<Fault> = None;
        let mut model = self.asker.model.clone().of_size(request.size);
        if let Some(why) = request.why {
            model = model.for_a(why);
        }
        loop {
            let body = window.request_with(request.wish, request.limit, request.say);
            model.without = self.asker.silent.named();
            let asked = model.ask(body, &request.item, &request.id, live, cancel);
            let told = match asked.await {
                Err(NoReply::Program(plan)) if first.is_none() || !self.asker.silent.has(&plan) => {
                    let told = self.begin(&plan, window, request, live, cancel).await;
                    if !self.asker.silent.gives_way(&plan, &told) {
                        return told;
                    }
                    told
                }
                // Why nobody else had room is of less use than why the first one gave nothing.
                Err(why) => return Err(first.map_or(why, NoReply::Failed)),
                told => return told,
            };
            if let Err(NoReply::Failed(fault)) = told {
                again(live, request, &fault);
                first.get_or_insert(fault);
            }
        }
    }

    /// [`Self::ask`] for a reply that nobody sees while it comes.
    pub async fn unseen(
        &mut self,
        window: &mut Window,
        request: &Request<'_>,
        cancel: &Cancel,
    ) -> Result<Reply, NoReply> {
        self.ask(window, request, &Live::default(), cancel).await
    }

    /// The words of such a reply: they are none to anybody.
    pub async fn quietly(
        &mut self,
        window: &mut Window,
        request: &Request<'_>,
        cancel: &Cancel,
    ) -> Result<Option<String>, NoReply> {
        let reply = self.unseen(window, request, cancel).await?;
        Ok(super::turn::text_of(&reply.parts))
    }

    /// Start the plan's program, where it left off if it was there before.
    async fn begin(
        &mut self,
        plan: &str,
        window: &mut Window,
        request: &Request<'_>,
        live: &Live,
        cancel: &Cancel,
    ) -> Result<Reply, NoReply> {
        let mut from: Option<Kept> = window.since_kept().0.filter(|k| k.by == plan).cloned();
        loop {
            let (system, tools) = window.prefix();
            let wanted = Wanted {
                plan: plan.to_owned(),
                wish: request.wish.clone(),
                system: system.to_owned(),
                tools: tools.to_owned(),
                from: from.clone(),
                why: request.why.map(str::to_owned),
                agent: self.asker.model.agent().cloned(),
                searches: false,
                stays: self.asker.stays,
            };
            let program = self.asker.start(wanted).await?;
            let content = match &from {
                Some(_) => content(window.since_kept().1, request.say),
                None => content(window.messages(), request.say),
            };
            match self.hear(program, content, request, live, cancel).await {
                // It does not have that reply: it is told the whole conversation.
                Err((_, true)) if from.is_some() => from = None,
                told => return told.map_err(|(why, _)| why),
            }
        }
    }

    /// Its reply; or why there is none, and whether it did not know what it was to go on from.
    async fn hear(
        &mut self,
        mut program: PlanProgram,
        content: Vec<Value>,
        request: &Request<'_>,
        live: &Live,
        cancel: &Cancel,
    ) -> Result<Reply, (NoReply, bool)> {
        program.say(content);
        match program.reply(&request.item, live, cancel).await {
            Ok(mut reply) => {
                if let Some(reach) = &self.asker.reach {
                    let limits = crate::service::models::limits(reach.home(), &reply.served.model);
                    (reply.served.window, reply.served.output) = (limits.window, limits.output);
                }
                self.program = Some(program);
                Ok(reply)
            }
            Err(why) => {
                let has_forgotten = program.has_forgotten(&why);
                Err((why, has_forgotten))
            }
        }
    }
}

/// What was shown of a reply is void: somebody else is asked.
fn again(live: &Live, request: &Request<'_>, fault: &Fault) {
    tracing::warn!(%fault, "a plan's program gave no reply");
    live.send(Delta {
        item: request.item.clone(),
        of: DeltaOf::Again(fault.what.clone()),
    });
}

/// Messages as the one that a program is given next. It takes no replies but its own, so those of
/// others, and what came of their calls, are told as text.
fn content(messages: &[Message], say: Option<&str>) -> Vec<Value> {
    let text = |text: String| json!({ "type": "text", "text": text });
    let read = |block: &String| serde_json::from_str::<Value>(block).ok();
    let harness = |says: &str| read(&fact(says));
    let mut out: Vec<Value> = Vec::new();
    let mut names: HashMap<CallId, String> = HashMap::new();
    let mut is_told = false;
    for message in messages {
        let blocks = message.blocks.iter().filter_map(read);
        if message.role == Role::User && !is_told {
            out.extend(blocks);
            continue;
        }
        if !is_told {
            is_told = true;
            out.extend(harness(
                "This conversation began elsewhere. What follows is how it went from here on, your own replies and calls among it.",
            ));
        }
        for mut block in blocks {
            let field = |name: &str| block.get(name).and_then(Value::as_str).unwrap_or_default();
            match field("type") {
                "text" if message.role == Role::Assistant => {
                    out.push(text(format!("You replied:\n{}", field("text"))));
                }
                "tool_use" => {
                    names.insert(field("id").into(), field("name").to_owned());
                    let input = block.get("input").map(Value::to_string).unwrap_or_default();
                    out.push(text(format!("You called {}: {input}", field("name"))));
                }
                "tool_result" => {
                    let name = names.get(&CallId::from(field("tool_use_id")));
                    let name = name.map_or("the call", String::as_str);
                    out.push(text(format!("What {name} gave:")));
                    match block.get_mut("content").map(Value::take) {
                        Some(Value::Array(parts)) => out.extend(parts),
                        Some(Value::String(said)) => out.push(text(said)),
                        _ => {}
                    }
                }
                // Reasoning is of use to the model that had it.
                _ if message.role == Role::Assistant => {}
                _ => out.push(block),
            }
        }
    }
    if messages.last().is_none_or(|m| m.role == Role::Assistant) && say.is_none() {
        out.extend(harness("Go on."));
    }
    out.extend(say.and_then(harness));
    out
}
