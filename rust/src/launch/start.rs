//! `cdeck [profile] [claude args...]` (cli.js `cmdLaunch`, `launchProfile`,
//! `launchAnthropic`, `launchZai`): choose the profile, build its environment,
//! route it through the daemon when routing is on, apply the permission mode,
//! start Claude Code and wait. `exec` (the shims' entry) comes through
//! [`launch_profile`] too: one launch path.

use std::path::{Path, PathBuf};

use crate::accounts::settings_sync::without_injected_settings;
use crate::model::cli::{self, CliError, Outcome, Parsed, exit};
use crate::model::env::Env;
use crate::model::paths::Home;
use crate::model::router_state::hostname;
use crate::model::sessions::{read_sessions, running};
use crate::model::settings::permission_mode;

use crate::harness::Harness;
use crate::launch::claude_bin::{find_claude, require_claude};
use crate::launch::conflicts::{self, Found};
use crate::launch::envs::{Vars, overriding_auth_vars, process_vars, with_the_newest_models};
use crate::launch::layered::{self, Layered, ModelFlags};
use crate::launch::modes::with_permission_mode;
use crate::launch::on::{self, On};
use crate::launch::prepare::{Prepared, prepare_launch};
use crate::launch::profiles::{
    Choice, ChoiceKind, find_profile, last_profile, list_profiles, take_profile_argument,
    write_state,
};
use crate::launch::prompt;
use crate::launch::route::{Routing, maybe_route};
use crate::launch::run::{RunOptions, SessionSeed, run_claude};
use crate::launch::{auto, relay::Wanted};
use crate::model::pairs::Pairs;
use crate::providers::{ProviderId, driver};
use serde_json::{Value, json};

/// Everything a launch reads about the world it starts in.
pub struct Ctx<'a> {
    pub home: &'a Home,
    pub vars: &'a Vars,
    pub env: &'a Env,
    pub cwd: &'a Path,
    pub interactive: bool,
}

/// Whether the router is decided here or by the caller.
pub enum RoutingPlan {
    Decide,
    /// The caller decided; `None` is a decision that this session goes unrouted.
    Given(Option<Routing>),
}

pub struct Request<'a> {
    pub bin: PathBuf,
    pub profile: &'a Choice,
    pub claude_input: Vec<String>,
    pub models: ModelFlags,
    pub layered: &'a Layered,
    /// The shims' mode: nobody is at a prompt, so a settings conflict is said and the session still starts.
    pub lenient: bool,
    pub forward_signals: bool,
    pub relay: Option<Wanted>,
    /// A person's session (never an editor's wrapper): claude may run under the bar.
    pub host: bool,
}

const PROFILE_SOURCES: [(&str, &str); 3] = [
    ("env", "CDECK_PROFILE in this shell"),
    ("project", "the project's .cdeck/env"),
    ("user", "your ~/.cdeck/settings"),
];

fn flags_of(parsed: &Parsed) -> ModelFlags {
    let take = |name: &str| parsed.value(name).map(str::to_owned);
    ModelFlags {
        primary: take("model"),
        subagent: take("subagentModel"),
        fast: take("fastModel"),
    }
}

fn ctx_error(error: impl std::fmt::Display) -> CliError {
    CliError::internal(error.to_string())
}

