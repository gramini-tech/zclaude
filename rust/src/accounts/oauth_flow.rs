//! A sign-in to a subscription that cdeck itself runs (`accounts::oauth`): ChatGPT, Copilot,
//! `SuperGrok`, GitLab. The daemon runs it, whoever asked, because the daemon is the one that
//! keeps the login and refreshes it. The steps, the states and the words of a page are those of
//! Claude Code's own sign-in (`accounts::login_flow`); what differs is that the person may be shown
//! a short code to type instead of an address.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use serde_json::{Value, json};

use crate::accounts::access::Keeper;
use crate::accounts::api::io_error;
use crate::accounts::create::save_registry;
use crate::accounts::login_flow::{self, Running, ended};
use crate::accounts::oauth::login::{Login, Step, sign_in};
use crate::accounts::oauth::{ClientId, Fault, Options, Row, row, store as logins};
use crate::accounts::store::{key_home, patch_state, read_state};
use crate::accounts::support;
use crate::model::api::{ApiError, Call, Ctx, Reply};
use crate::model::env::Env;
use crate::model::paths::Home;
use crate::model::registry::Profile;
use crate::providers::keyed;

/// What an account answers at sign-in for a host of its own (a GitLab instance, a GitHub
/// Enterprise domain).
const INSTANCE: &str = "instance";

/// The sign-in of the profile's provider.
fn flow_of(profile: &Profile) -> Result<&'static Row, ApiError> {
    keyed::row(profile.provider.as_str())
        .and_then(keyed::Row::flow)
        .and_then(row)
        .ok_or_else(|| {
            ApiError::invalid(format!(
                "{} has no sign-in of cdeck's own.",
                profile.provider
            ))
        })
}

fn fault(why: &Fault) -> ApiError {
    ApiError::invalid(why.to_string())
}

/// The client a sign-in names. An id given with the call is kept for the next one (the daemon does
/// not see the shell's environment); a client the company issued to this account before is named
/// again, so its consent screen shows one app.
fn client_id(
    ctx: &Ctx<'_>,
    call: &Call,
    row: &Row,
    held: Option<&Login>,
) -> Result<String, ApiError> {
    if let ClientId::Setting { env: name, .. } = row.client
        && let Some(given) = call
            .field("clientId")
            .map(str::trim)
            .filter(|id| !id.is_empty())
    {
        patch_state(ctx.home, &json!({ name: given })).map_err(|e| io_error(&e))?;
    }
    if let ClientId::IssuedAtSignIn { .. } = row.client
        && let Some(login) = held
    {
        return Ok(login.client_id.clone());
    }
    let state = read_state(ctx.home);
    let stored = |name: &str| state.get(name).and_then(Value::as_str).map(str::to_owned);
    row.client.resolve(ctx.env, &stored).map_err(|e| fault(&e))
}

/// The host a person signs in to instead of the company's own.
fn site(profile: &Profile) -> Option<String> {
    let given = profile.asked.get(INSTANCE)?.trim().trim_end_matches('/');
    (!given.is_empty()).then(|| {
        if given.contains("://") {
            given.to_owned()
        } else {
            format!("https://{given}")
        }
    })
}

/// `POST profiles/{name}/login {step: "start", clientId?}`.
pub fn start(ctx: &Ctx<'_>, call: &Call, profile: &Profile) -> Reply {
    let row = flow_of(profile)?;
    let registry = support::registry(ctx.home);
    let root = key_home(ctx.home, &registry, &profile.name).0;
    let held = logins::load(&root, ctx.env, &support::keychain())
        .ok()
        .flatten();
    let client = client_id(ctx, call, row, held.as_ref())?;
    let host = matches!(row.client, ClientId::IssuedAtSignIn { .. })
        .then(|| logins::host_id(ctx.home))
        .transpose()
        .map_err(|e| fault(&e))?;
    let urls = row.urls(site(profile).as_deref());
    let stop = Arc::new(AtomicBool::new(false));
    let (id, started_at_ms) = login_flow::open(&profile.name, Running::Ours(Arc::clone(&stop)));
    let (home, env, name) = (ctx.home.clone(), ctx.env.clone(), profile.name.clone());
    let had_login = held.is_some();
    std::thread::spawn(move || {
        let cancelled = || stop.load(Ordering::Relaxed);
        let show = |step: Step<'_>| {
            let (url, code) = match step {
                Step::Url(url) => (url, None),
                Step::Code {
                    uri,
                    user_code,
                    complete,
                } => (complete.unwrap_or(uri), Some(user_code)),
            };
            login_flow::shown(&name, id, url, code);
        };
        let options = Options::default();
        let signed = sign_in(
            row,
            &urls,
            &client,
            host.as_deref(),
            &options,
            &cancelled,
            &show,
        );
        if !login_flow::judging(&name, id) {
            return;
        }
        let mut result = match signed {
            Ok(login) => keep(&home, &env, &name, &login).unwrap_or_else(|why| ended(&why)),
            Err(why) => ended(&why.to_string()),
        };
        if let Some(fields) = result.as_object_mut() {
            fields.insert("hadLogin".to_owned(), had_login.into());
        }
        login_flow::done(&name, id, result);
    });
    Ok(json!({ "state": "waiting", "startedAtMs": started_at_ms }))
}

