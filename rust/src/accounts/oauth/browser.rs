//! Waiting for the browser to hand an authorization back. A listener on `127.0.0.1`
//! (RFC 8252's loopback redirect) takes one redirect, checks its `state`, and holds that
//! connection open until the token exchange is done, then answers it with a plain result
//! page. A redirect of another sign-in is refused and forgotten, so a stale tab does not
//! end this one; a second redirect is told the sign-in is already complete.

use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::net::{TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::mpsc::{self, Sender};
use std::time::{Duration, Instant};

use url::Url;

use super::pkce::{self, Pkce};
use super::{Fault, Options, Port};

const LOOPBACK: &str = "127.0.0.1";
/// The most a callback request may take (the request line and its headers).
const ASK_MAX: u64 = 16 * 1024;
/// A connection that says nothing for this long is closed (browsers open spare ones).
const ASK_WAIT: Duration = Duration::from_secs(2);
const TICK: Duration = Duration::from_millis(20);

/// What the browser handed back: the code and every query parameter with it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Callback {
    pub code: String,
    pub pairs: Vec<(String, String)>,
}

impl Callback {
    /// One query parameter of the redirect (`client_id` comes back from OpenAI).
    #[must_use]
    pub fn get(&self, name: &str) -> Option<&str> {
        self.pairs
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.as_str())
    }
}

/// What a request to the listener is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Checked {
    /// Not the callback path (a favicon, a prefetch).
    Elsewhere,
    /// This sign-in's path, but a redirect that belongs to a different sign-in.
    NotMine,
    /// The person refused, or the company refused for them.
    Refused(String),
    /// This sign-in's redirect, with no code in it.
    Missing,
    /// This sign-in's code.
    Code(Callback),
}

/// Judge a request line (`/callback?code=..&state=..`) against the sign-in waiting for it.
/// Pure, so Z.ai's pasted `zcode://` redirect can be judged the same way.
#[must_use]
pub fn check(target: &str, path: &str, state: &str) -> Checked {
    let Ok(redirect) = Url::parse("http://127.0.0.1").and_then(|base| base.join(target)) else {
        return Checked::Elsewhere;
    };
    if redirect.path() != path {
        return Checked::Elsewhere;
    }
    let pairs: Vec<(String, String)> = redirect
        .query_pairs()
        .map(|(key, value)| (key.into_owned(), value.into_owned()))
        .collect();
    let get = |name: &str| {
        pairs
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.as_str())
    };
    let given = get("state").unwrap_or_default();
    if !pkce::same(given, state) {
        return Checked::NotMine;
    }
    if let Some(failure) = get("error_description")
        .or_else(|| get("error"))
        .filter(|f| !f.is_empty())
    {
        return Checked::Refused(if get("error") == Some("access_denied") {
            "The sign-in was cancelled in the browser.".to_owned()
        } else {
            format!(
                "The company refused the sign-in: {}",
                super::super::zai::oauth::clean_message(failure)
            )
        });
    }
    match get("code").map(str::trim).filter(|c| !c.is_empty()) {
        Some(code) => Checked::Code(Callback {
            code: code.to_owned(),
            pairs,
        }),
        None => Checked::Missing,
    }
}

/// A live listener: the state and PKCE values of one sign-in, and the port it owns.
#[derive(Debug)]
pub struct Flow {
    pub state: String,
    pub pkce: Pkce,
    /// The port that was bound.
    pub port: u16,
    /// The `redirect_uri` the authorization page was given.
    pub redirect: String,
    listener: TcpListener,
    path: String,
    label: String,
}

impl Flow {
    /// Bind the port and draw the sign-in's values. A fixed port another process holds is
    /// [`Fault::Needs`], since only the person can free it.
    pub fn start(port: Port, path: &str, label: &str) -> Result<Self, Fault> {
        let wanted = match port {
            Port::Free => 0,
            Port::Fixed(number) => number,
        };
        let listener = TcpListener::bind((LOOPBACK, wanted)).map_err(|error| match port {
            Port::Free => Fault::Later(format!("No local port could be opened ({error}).")),
            Port::Fixed(number) => Fault::Needs(format!(
                "The {label} sign-in needs local port {number}, which something else holds. Stop that program and try again."
            )),
        })?;
        let port = listener
            .local_addr()
            .map_or(wanted, |address| address.port());
        listener.set_nonblocking(true).map_err(|error| {
            Fault::Later(format!(
                "The callback listener could not be prepared ({error})."
            ))
        })?;
        Ok(Self {
            state: pkce::random(32)?,
            pkce: pkce::pkce()?,
            port,
            redirect: format!("http://{LOOPBACK}:{port}{path}"),
            listener,
            path: path.to_owned(),
            label: label.to_owned(),
        })
    }