/// `cdeck [profile] [claude args...]`.
pub fn cmd_launch(parsed: &Parsed, env: &Env) -> Outcome {
    let vars = process_vars();
    let home = Home::from_env(env).map_err(ctx_error)?;
    let cwd = std::env::current_dir()?;
    let interactive = cli::interactive();
    let said = on::said(&parsed.passthrough)?;
    let asked = said.on.as_deref().or_else(|| parsed.value("on"));
    let asked = asked.map(on::named).transpose()?;
    let tier = said.tier.as_deref().or_else(|| parsed.value("tier"));
    let layered = layered::load(&cwd, &home);
    for file in [&layered.project, &layered.user] {
        for warning in &file.warnings {
            cli::warn(warning);
        }
    }
    // The wordmark, on an interactive launch only (Node's cmdLaunch): not with --no-banner or CDECK_NO_BANNER.
    if interactive {
        crate::ui::banner::print_banner(env, parsed.flag("noBanner"));
    }
    let (choices, registry_warnings) = list_profiles(&home, &vars);
    for warning in &registry_warnings {
        cli::warn(warning);
    }
    // `cdeck work` is `cdeck --account work`; anything that is not a profile
    // name is left alone and reaches claude as before.
    let (named, rest) = match parsed.value("profile") {
        Some(_) => (None, said.rest),
        None => take_profile_argument(&said.rest, &choices),
    };
    let ctx = Ctx {
        home: &home,
        vars: &vars,
        env,
        cwd: &cwd,
        interactive,
    };
    let wanted = named.as_deref().or_else(|| parsed.value("profile"));
    // One that signs in by itself has no use for an account of ours.
    if let Some(own) = asked.filter(|h| h.signs_in()) {
        return open_ours(&ctx, parsed, own, wanted, tier, &rest);
    }
    let vars_env = crate::launch::envs::env_of(&vars);
    let installed = find_claude(&vars_env, &home).is_some();
    let mut profile = select_profile(&ctx, wanted, &layered, &choices)?;
    // `auto` is a choice among logins; a session of ours leaves the account to the router.
    if matches!(profile.kind, ChoiceKind::Auto) && asked.is_none_or(Harness::has_window) {
        profile = resolve_auto(&home, interactive, &choices);
    }
    if let On::Ours(ours, why) = on::choose(asked, &profile, installed)? {
        if let Some(why) = why {
            cli::info(why);
        }
        return open_ours(&ctx, parsed, ours, Some(&profile.id), tier, &rest);
    }
    let request = Request {
        bin: require_claude(&vars_env, &home)?,
        profile: &profile,
        claude_input: without_injected_settings(&rest),
        models: flags_of(parsed),
        layered: &layered,
        lenient: false,
        forward_signals: false,
        relay: None,
        host: true,
    };
    launch_profile(&ctx, request, RoutingPlan::Decide, || {})
}

/// A session of ours on the terminal's screen, in this folder.
fn open_ours(
    ctx: &Ctx<'_>,
    parsed: &Parsed,
    on: &dyn Harness,
    profile: Option<&str>,
    tier: Option<&str>,
    rest: &[String],
) -> Outcome {
    if let Some(flag) = [
        ("model", "--model"),
        ("subagentModel", "--subagent-model"),
        ("fastModel", "--fast-model"),
    ]
    .iter()
    .find(|(key, _)| parsed.value(key).is_some())
    {
        return Err(CliError::usage(format!(
            "{} names a model of the account that runs it.",
            flag.1
        ))
        .with_hint("This session's models are chosen by tier: --tier T2, or /model in it."));
    }
    let prompt = on::prompt(rest)?;
    on::check_ready(on, ctx.env)?;
    crate::deck::run::open(
        ctx.env,
        &crate::deck::run::Start {
            harness: Some(on.id().to_owned()),
            profile: profile.map(str::to_owned),
            tier: tier.map(str::to_owned),
            prompt,
            plain: parsed.flag("plain"),
        },
    )
}

