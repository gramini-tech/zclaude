//! Signing in to ChatGPT, GitHub Copilot (github.com and Enterprise), SuperGrok, GitLab
//! (gitlab.com and self-managed), Google AI Ultra and Claude, and keeping those logins alive.
//! Claude is signed in to as Claude Code, whose public client it is and whose windows use the
//! login; every other one is under cdeck's own name. The flows are ported from OpenCode (MIT, see
//! `THIRD_PARTY.md`) and each endpoint was read again in the vendor's own metadata or
//! client on 24 Dec 2026.
//!
//! Two flows serve every row. A device flow asks for a code, shows it, and polls. A
//! browser flow opens an authorization page with PKCE, listens on `127.0.0.1` for the
//! redirect, checks the state, and shows a result page once the exchange is done. The
//! rows in [`ROWS`] hold what differs per company, so nothing below matches on a company
//! to decide a flow. Z.ai's sign-in (`super::zai`) keeps its own `zcode://` callback today;
//! [`pkce`] and [`browser::check`] are written so it can take the same parts.
//!
//! One lineage for the whole fleet and one refresher at a time: [`login::refresh`] makes the one
//! request, `crate::fleet::claim` says who may, and [`store`] keeps the login.
//! Nothing starts a thread of its own, and nothing reads another program's credential file.

pub mod browser;
pub mod claude;
pub mod device;
pub mod dpop;
mod exchange;
pub mod http;
pub mod issuer;
pub mod login;
mod page;
pub mod pkce;
pub mod refusal;
pub mod sign_in;
pub mod store;
mod whose;

use std::time::Duration;

use crate::model::env::Env;
use url::Url;

/// Why a sign-in or a refresh did not finish.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Fault {
    /// Starting the sign-in again is the fix: the consent was denied, the code expired,
    /// the grant was refused.
    #[error("{0}")]
    Again(String),
    /// The service did not answer, or answered with something unusable. A new sign-in
    /// changes nothing; try later.
    #[error("{0}")]
    Later(String),
    /// Something has to be set up first: a client id.
    #[error("{0}")]
    Needs(String),
    #[error("The sign-in was cancelled.")]
    Cancelled,
}

/// Which of the two flows a row signs in with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RowKind {
    Device,
    Browser,
}

/// How a row's client id is obtained. cdeck never sends another program's id or name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClientId {
    /// OpenAI issues a client to the person during the sign-in, named after the app.
    IssuedAtSignIn {
        /// The placeholder sent until the client is issued.
        registration: &'static str,
        /// The name on OpenAI's consent screen.
        app_name: &'static str,
    },
    /// Printed in the vendor's own open-source client.
    Printed(&'static str),
    /// The person sets it: this environment variable, or the same key in `~/.cdeck/settings`.
    Setting {
        env: &'static str,
        /// Where the company wants a secret with the id: the name it is set under. It is printed
        /// in every copy of such an app, so it protects nothing (RFC 8252, 8.5).
        secret: Option<&'static str>,
        /// What works until it is set, in one sentence.
        until_set: &'static str,
    },
}

impl ClientId {
    /// The id to send, or [`Fault::Needs`] naming what to set and what works meanwhile.
    pub fn resolve(
        &self,
        env: &Env,
        stored: &dyn Fn(&str) -> Option<String>,
    ) -> Result<String, Fault> {
        match self {
            Self::IssuedAtSignIn { registration, .. } => Ok((*registration).to_owned()),
            Self::Printed(id) => Ok((*id).to_owned()),
            Self::Setting {
                env: name,
                until_set,
                ..
            } => setting(name, env, stored).ok_or_else(|| {
                Fault::Needs(format!(
                    "Set {name} to this application's client id. {until_set}"
                ))
            }),
        }
    }

    /// The secret sent with the id, where the company wants one.
    pub fn secret(
        &self,
        env: &Env,
        stored: &dyn Fn(&str) -> Option<String>,
    ) -> Result<Option<String>, Fault> {
        let Self::Setting {
            secret: Some(name),
            until_set,
            ..
        } = self
        else {
            return Ok(None);
        };
        setting(name, env, stored).map(Some).ok_or_else(|| {
            Fault::Needs(format!(
                "Set {name} to this application's client secret. {until_set}"
            ))
        })
    }

