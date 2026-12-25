//! The accounts area's side of the one API: the profiles, their logins and the
//! ranking. The daemon asks this module with every call under `/__cdeck/api/`;
//! `None` says the path is another area's. Each handler does the work with the
//! code beside it, so the command line, the console and the extension cannot
//! disagree with each other.

use std::io;

use crate::model::api::{ApiError, Call, Ctx, ErrorKind, Reply};
use crate::model::paths::{Home, validate_profile_name};
use crate::model::registry::{Profile, Registry};
use crate::model::tiers::Tier;
use crate::providers::{ProviderId, Way};
use serde_json::{Value, json};

use crate::accounts::access::Keeper;
use crate::accounts::best;
use crate::accounts::binding::describe_binding;
use crate::accounts::clock::Now;
use crate::accounts::create::{create_profile, delete_profile, prepare_launch, save_registry};
use crate::accounts::doctor;
use crate::accounts::list::listing;
use crate::accounts::local::{choose_model, model_json, parse_stand_in, server_url};
use crate::accounts::server::{inspect_model, list_models, locate, timeouts};
use crate::accounts::settle;
use crate::accounts::share::{Start, apply_change, plan_change};
use crate::accounts::show;
use crate::accounts::support;

/// The calls this area answers.
#[must_use]
pub fn api(ctx: &Ctx<'_>, call: &Call) -> Option<Reply> {
    let segments = call.segments();
    let name = segments.get(1).copied();
    match (call.method.as_str(), segments.as_slice()) {
        ("GET", ["profiles"]) => Some(list(ctx)),
        ("GET", ["providers"]) => Some(providers(ctx)),
        ("POST", ["profiles"]) => Some(add(ctx, call)),
        ("GET", ["best"]) => Some(best_call(ctx, call)),
        ("GET", ["roles"]) => Some(Ok(crate::accounts::roles::payload(ctx.home))),
        ("PUT", ["roles"]) => Some(crate::accounts::roles::put(ctx, call)),
        ("GET", ["profiles", _]) => Some(show_call(ctx, call, name.unwrap_or_default())),
        ("PATCH", ["profiles", _]) => Some(rename(ctx, call, name.unwrap_or_default())),
        ("DELETE", ["profiles", _]) => Some(remove(ctx, call, name.unwrap_or_default())),
        ("GET" | "POST" | "DELETE", ["profiles", _, "login"]) => Some(
            crate::accounts::api_login::login(ctx, call, name.unwrap_or_default()),
        ),
        ("POST", ["profiles", _, "lock"]) => Some(crate::accounts::api_lock::lock(
            ctx,
            call,
            name.unwrap_or_default(),
        )),
        ("DELETE", ["profiles", _, "lock"]) => Some(crate::accounts::api_lock::unlock(
            ctx,
            name.unwrap_or_default(),
        )),
        ("PUT", ["profiles", _, "harness"]) => Some(crate::accounts::api_harness::set(
            ctx,
            call,
            name.unwrap_or_default(),
        )),
        ("POST", ["profiles", _, "check"]) => Some(check(ctx, call, name.unwrap_or_default())),
        ("POST", ["profiles", _, "prepare"]) => Some(prepare(ctx, call, name.unwrap_or_default())),
        ("POST", ["profiles", _, "settle"]) => Some(settle_call(ctx, name.unwrap_or_default())),
        _ => None,
    }
}

/// A command line failure as the API carries it.
pub(crate) fn api_error(error: crate::model::cli::CliError) -> ApiError {
    let kind = match error.code {
        crate::model::cli::exit::USAGE => ErrorKind::Invalid,
        crate::model::cli::exit::INTERNAL => ErrorKind::Internal,
        _ => ErrorKind::Upstream,
    };
    ApiError::new(kind, error.message).with_hint(error.hint.unwrap_or_default())
}

pub(crate) fn io_error(error: &io::Error) -> ApiError {
    ApiError::internal(error.to_string())
}

fn path_error(error: &crate::model::paths::PathError) -> ApiError {
    let refused = ApiError::invalid(crate::accounts::cmd_add::node_words(error));
    let hint = crate::accounts::cmd_add::name_hint(error);
    if hint.is_empty() {
        refused
    } else {
        refused.with_hint(hint)
    }
}

