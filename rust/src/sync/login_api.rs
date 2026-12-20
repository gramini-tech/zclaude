//! `POST sync/login {name, accounts?, replace?}`: the console's and the editor's way to start a
//! machine's sign-in. The batch runs on a thread of the daemon (the page it serves is on this
//! machine's network addresses); the call answers as soon as the page is up, with where to open
//! it, and the page shows each account's status as they come.

use std::sync::mpsc;
use std::time::Duration;

use crate::model::api::{ApiError, Call, Ctx, Reply};
use crate::model::env::Env;
use crate::model::paths::Home;
use serde_json::{Value, json};

use crate::sync::login::{IDLE_TIMEOUT, LoginUx, PICKUP_WAIT, sign_in_machine};

pub fn start(ctx: &Ctx<'_>, call: &Call) -> Reply {
    let machine = call
        .field("name")
        .ok_or_else(|| ApiError::invalid("Which machine?").with_hint("{\"name\": \"<machine>\"}"))?
        .to_owned();
    let accounts: Vec<String> = call
        .body
        .get("accounts")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|v| v.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default();
    let replace = call.flag("replace");
    let (home, env): (Home, Env) = (ctx.home.clone(), ctx.env.clone());
    let (page_tx, page_rx) = mpsc::channel::<Value>();
    let (tx_ready, tx_end) = (page_tx.clone(), page_tx);
    std::thread::spawn(move || {
        let page = move |page: &str,
                         links: &[(String, String)],
                         lan: &[String],
                         _: &[crate::sync::login::AccountView]| {
            let _ = tx_ready.send(json!({
                "page": page,
                "lanPages": lan,
                "links": links.iter().map(|(n, l)| json!({ "name": n, "link": l })).collect::<Vec<_>>(),
            }));
        };
        let quiet = |_: &str, _: usize, _: usize, _: &str| {};
        let wrong = |_: &str, _: &str| {};
        let waiting = |_: &str| {};
        let sleep = |d: Duration| std::thread::sleep(d);
        let ux = LoginUx {
            on_page: &page,
            on_sent: &quiet,
            on_wrong: &wrong,
            on_waiting: &waiting,
            sleep: &sleep,
            wait: PICKUP_WAIT,
            timeout: IDLE_TIMEOUT,
            linger: Duration::from_secs(2),
            endpoints: None,
        };
        let done = sign_in_machine(&home, &env, Some(&machine), &accounts, replace, &ux);
        match done {
            Ok(report) => {
                tracing::info!(machine = %report.machine, installed = ?report.installed, "sync login ended");
            }
            Err(error) => {
                tracing::warn!(%error, "sync login ended with an error");
                let _ = tx_end.send(json!({ "error": error.to_string() }));
            }
        }
    });
    let first = page_rx
        .recv_timeout(Duration::from_secs(30))
        .map_err(|_| ApiError::internal("the sign-in page did not come up"))?;
    match first.get("error").and_then(Value::as_str) {
        Some(why) => Err(ApiError::invalid(why)),
        None => Ok(first),
    }
}