    /// The authorization page's address: the endpoint, the parameters every code flow
    /// sends, and the row's own (`resource`, `access_type`, `nonce`).
    pub fn url(
        &self,
        endpoint: &str,
        client_id: &str,
        scope: &str,
        extra: &[(&str, &str)],
    ) -> Result<String, Fault> {
        let mut pairs: Vec<(&str, &str)> = vec![
            ("client_id", client_id),
            ("response_type", "code"),
            ("redirect_uri", self.redirect.as_str()),
            ("scope", scope),
            ("state", self.state.as_str()),
            ("code_challenge", self.pkce.challenge.as_str()),
            ("code_challenge_method", "S256"),
        ];
        pairs.extend(extra.iter().copied());
        pkce::authorize_url(endpoint, &pairs)
    }

    /// Wait for the redirect, run `exchange` on its code, and answer the browser's request
    /// with the outcome. While `exchange` runs the listener answers later redirects with 409.
    pub fn wait<T: Send>(
        self,
        options: &Options,
        cancel: &dyn Fn() -> bool,
        exchange: impl FnOnce(&Callback) -> Result<T, Fault> + Send,
    ) -> Result<T, Fault> {
        let started = Instant::now();
        let shared = Arc::new(Shared {
            path: self.path.clone(),
            state: self.state.clone(),
            label: self.label.clone(),
        });
        let (send, receive) = mpsc::channel::<Arrival>();
        let (callback, stream) = loop {
            if let Ok(arrival) = receive.try_recv() {
                break arrival?;
            }
            if let Some(fault) = options.over(started, cancel) {
                return Err(fault);
            }
            self.answer_connections(&shared, &send, false);
            std::thread::sleep(TICK);
        };
        let result = std::thread::scope(|scope| {
            let work = scope.spawn(|| exchange(&callback));
            while !work.is_finished() {
                self.answer_connections(&shared, &send, true);
                std::thread::sleep(TICK);
            }
            work.join().unwrap_or_else(|_| {
                Err(Fault::Later(
                    "The token exchange did not finish.".to_owned(),
                ))
            })
        });
        match &result {
            Ok(_) => page(&stream, 200, &signed_in(&self.label)),
            Err(fault) => page(&stream, 400, &failed(&self.label, &fault.to_string())),
        }
        result
    }

    /// Take every connection waiting, each answered on a thread of its own so a browser's
    /// spare connection (which says nothing) holds nothing up.
    fn answer_connections(&self, shared: &Arc<Shared>, send: &Sender<Arrival>, done: bool) {
        while let Ok((stream, _)) = self.listener.accept() {
            let (shared, send) = (Arc::clone(shared), send.clone());
            std::thread::spawn(move || {
                if let Some(arrival) = serve(&stream, &shared, done) {
                    let _ = send.send(arrival);
                }
            });
        }
    }
}

type Arrival = Result<(Callback, TcpStream), Fault>;

struct Shared {
    path: String,
    state: String,
    label: String,
}

/// Read one request, answer it, and say what it was to the sign-in waiting.
fn serve(stream: &TcpStream, shared: &Shared, done: bool) -> Option<Arrival> {
    let _ = stream.set_read_timeout(Some(ASK_WAIT));
    let _ = stream.set_write_timeout(Some(ASK_WAIT));
    let ask = read_ask(stream)?;
    if ask.method != "GET" {
        page(
            stream,
            405,
            &failed(
                &shared.label,
                "Only the browser's redirect is answered here.",
            ),
        );
        return None;
    }
    match check(&ask.target, &shared.path, &shared.state) {
        Checked::Elsewhere => {
            page(stream, 404, NOT_FOUND);
            None
        }
        Checked::NotMine => {
            page(stream, 400, NOT_MINE);
            None
        }
        Checked::Refused(message) => {
            page(stream, 400, &failed(&shared.label, &message));
            Some(Err(Fault::Again(message)))
        }
        Checked::Missing => {
            let message = "The redirect carried no authorization code.".to_owned();
            page(stream, 400, &failed(&shared.label, &message));
            Some(Err(Fault::Again(message)))
        }
        Checked::Code(_) if done => {
            page(stream, 409, ALREADY);
            None
        }
        Checked::Code(callback) => {
            if let Ok(held) = stream.try_clone() {
                return Some(Ok((callback, held)));
            }
            let message = "The browser's connection could not be kept. Start the sign-in again.";
            page(stream, 400, &failed(&shared.label, message));
            Some(Err(Fault::Later(message.to_owned())))
        }
    }
}

struct Ask {
    method: String,
    target: String,
}