    /// What is sent as the client until the company issues one, when it does.
    #[must_use]
    pub fn registration(&self) -> Option<&'static str> {
        match self {
            Self::IssuedAtSignIn { registration, .. } => Some(registration),
            Self::Printed(_) | Self::Setting { .. } => None,
        }
    }

    /// The name on the consent screen, when the row sends one.
    #[must_use]
    pub fn app_name(&self) -> Option<&'static str> {
        match self {
            Self::IssuedAtSignIn { app_name, .. } => Some(app_name),
            Self::Printed(_) | Self::Setting { .. } => None,
        }
    }
}

/// A setting from the environment, else the one kept.
fn setting(name: &str, env: &Env, stored: &dyn Fn(&str) -> Option<String>) -> Option<String> {
    env.pick(name)
        .map(str::to_owned)
        .or_else(|| stored(name).filter(|v| !v.trim().is_empty()))
}

/// The app a sign-in is made as.
#[derive(Clone, Copy)]
pub struct App<'a> {
    pub id: &'a str,
    pub secret: Option<&'a str>,
    /// This machine's id at `OpenAI`.
    pub host: Option<&'a str>,
    /// The address that the page is opened for, where one is known.
    pub who: Option<&'a str>,
}

/// Whether the browser redirect needs one fixed port.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Port {
    /// Any free port: the redirect URI carries the port that was bound.
    Free,
    /// The application registered this exact URI, so the port cannot change.
    Fixed(u16),
}

/// What a browser row's authorization request carries beyond the code flow's own parameters.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Wants {
    /// Nothing more (GitLab).
    Plain,
    /// A `nonce`, which the id token repeats (Google).
    Nonce,
    /// A `nonce`, the app's name and this machine's host id (OpenAI issues a client with them).
    AgentHost,
}

/// What a row does to keep a login alive.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refresh {
    /// No refresh token: the device-flow token lasts until it is revoked.
    None,
    /// `grant_type=refresh_token` with the client id.
    ClientId,
    /// The same, with the API's `resource` (OpenAI).
    Resource,
    /// The same, with the registered `redirect_uri` (GitLab rotates the token each time).
    Redirect,
    /// The same, behind a DPoP proof ([`dpop`]).
    Dpop,
    /// The same, written as JSON, as the exchange of the code is (Anthropic).
    Json,
}

/// One company's sign-in, as data.
#[derive(Debug, Clone, Copy)]
pub struct Row {
    /// Its name in the table (`"openai"`, `"github-copilot"`, `"xai"`, `"gitlab"`, `"google"`, `"anthropic"`).
    pub name: &'static str,
    /// How it reads to a person.
    pub label: &'static str,
    pub kind: RowKind,
    /// The scopes asked for, space separated.
    pub scope: &'static str,
    pub client: ClientId,
    pub port: Port,
    /// This machine's name in the browser redirect, as the client was registered with it.
    pub callback_host: &'static str,
    /// The path of the browser redirect.
    pub callback_path: &'static str,
    /// Where the sign-in talks to by default (a GitLab instance or a GitHub host replaces it).
    pub issuer: &'static str,
    /// The API an account's requests go to by default.
    pub api_base: &'static str,
    /// Where the sign-in talks to, on the default host or the one a person named.
    endpoints: Endpoints,
    pub refresh: Refresh,
    pub wants: Wants,
    /// What the person agrees to with this sign-in, said before it starts.
    pub notice: Option<&'static str>,
    /// Where a sign-out is told to the company, beside its token endpoint.
    pub revoke: Option<&'static str>,
    /// Extra parameters every authorization request carries.
    extra: &'static [(&'static str, &'static str)],
}

const CHATGPT: Row = Row {
    name: "openai",
    label: "ChatGPT",
    kind: RowKind::Browser,
    scope: "openid profile email offline_access resource.invoke chatgpt.tokens.use.direct",
    client: ClientId::IssuedAtSignIn {
        registration: "dynamic_agent_client",
        app_name: "cdeck",
    },
    port: Port::Free,
    callback_host: browser::LOOPBACK,
    callback_path: "/auth/callback",
    issuer: "https://auth.openai.com",
    api_base: "https://api.openai.com/v1",
    endpoints: chatgpt_urls,
    refresh: Refresh::Resource,
    wants: Wants::AgentHost,
    notice: None,
    revoke: None,
    extra: &[("resource", "https://api.openai.com/v1")],
};