/// The profile a call names, or Node's `requireProfile` refusal.
pub(crate) fn require(
    registry: &Registry,
    name: &str,
    what: Option<&str>,
) -> Result<Profile, ApiError> {
    if name.is_empty() {
        return Err(ApiError::invalid("Which profile?")
            .with_hint("Run `cdeck account list` to see the names."));
    }
    let Some(profile) = registry.get(name) else {
        let known = registry.names();
        return Err(
            ApiError::invalid(format!("There is no profile named \"{name}\".")).with_hint(
                if known.is_empty() {
                    "Create one with `cdeck account add`.".to_owned()
                } else {
                    format!("Known profiles: {}.", known.join(", "))
                },
            ),
        );
    };
    if profile.provider == ProviderId::Local
        && let Some(what) = what
    {
        return Err(api_error(crate::accounts::local::not_primary(
            &profile.name,
            what,
            profile_label_class(profile),
        )));
    }
    Ok(profile.clone())
}

fn profile_label_class(profile: &Profile) -> Option<Tier> {
    profile.server.as_ref().map(|server| server.stand_in)
}

/// `GET profiles`: every account, the default login first, as `account list --json`.
#[allow(clippy::unnecessary_wraps)]
fn list(ctx: &Ctx<'_>) -> Reply {
    let security = crate::model::credentials::SystemSecurity;
    let kc = support::keychain();
    Ok(Value::Array(
        listing(ctx.home, ctx.env, &security, &kc, Now::real()).json(),
    ))
}

/// `GET best`: which profile Auto would start a session on, and the ranking behind it.
#[allow(clippy::unnecessary_wraps)]
fn best_call(ctx: &Ctx<'_>, call: &Call) -> Reply {
    let tier = Tier::parse(call.query("tier").unwrap_or("T2"))
        .ok_or_else(|| ApiError::invalid("A tier is one of T1, T2, T3, T4 or T5."))?;
    let security = crate::model::credentials::SystemSecurity;
    let registry = support::registry(ctx.home);
    let accounts = best::inventory(&registry, ctx.home, ctx.env, &security, Now::real());
    let now = Now::real();
    let (target, reason) = best::pick(&accounts, tier, best::demand(ctx.home, now), now);
    Ok(best::payload(target.as_deref(), &reason, tier, &accounts))
}

/// `GET profiles/{name}`: one profile in detail.
fn show_call(ctx: &Ctx<'_>, call: &Call, name: &str) -> Reply {
    let registry = support::registry(ctx.home);
    let profile = require(&registry, name, None)?;
    let security = crate::model::credentials::SystemSecurity;
    let kc = support::keychain();
    let auth = if profile.provider == ProviderId::Anthropic {
        crate::accounts::claude_bin::find(ctx.env).and_then(|bin| {
            crate::accounts::claude_bin::auth_status(&bin, profile.dir().unwrap_or_default())
        })
    } else {
        None
    };
    let _ = call;
    let mut shown = show::payload(&profile, ctx.home, ctx.env, &security, &kc, auth.as_ref());
    if let Some(shown) = shown.as_object_mut() {
        let runs = crate::accounts::api_harness::runs(&profile);
        shown.insert("runs".to_owned(), runs);
    }
    Ok(shown)
}

/// `POST profiles`: add a profile. The body is what the command line collected:
/// `name`, `provider`, `share` (`all`, `config`, `history`, `none` or a pair of
/// booleans), and for a login `mcp` and `trust`; for a local server `url`, `model`, `standIn`.
fn add(ctx: &Ctx<'_>, call: &Call) -> Reply {
    let name = call.field("name").unwrap_or_default();
    let word = call.field("provider").unwrap_or_default().trim().to_owned();
    let provider = if word.is_empty() {
        ProviderId::Anthropic
    } else {
        addable_provider(&word)?
    };
    if provider == ProviderId::Local {
        return add_local(ctx, call, name);
    }
    if crate::providers::models_only(provider) {
        return add_model_account(ctx, call, name, provider);
    }
    let share = share_of(call.body.get("share"))?;
    let asked = crate::accounts::create::NewProfile {
        name: name.to_owned(),
        provider,
        share,
        mcp: call.flag("mcp"),
        trust: call.flag("trust"),
    };
    let mut registry = support::registry(ctx.home);
    let (record, linked): (Profile, crate::accounts::share::Applied) =
        create_profile(ctx.home, ctx.env, &mut registry, &asked, Now::real()).map_err(
            |e| match e {
                crate::accounts::create::CreateError::Path(p) => path_error(&p),
                other => ApiError::internal(other.to_string()),
            },
        )?;
    (ctx.emit)(json!({ "kind": "profiles", "name": record.name }));
    Ok(
        json!({ "profile": record.to_value(), "linked": { "linked": linked.linked, "absent": linked.absent } }),
    )
}