fn read_ask(stream: &TcpStream) -> Option<Ask> {
    let mut reader = BufReader::new(stream.try_clone().ok()?.take(ASK_MAX));
    let mut line = String::new();
    reader.read_line(&mut line).ok()?;
    let mut parts = line.split_whitespace();
    let (method, target) = (parts.next()?.to_owned(), parts.next()?.to_owned());
    loop {
        let mut header = String::new();
        match reader.read_line(&mut header) {
            Ok(0) | Err(_) => break,
            Ok(_) if header.trim().is_empty() => break,
            Ok(_) => {}
        }
    }
    Some(Ask { method, target })
}

/// Answer one request with a plain page of this `content`.
fn page(stream: &TcpStream, status: u16, content: &str) {
    let body = format!("{HEAD}{content}</body></html>");
    let text = format!(
        "HTTP/1.1 {status} X\r\ncontent-type: text/html; charset=utf-8\r\ncache-control: no-store\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
        body.len()
    );
    let mut stream = stream;
    let _ = stream.write_all(text.as_bytes());
    let _ = stream.flush();
}

const HEAD: &str = "<!doctype html><html lang=\"en\"><meta charset=\"utf-8\"><title>cdeck</title><body style=\"font:16px system-ui;max-width:34rem;margin:12vh auto;color:#1a1a1a\">";
const NOT_FOUND: &str = "<h1>Not found.</h1>";
const NOT_MINE: &str = "<h1>This link belongs to a different sign-in.</h1><p>Close this tab. The one you started is still waiting.</p>";
const ALREADY: &str = "<h1>This sign-in is already complete.</h1><p>Close this tab.</p>";

fn signed_in(label: &str) -> String {
    format!(
        "<h1>Signed in to {}.</h1><p>You can close this tab and go back to cdeck.</p>",
        escape(label)
    )
}

fn failed(label: &str, message: &str) -> String {
    let to = if label.is_empty() {
        String::new()
    } else {
        format!(" to {}", escape(label))
    };
    format!(
        "<h1>Sign-in{to} did not finish.</h1><p>{}</p><p>Go back to cdeck and start it again.</p>",
        escape(message)
    )
}

