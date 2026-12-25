//! A fake ACP agent for tests. Over in-memory channels it speaks protocol version 1 in the
//! shapes the specification gives, with one scripted [`Behaviour`] for `session/prompt`:
//! everything the client sent is kept in `Fake::seen` and the answers it gave to the agent's
//! own requests in `Fake::answers`. As a program ([`program`]) the same agent is a shell
//! script, for tests of the whole harness, which starts it under `cdeck keep`.

use std::sync::{Arc, Mutex};

use serde_json::{Value, json};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

use super::client::Transport;

/// What the fake does when it is prompted.
#[derive(Debug, Clone)]
pub(super) enum Behaviour {
    /// A garbage line, two text chunks, a tool call that completes, end of turn.
    Stream,
    /// One chunk of the given text, then end of turn.
    Text(String),
    /// Ask to read each path with `fs/read_text_file`.
    ReadFiles(Vec<String>),
    /// Send one chunk and then vanish (the pipe closes).
    DieMidTurn,
    /// Never answer the prompt.
    Silent,
    /// Send a chunk, wait for `session/cancel`, then end the turn as cancelled.
    UntilCancelled,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Trouble {
    /// `session/new` fails with -32000 (authentication required).
    SignIn,
    /// Never answers `initialize`.
    Mute,
}

#[derive(Debug, Clone)]
pub(super) struct Script {
    pub behaviour: Behaviour,
    pub trouble: Option<Trouble>,
    /// The protocol version `initialize` answers with.
    pub version: u64,
}

impl Script {
    pub fn new(behaviour: Behaviour) -> Self {
        Self {
            behaviour,
            trouble: None,
            version: 1,
        }
    }
}

pub(super) struct Fake {
    pub seen: Arc<Mutex<Vec<Value>>>,
    pub answers: Arc<Mutex<Vec<Value>>>,
}

impl Fake {
    pub fn methods(&self) -> Vec<String> {
        self.seen
            .lock()
            .map(|seen| {
                seen.iter()
                    .filter_map(|m| m.get("method").and_then(Value::as_str).map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default()
    }

    pub fn request(&self, method: &str) -> Option<Value> {
        self.seen.lock().ok().and_then(|seen| {
            seen.iter()
                .find(|m| m.get("method").and_then(Value::as_str) == Some(method))
                .cloned()
        })
    }

    pub fn answers(&self) -> Vec<Value> {
        self.answers.lock().map(|a| a.clone()).unwrap_or_default()
    }
}

/// The client's side of a fake agent running the script.
pub(super) fn spawn(script: Script) -> (Transport, Fake) {
    let (to_agent, from_client) = unbounded_channel::<String>();
    let (to_client, from_agent) = unbounded_channel::<Option<String>>();
    let fake = Fake {
        seen: Arc::default(),
        answers: Arc::default(),
    };
    let agent = Agent {
        script,
        rx: from_client,
        tx: to_client,
        seen: Arc::clone(&fake.seen),
        answers: Arc::clone(&fake.answers),
        next: 1000,
    };
    tokio::spawn(agent.run());
    (Transport::from_channels(from_agent, to_agent), fake)
}

struct Agent {
    script: Script,
    rx: UnboundedReceiver<String>,
    tx: UnboundedSender<Option<String>>,
    seen: Arc<Mutex<Vec<Value>>>,
    answers: Arc<Mutex<Vec<Value>>>,
    next: u64,
}

impl Agent {
    fn send(&self, message: &Value) {
        let _ = self.tx.send(Some(message.to_string()));
    }

    fn reply(&self, id: &Value, result: &Value) {
        self.send(&json!({ "jsonrpc": "2.0", "id": id, "result": result }));
    }

    fn fail(&self, id: &Value, code: i64, message: &str) {
        self.send(&json!({
            "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message },
        }));
    }

    fn update(&self, session: &str, update: &Value) {
        self.send(&json!({
            "jsonrpc": "2.0", "method": "session/update",
            "params": { "sessionId": session, "update": update },
        }));
    }

    fn chunk(&self, session: &str, text: &str) {
        self.update(
            session,
            &json!({
                "sessionUpdate": "agent_message_chunk",
                "content": { "type": "text", "text": text },
            }),
        );
    }

    /// The next message from the client, recorded.
    async fn next_message(&mut self) -> Option<Value> {
        loop {
            let line = self.rx.recv().await?;
            if let Ok(message) = serde_json::from_str::<Value>(&line) {
                if let Ok(mut seen) = self.seen.lock() {
                    seen.push(message.clone());
                }
                return Some(message);
            }
        }
    }

    /// Send a request to the client and wait for its answer.
    async fn ask(&mut self, method: &str, params: Value) -> Option<Value> {
        self.next += 1;
        let id = self.next;
        self.send(&json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }));
        loop {
            let message = self.next_message().await?;
            if message.get("id").and_then(Value::as_u64) == Some(id)
                && message.get("method").is_none()
            {
                if let Ok(mut answers) = self.answers.lock() {
                    answers.push(message.clone());
                }
                return Some(message);
            }
        }
    }

    async fn run(mut self) {
        while let Some(message) = self.next_message().await {
            let id = message.get("id").cloned().unwrap_or(Value::Null);
            let params = message.get("params").cloned().unwrap_or(Value::Null);
            match message.get("method").and_then(Value::as_str) {
                Some("initialize") => {
                    if self.script.trouble == Some(Trouble::Mute) {
                        continue;
                    }
                    self.reply(
                        &id,
                        &json!({
                            "protocolVersion": self.script.version,
                            "agentCapabilities": {
                                "loadSession": true,
                                "promptCapabilities": { "image": true },
                                "mcpCapabilities": { "http": false },
                                "sessionCapabilities": { "systemPrompt": true },
                            },
                            "agentInfo": { "name": "fake-agent", "version": "0.0.0" },
                            "authMethods": [{ "id": "terminal-login", "name": "Terminal login" }],
                        }),
                    );
                }
                Some("session/new") => {
                    if self.script.trouble == Some(Trouble::SignIn) {
                        self.fail(&id, -32000, "Authentication required");
                    } else {
                        self.reply(&id, &json!({ "sessionId": SESSION }));
                    }
                }
                Some("session/load") => {
                    if params.get("sessionId").and_then(Value::as_str) == Some(SESSION) {
                        // History is replayed before the answer, as the specification says.
                        self.update(
                            SESSION,
                            &json!({
                                "sessionUpdate": "agent_message_chunk",
                                "content": { "type": "text", "text": "OLD HISTORY" },
                            }),
                        );
                        self.reply(&id, &json!({}));
                    } else {
                        self.fail(&id, -32002, "Session not found: nope");
                    }
                }
                Some("session/set_model" | "session/set_config_option") => {
                    self.reply(&id, &json!({}));
                }
                Some("session/prompt") => {
                    let session = params
                        .get("sessionId")
                        .and_then(Value::as_str)
                        .unwrap_or(SESSION)
                        .to_owned();
                    if !self.prompt(&id, &session).await {
                        return;
                    }
                }
                _ => {}
            }
        }
    }

    /// Run the scripted turn; `false`: the agent is gone.
    async fn prompt(&mut self, id: &Value, session: &str) -> bool {
        match self.script.behaviour.clone() {
            Behaviour::Stream => {
                let _ = self.tx.send(Some("this is not json".to_owned()));
                self.chunk(session, "Found ");
                self.update(
                    session,
                    &json!({
                        "sessionUpdate": "tool_call", "toolCallId": "call_1",
                        "title": "Reading main.rs", "kind": "read", "status": "pending",
                    }),
                );
                self.update(
                    session,
                    &json!({
                        "sessionUpdate": "tool_call_update", "toolCallId": "call_1",
                        "status": "completed",
                    }),
                );
                self.chunk(session, "three files.");
                self.reply(id, &json!({ "stopReason": "end_turn" }));
            }
            Behaviour::Text(text) => {
                self.chunk(session, &text);
                self.reply(id, &json!({ "stopReason": "end_turn" }));
            }
            Behaviour::ReadFiles(paths) => {
                for path in paths {
                    self.ask(
                        "fs/read_text_file",
                        json!({ "sessionId": session, "path": path }),
                    )
                    .await;
                }
                self.reply(id, &json!({ "stopReason": "end_turn" }));
            }
            Behaviour::DieMidTurn => {
                self.chunk(session, "partial");
                let _ = self.tx.send(None);
                return false;
            }
            Behaviour::Silent => {}
            Behaviour::UntilCancelled => {
                self.chunk(session, "working");
                while let Some(message) = self.next_message().await {
                    if message.get("method").and_then(Value::as_str) == Some("session/cancel") {
                        self.reply(id, &json!({ "stopReason": "cancelled" }));
                        break;
                    }
                }
            }
        }
        true
    }
}

/// The session the fakes keep.
const SESSION: &str = "fake-session";

/// The fake agent as a program at `<dir>/agent`, doing what the file `<dir>/mode` names at
/// each prompt (read anew, so that a test changes it as it goes), with everything it is sent
/// in `<dir>/seen`. Its modes: `text` (when there is none), `ask`, `ask2`, `unknown`, `plan`,
/// `read`, `write`, `say` (what `<dir>/words` holds), `slow`, `silent`, `hang`, `cancel`, `die`, `signin`, `mute`, `lost`,
/// `noload`, `nosys`, `noversion`. A sign-in it has none of: the `login` subcommand writes
/// its `HOME` to `<dir>/login`, unless the mode is `nologin`. Its process id is in `<dir>/pid`.
pub(super) fn program(dir: &std::path::Path) -> std::path::PathBuf {
    let program = dir.join("agent");
    let text = AGENT.replace("DIR", &dir.to_string_lossy().replace('\\', "/"));
    std::fs::write(&program, text).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    program
}

/// The fake as `agy`, for a machine whose `PATH` is [`Agy::path`].
pub struct Agy {
    dir: std::path::PathBuf,
}

impl Agy {
    pub fn install(dir: &std::path::Path) -> Self {
        std::fs::create_dir_all(dir.join("bin")).unwrap();
        std::fs::rename(program(dir), dir.join("bin/agy")).unwrap();
        Self {
            dir: dir.to_owned(),
        }
    }