/// The profile this launch is for: named, configured, or asked for.
fn select_profile(
    ctx: &Ctx<'_>,
    wanted: Option<&str>,
    layered: &Layered,
    choices: &[Choice],
) -> Result<Choice, CliError> {
    let configured = layered::profile_default(ctx.env, layered);
    let mut via = if wanted.is_some() {
        "flag"
    } else {
        configured.as_ref().map_or("menu", |(s, _)| *s)
    };
    let mut id = wanted
        .map(str::to_owned)
        .or_else(|| configured.map(|(_, v)| v));
    // A profile named by a config file may simply not exist on this machine:
    // .cdeck/env is committed and a teammate has their own profiles. That is a
    // reason to ask rather than to fail; a wrong --account is still an error.
    if let Some(name) = &id
        && via != "flag"
        && find_profile(choices, name).is_none()
    {
        let source = PROFILE_SOURCES
            .iter()
            .find(|(k, _)| *k == via)
            .map_or("Your configuration", |(_, text)| *text);
        cli::warn(&format!(
            "{source} names the profile \"{name}\", which does not exist here."
        ));
        id = None;
        via = "menu";
    }
    let mut listed: Option<Vec<Choice>> = None;
    let id = if let Some(id) = id {
        id
    } else {
        let (id, relisted) = ask_which(ctx, choices)?;
        listed = relisted;
        id
    };
    // A profile added from the picker is not in the list this launch started with.
    let choices = listed.as_deref().unwrap_or(choices);
    tracing::info!(%id, via, "profile selected");
    let Some(found) = find_profile(choices, &id) else {
        let available: Vec<&str> = choices.iter().map(|c| c.id.as_str()).collect();
        return Err(CliError::usage(format!("Unknown profile \"{id}\"."))
            .with_hint(format!("Available: {}", available.join(", "))));
    };
    Ok(found.clone())
}

/// The question for a launch with no profile named and none configured. The
/// profiles are listed again when the picker added one (`a`).
fn ask_which(ctx: &Ctx<'_>, choices: &[Choice]) -> Result<(String, Option<Vec<Choice>>), CliError> {
    if !ctx.interactive {
        return Err(
            CliError::usage("No profile selected and no terminal to ask.")
                .with_hint("Name one (`cdeck work`), pass --account, or set CDECK_PROFILE."),
        );
    }
    let rows: Vec<&Choice> = choices.iter().collect();
    let busy = if ctx.env.flag("CDECK_NO_SESSIONS") {
        std::collections::BTreeMap::default()
    } else {
        busy_by_profile(ctx, &rows)
    };
    let picked = prompt::pick_profile(
        &rows,
        last_profile(ctx.home).as_deref(),
        &busy,
        ctx.home,
        ctx.env,
    )?;
    if let Err(error) = write_state(ctx.home, "lastProfile", picked.id.clone().into()) {
        cli::debug(&format!("state not saved: {error}"));
    }
    let relisted = picked.added.then(|| list_profiles(ctx.home, ctx.vars).0);
    Ok((picked.id, relisted))
}

/// Running sessions per row, counted by the account each row holds now
/// rather than by the name a session was started under.
fn busy_by_profile(ctx: &Ctx<'_>, rows: &[&Choice]) -> std::collections::BTreeMap<String, usize> {
    let records = read_sessions(ctx.home);
    let alive = running(&records);
    let live: Vec<_> = records
        .iter()
        .zip(alive)
        .filter(|(_, up)| *up)
        .map(|(r, _)| r)
        .collect();
    rows.iter()
        .filter_map(|row| {
            let key = usage_key(row, ctx.vars)?;
            let n = live
                .iter()
                .filter(|r| r.account_key.as_deref() == Some(key.as_str()))
                .count();
            Some((row.id.clone(), n))
        })
        .collect()
}

/// Turn `auto` into a real profile, or the default login when none can be read.
pub fn resolve_auto(home: &Home, interactive: bool, choices: &[Choice]) -> Choice {
    let default_login = || {
        choices
            .iter()
            .find(|c| matches!(c.kind, ChoiceKind::DefaultLogin))
            .cloned()
    };
    let picked = auto::pick(home);
    let real = picked
        .as_ref()
        .ok()
        .and_then(|(target, _)| find_profile(choices, target))
        .filter(|c| c.has_login());
    match (real, picked) {
        (Some(choice), Ok((_, reason))) => {
            if interactive {
                cli::info(&format!("Auto chose {}: {reason}.", choice.id));
            }
            choice.clone()
        }
        (_, outcome) => {
            let why = outcome.map_or_else(
                |e| e,
                |(target, _)| format!("{target} is not a profile here"),
            );
            cli::warn(&format!(
                "Auto could not choose a profile ({why}), so this runs on your default login."
            ));
            default_login().unwrap_or_else(|| Choice {
                id: "claude".into(),
                description: String::new(),
                kind: ChoiceKind::DefaultLogin,
                harness: None,
            })
        }
    }
}

