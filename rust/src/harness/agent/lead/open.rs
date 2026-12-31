//! Starting the agent and its session: what it is, what it offers, and whether the session it
//! kept can be gone on with.

use std::path::Path;

use serde_json::{Value, json};

use super::Lead;
use crate::harness::agent::client::{
    AcpError, AgentInfo, Client, SessionOpened, Transport, mcp_servers,
};
use crate::harness::agent::skills::Skills;
use crate::harness::agent::{FACTS, SESSION};
use crate::harness::desk;
use crate::model::pool::blocking;
use crate::native::boot::skills::Opens;
use crate::native::shell_env;
use crate::session::event::{Body, Event, Fault};
use crate::session::handoff;
use crate::session::log::LogError;

impl Lead {
    /// Start the agent, then open its session: the one it kept, where it can and still has it;
    /// else a new one, told what was said before. What is known of it goes into the log. An
    /// agent that cannot be started or opened is ended: the next word starts it again.
    pub(super) async fn start(&mut self) -> Result<(), Fault> {
        let cwd = self.journal.opened().cwd.clone();
        let (env, agent) = (self.env.clone(), self.agent.clone());
        // What the person's shell sets, since the agent's hooks and servers are theirs too.
        let shell = shell_env::whole(&env).await;
        let program = blocking(move || agent.found(&env).ok_or_else(|| agent.missing())).await?;
        let name = self.agent.row.name.clone();
        let command = super::launch(
            &self.agent,
            &program,
            &self.cdeck,
            self.root.as_deref(),
            &cwd,
            shell,
        )
        .command();
        let transport = Transport::spawn(command)
            .map_err(|error| Fault::new(format!("{name} could not be started: {error}")))?;
        let mut client = Client::new(transport);
        let opened = async {
            let info = client.initialize().await?;
            let kept = self.kept().await?;
            let (opened, left_out) = self
                .opened(&mut client, &cwd, &info, kept.as_deref())
                .await?;
            Ok::<_, AcpError>((opened, left_out, info, kept))
        }
        .await;
        let (opened, left_out, info, kept) = match opened {
            Ok(what) => what,
            Err(error) => {
                drop(client);
                return Err(self.start_fault(&error));
            }
        };
        self.note(&opened, &left_out, &info, kept.as_deref())
            .map_err(|error| Fault::new(error.to_string()))?;
        self.client = Some(client);
        self.info = info;
        let is_new = kept.as_ref() != Some(&opened.id);
        self.session = Some(opened);
        if is_new {
            self.set_anew()
                .await
                .map_err(|error| Fault::new(error.to_string()))?;
        }
        Ok(())
    }

    /// The session: `session/load` where the agent can and one was kept, else `session/new`. A
    /// session that cannot be loaded is replaced by a new one, which is told what was said before.
    async fn opened(
        &mut self,
        client: &mut Client,
        cwd: &Path,
        info: &AgentInfo,
        kept: Option<&str>,
    ) -> Result<(SessionOpened, Vec<String>), AcpError> {
        let mut servers = self.boot.servers.clone();
        servers.push(desk::server(&self.cdeck, &self.door));
        let (servers, left_out) = mcp_servers(&servers, info.skills.has(Skills::HTTP_MCP));
        // What the person and the project taught, beside the agent's own text, where it takes one.
        let system = info
            .skills
            .has(Skills::SYSTEM_PROMPT)
            .then(|| self.boot.theirs(Opens::ByFile));
        let loads = info.skills.has(Skills::LOAD);
        let loaded = match kept.filter(|_| loads) {
            Some(id) => Some(
                client
                    .load_session(id, cwd, &servers, system.as_deref())
                    .await,
            ),
            None => None,
        };
        match loaded {
            Some(Ok(opened)) => return Ok((opened, left_out)),
            // It no longer has the session, or will not load it.
            Some(Err(AcpError::NotFound(_) | AcpError::Rpc { .. })) | None => {}
            Some(Err(error)) => return Err(error),
        }
        self.carry = self.carried(system.is_none()).await?;
        let opened = client.new_session(cwd, &servers, system.as_deref()).await?;
        Ok((opened, left_out))
    }

