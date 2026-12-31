//! A sign-in to a subscription (`accounts::oauth`): Claude, `ChatGPT`, Copilot, `SuperGrok`, GitLab,
//! Google AI Ultra. The daemon runs it, whoever asked, because the daemon is the one that keeps the
//! login for the fleet and renews it. A client follows it through `accounts::login_flow`: the person
//! is shown an address to open, or a short code to type there.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use serde_json::{Value, json};

use crate::accounts::api::io_error;
use crate::accounts::binding::Landed;
use crate::accounts::create::save_registry;
use crate::accounts::login_flow::{self, ended};
use crate::accounts::oauth::login::Login;
use crate::accounts::oauth::sign_in::{At, Step, sign_in};
use crate::accounts::oauth::{App, ClientId, Fault, Options, Row, Urls, row, store as logins};
use crate::accounts::store::{patch_state, read_state};
use crate::accounts::support;
use crate::model::api::{ApiError, Call, Ctx, ErrorKind, Reply};
use crate::model::paths::Home;
use crate::model::registry::Profile;
use crate::providers::{AuthKind, keyed};

/// What an account answers at sign-in for a host of its own (a GitLab instance, a GitHub
/// Enterprise domain).
const INSTANCE: &str = "instance";

/// The sign-in of the profile's provider.
fn flow_of(profile: &Profile) -> Result<&'static Row, ApiError> {
    let scheme = profile.scheme();
    let is_ours = scheme.is_some_and(|scheme| scheme.kind == AuthKind::SubscriptionOAuth);
    let provider = profile.provider.as_str();
    let named = keyed::row(provider).and_then(keyed::Row::flow);
    let found = row(named.unwrap_or(provider)).filter(|_| is_ours);
    found.ok_or_else(|| ApiError::invalid(format!("{provider} is not signed in to in a browser.")))
}

fn fault(why: &Fault) -> ApiError {
    ApiError::invalid(why.to_string())
}

/// The client a sign-in names, and its secret where it has one. What is given with the call is
/// kept for the next one (the daemon does not see the shell's environment); a client the company
/// issued to this account before is named again, so its consent screen shows one app.
fn client(
    ctx: &Ctx<'_>,
    call: &Call,
    row: &Row,
    held: Option<&Login>,
) -> Result<(String, Option<String>), ApiError> {
    if let ClientId::Setting { env, secret, .. } = row.client {
        for (name, field) in [(Some(env), "clientId"), (secret, "clientSecret")] {
            let given = call.field(field).map(str::trim).filter(|v| !v.is_empty());
            if let (Some(name), Some(given)) = (name, given) {
                patch_state(ctx.home, &json!({ name: given })).map_err(|e| io_error(&e))?;
            }
        }
    }
    if let ClientId::IssuedAtSignIn { .. } = row.client
        && let Some(login) = held
    {
        return Ok((login.client_id.clone(), None));
    }
    let state = read_state(ctx.home);
    let stored = |name: &str| state.get(name).and_then(Value::as_str).map(str::to_owned);
    let id = row
        .client
        .resolve(ctx.env, &stored)
        .map_err(|e| fault(&e))?;
    let secret = row.client.secret(ctx.env, &stored).map_err(|e| fault(&e))?;
    Ok((id, secret))
}

/// The login a profile holds, in date or not.
fn held(ctx: &Ctx<'_>, profile: &Profile) -> Option<Login> {
    let kept = logins::load(ctx.home, &profile.name).ok().flatten();
    kept.map(|(_, login)| login)
}