/// The key a profile's numbers and sessions are filed under (usage's `usageKeyOf`).
#[must_use]
pub fn usage_key(choice: &Choice, vars: &Vars) -> Option<String> {
    let from_file = crate::accounts::identity::account_key_in;
    match &choice.kind {
        ChoiceKind::Auto => None,
        ChoiceKind::Served { key } => Some(key.clone()),
        ChoiceKind::DefaultLogin => Some(
            from_file(&crate::accounts::paths::config_file_path(
                &crate::launch::envs::env_of(vars),
            ))
            .unwrap_or_else(|| "slot:claude".to_owned()),
        ),
        ChoiceKind::Login(record) if choice.is_zai() => Some(format!("zai:{}", record.name)),
        ChoiceKind::Login(record) => Some(crate::accounts::identity::filed_under_file(
            &crate::accounts::paths::config_file_in(&record.dir),
            record.bound.as_ref(),
            &record.name,
        )),
    }
}

/// Start claude on a chosen profile. The one launch path: `cdeck <profile>`,
/// the menu and the shims all end here.
pub fn launch_profile(
    ctx: &Ctx<'_>,
    request: Request<'_>,
    routing: RoutingPlan,
    on_spawn: impl FnOnce(),
) -> Outcome {
    let profile = request.profile;
    let routing = match routing {
        RoutingPlan::Given(routing) => routing,
        RoutingPlan::Decide if profile.is_zai() => None,
        RoutingPlan::Decide => {
            maybe_route(ctx.home, ctx.vars, ctx.cwd, ctx.interactive, &profile.id)
        }
    };
    let prepared = match profile.login() {
        Some(record) => {
            settle_account(ctx.home, ctx.vars, &record.name)?;
            let prepared = prepare_launch(
                record,
                ctx.vars,
                ctx.home,
                routing.as_ref().map(|r| &r.inject),
            )?;
            report_preparation(&prepared, &record.name);
            Some(prepared)
        }
        None => None,
    };
    let session = SessionSeed {
        profile: profile.id.clone(),
        account: Some(profile.description.clone()),
        account_key: usage_key(profile, ctx.vars),
        config_dir: prepared.as_ref().map_or_else(
            || crate::accounts::paths::default_login_dir(&crate::launch::envs::env_of(ctx.vars)),
            |p| p.config_dir.clone(),
        ),
        cwd: ctx.cwd.to_string_lossy().into_owned(),
        routed: routing.is_some(),
    };
    let mode = permission_mode(ctx.home);
    let plan = Plan {
        session,
        mode,
        routing,
        prepared,
    };
    if profile.is_zai() {
        launch_zai(ctx, request, plan, on_spawn)
    } else {
        launch_anthropic(ctx, request, plan, on_spawn)
    }
}

/// What the launch worked out before it knows which provider it is.
struct Plan {
    session: SessionSeed,
    mode: &'static str,
    routing: Option<Routing>,
    prepared: Option<Prepared>,
}