    async fn events(&self) -> Result<Vec<Event>, AcpError> {
        let events = self.journal.history().await;
        events.map_err(|error| AcpError::Died(error.to_string()))
    }

    /// The session the agent kept for this one.
    async fn kept(&self) -> Result<Option<String>, AcpError> {
        let events = self.events().await?;
        Ok(events.iter().rev().find_map(|event| match &event.body {
            Body::Told { key, value, .. } if key == SESSION => value.as_str().map(str::to_owned),
            _ => None,
        }))
    }

    /// What a session opened anew is told first: what the person and the project taught, where
    /// the agent takes no system text, and what came before, here or where the work moved from.
    async fn carried(&self, with_rules: bool) -> Result<Option<String>, AcpError> {
        let waits = self.journal.unanswered();
        let events: Vec<_> = self
            .events()
            .await?
            .into_iter()
            .filter(|event| !matches!(&event.body, Body::Said { id, .. } if waits.contains(id)))
            .collect();
        let rules = with_rules.then(|| self.boot.theirs(Opens::ByFile));
        let before = handoff::retold(self.journal.opened(), &events);
        let out: Vec<String> = rules.into_iter().chain(before).collect();
        Ok((!out.is_empty()).then(|| out.join("\n\n")))
    }

    /// Put into the log what is known of the agent and its session ([`FACTS`]), and its id at
    /// the agent ([`SESSION`]), so that the next worker loads the same one.
    fn note(
        &self,
        opened: &SessionOpened,
        left_out: &[String],
        info: &AgentInfo,
        kept: Option<&str>,
    ) -> Result<(), LogError> {
        use std::fmt::Write as _;
        if kept != Some(opened.id.as_str()) {
            self.journal.append(Body::Told {
                key: SESSION.to_owned(),
                value: json!(opened.id),
                text: String::new(),
                quoted: None,
            })?;
        }
        let models: Vec<Value> = opened
            .info
            .models
            .iter()
            .map(|model| json!({ "id": model.id, "name": model.name }))
            .collect();
        let options: Vec<Value> = opened
            .info
            .options
            .iter()
            .map(|option| {
                json!({
                    "id": option.id,
                    "name": option.name,
                    "category": option.category,
                    "value": option.value,
                    "choices": option.choices,
                })
            })
            .collect();
        let value = json!({
            "id": self.agent.row.id,
            "name": self.agent.row.name,
            "version": info.version,
            "session": opened.id,
            "models": models,
            "model": opened.info.current_model,
            "options": options,
            "servers_left_out": left_out,
        });
        let mut text = format!("{} runs this session.", self.agent.row.name);
        if let Some(model) = &opened.info.current_model {
            let _ = write!(text, " Its model now is {model}.");
        }
        if !left_out.is_empty() {
            let _ = write!(
                text,
                " It cannot reach these servers, which need a network it is not given: {}.",
                left_out.join(", ")
            );
        }
        self.journal.append(Body::Told {
            key: FACTS.to_owned(),
            value,
            text,
            quoted: None,
        })?;
        Ok(())
    }

    /// What went wrong as the agent was started; its own wording, where it ended at once.
    fn start_fault(&self, error: &AcpError) -> Fault {
        match error {
            AcpError::Died(words) if words.trim().is_empty() => {
                Fault::new(format!("{} ended as it was started.", self.agent.row.name))
                    .with_next("Say anything to start it again.")
            }
            AcpError::Died(words) => Fault::new(format!(
                "{} ended as it was started. It said: {}",
                self.agent.row.name,
                words.trim()
            ))
            .with_next("Say anything to start it again."),
            other => self.fault(other),
        }
    }
}
