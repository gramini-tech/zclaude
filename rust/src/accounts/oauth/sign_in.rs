//! One sign-in, from the page that the person is shown to the [`Login`] that it leaves.

use super::browser::Flow;
use super::device::{self, Code};
use super::dpop::Key;
use super::exchange::{Issued, exchange};
use super::login::{DEFAULT_TOKEN_SECS, Login, ends_in, refresh};
use super::pkce;
use super::whose::{Who, asks_consent, whose};
use super::{App, Fault, Options, Refresh, Row, RowKind, Urls, Wants};

/// What the person is shown during a sign-in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step<'a> {
    /// Open this address in a browser.
    Url(&'a str),
    /// Type `user_code` at `uri`, or open `complete` where the company gives one.
    Code {
        uri: &'a str,
        user_code: &'a str,
        complete: Option<&'a str>,
    },
}

/// Which company, at which addresses, as which app.
#[derive(Clone, Copy)]
pub struct At<'a> {
    pub row: &'a Row,
    pub urls: &'a Urls,
    pub app: &'a App<'a>,
}

/// Run a row's sign-in to a [`Login`]. `show` is given the address or the code to put in
/// front of the person; `cancel` ends it when it answers true.
///
/// # Errors
///
/// It did not finish.
pub fn sign_in(
    at: At<'_>,
    options: &Options,
    cancel: &dyn Fn() -> bool,
    show: &dyn Fn(Step<'_>),
) -> Result<Login, Fault> {
    match at.row.kind {
        RowKind::Device => in_device(at, options, cancel, show),
        RowKind::Browser => in_browser(at, options, cancel, show),
    }
}

/// What the authorization page was given, which the exchange and the last step repeat.
#[derive(Default)]
pub(super) struct Asked {
    nonce: String,
    pub redirect: String,
    pub verifier: String,
    /// This machine's id at `OpenAI`, given or freshly drawn.
    host_id: Option<String>,
    /// The key that signs for the login, where the company wants a proof.
    pub key: Option<Key>,
}

fn in_device(
    at: At<'_>,
    options: &Options,
    cancel: &dyn Fn() -> bool,
    show: &dyn Fn(Step<'_>),
) -> Result<Login, Fault> {
    let At { row, urls, app } = at;
    let code: Code = device::request(row, urls, app.id, options)?;
    show(Step::Code {
        uri: &code.verification_uri,
        user_code: &code.user_code,
        complete: code.verification_uri_complete.as_deref(),
    });
    let issued = Issued {
        client_id: app.id.to_owned(),
        tokens: device::poll(row, urls, app.id, &code, options, cancel)?,
    };
    finish(at, &Asked::default(), issued)
}

/// The page the browser ends on says what became of the whole sign-in, so the last step runs
/// before it is answered.
fn in_browser(
    at: At<'_>,
    options: &Options,
    cancel: &dyn Fn() -> bool,
    show: &dyn Fn(Step<'_>),
) -> Result<Login, Fault> {
    let row = at.row;
    let flow = Flow::start(row.port, row.callback_path, row.label)?.named(row.callback_host);
    let asked = asked_by(at, &flow)?;
    show(Step::Url(&page(at, &flow, &asked)?));
    flow.wait(options, cancel, |callback| {
        exchange(at, &asked, callback).and_then(|issued| finish(at, &asked, issued))
    })
}

fn asked_by(at: At<'_>, flow: &Flow) -> Result<Asked, Fault> {
    let saved = at.app.host.filter(|id| !id.is_empty()).map(str::to_owned);
    let drawn = || pkce::uuid().map(|id| format!("urn:uuid:{id}"));
    let is_host = at.row.wants == Wants::AgentHost;
    let is_signed = at.row.refresh == Refresh::Dpop;
    Ok(Asked {
        redirect: flow.redirect.clone(),
        verifier: flow.pkce.verifier.clone(),
        nonce: pkce::random(32)?,
        host_id: is_host.then(|| saved.map_or_else(drawn, Ok)).transpose()?,
        key: is_signed.then(Key::new).transpose()?,
    })
}

/// The address of the page that the person allows it on.
fn page(at: At<'_>, flow: &Flow, asked: &Asked) -> Result<String, Fault> {
    let At { row, urls, app } = at;
    let endpoint = urls.authorize.as_deref().filter(|url| !url.is_empty());
    let endpoint =
        endpoint.ok_or_else(|| Fault::Needs(format!("{} has no browser sign-in.", row.label)))?;
    let more = [row.extra.to_vec(), wishes(row, app, asked)].concat();
    flow.url(endpoint, app.id, row.scope, &more)
}

/// What the page is asked beyond the code flow's own parameters.
fn wishes<'a>(row: &Row, app: &App<'a>, asked: &'a Asked) -> Vec<(&'static str, &'a str)> {
    let nonce = ("nonce", asked.nonce.as_str());
    let host = asked.host_id.as_deref().unwrap_or_default();
    // A client issued before signs in again under its own id and is not named again.
    let is_new = row.client.registration() == Some(app.id);
    let named = row.client.app_name().filter(|_| is_new);
    let anew = asks_consent(app.id).then_some(("prompt", "consent"));
    let hint = app.who.map(|who| ("login_hint", who));
    let wishes = match row.wants {
        Wants::Plain => vec![hint],
        Wants::Nonce => vec![Some(nonce), anew],
        Wants::AgentHost => vec![
            Some(nonce),
            Some(("ext_agent_host_id", host)),
            named.map(|name| ("agent_name_hint", name)),
        ],
    };
    wishes.into_iter().flatten().collect()
}

/// The company-specific step that follows the exchange, and the [`Login`]. One that is signed for
/// is refreshed at once, so that a key the company does not take is found now and not in an hour.
fn finish(at: At<'_>, asked: &Asked, issued: Issued) -> Result<Login, Fault> {
    let who = whose(at.row, at.urls, &asked.nonce, &issued)?;
    let login = made(at, asked, issued, who);
    let proven = login.key.as_ref().map(|_| refresh(&login)).transpose()?;
    Ok(proven.unwrap_or(login))
}

fn made(at: At<'_>, asked: &Asked, issued: Issued, who: Who) -> Login {
    let At { row, urls, app } = at;
    let tokens = issued.tokens;
    let ends = ends_in(tokens.expires_in.unwrap_or(DEFAULT_TOKEN_SECS));
    let redirect = asked.redirect.clone();
    Login {
        company: row.name.to_owned(),
        access_token: tokens.access_token.unwrap_or_default(),
        refresh_token: tokens.refresh_token,
        expires_at_ms: (row.refresh != Refresh::None).then_some(ends),
        client_id: issued.client_id,
        client_secret: app.secret.map(str::to_owned),
        account: who.account,
        site: site_of(row, urls),
        token_url: urls.token.clone(),
        api_base: who.api_base,
        scope: tokens.scope,
        redirect_uri: (row.refresh == Refresh::Redirect).then_some(redirect),
        host_id: asked.host_id.clone(),
        key: asked.key.clone(),
        nonce: None,
        ends_at_ms: tokens.lasts.map(ends_in),
        claude: who.claude,
    }
}

/// Where the sign-in went, from its token endpoint (`https://gitlab.example.com`).
fn site_of(row: &Row, urls: &Urls) -> String {
    let usual = row.urls(None).token;
    let path = usual.strip_prefix(row.issuer).unwrap_or(&usual);
    urls.token
        .strip_suffix(path)
        .map_or_else(|| row.issuer.to_owned(), str::to_owned)
}