const COPILOT: Row = Row {
    name: "github-copilot",
    label: "GitHub Copilot",
    kind: RowKind::Device,
    scope: "read:user",
    client: ClientId::Setting {
        env: "CDECK_GITHUB_CLIENT_ID",
        secret: None,
        until_set: "Until then set COPILOT_GITHUB_TOKEN, or run `copilot --acp`.",
    },
    port: Port::Free,
    callback_host: browser::LOOPBACK,
    callback_path: "",
    issuer: "https://github.com",
    api_base: "https://api.githubcopilot.com",
    endpoints: copilot_urls,
    refresh: Refresh::None,
    wants: Wants::Plain,
    notice: None,
    revoke: None,
    extra: &[],
};

const SUPERGROK: Row = Row {
    name: "xai",
    label: "SuperGrok",
    kind: RowKind::Device,
    scope: "openid profile email offline_access grok-cli:access api:access",
    client: ClientId::Printed("b1a00492-073a-47ea-816f-4c329264a828"),
    port: Port::Free,
    callback_host: browser::LOOPBACK,
    callback_path: "",
    issuer: "https://auth.x.ai",
    api_base: "https://api.x.ai/v1",
    endpoints: supergrok_urls,
    refresh: Refresh::ClientId,
    wants: Wants::Plain,
    notice: None,
    revoke: None,
    extra: &[("referrer", "cdeck")],
};

const GITLAB: Row = Row {
    name: "gitlab",
    label: "GitLab",
    kind: RowKind::Browser,
    scope: "api",
    client: ClientId::Setting {
        env: "CDECK_GITLAB_CLIENT_ID",
        secret: None,
        until_set: "Until then set GITLAB_TOKEN to a personal access token.",
    },
    port: Port::Fixed(8080),
    callback_host: browser::LOOPBACK,
    callback_path: "/callback",
    issuer: "https://gitlab.com",
    api_base: "https://gitlab.com/api/v4",
    endpoints: gitlab_urls,
    refresh: Refresh::Redirect,
    wants: Wants::Plain,
    notice: None,
    revoke: None,
    extra: &[],
};

const GOOGLE: Row = Row {
    name: "google",
    label: "Google AI Ultra",
    kind: RowKind::Browser,
    scope: "openid email profile https://www.googleapis.com/auth/generative-language.peruserquota",
    client: ClientId::Setting {
        env: "CDECK_GOOGLE_AI_CLIENT_ID",
        secret: Some("CDECK_GOOGLE_AI_CLIENT_SECRET"),
        until_set: "Until then run `agy acp`, which serves the same subscription.",
    },
    port: Port::Free,
    callback_host: browser::LOOPBACK,
    callback_path: "/oauth2callback",
    issuer: "https://accounts.google.com",
    api_base: "https://generativelanguage.googleapis.com/v1beta",
    endpoints: google_urls,
    refresh: Refresh::Dpop,
    wants: Wants::Nonce,
    notice: Some(
        "Google keeps what this account is sent (your prompts, your code and the replies), may use \
         it to improve its models, and people may read it. Google also names the apps that may use \
         this plan, and cdeck is not on that list: it may take the plan's use in other apps away \
         from your account for good.",
    ),
    revoke: Some("/revoke"),
    extra: &[("access_type", "offline")],
};

const CLAUDE: Row = Row {
    name: "anthropic",
    label: "Claude",
    kind: RowKind::Browser,
    scope: "user:profile user:inference user:sessions:claude_code user:mcp_servers user:file_upload user:plugins user:privacy_consents:write",
    // Claude Code's public client: its windows go on with the login, which is bound to its client.
    client: ClientId::Printed("9d1c250a-e61b-44d9-88ed-5944d1962f5e"),
    port: Port::Free,
    callback_host: "localhost",
    callback_path: "/callback",
    issuer: "https://platform.claude.com",
    api_base: "https://api.anthropic.com",
    endpoints: claude_urls,
    refresh: Refresh::Json,
    wants: Wants::Plain,
    notice: None,
    revoke: None,
    extra: &[("code", "true")],
};