/// Text for an HTML page: `&`, `<`, `>` and both quotes escaped.
#[must_use]
pub fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            other => out.push(other),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const STATE: &str = "s1";

    #[test]
    fn a_redirect_is_judged_by_its_path_its_state_and_what_it_carries() {
        assert_eq!(check("/favicon.ico", "/cb", STATE), Checked::Elsewhere);
        assert_eq!(
            check("/cb?code=c&state=other", "/cb", STATE),
            Checked::NotMine
        );
        assert_eq!(
            check("/cb?error=access_denied&state=s1", "/cb", STATE),
            Checked::Refused("The sign-in was cancelled in the browser.".into())
        );
        assert_eq!(
            check(
                "/cb?error=server_error&error_description=no%1b[2J&state=s1",
                "/cb",
                STATE
            ),
            Checked::Refused("The company refused the sign-in: no [2J".into())
        );
        assert_eq!(check("/cb?state=s1", "/cb", STATE), Checked::Missing);
        assert_eq!(
            check("/cb?code=%20&state=s1", "/cb", STATE),
            Checked::Missing
        );
        let code = check("/cb?code=c%201&state=s1&client_id=issued-1", "/cb", STATE);
        let Checked::Code(callback) = code else {
            panic!("a code")
        };
        assert_eq!(callback.code, "c 1");
        assert_eq!(callback.get("client_id"), Some("issued-1"));
        assert_eq!(callback.get("iss"), None);
        assert_eq!(
            escape("<b a=\"x\">&'</b>"),
            "&lt;b a=&quot;x&quot;&gt;&amp;&#39;&lt;/b&gt;"
        );
    }

    /// A listener whose state the test knows.
    fn known_flow() -> Flow {
        let mut flow = Flow::start(Port::Free, "/cb", "GitLab").unwrap();
        STATE.clone_into(&mut flow.state);
        flow
    }

    fn get(url: &str) -> (u16, String) {
        let response = reqwest::blocking::get(url).unwrap();
        (response.status().as_u16(), response.text().unwrap())
    }

    fn wait_in_other_thread(
        flow: Flow,
        options: Options,
        exchange: impl FnOnce(&Callback) -> Result<usize, Fault> + Send + 'static,
    ) -> std::thread::JoinHandle<Result<usize, Fault>> {
        std::thread::spawn(move || flow.wait(&options, &|| false, exchange))
    }

    fn quick() -> Options {
        Options {
            timeout: Duration::from_secs(10),
            ..Options::default()
        }
    }

    #[test]
    fn a_redirect_with_the_right_state_is_exchanged_and_told_so_while_a_second_is_refused() {
        let flow = known_flow();
        let url = flow
            .url(
                "https://gitlab.example.com/oauth/authorize",
                "app-1",
                "api",
                &[("extra", "1")],
            )
            .unwrap();
        let parsed = Url::parse(&url).unwrap();
        assert_eq!(parsed.path(), "/oauth/authorize");
        let pair = |name: &str| {
            parsed
                .query_pairs()
                .find(|(k, _)| k == name)
                .map(|(_, v)| v.into_owned())
        };
        assert_eq!(
            pair("redirect_uri").as_deref(),
            Some(flow.redirect.as_str())
        );
        assert_eq!(
            pair("code_challenge").as_deref(),
            Some(flow.pkce.challenge.as_str())
        );
        assert_eq!(pair("code_challenge_method").as_deref(), Some("S256"));
        assert_eq!(pair("state").as_deref(), Some(flow.state.as_str()));
        assert_eq!(pair("extra").as_deref(), Some("1"));
        let redirect = flow.redirect.clone();
        let second = redirect.clone();
        let waiting = wait_in_other_thread(flow, quick(), move |callback| {
            assert_eq!(callback.code, "code-1");
            let (status, _) = get(&format!("{second}?code=code-2&state={STATE}"));
            assert_eq!(status, 409, "a second redirect while the exchange runs");
            Ok(callback.code.len())
        });
        std::thread::sleep(Duration::from_millis(150));
        let (status, body) = get(&format!("{redirect}?code=code-1&state={STATE}"));
        assert_eq!(status, 200);
        assert!(body.contains("Signed in to GitLab."), "{body}");
        assert_eq!(waiting.join().unwrap(), Ok(6));
    }

    #[test]
    fn a_wrong_state_is_forgotten_and_a_denied_consent_ends_the_sign_in() {
        let flow = known_flow();
        let redirect = flow.redirect.clone();
        let waiting = wait_in_other_thread(flow, quick(), |_| Ok(0));
        let (status, body) = get(&format!("{redirect}?code=x&state=someone-elses"));
        assert_eq!(status, 400);
        assert!(body.contains("different sign-in"), "{body}");
        assert!(!waiting.is_finished(), "the sign-in keeps waiting");
        let (status, body) = get(&format!("{redirect}?error=access_denied&state={STATE}"));
        assert_eq!(status, 400);
        assert!(
            body.contains("did not finish") && body.contains("cancelled"),
            "{body}"
        );
        assert_eq!(
            waiting.join().unwrap(),
            Err(Fault::Again(
                "The sign-in was cancelled in the browser.".into()
            ))
        );
    }

    #[test]
    fn a_redirect_without_a_code_or_a_failed_exchange_shows_why() {
        let flow = known_flow();
        let redirect = flow.redirect.clone();
        let waiting = wait_in_other_thread(flow, quick(), |_| Ok(0));
        let (status, _) = get(&format!("{redirect}?state={STATE}"));
        assert_eq!(status, 400);
        assert_eq!(
            waiting.join().unwrap(),
            Err(Fault::Again(
                "The redirect carried no authorization code.".into()
            ))
        );
        let flow = known_flow();
        let redirect = flow.redirect.clone();
        let waiting = wait_in_other_thread(flow, quick(), |_| {
            Err(Fault::Again("The code was refused.".to_owned()))
        });
        let (status, body) = get(&format!("{redirect}?code=c&state={STATE}"));
        assert_eq!(status, 400);
        assert!(
            body.contains("Sign-in to GitLab did not finish.")
                && body.contains("The code was refused."),
            "{body}"
        );
        assert_eq!(
            waiting.join().unwrap(),
            Err(Fault::Again("The code was refused.".into()))
        );
    }

    #[test]
    fn a_fixed_port_in_use_is_said_and_a_silent_browser_times_out_or_is_cancelled() {
        let held = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = held.local_addr().unwrap().port();
        let fault = Flow::start(Port::Fixed(port), "/cb", "GitLab").unwrap_err();
        assert_eq!(
            fault,
            Fault::Needs(format!(
                "The GitLab sign-in needs local port {port}, which something else holds. Stop that program and try again."
            ))
        );
        let flow = known_flow();
        let options = Options {
            timeout: Duration::from_millis(120),
            ..Options::default()
        };
        let started = Instant::now();
        assert_eq!(
            flow.wait(&options, &|| false, |_| Ok(0)),
            Err(Fault::Again(
                "Nothing finished the sign-in in 0s. Start it again.".into()
            ))
        );
        assert!(started.elapsed() < Duration::from_secs(5));
        let flow = known_flow();
        assert_eq!(
            flow.wait(&quick(), &|| true, |_| Ok(0)),
            Err(Fault::Cancelled)
        );
    }
}
