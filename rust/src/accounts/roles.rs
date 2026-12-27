//! Profiles' roles and the routing mode, on the one API (`GET roles`, `PUT roles`, and
//! `PATCH profiles/{name}` with `roles`) and the command line (`cdeck account roles`).
//! The daemon's ranker re-reads both files on their change, so a new role or mode applies
//! from the next request.

use serde_json::{Map, Value, json};

use crate::model::api::{ApiError, Call, Ctx, Reply};
use crate::model::cli::{self, CliError, Outcome, Parsed, Stream, Style, exit};
use crate::model::env::Env;
use crate::model::kinds::Kind;
use crate::model::paths::Home;
use crate::model::registry::{Profile, Registry};
use crate::model::roles::{self, Mode, Role, Settings};
use crate::model::tiers::{Tier, Tiers};
use crate::providers::ProviderId;

use crate::accounts::api::io_error;
use crate::accounts::client;
use crate::accounts::create::save_registry;
use crate::accounts::support;

/// The provider a profile is for, as the console spells it.
pub(crate) fn kind_word(profile: &Profile) -> &'static str {
    profile.provider.as_str()
}

/// `GET roles`: the mode, every profile's roles, the subagent map and the masters' tie-break.
#[must_use]
pub fn payload(home: &Home) -> Value {
    let registry = support::registry(home);
    let settings = Settings::read(&roles::file(home));
    let tiers = Tiers::load(home);
    let profiles: Vec<Value> = registry
        .sorted()
        .into_iter()
        .map(|p| {
            json!({
                "name": p.name,
                "provider": kind_word(p),
                "roles": roles::to_value(&p.roles),
                "assigned": !p.roles.is_empty(),
                "mainSession": p.may_run_session() && p.provider != ProviderId::Local,
            })
        })
        .collect();
    json!({
        "mode": settings.mode.as_str(),
        "modes": [Mode::Failover.as_str(), Mode::Balance.as_str()],
        "roles": Role::ALL.iter().map(|r| r.as_str()).collect::<Vec<_>>(),
        "roleTiers": Role::ALL
            .iter()
            .map(|r| {
                let tier = r.tier_in(&settings, tiers.of_role(r.as_str()));
                (r.as_str().to_owned(), Value::from(tier.as_str()))
            })
            .collect::<Map<_, _>>(),
        "overageOk": settings.overage_ok,
        "inUse": registry.profiles.iter().any(|p| !p.roles.is_empty()),
        "agents": settings.agent_map(),
        "ownAgents": settings.agents.iter().map(|(a, r)| (a.clone(), Value::from(r.as_str()))).collect::<Map<_, _>>(),
        "kinds": kinds(&settings, &tiers),
        "tiers": Tier::ALL.map(Tier::as_str),
        "chain": settings.chain,
        "profiles": profiles,
    })
}

/// Each kind of work: whose account does it, at which model it starts, and what of that is the
/// owner's own setting.
fn kinds(settings: &Settings, tiers: &Tiers) -> Vec<Value> {
    let of_role = |role: Role| role.tier_in(settings, tiers.of_role(role.as_str()));
    let kind = |kind: Kind| {
        let has_role = |(agent, _): &(String, Role)| agent == kind.as_str();
        json!({
            "kind": kind.as_str(),
            "for": kind.row().is_for,
            "role": settings.role_of_agent(kind.as_str()).as_str(),
            "tier": settings.tier_of_kind(kind, of_role).as_str(),
            "ownRole": settings.agents.iter().any(has_role),
            "ownTier": settings.kind_tiers.iter().any(|(of, _)| *of == kind),
        })
    };
    Kind::ALL.map(kind).into()
}

/// Roles given in a body: a list of names, a comma list, or null for none.
fn roles_given(value: &Value) -> Result<Vec<Role>, ApiError> {
    let words: Vec<&str> = match value {
        Value::Null => Vec::new(),
        Value::String(text) => vec![text.as_str()],
        Value::Array(items) => items
            .iter()
            .map(|v| {
                v.as_str()
                    .ok_or_else(|| ApiError::invalid("roles are names: [\"master\", \"coding\"]"))
            })
            .collect::<Result<_, _>>()?,
        _ => {
            return Err(ApiError::invalid(
                "roles are names: [\"master\", \"coding\"]",
            ));
        }
    };
    roles::parse_list(words).map_err(ApiError::invalid)
}

/// Set one profile's roles in the registry (not yet saved). A local model server cannot hold
/// a whole session, so it is never a master.
pub(crate) fn assign(
    registry: &mut Registry,
    name: &str,
    value: &Value,
) -> Result<Vec<Role>, ApiError> {
    let given = roles_given(value)?;
    let profile = crate::accounts::api::require(registry, name, None)?;
    if profile.provider == ProviderId::Local && given.iter().any(|r| r.runs_sessions()) {
        return Err(ApiError::invalid(format!(
            "\"{name}\" is a local model server, which never runs a main session, so it cannot be a master or extreme."
        ))
        .with_hint("Give it researcher, coding or documentation."));
    }
    registry
        .patch(name, &json!({ "roles": roles::to_value(&given) }))
        .map_err(|e| ApiError::invalid(e.to_string()))?
        .ok_or_else(|| ApiError::not_found(format!("There is no profile named \"{name}\".")))?;
    Ok(given)
}