/// Every row, the order the console lists them in.
pub const ROWS: [Row; 6] = [CHATGPT, COPILOT, SUPERGROK, GITLAB, GOOGLE, CLAUDE];

/// The row a table row names, or `None` for a name this module does not know.
#[must_use]
pub fn row(name: &str) -> Option<&'static Row> {
    ROWS.iter().find(|row| row.name == name.trim())
}

/// Where one sign-in talks to. [`Row::urls`] gives the vendor's own; [`Urls::at`] re-roots
/// every one for a stand-in server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Urls {
    /// The authorization page (browser rows).
    pub authorize: Option<String>,
    /// Where a device code is asked for (device rows).
    pub device_code: Option<String>,
    /// Where a code or a refresh token is exchanged.
    pub token: String,
    /// The API an account's requests go to.
    pub api_base: String,
    /// What says whose account it is: GitHub's `copilot_internal/user` (which also says whether
    /// Copilot is on, and where its API is), Anthropic's profile.
    pub user: Option<String>,
}

/// The vendor's endpoints; `site` is the host a person signed in to instead of the
/// default (a GitHub Enterprise domain, a self-managed GitLab URL).
type Endpoints = fn(Option<&str>) -> Urls;

fn chatgpt_urls(site: Option<&str>) -> Urls {
    let site = site.unwrap_or(CHATGPT.issuer).trim_end_matches('/');
    Urls {
        authorize: Some(format!("{site}/api/accounts/authorize")),
        device_code: None,
        token: format!("{site}/api/accounts/oauth/token"),
        api_base: CHATGPT.api_base.to_owned(),
        user: None,
    }
}

fn copilot_urls(site: Option<&str>) -> Urls {
    let site = site.unwrap_or(COPILOT.issuer).trim_end_matches('/');
    let enterprise = site != COPILOT.issuer;
    Urls {
        authorize: None,
        device_code: Some(format!("{site}/login/device/code")),
        token: format!("{site}/login/oauth/access_token"),
        api_base: enterprise
            .then(|| subdomain(site, "copilot-api"))
            .flatten()
            .unwrap_or_else(|| COPILOT.api_base.to_owned()),
        user: Some(format!(
            "{}/copilot_internal/user",
            enterprise
                .then(|| subdomain(site, "api"))
                .flatten()
                .unwrap_or_else(|| "https://api.github.com".to_owned())
        )),
    }
}

fn supergrok_urls(site: Option<&str>) -> Urls {
    let site = site.unwrap_or(SUPERGROK.issuer).trim_end_matches('/');
    Urls {
        authorize: None,
        device_code: Some(format!("{site}/oauth2/device/code")),
        token: format!("{site}/oauth2/token"),
        api_base: SUPERGROK.api_base.to_owned(),
        user: None,
    }
}

fn gitlab_urls(site: Option<&str>) -> Urls {
    let site = site.unwrap_or(GITLAB.issuer).trim_end_matches('/');
    Urls {
        authorize: Some(format!("{site}/oauth/authorize")),
        device_code: None,
        token: format!("{site}/oauth/token"),
        api_base: format!("{site}/api/v4"),
        user: None,
    }
}

fn google_urls(_: Option<&str>) -> Urls {
    Urls {
        authorize: Some(format!("{}/o/oauth2/v2/auth", GOOGLE.issuer)),
        device_code: None,
        token: "https://oauth2.googleapis.com/token".to_owned(),
        api_base: GOOGLE.api_base.to_owned(),
        user: None,
    }
}

fn claude_urls(_: Option<&str>) -> Urls {
    Urls {
        authorize: Some("https://claude.com/cai/oauth/authorize".to_owned()),
        device_code: None,
        token: format!("{}/v1/oauth/token", CLAUDE.issuer),
        api_base: CLAUDE.api_base.to_owned(),
        user: Some(format!("{}/api/oauth/profile", CLAUDE.api_base)),
    }
}