    pub fn uninstall(&self) {
        std::fs::remove_file(self.dir.join("bin/agy")).unwrap();
    }

    pub fn path(dir: &std::path::Path) -> String {
        format!("{}:/usr/bin:/bin", dir.join("bin").display())
    }

    /// What it does at each prompt from here on, as [`program`] names it.
    pub fn does(&self, mode: &str) {
        std::fs::write(self.dir.join("mode"), mode).unwrap();
    }

    pub fn says(&self, words: &str) {
        std::fs::write(self.dir.join("words"), words).unwrap();
        self.does("say");
    }

    /// Every request and note that it was sent, by all its processes.
    pub fn sent(&self) -> Vec<Value> {
        std::fs::read_to_string(self.dir.join("seen"))
            .unwrap_or_default()
            .lines()
            .filter_map(|line| serde_json::from_str::<Value>(line).ok())
            .collect()
    }

    pub fn methods(&self) -> Vec<String> {
        let sent = self.sent();
        let methods = sent.iter().filter_map(|sent| sent["method"].as_str());
        methods.map(str::to_owned).collect()
    }

    pub fn count(&self, method: &str) -> usize {
        self.methods().iter().filter(|m| *m == method).count()
    }

    /// The words of each prompt.
    pub fn prompts(&self) -> Vec<String> {
        let sent = self.sent();
        let prompts = sent.iter().filter(|s| s["method"] == "session/prompt");
        prompts
            .map(|sent| {
                let blocks = sent["params"]["prompt"].as_array().unwrap();
                let words: Vec<&str> = blocks.iter().filter_map(|b| b["text"].as_str()).collect();
                words.join("\n")
            })
            .collect()
    }
}

/// `harness/logins.json` with one login of it, as a sign-in leaves it.
pub fn login(home: &std::path::Path, profile: &str) {
    std::fs::create_dir_all(home.join("harness")).unwrap();
    let login =
        json!({ "agent": "agy", "profile": profile, "root": home.join(profile), "plan": "ultra" });
    std::fs::write(
        home.join("harness/logins.json"),
        json!({ "logins": [login] }).to_string(),
    )
    .unwrap();
}

const AGENT: &str = r#"#!/bin/bash
dir=DIR
log() { printf '%s\n' "$1" >>"$dir/seen"; }
say() { printf '%s\n' "$1"; }
upd() { printf '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"fake-1","update":%s}}\n' "$1"; }
chunk() { upd "{\"sessionUpdate\":\"agent_message_chunk\",\"content\":{\"type\":\"text\",\"text\":\"$1\"}}"; }
ask() { printf '{"jsonrpc":"2.0","id":"%s","method":"%s","params":%s}\n' "$1" "$2" "$3"; }
answered() { while IFS= read -r more; do log "$more"; [[ $more == *"\"id\":\"$1\""* ]] && break; done; }
mode() { cat "$dir/mode" 2>/dev/null; }
call() { upd "{\"sessionUpdate\":\"tool_call\",\"toolCallId\":\"c1\",\"title\":\"Listing\",\"kind\":\"$1\",\"status\":\"pending\",\"rawInput\":$2}"; }
if [ "$1" = login ]; then
  [[ $(mode) == nologin ]] && exit 1
  printf '%s\n' "$HOME" >"$dir/login"
  exit 0
fi
echo $$ >"$dir/pid"
while IFS= read -r line; do
  log "$line"
  id=${line#*'"id":'}; id=${id%%,*}
  case $line in
    *'"method":"initialize"'*)
      [[ $(mode) == mute ]] && continue
      caps='"loadSession":true,"promptCapabilities":{"image":true},"sessionCapabilities":{"systemPrompt":true}'
      [[ $(mode) == noload ]] && caps='"loadSession":false,"sessionCapabilities":{"systemPrompt":true}'
      [[ $(mode) == nosys ]] && caps='"loadSession":true'
      version=1; [[ $(mode) == noversion ]] && version=2
      say "{\"jsonrpc\":\"2.0\",\"id\":$id,\"result\":{\"protocolVersion\":$version,\"agentCapabilities\":{$caps},\"agentInfo\":{\"name\":\"fake-agent\",\"version\":\"$FAKE_AGENT_HOME\"},\"authMethods\":[{\"id\":\"terminal-login\",\"name\":\"Terminal login\"}]}}";;
    *'"method":"session/new"'*)
      [[ $(mode) == signin ]] && { say "{\"jsonrpc\":\"2.0\",\"id\":$id,\"error\":{\"code\":-32000,\"message\":\"Authentication required\"}}"; continue; }
      say "{\"jsonrpc\":\"2.0\",\"id\":$id,\"result\":{\"sessionId\":\"fake-1\",\"models\":{\"currentModelId\":\"model-a\",\"availableModels\":[{\"modelId\":\"model-a\",\"name\":\"A\"},{\"modelId\":\"model-b\",\"name\":\"B\"}]},\"configOptions\":[{\"id\":\"effort\",\"name\":\"Effort\",\"category\":\"model_config\",\"type\":\"select\",\"currentValue\":\"low\",\"options\":[{\"value\":\"low\",\"name\":\"Low\"},{\"value\":\"high\",\"name\":\"High\"}]}]}}";;
    *'"method":"session/load"'*)
      if [[ $line == *'"sessionId":"fake-1"'* && $(mode) != lost ]]; then
        chunk "OLD HISTORY"
        say "{\"jsonrpc\":\"2.0\",\"id\":$id,\"result\":{}}"
      else
        say "{\"jsonrpc\":\"2.0\",\"id\":$id,\"error\":{\"code\":-32002,\"message\":\"Session not found\"}}"
      fi;;
    *'"method":"session/set_model"'*|*'"method":"session/set_config_option"'*)
      say "{\"jsonrpc\":\"2.0\",\"id\":$id,\"result\":{}}";;
    *'"method":"session/prompt"'*)
      case $(mode) in
        ask|ask2)
          call execute '{"command":"ls"}'
          n=1
          [[ $(mode) == ask2 ]] && n=2
          i=0
          while [ $i -lt $n ]; do
            ask "p$i" session/request_permission "{\"sessionId\":\"fake-1\",\"toolCall\":{\"toolCallId\":\"c1\"},\"options\":[{\"optionId\":\"always\",\"name\":\"Always\",\"kind\":\"allow_always\"},{\"optionId\":\"allow-once\",\"name\":\"Allow\",\"kind\":\"allow_once\"},{\"optionId\":\"reject-once\",\"name\":\"Reject\",\"kind\":\"reject_once\"}]}"
            i=$((i+1))
          done
          i=0
          while [ $i -lt $n ]; do answered "p$i"; i=$((i+1)); done
          upd "{\"sessionUpdate\":\"tool_call_update\",\"toolCallId\":\"c1\",\"status\":\"completed\"}"
          chunk "listed";;
        slow) chunk "thinking"; sleep 1; chunk " done";;
        unknown) upd '{"sessionUpdate":"moon_phase","phase":"waxing"}';;
        plan) upd '{"sessionUpdate":"plan","entries":[{"content":"Read the code","priority":"medium","status":"completed"},{"content":"Fix it","priority":"high","status":"in_progress"}]}';;
        read) ask r1 fs/read_text_file '{"sessionId":"fake-1","path":"notes.txt","line":2,"limit":1}'; answered r1;;
        write) ask w1 fs/write_text_file '{"sessionId":"fake-1","path":"made.txt","content":"made\n"}'; answered w1;;
        silent) continue;;
        hang) chunk "working";;
        cancel)
          chunk "working"
          while IFS= read -r more; do log "$more"; [[ $more == *'"session/cancel"'* ]] && break; done;;
        say) chunk "$(cat "$dir/words")";;
        die) chunk "partial"; echo "Not logged in" >&2; exit 3;;
        *) chunk "Hello "; chunk "there.";;
      esac
      [[ $(mode) == hang ]] && continue
      reason=end_turn; [[ $(mode) == cancel ]] && reason=cancelled
      say "{\"jsonrpc\":\"2.0\",\"id\":$id,\"result\":{\"stopReason\":\"$reason\"}}";;
  esac
done
"#;