/// What a map in a body gives, name by name; `None` where the body has no such map.
fn map_in<'a>(
    body: &'a Value,
    key: &str,
    what: &str,
) -> Result<Option<&'a Map<String, Value>>, ApiError> {
    let given = body.get(key).filter(|value| !value.is_null());
    let as_map = |value: &'a Value| {
        let wrong = || ApiError::invalid(format!("{key} maps {what}."));
        value.as_object().ok_or_else(wrong)
    };
    given.map(as_map).transpose()
}

fn set_mode(settings: &mut Settings, mode: &Value) -> Result<(), ApiError> {
    settings.mode = mode.as_str().and_then(Mode::parse).ok_or_else(|| {
        ApiError::invalid("mode is failover or balance.")
            .with_hint("failover: one master does a session's work; balance: subagents go to profiles with their role.")
    })?;
    Ok(())
}

fn set_agents(settings: &mut Settings, agents: &Map<String, Value>) -> Result<(), ApiError> {
    for (agent, role) in agents {
        let agent = agent.trim();
        if agent.is_empty() {
            return Err(ApiError::invalid("A subagent type needs a name."));
        }
        settings.agents.retain(|(a, _)| a != agent);
        if role.is_null() {
            continue;
        }
        let role = role.as_str().and_then(Role::parse).ok_or_else(|| {
            let all = Role::ALL.map(Role::as_str).join(", ");
            ApiError::invalid(format!("{role} is not a role ({all})."))
        })?;
        settings.agents.push((agent.to_owned(), role));
    }
    Ok(())
}

fn set_kind_tiers(settings: &mut Settings, tiers: &Map<String, Value>) -> Result<(), ApiError> {
    for (name, tier) in tiers {
        let kind = Kind::parse(name).ok_or_else(|| {
            let all = Kind::ALL.map(Kind::as_str).join(", ");
            ApiError::invalid(format!("{name} is no kind of work ({all})."))
        })?;
        settings.kind_tiers.retain(|(of, _)| *of != kind);
        if tier.is_null() {
            continue;
        }
        let tier = tier.as_str().and_then(Tier::parse).ok_or_else(|| {
            let all = Tier::ALL.map(Tier::as_str).join(", ");
            ApiError::invalid(format!("{tier} is not a tier ({all})."))
        })?;
        settings.kind_tiers.push((kind, tier));
    }
    Ok(())
}

fn chain_given(registry: &Registry, chain: &Value) -> Result<Vec<String>, ApiError> {
    let wrong = || ApiError::invalid("chain is a list of profile names.");
    let names = chain.as_array().ok_or_else(wrong)?;
    let names: Vec<String> = names
        .iter()
        .filter_map(Value::as_str)
        .map(str::to_owned)
        .collect();
    for name in &names {
        crate::accounts::api::require(registry, name, None)?;
    }
    Ok(names)
}

/// What a body gives for `key`; null is nothing.
fn given<'a>(body: &'a Value, key: &str) -> Option<&'a Value> {
    body.get(key).filter(|value| !value.is_null())
}

/// Who does which work, and with which model it starts, as a body changes them.
fn set_work(new: &mut Settings, body: &Value) -> Result<(), ApiError> {
    if let Some(agents) = map_in(body, "agents", "a subagent type to a role")? {
        set_agents(new, agents)?;
    }
    if let Some(tiers) = map_in(body, "kindTiers", "a kind of work to a tier")? {
        set_kind_tiers(new, tiers)?;
    }
    Ok(())
}

/// The settings as a body changes them.
fn changed(old: &Settings, registry: &Registry, body: &Value) -> Result<Settings, ApiError> {
    let mut new = old.clone();
    if let Some(mode) = given(body, "mode") {
        set_mode(&mut new, mode)?;
    }
    if let Some(chain) = given(body, "chain") {
        new.chain = chain_given(registry, chain)?;
    }
    set_work(&mut new, body)?;
    Ok(new)
}

/// `PUT roles`: any of `mode`, `agents` (type or kind of work to role; null removes the owner's
/// entry), `kindTiers` (kind of work to the tier it starts at, or null), `chain` (profile names,
/// the masters' tie-break) and `profiles` (name to roles).
pub fn put(ctx: &Ctx<'_>, call: &Call) -> Reply {
    let body = &call.body;
    if !body.is_object() {
        return Err(ApiError::invalid(
            "Send any of mode, agents, kindTiers, chain and profiles.",
        ));
    }
    let file = roles::file(ctx.home);
    let mut registry = support::registry(ctx.home);
    let old = Settings::read(&file);
    let new = changed(&old, &registry, body)?;
    let profiles = map_in(body, "profiles", "a profile name to its roles")?;
    for (name, value) in profiles.into_iter().flatten() {
        assign(&mut registry, name, value)?;
    }
    if new != old {
        new.write(&file).map_err(|e| io_error(&e))?;
    }
    if let Some(profiles) = profiles.filter(|profiles| !profiles.is_empty()) {
        save_registry(ctx.home, &registry).map_err(|e| io_error(&e))?;
        for name in profiles.keys() {
            (ctx.emit)(json!({ "kind": "profiles", "name": name }));
        }
    }
    (ctx.emit)(json!({ "kind": "roles" }));
    Ok(payload(ctx.home))
}