/// What the person has to agree to before this profile's first sign-in. Signing it in again is
/// more of what they agreed to.
#[must_use]
pub fn notice(ctx: &Ctx<'_>, profile: &Profile) -> Option<&'static str> {
    let notice = flow_of(profile).ok()?.notice?;
    held(ctx, profile).is_none().then_some(notice)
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

/// What a sign-in on a thread of its own needs.
struct Begun {
    home: Home,
    name: String,
    row: &'static Row,
    urls: Urls,
    client: String,
    secret: Option<String>,
    host: Option<String>,
    who: Option<String>,
    had_login: bool,
}

/// `POST profiles/{name}/login {step: "start", clientId?, clientSecret?, agreed?}`.
pub fn start(ctx: &Ctx<'_>, call: &Call, profile: &Profile) -> Reply {
    let row = flow_of(profile)?;
    let held = held(ctx, profile);
    may_start(row, held.as_ref(), call)?;
    let (client, secret) = client(ctx, call, row, held.as_ref())?;
    let is_issued = matches!(row.client, ClientId::IssuedAtSignIn { .. });
    let host = is_issued.then(|| logins::host_id(ctx.home)).transpose();
    let bound = profile.account();
    let begun = Begun {
        home: ctx.home.clone(),
        name: profile.name.clone(),
        row,
        urls: row.urls(site(profile).as_deref()),
        client,
        secret,
        host: host.map_err(|e| fault(&e))?,
        who: bound.and_then(|bound| bound.email.clone()),
        had_login: held.is_some(),
    };
    let stop = Arc::new(AtomicBool::new(false));
    let (id, started_at_ms) = login_flow::open(&profile.name, Arc::clone(&stop));
    std::thread::spawn(move || begun.run(id, &stop));
    Ok(json!({ "state": "waiting", "startedAtMs": started_at_ms }))
}

/// Whether the person knows what they agree to with a first sign-in.
fn may_start(row: &Row, held: Option<&Login>, call: &Call) -> Result<(), ApiError> {
    let notice = row
        .notice
        .filter(|_| held.is_none() && !call.flag("agreed"));
    notice.map_or(Ok(()), |notice| {
        let refused = ApiError::new(ErrorKind::Conflict, notice);
        Err(refused.with_hint("Nothing is sent there until you agree to this."))
    })
}

impl Begun {
    /// The whole sign-in, to what a page is told of it.
    fn run(&self, id: u64, stop: &AtomicBool) {
        let show = |step: Step<'_>| {
            let (url, code) = match step {
                Step::Url(url) => (url, None),
                Step::Code {
                    uri,
                    user_code,
                    complete,
                } => (complete.unwrap_or(uri), Some(user_code)),
            };
            login_flow::shown(&self.name, id, url, code);
        };
        let app = App {
            id: &self.client,
            secret: self.secret.as_deref(),
            host: self.host.as_deref(),
            who: self.who.as_deref(),
        };
        let at = At {
            row: self.row,
            urls: &self.urls,
            app: &app,
        };
        let cancelled = || stop.load(Ordering::Relaxed);
        let signed = sign_in(at, &Options::default(), &cancelled, &show);
        if login_flow::judging(&self.name, id) {
            login_flow::done(&self.name, id, self.kept(signed));
        }
    }

    fn kept(&self, signed: Result<Login, Fault>) -> Value {
        let kept = signed
            .map_err(|why| why.to_string())
            .and_then(|login| keep_alone(&self.home, &self.name, &login));
        let mut result = kept.unwrap_or_else(|why| ended(&why));
        if let Some(fields) = result.as_object_mut() {
            fields.insert("hadLogin".to_owned(), self.had_login.into());
        }
        result
    }
}

pub(super) fn keep_alone(home: &Home, name: &str, login: &Login) -> Result<Value, String> {
    let _alone = super::change::alone();
    keep(home, name, login)
}

/// Keep the login a sign-in ended with, if it is the account this profile is for: the first one it
/// was signed in to. Another account's is not kept, and what the profile held stays.
pub(crate) fn keep(home: &Home, name: &str, login: &Login) -> Result<Value, String> {
    let mut registry = support::registry(home);
    let profile = registry.get(name).cloned();
    let profile = profile.ok_or_else(|| format!("\"{name}\" was removed meanwhile."))?;
    let landed = Landed::of(&profile, login);
    if let Err(elsewhere) = landed.may_be(&profile, &registry) {
        return Ok(json!({ "ok": false, "why": elsewhere.why, "fix": elsewhere.fix }));
    }
    logins::signed_in(home, name, login)?;
    let binds = landed.binds(&profile);
    if let Some(change) = &binds {
        registry.patch(name, change).map_err(|e| e.to_string())?;
        save_registry(home, &registry).map_err(|e| e.to_string())?;
    }
    Ok(json!({ "ok": true, "as": landed.words(), "bound": binds.is_some() }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::accounts::access::Keeper;
    use crate::accounts::test_support::{Scratch, call, claude_login};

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
        let keep = |name: &str, who: &str| keep(&scratch.home, name, &login(who)).unwrap();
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
        let (_, kept) = logins::load(&scratch.home, "grok").unwrap().unwrap();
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

    /// One address and one `accountUuid`, two organisations: two accounts.
    #[test]
    fn a_claude_account_is_its_organisation_too() {
        let scratch = Scratch::new();
        for name in ["work", "home"] {
            crate::accounts::test_support::add(&scratch, name, "anthropic", &json!({}));
        }
        let keep = |name: &str, token: &str, organization: &str| {
            keep(&scratch.home, name, &claude_login(token, "a", organization)).unwrap()
        };
        let first = keep("work", "t-1", "o");
        assert_eq!(
            (&first["ok"], &first["bound"], &first["as"]),
            (
                &json!(true),
                &json!(true),
                &json!("me@example.com · Example Inc")
            )
        );
        let registry = support::registry(&scratch.home);
        assert_eq!(
            registry
                .get("work")
                .unwrap()
                .account()
                .unwrap()
                .account_key(),
            "a/o"
        );
        let other = keep("work", "t-2", "o2");
        assert_eq!(other["ok"], false);
        assert!(
            other["fix"]
                .as_str()
                .unwrap()
                .contains("One address can hold two accounts")
        );
        let taken = keep("home", "t-3", "o");
        assert!(
            taken["why"]
                .as_str()
                .unwrap()
                .ends_with("is already \"work\""),
            "{taken}"
        );
        assert!(taken["fix"].as_str().unwrap().contains("share one quota"));
        assert_eq!(keep("home", "t-4", "o2")["bound"], true);
        let again = keep("work", "t-5", "o");
        assert_eq!(
            (&again["ok"], &again["bound"]),
            (&json!(true), &json!(false))
        );
        let (_, kept) = logins::load(&scratch.home, "work").unwrap().unwrap();
        assert_eq!(kept.access_token, "t-5");
    }

    #[test]
    fn a_plan_whose_company_reads_what_it_is_sent_is_signed_in_to_only_by_a_yes() {
        let scratch = Scratch::new();
        let body = json!({ "name": "ultra", "provider": "google-ai-plan", "way": "subscription" });
        call(&scratch, "POST", "profiles", body).0.unwrap();
        let path = "profiles/ultra/login";
        let shown = || call(&scratch, "GET", path, Value::Null).0.unwrap()["notice"].clone();
        let notice = shown();
        assert!(notice.as_str().unwrap().contains("people may read it"));
        let start = |body: Value| call(&scratch, "POST", path, body).0.unwrap_err();
        let refused = start(json!({ "step": "start", "clientId": "c-1" }));
        assert_eq!(
            json!(refused.message),
            notice,
            "nothing starts, nothing is kept"
        );
        assert_eq!(
            read_state(&scratch.home).get("CDECK_GOOGLE_AI_CLIENT_ID"),
            None
        );
        let needs = start(json!({ "step": "start", "clientId": "c-1", "agreed": true }));
        assert!(
            needs.message.contains("CDECK_GOOGLE_AI_CLIENT_SECRET"),
            "{needs}"
        );
        let mut signed = login("me@example.com");
        signed.company = "google".to_owned();
        keep(&scratch.home, "ultra", &signed).unwrap();
        assert_eq!(shown(), Value::Null, "they said yes once");
        let again = start(json!({ "step": "start" }));
        assert!(again.message.contains("CDECK_GOOGLE_AI_CLIENT_SECRET"));
    }

    #[test]
    fn a_rename_takes_the_login_and_the_key_along_and_a_sign_out_takes_them_away() {
        let scratch = Scratch::new();
        add(&scratch, "grok");
        keep(&scratch.home, "grok", &login("me")).unwrap();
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
            let access = keeper.access(registry.get(name).unwrap()).unwrap();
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
            assert_eq!(done["removed"], true, "{name}");
            assert!(keeper.signed_out(registry.get(name).unwrap()));
        }
    }
}