/// `POST profiles` for an account that only serves models: `way` (`key`, `subscription`,
/// `command`), `apiKey`, `asked` (what the provider asks for, by name; `project` may stand
/// beside it), `limits` (an object) and `email`; with `check`, a key its provider refuses is not
/// stored. The key is stored and the profile registered in one call; neither is kept without the
/// other. A subscription is signed in to next, by `profiles/{name}/login`.
fn add_model_account(ctx: &Ctx<'_>, call: &Call, name: &str, provider: ProviderId) -> Reply {
    use crate::accounts::model_account::{AddError, New, add};
    let way = match call.field("way").filter(|word| !word.is_empty()) {
        Some(word) => Some(Way::parse(word).ok_or_else(|| {
            ApiError::invalid(format!("\"{word}\" is not a way in."))
                .with_hint("Use key, subscription or command.")
        })?),
        None => None,
    };
    let mut asked: std::collections::BTreeMap<String, String> = match call.body.get("asked") {
        None | Some(Value::Null) => std::collections::BTreeMap::new(),
        Some(given) => serde_json::from_value(given.clone())
            .map_err(|_| ApiError::invalid("asked is a name to a string."))?,
    };
    if let Some(project) = call.field("project") {
        asked.insert("project".to_owned(), project.to_owned());
    }
    let new = New {
        name: name.to_owned(),
        provider,
        way,
        asked,
        limits: call.body.get("limits").cloned().unwrap_or(Value::Null),
        api_key: call.field("apiKey").unwrap_or_default().to_owned(),
        email: call.field("email").unwrap_or_default().to_owned(),
    };
    let mut registry = support::registry(ctx.home);
    let kc = support::keychain();
    let added =
        add(ctx.home, ctx.env, &kc, &mut registry, &new, Now::real()).map_err(|e| match e {
            AddError::Name(p) => path_error(&p),
            AddError::Store(message) => ApiError::internal(message),
            AddError::Refused(message) => ApiError::invalid(message),
        })?;
    if call.flag("check")
        && let Err(refused) = crate::accounts::api_login::accepted(ctx, &registry, &added.profile)
    {
        let keeper = Keeper {
            home: ctx.home,
            env: ctx.env,
        };
        let _ = keeper.sign_out(&registry, &added.profile);
        delete_profile(ctx.home, &mut registry, &added.profile).map_err(|e| io_error(&e))?;
        return Err(refused);
    }
    (ctx.emit)(json!({ "kind": "profiles", "name": added.profile.name }));
    Ok(json!({
        "profile": added.profile.to_value(),
        "location": added.location,
        "warnings": added.warnings,
    }))
}

/// A provider `POST profiles` takes: one that has a way in, by its name or by words that find one.
fn addable_provider(word: &str) -> Result<ProviderId, ApiError> {
    crate::accounts::cmd_model::provider_named(word).map_err(api_error)
}

/// `GET providers`: the drivers, for `account add` and the console's add page.
#[allow(clippy::unnecessary_wraps)]
fn providers(_ctx: &Ctx<'_>) -> Reply {
    Ok(json!({ "providers": crate::providers::listing() }))
}