/// Tell the user what a launch had to work around.
/// Make sure a profile runs as the account it is for (the accounts area's
/// `report_account`, as Node's launcher does): an unbound profile is bound to the
/// login it holds, a drifted one gets its own login back from its shadow while that
/// works (else it runs on the login it has, and says so), a matching one has its shadow
/// refreshed.
fn settle_account(home: &Home, vars: &Vars, name: &str) -> Result<(), CliError> {
    let cwd = std::env::current_dir().unwrap_or_else(|_| Path::new("/").to_owned());
    let (mut registry, _) = crate::model::registry::Registry::read(&home.registry(), &cwd);
    let Some(profile) = registry.get(name).cloned() else {
        return Err(CliError::usage(format!(
            "There is no account called \"{name}\"."
        )));
    };
    let report = crate::accounts::settle::report_account(
        &mut registry,
        home,
        &profile,
        &crate::launch::envs::env_of(vars),
        &crate::model::credentials::SystemSecurity,
        &crate::model::keychain::SystemKeychain,
        crate::accounts::clock::Now::real(),
    )?;
    for (level, text) in &report.lines {
        if *level == "warn" {
            cli::warn(text);
        } else {
            cli::info(text);
        }
    }
    Ok(())
}

fn report_preparation(prepared: &Prepared, name: &str) {
    if prepared.recreated {
        cli::warn(&format!(
            "{name}: its directory was missing and has been recreated. Claude Code keys credentials by that path, so an earlier login for it may still apply; run `cdeck account login {name}` if it is signed out."
        ));
    }
    if !prepared.occupied.is_empty() {
        cli::warn(&format!(
            "{name}: {} exist inside the profile as real files, so they are not shared.",
            prepared.occupied.join(", ")
        ));
    }
    if !prepared.adopted.is_empty() {
        cli::info(&format!(
            "{name}: now shares {}; what the profile had there was merged in.",
            prepared.adopted.join(", ")
        ));
    }
    for kept in &prepared.kept {
        cli::warn(&format!(
            "{name}: files that differ from the shared copy were kept at {kept}."
        ));
    }
    if !prepared.detached.is_empty() {
        cli::warn(&format!(
            "{name}: {} stopped being shared. Run `cdeck account check`.",
            prepared.detached.join(", ")
        ));
    }
    if !prepared.folded.is_empty() {
        cli::info(&format!(
            "{name}: settings changed in this profile now apply everywhere ({}).",
            prepared.folded.join(", ")
        ));
    }
    if let Some(error) = &prepared.settings_error {
        cli::warn(&format!("{name}: {error}"));
    }
}

/// The Anthropic path: build the child environment, check it, and hand over.
fn launch_anthropic(
    ctx: &Ctx<'_>,
    request: Request<'_>,
    plan: Plan,
    on_spawn: impl FnOnce(),
) -> Outcome {
    let Plan {
        session,
        mode,
        routing,
        prepared,
    } = plan;
    let mut chosen = prepared
        .as_ref()
        .map(|p| p.claude_args.clone())
        .unwrap_or_default();
    if let Some(model) = &request.models.primary {
        chosen.extend(["--model".to_owned(), model.clone()]);
    }
    chosen.extend(request.claude_input.iter().cloned());
    let args = with_permission_mode(chosen, &request.claude_input, mode);
    let mut extra = layered::extra_env(request.layered);
    if let Some(routing) = &routing {
        merge(&mut extra, &routing.inject);
    }
    let child = launch_vars(
        ProviderId::Anthropic,
        &json!({
            "base": ctx.vars,
            "extra": pairs_json(&extra),
            "configDir": prepared.as_ref().map(|p| p.config_dir.as_str()),
        }),
    );
    if prepared.is_some() {
        let outranked = routing.as_ref().map_or(&[][..], |_| &Routing::OUTRANKED);
        resolve_settings_conflict(ctx, &child, request.lenient, outranked)?;
    }
    report_inherited_auth(&child, &request.profile.id, routing.as_ref());
    warn_if_busy(ctx, &session);
    let options = RunOptions {
        session: Some(session),
        forward_signals: request.forward_signals,
        relay: request.relay,
        host: request.host,
    };
    let child = with_the_newest_models(child, ctx.home);
    run_claude(ctx.home, &request.bin, &args, &child, options, on_spawn)
}