impl Row {
    /// The vendor's endpoints. `site` is the host a person signed in to instead of the
    /// default: a GitHub Enterprise domain (`company.ghe.com`), a self-managed GitLab URL.
    #[must_use]
    pub fn urls(&self, site: Option<&str>) -> Urls {
        (self.endpoints)(site)
    }
}

/// `https://{prefix}.<host of site>`, when `site` is `https://<host>`.
fn subdomain(site: &str, prefix: &str) -> Option<String> {
    let host = site.strip_prefix("https://")?;
    (!host.is_empty()).then(|| format!("https://{prefix}.{host}"))
}

impl Urls {
    /// The same paths on another origin, for a stand-in server.
    #[must_use]
    pub fn at(&self, origin: &str) -> Self {
        let Ok(base) = Url::parse(origin) else {
            return self.clone();
        };
        let moved = |url: &str| {
            Url::parse(url)
                .map(|mut parsed| {
                    let _ = parsed.set_scheme(base.scheme());
                    let _ = parsed.set_host(base.host_str());
                    let _ = parsed.set_port(base.port());
                    parsed
                })
                .map_or_else(
                    |_| url.to_owned(),
                    |parsed| parsed.to_string().trim_end_matches('/').to_owned(),
                )
        };
        Self {
            authorize: self.authorize.as_deref().map(moved),
            device_code: self.device_code.as_deref().map(moved),
            token: moved(&self.token),
            api_base: moved(&self.api_base),
            user: self.user.as_deref().map(moved),
        }
    }
}

/// What a caller lets a sign-in do: how long it may wait and whether to stop.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Options {
    /// How long the person has (browser, or entering a device code).
    pub timeout: Duration,
    /// The shortest wait between two polls of a device flow.
    pub min_poll: Duration,
    /// Added to the server's `interval`, so a poll is never early.
    pub safety: Duration,
    /// What `slow_down` adds to every later wait.
    pub slow_down: Duration,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            timeout: Duration::from_mins(15),
            min_poll: Duration::from_secs(1),
            safety: Duration::from_secs(3),
            slow_down: Duration::from_secs(5),
        }
    }
}