/// `--share all|config|history|none` as a pair of booleans.
fn share_of(value: Option<&Value>) -> Result<(bool, bool), ApiError> {
    match value {
        None | Some(Value::Null) => Ok((true, true)),
        Some(Value::String(text)) => match text.trim().to_lowercase().as_str() {
            "all" | "both" => Ok((true, true)),
            "config" => Ok((true, false)),
            "history" => Ok((false, true)),
            "none" => Ok((false, false)),
            _ => Err(
                ApiError::invalid(format!("--share does not accept \"{text}\"."))
                    .with_hint("Use all, config, history or none."),
            ),
        },
        Some(Value::Object(_)) => {
            let config = value.and_then(|v| v.get("config")) != Some(&Value::Bool(false));
            let history = value.and_then(|v| v.get("history")) != Some(&Value::Bool(false));
            Ok((config, history))
        }
        Some(_) => Err(ApiError::invalid("--share does not accept that.")
            .with_hint("Use all, config, history or none.")),
    }
}

/// A local model server: one model on a server of your own and the tier it stands in for.
fn add_local(ctx: &Ctx<'_>, call: &Call, name: &str) -> Reply {
    let url = server_url(call.field("url").unwrap_or_default()).map_err(api_error)?;
    let (network, model, stand_in) = ask_the_server(call, &url)?;
    let mut registry = support::registry(ctx.home);
    let entry = json!({
        "name": name,
        "provider": "local",
        "url": url,
        "network": network,
        "model": model_json(&model.id, model.context_window, model.tools),
        "standIn": stand_in.as_str(),
    });
    let now = Now::real();
    let record = registry
        .put(&entry, &now.iso(), &support::cwd(), None)
        .map_err(|e| ApiError::invalid(e.to_string()))?;
    save_registry(ctx.home, &registry).map_err(|e| io_error(&e))?;
    (ctx.emit)(json!({ "kind": "profiles", "name": record.name }));
    Ok(json!({ "profile": record.to_value(), "toolsDetail": model.tools_detail }))
}

/// Ask the server where it is, what it serves and whether the model answers tool calls.
fn ask_the_server(
    call: &Call,
    url: &str,
) -> Result<(&'static str, crate::accounts::server::Inspected, Tier), ApiError> {
    let (network, _) = locate(url).map_err(api_error)?;
    let served = list_models(url, &timeouts())
        .map_err(|e| ApiError::invalid(format!("Could not use {url}: {e}")))?;
    if served.is_empty() {
        return Err(ApiError::invalid(format!("{url} serves no model.")));
    }
    let chosen = match choose_model(&served, call.field("model")) {
        Ok(chosen) => chosen,
        Err(Some(many)) => {
            let names: Vec<&str> = many.iter().map(|s| s.id.as_str()).collect();
            return Err(
                ApiError::invalid(format!("{url} serves {}.", names.join(", ")))
                    .with_hint("Name the one this profile is for with --model <id>."),
            );
        }
        Err(None) => return Err(ApiError::invalid("The server does not serve that model.")),
    };
    let stand_in = parse_stand_in(call.field("standIn"))
        .map_err(api_error)?
        .unwrap_or(crate::accounts::local::DEFAULT_STAND_IN);
    let model = inspect_model(url, chosen, &timeouts()).map_err(api_error)?;
    Ok((network, model, stand_in))
}

/// Give a profile its new name: in the registry, in what is kept under its name, and as the last
/// one a launch used.
fn move_to_name(
    ctx: &Ctx<'_>,
    registry: &mut Registry,
    record: &Profile,
    name: &str,
) -> Result<Profile, ApiError> {
    let keeper = Keeper {
        home: ctx.home,
        env: ctx.env,
    };
    crate::accounts::login_flow::cancel(&record.name);
    keeper
        .moved(registry, record, name)
        .map_err(ApiError::internal)?;
    let Some(renamed) = registry.rename(&record.name, name) else {
        return Err(ApiError::not_found(format!(
            "There is no profile named \"{}\".",
            record.name
        )));
    };
    save_registry(ctx.home, registry).map_err(|e| {
        // The registry on disk still has the old name, so what it holds goes back under it.
        if let Err(kept) = keeper.moved(registry, &renamed, &record.name) {
            tracing::warn!(target: "profile", "{kept}");
        }
        io_error(&e)
    })?;
    // The last profile a launch used keeps following it under its new name.
    let state = crate::accounts::store::read_state(ctx.home);
    if state.get("lastProfile").and_then(Value::as_str) == Some(record.name.as_str())
        && let Err(error) =
            crate::accounts::store::patch_state(ctx.home, &json!({ "lastProfile": name }))
    {
        tracing::debug!(target: "profile", "state not saved: {error}");
    }
    Ok(renamed)
}

