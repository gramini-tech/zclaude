//! What a hook does when its moment comes: it runs a command, asks an address or a tool of a server,
//! or has a model decide.

use std::time::Duration;

use serde_json::Value;

use crate::model::hook_files;
use crate::model::tiers::Tier;
use crate::native::boot::form::tier_of;
use crate::native::plugins::Plugin;

/// How long a model has for its answer, and how long when it may look around first.
const ASKED: Duration = Duration::from_secs(30);
const LOOKING: Duration = Duration::from_mins(1);

#[derive(Debug, Clone)]
pub(super) enum Way {
    Command {
        run: String,
        /// With them, the command is a program and no shell reads it.
        args: Option<Vec<String>>,
        is_powershell: bool,
    },
    Address(Address),
    Tool {
        server: String,
        tool: String,
        input: Value,
    },
    Model {
        prompt: String,
        tier: Tier,
        /// It may read the project before it answers.
        looks: bool,
    },
}

/// An address that is sent the moment.
#[derive(Debug, Clone)]
pub(super) struct Address {
    pub url: String,
    pub headers: Vec<(String, String)>,
    /// The variables that a header may name.
    pub vars: Vec<String>,
}

/// Puts folders into a text where it names them.
type Placed<'a> = &'a dyn Fn(&str) -> String;

impl Way {
    /// What one hook of a settings file does, or why that is not done.
    pub(super) fn read(hook: &Value, placed: Placed<'_>) -> Result<Self, String> {
        let text = |key: &str| hook.get(key).and_then(Value::as_str);
        let has = |key: &str| text(key).ok_or_else(|| format!("it has no `{key}`"));
        match text("type").unwrap_or("command") {
            "command" => command(hook, has("command")?, placed),
            "http" => Ok(Self::Address(Address {
                url: placed(has("url")?),
                headers: headers(hook, placed),
                vars: names(hook, "allowedEnvVars"),
            })),
            "mcp_tool" => Ok(Self::Tool {
                server: has("server")?.to_owned(),
                tool: has("tool")?.to_owned(),
                input: hook.get("input").cloned().unwrap_or_default(),
            }),
            kind @ ("prompt" | "agent") => Ok(Self::Model {
                prompt: has("prompt")?.to_owned(),
                tier: text("model").and_then(tier_of).unwrap_or(Tier::T4),
                looks: kind == "agent",
            }),
            kind => Err(format!("there is no type {kind:?}")),
        }
    }

    /// How long it may take, where that is not what any hook may.
    pub(super) const fn limit(&self) -> Option<Duration> {
        match self {
            Self::Model { looks: false, .. } => Some(ASKED),
            Self::Model { looks: true, .. } => Some(LOOKING),
            _ => None,
        }
    }

    /// In one line, as a person reads it.
    pub(super) fn words(&self) -> String {
        match self {
            Self::Command { run, args, .. } => {
                let args = args.iter().flatten().map(String::as_str);
                let all: Vec<&str> = std::iter::once(run.as_str()).chain(args).collect();
                all.join(" ")
            }
            Self::Address(address) => address.url.clone(),
            Self::Tool { server, tool, .. } => format!("{server}.{tool}"),
            Self::Model { prompt, tier, .. } => {
                let first = prompt.lines().next().unwrap_or_default();
                format!("ask {}: {first}", tier.describe())
            }
        }
    }
}

fn command(hook: &Value, run: &str, placed: Placed<'_>) -> Result<Way, String> {
    let args = hook.get("args").and_then(Value::as_array);
    if args.is_none() && Plugin::is_named_in(run) {
        return Err(
            "a shell would run what is in the setting; it has it as $CLAUDE_PLUGIN_OPTION_…"
                .to_owned(),
        );
    }
    let run = placed(run);
    if let Some(program) = hook_files::missing(&run, args.is_some()) {
        return Err(format!("{} is not there", program.display()));
    }
    let args = args.map(|all| {
        let all = all.iter().filter_map(Value::as_str);
        all.map(placed).collect()
    });
    let shell = hook.get("shell").and_then(Value::as_str);
    Ok(Way::Command {
        run,
        args,
        is_powershell: shell == Some("powershell"),
    })
}

fn headers(hook: &Value, placed: Placed<'_>) -> Vec<(String, String)> {
    let all = hook.get("headers").and_then(Value::as_object);
    let all = all.into_iter().flatten();
    all.filter_map(|(name, value)| Some((name.clone(), placed(value.as_str()?))))
        .collect()
}

fn names(hook: &Value, key: &str) -> Vec<String> {
    let all = hook.get(key).and_then(Value::as_array);
    let all = all.into_iter().flatten().filter_map(Value::as_str);
    all.map(str::to_owned).collect()
}