impl Options {
    /// Whether `started` has run past the timeout, or the caller cancelled.
    pub fn over(&self, started: std::time::Instant, cancel: &dyn Fn() -> bool) -> Option<Fault> {
        if cancel() {
            return Some(Fault::Cancelled);
        }
        (started.elapsed() >= self.timeout).then(|| {
            Fault::Again(format!(
                "Nothing finished the sign-in in {}s. Start it again.",
                self.timeout.as_secs()
            ))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn without_setting(_: &str) -> Option<String> {
        None
    }

    #[test]
    fn the_table_names_its_rows_and_refuses_any_other_name() {
        let names: Vec<&str> = ROWS.iter().map(|row| row.name).collect();
        assert_eq!(
            names,
            [
                "openai",
                "github-copilot",
                "xai",
                "gitlab",
                "google",
                "anthropic"
            ]
        );
        assert_eq!(row(" xai ").map(|r| r.kind), Some(RowKind::Device));
        assert_eq!(row("github-copilot").map(|r| r.kind), Some(RowKind::Device));
        for browser in ["openai", "gitlab", "google", "anthropic"] {
            assert_eq!(row(browser).map(|r| r.kind), Some(RowKind::Browser));
        }
        assert!(row("zai").is_none(), "Z.ai keeps its own sign-in");
        assert_eq!(row("gitlab").unwrap().port, Port::Fixed(8080));
    }

    #[test]
    fn a_setting_comes_from_the_environment_then_the_stored_setting() {
        let github = row("github-copilot").unwrap().client;
        assert_eq!(
            github.resolve(&Env::default(), &without_setting).unwrap_err(),
            Fault::Needs(
                "Set CDECK_GITHUB_CLIENT_ID to this application's client id. Until then set COPILOT_GITHUB_TOKEN, or run `copilot --acp`.".into()
            )
        );
        let from_file =
            |key: &str| (key == "CDECK_GITHUB_CLIENT_ID").then(|| "Iv1.file".to_owned());
        assert_eq!(
            github.resolve(&Env::default(), &from_file).unwrap(),
            "Iv1.file",
            "`~/.cdeck/settings` is the stored setting"
        );
        let env = Env::from_pairs([("CDECK_GITHUB_CLIENT_ID", "Iv1.env")]);
        assert_eq!(github.resolve(&env, &from_file).unwrap(), "Iv1.env");
        let xai = row("xai").unwrap().client;
        assert_eq!(
            xai.resolve(&Env::default(), &without_setting),
            Ok("b1a00492-073a-47ea-816f-4c329264a828".into())
        );
        assert_eq!(row("openai").unwrap().client.app_name(), Some("cdeck"));
        let printed = format!("{ROWS:?}");
        assert!(
            !printed.contains("Ov23li8tweQw6odWQebz"),
            "OpenCode's GitHub id"
        );
        assert!(
            !printed.to_ascii_lowercase().contains("opencode"),
            "OpenCode's name"
        );
    }

    #[test]
    fn urls_follow_the_site_a_person_signed_in_to() {
        let copilot = row("github-copilot").unwrap();
        let public = copilot.urls(None);
        assert_eq!(
            public.device_code.as_deref(),
            Some("https://github.com/login/device/code")
        );
        assert_eq!(
            public.user.as_deref(),
            Some("https://api.github.com/copilot_internal/user")
        );
        assert_eq!(public.api_base, "https://api.githubcopilot.com");
        let enterprise = copilot.urls(Some("https://company.ghe.com/"));
        assert_eq!(
            enterprise.user.as_deref(),
            Some("https://api.company.ghe.com/copilot_internal/user")
        );
        assert_eq!(enterprise.api_base, "https://copilot-api.company.ghe.com");
        assert_eq!(
            enterprise.token,
            "https://company.ghe.com/login/oauth/access_token"
        );
        let gitlab = row("gitlab")
            .unwrap()
            .urls(Some("https://gitlab.example.com"));
        assert_eq!(
            gitlab.authorize.as_deref(),
            Some("https://gitlab.example.com/oauth/authorize")
        );
        assert_eq!(gitlab.api_base, "https://gitlab.example.com/api/v4");
        let google = row("google").unwrap().urls(None);
        assert_eq!(google.token, "https://oauth2.googleapis.com/token");
        let openai = row("openai").unwrap().urls(None);
        assert_eq!(
            openai.authorize.as_deref(),
            Some("https://auth.openai.com/api/accounts/authorize")
        );
        assert_eq!(
            openai.token,
            "https://auth.openai.com/api/accounts/oauth/token"
        );
    }

    #[test]
    fn every_url_moves_to_a_stand_in_server_and_keeps_its_path() {
        let origin = "http://127.0.0.1:9000";
        let moved = row("github-copilot").unwrap().urls(None).at(origin);
        assert_eq!(
            moved.device_code.as_deref(),
            Some("http://127.0.0.1:9000/login/device/code")
        );
        assert_eq!(
            moved.user.as_deref(),
            Some("http://127.0.0.1:9000/copilot_internal/user")
        );
        assert_eq!(
            moved.token,
            "http://127.0.0.1:9000/login/oauth/access_token"
        );
        assert_eq!(moved.api_base, "http://127.0.0.1:9000");
        let google = row("google").unwrap().urls(None).at(origin);
        assert_eq!(
            google.token, "http://127.0.0.1:9000/token",
            "Google's own token host moves too in a test"
        );
        assert_eq!(
            row("openai").unwrap().urls(None).at("not a url"),
            row("openai").unwrap().urls(None)
        );
    }

    #[test]
    fn a_sign_in_times_out_or_is_cancelled() {
        let options = Options {
            timeout: Duration::from_millis(20),
            ..Options::default()
        };
        assert_eq!(options.over(std::time::Instant::now(), &|| false), None);
        let before = std::time::Instant::now()
            .checked_sub(Duration::from_millis(30))
            .unwrap();
        assert_eq!(
            options.over(before, &|| false),
            Some(Fault::Again(
                "Nothing finished the sign-in in 0s. Start it again.".into()
            ))
        );
        assert_eq!(
            options.over(std::time::Instant::now(), &|| true),
            Some(Fault::Cancelled)
        );
    }
}