/// `PATCH profiles/{name}`: `{to}` renames, `{share}` changes what it shares, `{roles}` sets
/// its roles (a list of names; empty or null for none).
/// A rename keeps the directory's path, because Claude Code names the profile's
/// Keychain item after it: moving it would sign the profile out.
fn rename(ctx: &Ctx<'_>, call: &Call, from: &str) -> Reply {
    let to = call.field("to").unwrap_or_default();
    let share_given = call.body.get("share").filter(|s| !s.is_null());
    let lock_given = call.body.get("lock");
    if let Some(given) = call.body.get("roles") {
        let mut registry = support::registry(ctx.home);
        let roles = crate::accounts::roles::assign(&mut registry, from, given)?;
        save_registry(ctx.home, &registry).map_err(|e| io_error(&e))?;
        (ctx.emit)(json!({ "kind": "profiles", "name": from }));
        (ctx.emit)(json!({ "kind": "roles" }));
        if to.is_empty() && share_given.is_none() && lock_given.is_none() {
            let kind = registry
                .get(from)
                .map_or("anthropic", crate::accounts::roles::kind_word);
            return Ok(json!({
                "renamed": false,
                "name": from,
                "provider": kind,
                "local": kind == "local",
                "roles": crate::model::roles::to_value(&roles),
                "routes": [],
            }));
        }
    }
    if to.is_empty() && share_given.is_none() && lock_given.is_none() {
        return Err(
            ApiError::invalid("Rename needs the current name and the new one.")
                .with_hint("Example: cdeck account rename work acme"),
        );
    }
    let mut registry = support::registry(ctx.home);
    let record = require(&registry, from, None)?;
    let now = Now::real();
    let mut share_change = Value::Null;
    if let Some(given) = share_given {
        share_change = serde_json::to_value(change_share(
            ctx,
            call,
            &record,
            share_of(Some(given))?,
            now,
        )?)
        .unwrap_or(Value::Null);
        registry = support::registry(ctx.home);
        (ctx.emit)(json!({ "kind": "profiles", "name": record.name }));
    }
    if let Some(given) = lock_given {
        // Sync carries a lock to another machine this way; `profiles/{name}/lock` is the clients' own.
        registry.set_lock(
            &record.name,
            crate::model::registry::Lock::from_value(given),
        );
        save_registry(ctx.home, &registry).map_err(|e| io_error(&e))?;
        (ctx.emit)(json!({ "kind": "profiles", "lock": record.name }));
    }
    if to.is_empty() {
        let current = registry.get(from).cloned().unwrap_or(record);
        return Ok(
            json!({ "renamed": false, "local": current.provider == ProviderId::Local, "routes": [], "share": share_change }),
        );
    }
    let taken: Vec<String> = registry
        .names()
        .into_iter()
        .filter(|one| *one != record.name)
        .collect();
    let name = validate_profile_name(
        to,
        taken.iter().map(String::as_str),
        crate::model::paths::folds_case(),
    )
    .map_err(|e| path_error(&e))?;
    let routes = routes_naming(ctx.home, &record.name);
    if name == record.name {
        return Ok(
            json!({ "renamed": false, "local": record.provider == ProviderId::Local, "routes": routes }),
        );
    }
    let renamed = move_to_name(ctx, &mut registry, &record, &name)?;
    (ctx.emit)(json!({ "kind": "profiles", "name": name }));
    Ok(
        json!({ "renamed": true, "from": record.name, "to": renamed.name, "local": renamed.provider == ProviderId::Local, "routes": routes, "share": share_change }),
    )
}