fn grey(text: &str) -> String {
    cli::paint(text, Style::Grey, Stream::Stdout)
}

/// How a profile's roles read in a listing.
#[must_use]
pub fn describe(roles: Option<&Value>, kind: &str) -> String {
    let names: Vec<&str> = roles
        .and_then(Value::as_array)
        .map(|r| r.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    if !names.is_empty() {
        return names.join(", ");
    }
    match kind {
        "anthropic" => "none: master-equivalent, as before roles".to_owned(),
        _ => "none: an alternate where the route table sends it".to_owned(),
    }
}

fn mode_line(mode: &str) -> &'static str {
    if mode == Mode::Failover.as_str() {
        "one master does all of a session's work; the next most urgent master takes over when it is spent"
    } else {
        "the main agent stays on masters; each subagent goes to the most urgent profile holding its role, a master last"
    }
}

/// The text form of `GET roles`.
#[must_use]
pub fn print_string(payload: &Value) -> String {
    let mode = client::text(payload, "mode");
    let profiles = payload
        .get("profiles")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let width = profiles
        .iter()
        .map(|p| client::text(p, "name").chars().count())
        .chain([6])
        .max()
        .unwrap_or(6);
    let mut lines = vec![format!(
        "{:<width$}  {mode}  {}",
        "mode",
        grey(mode_line(&mode))
    )];
    for profile in &profiles {
        lines.push(format!(
            "{:<width$}  {}",
            client::text(profile, "name"),
            describe(profile.get("roles"), &client::text(profile, "kind"))
        ));
    }
    let agents: Vec<String> = payload
        .get("agents")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
        .map(|(agent, role)| format!("{agent} \u{2192} {}", role.as_str().unwrap_or_default()))
        .collect();
    lines.push(format!(
        "{:<width$}  {}  {}",
        "agents",
        agents.join(", "),
        grey("(any other type: coding)")
    ));
    let chain: Vec<&str> = payload
        .get("chain")
        .and_then(Value::as_array)
        .map(|c| c.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    if !chain.is_empty() {
        lines.push(format!(
            "{:<width$}  {}  {}",
            "chain",
            chain.join(" \u{2192} "),
            grey("(masters with nothing running, in this order)")
        ));
    }
    if payload.get("inUse") != Some(&Value::Bool(true)) {
        lines.push(grey(
            "No profile has a role yet, so routing is as before roles: `cdeck account roles <name> <role>` gives one.",
        ));
    }
    lines.join("\n")
}

/// `cdeck account roles ...`:
/// - no argument: the mode, each profile's roles, the subagent map;
/// - `<name> <role>[,<role>...]` (or `none`): that profile's roles;
/// - `mode failover|balance`, `agent <type> <role>|none`, `chain <name>...`.
pub fn command(parsed: &Parsed, env: &Env) -> Outcome {
    let client = client::connect(env)?;
    let words: Vec<&str> = parsed.args.iter().skip(1).map(String::as_str).collect();
    let usage = || {
        CliError::usage(
            "`cdeck account roles` takes a profile and its roles, or mode, agent or chain.",
        )
        .with_hint("Example: cdeck account roles work researcher,coding")
    };
    let payload = match words.as_slice() {
        [] => client.get("roles")?,
        ["mode", mode] => client.put("roles", &json!({ "mode": mode }))?,
        ["agent", agent, role] => {
            let role = if role.eq_ignore_ascii_case("none") {
                Value::Null
            } else {
                Value::from(*role)
            };
            client.put("roles", &json!({ "agents": { (*agent): role } }))?
        }
        ["chain", names @ ..] => client.put("roles", &json!({ "chain": names }))?,
        ["mode" | "agent", ..] | [_] => return Err(usage()),
        [name, given @ ..] => {
            let roles = roles::parse_list(given.iter().copied()).map_err(CliError::usage)?;
            let done = client.patch(
                &format!("profiles/{name}"),
                &json!({ "roles": roles::to_value(&roles) }),
            )?;
            if !parsed.flag("json") {
                cli::success(&format!(
                    "\"{name}\": {}.",
                    describe(done.get("roles"), &client::text(&done, "kind"))
                ));
            }
            client.get("roles")?
        }
    };
    if parsed.flag("json") {
        cli::print_json(&payload);
    } else {
        cli::out(&print_string(&payload));
    }
    Ok(exit::OK)
}
