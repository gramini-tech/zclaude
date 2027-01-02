//! A terminal of another machine, by way of the daemon here: the person has given the six digits, and the
//! pass that they got for them goes with each call.

use std::cell::Cell;

use futures_util::stream;
use http::header::{AUTHORIZATION, HOST};
use http::{HeaderName, HeaderValue, Request, Uri};
use serde_json::{Value, json};
use tokio::runtime::{Builder, Runtime};
use tokio::sync::mpsc;
use tonic::codegen::Service;

use super::{Page, Terminal};
use crate::model::api::{ApiError, Client};
use crate::model::js::encode_uri_component;
use crate::wire::made::Typed;
use crate::wire::made::deck_client::DeckClient;
use crate::wire::over::{Over, reached};

const PASS: HeaderName = HeaderName::from_static("x-cdeck-pass");
/// So many pieces wait for the window to draw them.
const WAIT: usize = 16;

pub(super) struct Afar {
    run: Runtime,
    client: Client,
    pass: String,
    /// `at/<machine>/terminals/<id>`.
    path: String,
    is_locked: Cell<bool>,
}

/// gRPC at a path of the API, where the service's own would be.
#[derive(Clone)]
struct Called {
    over: Over,
    at: Uri,
    heads: [(HeaderName, HeaderValue); 3],
}

impl Service<Request<tonic::body::Body>> for Called {
    type Response = <Over as Service<Request<tonic::body::Body>>>::Response;
    type Error = <Over as Service<Request<tonic::body::Body>>>::Error;
    type Future = <Over as Service<Request<tonic::body::Body>>>::Future;

    fn poll_ready(
        &mut self,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Result<(), Self::Error>> {
        self.over.poll_ready(cx)
    }

    fn call(&mut self, mut request: Request<tonic::body::Body>) -> Self::Future {
        *request.uri_mut() = self.at.clone();
        request.headers_mut().extend(self.heads.clone());
        self.over.call(request)
    }
}

fn is_so(said: &Value, what: &str) -> bool {
    said.get(what) == Some(&json!(true))
}

/// What the daemon here gives for right digits.
fn pass_for(client: &Client, digits: &str) -> Result<String, ApiError> {
    let given = client.post("terminals/enter", &json!({ "digits": digits }))?;
    let pass = given.get("pass").and_then(Value::as_str);
    pass.map(str::to_owned)
        .ok_or_else(|| ApiError::internal("the daemon gave no pass"))
}

impl Afar {
    /// Open what is `wanted` on `machine`, for who has these digits.
    pub(super) fn open(
        client: Client,
        machine: &str,
        digits: &str,
        wanted: &Value,
    ) -> Result<Self, ApiError> {
        let run = Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()?;
        let pass = pass_for(&client, digits)?;
        let client = client.with_pass(&pass);
        let all = format!("at/{}/terminals", encode_uri_component(machine));
        let opened = client.post(&all, wanted)?;
        let id = opened.get("id").and_then(Value::as_str).unwrap_or_default();
        Ok(Self {
            run,
            path: format!("{all}/{id}"),
            pass,
            is_locked: Cell::new(is_so(&opened, "locked")),
            client,
        })
    }

    async fn called(&self) -> Result<Called, String> {
        let over = reached(&format!("http://127.0.0.1:{}", self.client.port())).await?;
        let head = |text: &str| {
            text.parse::<HeaderValue>()
                .map_err(|error| error.to_string())
        };
        let at = format!("/__cdeck/api/{}/line", self.path);
        Ok(Called {
            over,
            at: at.parse().map_err(|_| "that is no path")?,
            heads: [
                // The daemon answers to its own name alone.
                (HOST, head(&format!("127.0.0.1:{}", self.client.port()))?),
                (PASS, head(&self.pass)?),
                (
                    AUTHORIZATION,
                    head(&format!("Bearer {}", self.client.token()))?,
                ),
            ],
        })
    }
}

impl Terminal for Afar {
    fn is_locked(&self) -> bool {
        self.is_locked.get()
    }

    fn unlocks(&self, password: String) -> Result<Option<String>, String> {
        let path = format!("{}/unlock", self.path);
        let said = self.client.post(&path, &json!({ "password": password }));
        let said = said.map_err(super::in_words)?;
        let is_open = is_so(&said, "open");
        self.is_locked.set(!is_open);
        let why = said.get("refused").and_then(Value::as_str);
        let why = why.unwrap_or("It wants a password.");
        Ok((!is_open).then(|| why.to_owned()))
    }

    fn page(&self) -> Result<Page, String> {
        let (typed, hears) = mpsc::channel::<Typed>(WAIT);
        let hears = stream::unfold(hears, |mut hears| async {
            Some((hears.recv().await?, hears))
        });
        let (to, drawn) = mpsc::channel(WAIT);
        let called = self.run.block_on(self.called())?;
        self.run.spawn(async move {
            let shown = DeckClient::new(called).terminal(hears).await;
            let shown = shown.map(tonic::Response::into_inner);
            let shown = shown.inspect_err(|why| tracing::debug!(%why, "no terminal is shown"));
            if let Ok(mut shown) = shown {
                while let Ok(Some(next)) = shown.message().await {
                    if to.send(next).await.is_err() {
                        break;
                    }
                }
            }
        });
        Ok(Page { typed, drawn })
    }

    fn is_afar(&self) -> bool {
        true
    }

    fn ends(self: Box<Self>, is_given_up: bool) {
        if is_given_up {
            // One that never began would wait there for its password.
            let _ = self.client.delete(&self.path);
        }
        self.run.shutdown_background();
    }
}

#[cfg(test)]
#[cfg(unix)]
mod tests {
    use std::net::SocketAddr;

    use super::*;
    use crate::link::tests::terminals::two_with_digits;
    use crate::router::tests::deck_contract::TOKEN;
    use crate::terminal::testkit::typed_into;

    /// What a window does there, on a thread that may wait.
    fn sits(address: SocketAddr, there: &str, digits: &str, work: &str) {
        let client = || Client::at(address, TOKEN);
        let command = "if false; then sudo true; fi; read -r said; echo $said in $(ls); exit 3";
        let wanted = json!({ "folder": work, "command": command, "cols": 90, "rows": 20 });
        let wrong = Afar::open(client(), there, "000000", &wanted).map(|_| ());
        let wrong = wrong.unwrap_err().message;
        assert_eq!(wrong, "Those are not the digits of now.");
        let afar = Afar::open(client(), there, digits, &wanted).unwrap();
        assert!(afar.is_locked());
        let refused = afar.unlocks("wrong".to_owned()).unwrap();
        assert_eq!(refused.as_deref(), Some("1 incorrect password attempt"));
        assert_eq!(afar.unlocks("right".to_owned()), Ok(None));
        let (drawn, code) = typed_into(afar.page().unwrap(), "hand\n");
        assert!(drawn.contains("hand in a.txt"), "{drawn}");
        assert_eq!(code, 3);
        Box::new(afar).ends(false);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn the_digits_open_a_terminal_of_another_machine_in_this_window() {
        let two = two_with_digits().await;
        let (at, there, digits) = (two.address, two.there.clone(), two.digits.clone());
        let work = two.work.to_string_lossy().into_owned();
        let sat = tokio::task::spawn_blocking(move || sits(at, &there, &digits, &work));
        sat.await.unwrap();
    }
}