/// A profile's extra environment lines, in order.
fn pairs_json(pairs: &Pairs) -> Value {
    Value::Object(
        pairs
            .iter()
            .map(|(k, v)| (k.to_owned(), Value::from(v)))
            .collect(),
    )
}

/// The environment a provider's Claude Code runs with, from what the launch declares.
fn launch_vars(provider: ProviderId, declared: &Value) -> Vars {
    driver(provider)
        .launch_env(declared)
        .unwrap_or_default()
        .into_iter()
        .collect()
}

fn merge(into: &mut Pairs, from: &Pairs) {
    for (key, value) in from.iter() {
        into.set(key, value);
    }
}

/// Pick the models, and hand off to claude on the profile's Z.ai key.
fn launch_zai(ctx: &Ctx<'_>, request: Request<'_>, plan: Plan, on_spawn: impl FnOnce()) -> Outcome {
    let Plan {
        session,
        mode,
        prepared,
        ..
    } = plan;
    let (Some(record), Some(prepared)) = (request.profile.login(), prepared) else {
        return Err(CliError::internal("a Z.ai profile without a directory"));
    };
    let key = match crate::accounts::store::load_key(
        ctx.home,
        &record.name,
        ctx.env,
        &crate::model::keychain::SystemKeychain,
    ) {
        Ok(Some(key)) => key.api_key,
        Ok(None) => {
            return Err(CliError::new(
                exit::AUTH,
                format!("Profile \"{}\" has no Z.ai key stored.", record.name),
            )
            .with_hint(format!("Run `cdeck account login {}` first.", record.name)));
        }
        Err(why) => {
            return Err(CliError::new(
                exit::AUTH,
                format!(
                    "The Z.ai key for \"{}\" could not be read: {why}",
                    record.name
                ),
            ));
        }
    };
    let models = layered::resolve_models(&request.models, ctx.env, request.layered);
    let extra = layered::extra_env(request.layered);
    let child = launch_vars(
        ProviderId::Zai,
        &json!({
            "base": ctx.vars,
            "extra": pairs_json(&extra),
            "apiKey": key,
            "anthropicBase": crate::providers::zai::anthropic_base(ctx.env),
            "models": {
                "primary": models.primary,
                "subagent": models.subagent,
                "fast": models.fast,
            },
            "configDir": prepared.config_dir,
            "windows": crate::service::models::known_context_windows(ctx.home),
        }),
    );
    resolve_settings_conflict(ctx, &child, request.lenient, &[])?;
    cli::info(&format!(
        "Launching claude on {} (subagents: {}, fast: {})",
        models.primary, models.subagent, models.fast
    ));
    warn_if_busy(ctx, &session);
    let chosen: Vec<String> = prepared
        .claude_args
        .iter()
        .chain(&request.claude_input)
        .cloned()
        .collect();
    let args = with_permission_mode(chosen, &request.claude_input, mode);
    let options = RunOptions {
        session: Some(session),
        forward_signals: request.forward_signals,
        relay: request.relay,
        host: request.host,
    };
    run_claude(ctx.home, &request.bin, &args, &child, options, on_spawn)
}