/// Change what a profile shares. Privacy on: the links go and the private items
/// start there (settings as a copy of the global ones, history empty). Privacy
/// off: the private items are kept intact under `private-archive/<timestamp>`.
#[derive(Debug, serde::Serialize)]
struct ShareChange {
    #[serde(rename = "madePrivate")]
    made_private: Vec<(String, &'static str)>,
    archived: Option<serde_json::Map<String, Value>>,
    linked: Vec<String>,
    adopted: Vec<String>,
    kept: Vec<String>,
    occupied: Vec<String>,
}

fn change_share(
    ctx: &Ctx<'_>,
    call: &Call,
    record: &Profile,
    to: (bool, bool),
    now: Now,
) -> Result<ShareChange, ApiError> {
    let from = record
        .share()
        .ok_or_else(|| ApiError::invalid("A local model server has nothing to share."))?;
    if to == from {
        return Ok(ShareChange {
            made_private: Vec::new(),
            archived: None,
            linked: Vec::new(),
            adopted: Vec::new(),
            kept: Vec::new(),
            occupied: Vec::new(),
        });
    }
    let dir = record.dir().unwrap_or_default().to_owned();
    let default_dir = crate::accounts::paths::default_config_dir(ctx.home, ctx.env);
    let root = std::path::Path::new(&dir).parent().map_or_else(
        || std::path::PathBuf::from(&dir),
        std::path::Path::to_path_buf,
    );
    let plan = plan_change(
        &default_dir,
        &dir,
        &root.to_string_lossy(),
        from,
        to,
        now.ms,
    )
    .map_err(|e| io_error(&e))?;
    let applied = apply_change(&plan, now.ms).map_err(|e| io_error(&e))?;
    let mut registry = support::registry(ctx.home);
    registry
        .patch(
            &record.name,
            &json!({ "share": { "config": to.0, "history": to.1 } }),
        )
        .map_err(|e| ApiError::invalid(e.to_string()))?;
    save_registry(ctx.home, &registry).map_err(|e| io_error(&e))?;
    let _ = call;
    Ok(ShareChange {
        made_private: applied
            .made_private
            .iter()
            .map(|(item, start)| {
                (
                    item.clone(),
                    match start {
                        Start::Copy => "a copy of your main setup's",
                        Start::Empty => "empty",
                    },
                )
            })
            .collect(),
        archived: applied.archived.as_ref().map(|(dir, items)| {
            let mut out = serde_json::Map::new();
            out.insert("dir".into(), dir.clone().into());
            out.insert("items".into(), json!(items));
            out
        }),
        linked: applied.links.linked,
        adopted: applied.links.adopted,
        kept: applied.links.kept,
        occupied: applied.links.occupied,
    })
}

/// Router targets that name a profile, so a rename can say which went stale.
fn routes_naming(home: &Home, name: &str) -> Vec<String> {
    crate::model::route_table::RouteTable::load(&home.route_table())
        .table
        .targets
        .iter()
        .filter(|(_, target)| match target {
            crate::model::route_table::Target::Anthropic { profile, .. } => profile == name,
            crate::model::route_table::Target::Zai { zai_profile, .. } => {
                zai_profile.as_deref() == Some(name)
            }
            _ => false,
        })
        .map(|(target, _)| format!("target \"{target}\""))
        .collect()
}

/// `DELETE profiles/{name}`: its login, its directory and its registry entry. A
/// profile with a session running is refused without `force`.
fn remove(ctx: &Ctx<'_>, call: &Call, name: &str) -> Reply {
    let mut registry = support::registry(ctx.home);
    let record = require(&registry, name, None)?;
    let sessions = crate::model::sessions::read_sessions(ctx.home);
    let alive = crate::model::sessions::running(&sessions);
    let running: Vec<u32> = sessions
        .iter()
        .zip(&alive)
        .filter(|(s, running)| s.profile == record.name && **running)
        .map(|(s, _)| s.pid)
        .collect();
    if !running.is_empty() && !call.flag("force") {
        let plural = if running.len() == 1 { "" } else { "s" };
        let it = if running.len() == 1 { "it" } else { "them" };
        let pids: Vec<String> = running.iter().map(u32::to_string).collect();
        return Err(ApiError::conflict(format!(
            "\"{}\" has {} session{plural} running (pid {}).",
            record.name,
            running.len(),
            pids.join(", ")
        ))
        .with_hint(format!(
            "Quit {it} first, or pass --force to remove it anyway."
        )));
    }
    let kc = support::keychain();
    // Whatever its scheme keeps for it goes (a key, a sign-in of ours); a login under its own
    // directory holds Claude Code's credential there.
    crate::accounts::login_flow::cancel(&record.name);
    let keeper = Keeper {
        home: ctx.home,
        env: ctx.env,
    };
    let removed_key_from = keeper.sign_out(&registry, &record);
    let mut removed_login = false;
    let mut service = None;
    if let Some(dir) = record.dir() {
        crate::accounts::shadow::forget(ctx.home, dir, ctx.env, &kc);
        removed_login = crate::accounts::probe::forget_credential(dir, ctx.env, &kc);
        service = Some(crate::model::paths::claude_credential_service(Some(dir)));
    }
    let deleted = delete_profile(ctx.home, &mut registry, &record).map_err(|e| io_error(&e))?;
    (ctx.emit)(json!({ "kind": "profiles", "name": record.name }));
    Ok(json!({
        "name": record.name,
        "root": deleted.root.map(|r| r.display().to_string()),
        "removedKeyFrom": removed_key_from,
        "removedLogin": removed_login,
        "service": service,
    }))
}

/// `POST profiles/{name}/check`, or `profiles/*/check` for the whole machine.
/// `environment` carries the shell's own problems, which only the caller can see.
fn check(ctx: &Ctx<'_>, call: &Call, name: &str) -> Reply {
    let registry = support::registry(ctx.home);
    let environment: Vec<doctor::Problem> = call
        .body
        .get("environment")
        .and_then(Value::as_array)
        .map(|list| {
            list.iter()
                .filter_map(|p| {
                    Some(doctor::Problem {
                        what: p.get("what")?.as_str()?.to_owned(),
                        fix: p.get("fix").and_then(Value::as_str).map(str::to_owned),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    let security = crate::model::credentials::SystemSecurity;
    let kc = support::keychain();
    let problems = if name == "*" {
        doctor::check_all(&registry, ctx.home, ctx.env, &security, &kc, environment)
    } else {
        let profile = require(&registry, name, None)?;
        let rows = crate::accounts::list::rows(&registry, ctx.home, ctx.env, &security, &kc);
        environment
            .into_iter()
            .chain(doctor::check_shared_accounts(&rows))
            .chain(doctor::check_drift(&rows))
            .chain(
                rows.iter()
                    .filter(|row| row.profile.name == profile.name)
                    .flat_map(|row| doctor::check_profile(&row.profile, &row.probe)),
            )
            .collect()
    };
    let mut left = Vec::new();
    if call.flag("fix") {
        left = doctor::fix(&registry, ctx.home, ctx.env, Now::real())
            .into_iter()
            .map(|(name, items)| json!({ "name": name, "items": items }))
            .collect();
    }
    Ok(
        json!({ "problems": problems.iter().map(doctor::Problem::to_value).collect::<Vec<_>>(), "left": left, "profiles": registry.profiles.len() }),
    )
}

/// `POST profiles/{name}/prepare`: bring the directory up to date for a session.
fn prepare(ctx: &Ctx<'_>, call: &Call, name: &str) -> Reply {
    let registry = support::registry(ctx.home);
    let profile = require(&registry, name, Some("run a session"))?;
    let inject = call.body.get("inject").and_then(Value::as_object);
    let inject = inject.cloned();
    let prepared = prepare_launch(ctx.home, ctx.env, &profile, inject.as_ref(), Now::real())
        .map_err(|e| io_error(&e))?;
    serde_json::to_value(&prepared).map_err(|e| ApiError::internal(e.to_string()))
}

/// `POST profiles/{name}/settle`: which account a profile is about to run as.
fn settle_call(ctx: &Ctx<'_>, name: &str) -> Reply {
    let mut registry = support::registry(ctx.home);
    let profile = require(&registry, name, None)?;
    let security = crate::model::credentials::SystemSecurity;
    let kc = support::keychain();
    let report = settle::report_account(
        &mut registry,
        ctx.home,
        &profile,
        ctx.env,
        &security,
        &kc,
        Now::real(),
    )
    .map_err(|e| io_error(&e))?;
    if report.bound {
        (ctx.emit)(json!({ "kind": "profiles", "name": profile.name }));
    }
    Ok(settle::to_value(&report))
}

/// A binding as a person reads it.
#[must_use]
pub fn describe(bound: Option<&crate::model::registry::Binding>) -> String {
    describe_binding(bound)
}