/// Keep the login a sign-in ended with, if it is the account this profile is for: the first one it
/// was signed in to. Another account's is not kept, and what the profile held stays.
pub(crate) fn keep(home: &Home, env: &Env, name: &str, login: &Login) -> Result<Value, String> {
    let mut registry = support::registry(home);
    let profile = registry
        .get(name)
        .cloned()
        .ok_or_else(|| format!("\"{name}\" was removed meanwhile."))?;
    let refused = |why: String, fix: String| {
        Ok(json!({ "ok": false, "why": why, "fix": fix, "restored": true }))
    };
    let found = login
        .account
        .as_ref()
        .map(|who| format!("{}:{}", profile.provider, who.to_lowercase()));
    let who = login.account.clone().unwrap_or_default();
    if let Some(found) = &found {
        let mut others = registry.profiles.iter().filter(|p| p.name != name);
        if let Some(other) = others.find(|p| p.identity.as_ref() == Some(found)) {
            return refused(
                format!("{who} is already \"{}\"", other.name),
                format!(
                    "Two profiles on one account share one quota. Sign in as the other account, or remove \"{}\" first.",
                    other.name
                ),
            );
        }
        if let Some(bound) = profile.identity.as_ref().filter(|bound| *bound != found) {
            return refused(
                format!(
                    "\"{name}\" is for {}, and that sign-in landed on {who}",
                    account_of(bound)
                ),
                format!("For {who}, add a profile of its own: `cdeck account add <name>`."),
            );
        }
    }
    let root = key_home(home, &registry, name).0;
    Keeper { home, env }.signed_in(&root, login)?;
    let binds = profile.identity.is_none() && found.is_some();
    if binds {
        registry
            .patch(name, &json!({ "identity": found }))
            .map_err(|e| e.to_string())?;
        save_registry(home, &registry).map_err(|e| e.to_string())?;
    }
    Ok(json!({ "ok": true, "as": who, "bound": binds }))
}

/// The account an identity names, without its provider.
#[must_use]
pub fn account_of(identity: &str) -> &str {
    identity.split_once(':').map_or(identity, |(_, who)| who)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::accounts::test_support::{Scratch, call};

    fn login(who: &str) -> Login {
        serde_json::from_value(json!({
            "company": "xai", "accessToken": format!("t-{who}"), "refreshToken": "r-1",
            "expiresAtMs": 4_000_000_000_000_i64, "clientId": "c", "account": who,
            "site": "https://auth.x.ai", "tokenUrl": "https://auth.x.ai/t", "apiBase": "https://api.x.ai/v1"
        }))
        .unwrap()
    }

    fn add(scratch: &Scratch, name: &str) {
        let body = json!({ "name": name, "provider": "xai", "way": "subscription" });
        call(scratch, "POST", "profiles", body).0.unwrap();
    }

    #[test]
    fn a_profile_stays_the_account_it_was_first_signed_in_to() {
        let scratch = Scratch::new();
        add(&scratch, "grok");
        add(&scratch, "other");
        let keep =
            |name: &str, who: &str| keep(&scratch.home, &scratch.env, name, &login(who)).unwrap();
        let first = keep("grok", "Me@example.com");
        assert_eq!(
            (&first["ok"], &first["bound"]),
            (&json!(true), &json!(true))
        );
        let again = keep("grok", "me@example.com");
        assert_eq!(
            (&again["ok"], &again["bound"]),
            (&json!(true), &json!(false))
        );
        let taken = keep("other", "me@example.com");
        assert_eq!(taken["ok"], false, "one account is one profile");
        assert!(taken["why"].as_str().unwrap().contains("already \"grok\""));
        let elsewhere = keep("grok", "you@example.com");
        assert_eq!(elsewhere["ok"], false);
        let root = scratch.home.profile_root("grok").unwrap();
        let kept = logins::load(&root, &scratch.env, &support::keychain())
            .unwrap()
            .unwrap();
        assert_eq!(
            kept.account.as_deref(),
            Some("me@example.com"),
            "the login it had stays"
        );
        let listed = call(&scratch, "GET", "profiles", Value::Null).0.unwrap();
        let of = |name: &str| {
            let rows = listed.as_array().unwrap();
            rows.iter().find(|row| row["name"] == name).unwrap().clone()
        };
        assert_eq!(of("grok")["signedIn"], true);
        assert_eq!(of("other")["signedIn"], false);
        assert_eq!(of("other")["signIn"]["why"], "signedOut");
    }

    #[test]
    fn a_rename_takes_the_login_and_the_key_along_and_a_sign_out_takes_them_away() {
        let scratch = Scratch::new();
        add(&scratch, "grok");
        keep(&scratch.home, &scratch.env, "grok", &login("me")).unwrap();
        let body = json!({ "name": "metered", "provider": "xai", "apiKey": "xai-not-real-000",
            "limits": { "plan": "metered", "dailyBudgetUsd": 2 } });
        call(&scratch, "POST", "profiles", body).0.unwrap();
        for (from, to) in [("grok", "plan"), ("metered", "paid")] {
            call(
                &scratch,
                "PATCH",
                &format!("profiles/{from}"),
                json!({ "to": to }),
            )
            .0
            .unwrap();
            assert!(
                !scratch.home.profile_root(from).unwrap().exists(),
                "{from} left nothing"
            );
        }
        let registry = support::registry(&scratch.home);
        let keeper = Keeper {
            home: &scratch.home,
            env: &scratch.env,
        };
        let token = |name: &str| {
            let access = keeper
                .access(&registry, registry.get(name).unwrap())
                .unwrap();
            access.credential.token().unwrap().to_owned()
        };
        assert_eq!(token("plan"), "t-me");
        assert_eq!(token("paid"), "xai-not-real-000");
        assert_eq!(
            registry.get("paid").unwrap().identity.as_deref(),
            Some("xai:metered"),
            "its spend is still counted under the name it began with"
        );
        for name in ["plan", "paid"] {
            let path = format!("profiles/{name}/login");
            let done = call(&scratch, "POST", &path, json!({ "step": "logout" }))
                .0
                .unwrap();
            assert_eq!(done["removed"], json!(["file"]), "{name}");
            assert!(keeper.signed_out(&registry, registry.get(name).unwrap()));
        }
    }
}