/// Ask what to do when a settings file would override this session. Claude
/// Code applies its settings `env` block over the process environment, so a
/// value there silently wins; that is a decision for the user, never a warning
/// cdeck shrugs off, and cdeck never edits those files itself.
fn resolve_settings_conflict(
    ctx: &Ctx<'_>,
    child: &Vars,
    lenient: bool,
    outranked: &[&str],
) -> Result<(), CliError> {
    let found = conflicts::settings_conflicts(child, ctx.cwd, outranked);
    if found.is_empty() {
        return Ok(());
    }
    let explanation = explain(&found);
    tracing::warn!(
        files = found.len(),
        "settings env block overrides the session"
    );
    if ctx.env.flag("CDECK_ALLOW_SETTINGS_OVERRIDE") {
        cli::warn(&format!(
            "{explanation}\nContinuing because CDECK_ALLOW_SETTINGS_OVERRIDE is set."
        ));
        return Ok(());
    }
    if lenient {
        // A session started through a shim has nobody at a prompt, and refusing
        // would leave an editor with a panel that never starts. Said, then run.
        cli::warn(&format!(
            "{explanation}\nStarting anyway: this claude was started through the cdeck shim."
        ));
        return Ok(());
    }
    if found.iter().any(|f| f.tier == conflicts::Tier::Managed) {
        cli::warn(
            "Managed settings come from a machine-wide policy. No profile can opt out of them; ask whoever set the policy.",
        );
    }
    if !ctx.interactive {
        return Err(CliError::usage(format!("{explanation}\nThe session would not run the way cdeck configured it."))
            .with_hint("Edit that env block, or set CDECK_ALLOW_SETTINGS_OVERRIDE=1 to launch anyway. cdeck never edits Claude Code's files."));
    }
    eprintln!("{explanation}");
    if prompt::quit_or_continue("Claude Code will apply those settings values.") {
        return Ok(());
    }
    let mut keys: Vec<&str> = found
        .iter()
        .flat_map(|f| f.conflicts.iter().map(|c| c.key))
        .collect();
    keys.dedup();
    cli::info(&format!(
        "Remove or adjust {} in {}, then run cdeck again.",
        keys.join(", "),
        files_of(&found)
    ));
    Err(CliError::new(
        exit::INTERRUPTED,
        "Stopped to let you edit the settings file.",
    ))
}

fn files_of(found: &[Found]) -> String {
    found
        .iter()
        .map(|f| format!("{} ({})", f.path.display(), f.tier.name()))
        .collect::<Vec<_>>()
        .join(", ")
}

fn explain(found: &[Found]) -> String {
    let verb = if found.len() == 1 {
        "has an env block"
    } else {
        "have env blocks"
    };
    format!(
        "{} {verb} that Claude Code applies over the environment cdeck sets:\n{}",
        files_of(found),
        conflicts::describe(found).join("\n")
    )
}

/// An API key inherited from the shell replaces an account login. It is
/// reported rather than stripped: someone may have set it deliberately.
fn report_inherited_auth(child: &Vars, profile: &str, routing: Option<&Routing>) {
    let ours: Vec<&str> = routing
        .map(|r| r.inject.iter().map(|(k, _)| k).collect())
        .unwrap_or_default();
    let inherited: Vec<&str> = overriding_auth_vars(&crate::launch::envs::env_of(child))
        .into_iter()
        .filter(|k| !ours.contains(k))
        .collect();
    if inherited.is_empty() {
        return;
    }
    cli::warn(&format!(
        "{} is set in this shell, so claude will use it instead of the {profile} account login.",
        inherited.join(", ")
    ));
    tracing::warn!(profile, keys = ?inherited, "inherited auth variables");
}

/// Say so when this account is already busy. Informative, never a gate: two
/// sessions on one account is legitimate, and the reason to mention it is that
/// the second one shares the first one's five-hour window.
fn warn_if_busy(ctx: &Ctx<'_>, session: &SessionSeed) {
    if !ctx.interactive || ctx.env.flag("CDECK_NO_SESSIONS") {
        return;
    }
    let Some(key) = &session.account_key else {
        return;
    };
    let records = read_sessions(ctx.home);
    let alive = running(&records);
    let mine = records
        .iter()
        .zip(alive)
        .filter(|(r, up)| *up && r.host == hostname() && r.account_key.as_deref() == Some(key))
        .count();
    if mine == 0 {
        return;
    }
    let plural = if mine == 1 { "" } else { "s" };
    cli::info(&format!(
        "\"{}\" already has {mine} session{plural} running.",
        session.profile
    ));
    cli::info("  They share one account's limits. `cdeck sessions` shows what is where.");
}

#[cfg(test)]
#[cfg(unix)]
#[path = "start_tests.rs"]
mod start_tests;
