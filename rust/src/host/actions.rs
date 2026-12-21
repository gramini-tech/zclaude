//! What the menu can do, each one a call of the daemon's API (the same call the
//! command line makes), and the sentence the bar shows for its result. The
//! console opens through the path `zclaude open` takes.

use std::time::Duration;

use serde_json::{Value, json};

use crate::model::api::{Client, Reply};

/// The daemon's API as the actions reach it (the blocking client in the host, a stand-in server in tests).
pub trait Api {
    fn call(&self, method: &str, path: &str, body: Option<&Value>) -> Reply;
}

impl Api for Client {
    fn call(&self, method: &str, path: &str, body: Option<&Value>) -> Reply {
        Client::call(self, method, path, body)
    }
}

/// One line of the menu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    /// `POST router/on`: routing on in a mode (`balanced` false is sticky).
    RoutingOn { balanced: bool },
    /// `POST router/off`.
    RoutingOff,
    /// `POST off`: the kill switch.
    Off,
    /// `POST on`.
    On,
    /// `POST use {name}`: the account new sessions start on.
    Use { name: String },
    /// Open the console in the browser.
    Console,
    /// `POST profiles/{name}/lock`: out of contention until unlocked, or for a while.
    Lock { name: String, for_ms: Option<u64> },
    /// `DELETE profiles/{name}/lock`.
    Unlock { name: String },
}

impl Action {
    /// Do it, and say how it came out; `Err` is the daemon's message, for the bar.
    pub fn run(&self, api: &dyn Api) -> Result<String, String> {
        let yes = |balanced: bool| Some(json!({ "balanced": balanced, "yes": true }));
        match self {
            Self::RoutingOn { balanced } => said(
                api.call("POST", "router/on", yes(*balanced).as_ref()),
                if *balanced {
                    "routing on, balanced".into()
                } else {
                    "routing on, sticky".into()
                },
            ),
            Self::RoutingOff => said(api.call("POST", "router/off", None), "routing off".into()),
            Self::Off => said(api.call("POST", "off", None), "zclaude is off".into()),
            Self::On => said(api.call("POST", "on", None), "zclaude is on".into()),
            Self::Use { name } => said(
                api.call("POST", "use", Some(&json!({ "name": name }))),
                format!("new sessions start on {name}"),
            ),
            Self::Lock { name, for_ms } => said(
                api.call(
                    "POST",
                    &format!("profiles/{name}/lock"),
                    Some(&match for_ms {
                        Some(for_ms) => {
                            json!({ "forMs": for_ms, "why": "locked from the zclaude bar" })
                        }
                        None => json!({ "why": "locked from the zclaude bar" }),
                    }),
                ),
                match for_ms {
                    Some(_) => format!("{name} locked for a while"),
                    None => format!("{name} locked until unlocked"),
                },
            ),
            Self::Unlock { name } => said(
                api.call("DELETE", &format!("profiles/{name}/lock"), None),
                format!("{name} unlocked"),
            ),
            Self::Console => super::console::open_quietly()
                .map(|()| "console opened".to_owned())
                .map_err(|e| format!("{e:#}")),
        }
    }

    /// The action on a thread of its own, so the child's output flows while the daemon
    /// answers; its result reaches the bar through `tell`.
    pub fn run_off_thread(
        self,
        home: crate::model::paths::Home,
        tell: impl Fn(String) + Send + Sync + 'static,
    ) {
        let tell = std::sync::Arc::new(tell);
        let said = std::sync::Arc::clone(&tell);
        let spawned = std::thread::Builder::new()
            .name("zclaude-bar-action".into())
            .spawn(move || {
                let outcome = match Client::connect(&home) {
                    Ok(client) => self.run(&client.with_timeout(CALL)),
                    Err(error) => Err(error.message),
                };
                said(outcome.unwrap_or_else(|message| format!("failed: {message}")));
            });
        if spawned.is_err() {
            tell("failed: the action could not start".to_owned());
        }
    }
}

/// One call's result as the bar says it.
fn said(done: Reply, text: String) -> Result<String, String> {
    done.map(|_| text).map_err(|e| e.message)
}

/// How long an action waits for the daemon.
const CALL: Duration = Duration::from_secs(10);

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::testkit::{Answer, Requests, http_server};

    /// A stand-in daemon: answers 200 `{ok:true}` and records each call as (method, path, body).
    fn fake() -> (Client, Requests) {
        let (url, seen) = http_server(|_| Answer::ok(&json!({ "ok": true })));
        let address = url
            .trim_start_matches("http://")
            .parse::<std::net::SocketAddr>()
            .unwrap();
        (Client::at(address, "token"), seen)
    }

    fn calls(seen: &Requests) -> Vec<(String, String, Value)> {
        seen.lock()
            .unwrap()
            .iter()
            .map(|s| {
                (
                    s.method.clone(),
                    s.path().to_owned(),
                    serde_json::from_str(&s.body).unwrap_or(Value::Null),
                )
            })
            .collect()
    }

    #[test]
    fn routing_on_posts_the_mode_with_the_consent_flag() {
        let (client, seen) = fake();
        assert_eq!(
            Action::RoutingOn { balanced: true }.run(&client).unwrap(),
            "routing on, balanced"
        );
        assert_eq!(
            Action::RoutingOn { balanced: false }.run(&client).unwrap(),
            "routing on, sticky"
        );
        assert_eq!(
            calls(&seen),
            vec![
                (
                    "POST".to_owned(),
                    "/__zclaude/api/router/on".to_owned(),
                    json!({"balanced": true, "yes": true})
                ),
                (
                    "POST".to_owned(),
                    "/__zclaude/api/router/on".to_owned(),
                    json!({"balanced": false, "yes": true})
                ),
            ]
        );
    }

    #[test]
    fn routing_off_the_kill_switch_and_use_call_their_paths() {
        let (client, seen) = fake();
        assert_eq!(Action::RoutingOff.run(&client).unwrap(), "routing off");
        assert_eq!(Action::Off.run(&client).unwrap(), "zclaude is off");
        assert_eq!(Action::On.run(&client).unwrap(), "zclaude is on");
        assert_eq!(
            Action::Use {
                name: "work".into()
            }
            .run(&client)
            .unwrap(),
            "new sessions start on work"
        );
        assert_eq!(
            calls(&seen),
            vec![
                (
                    "POST".to_owned(),
                    "/__zclaude/api/router/off".to_owned(),
                    Value::Null
                ),
                (
                    "POST".to_owned(),
                    "/__zclaude/api/off".to_owned(),
                    Value::Null
                ),
                (
                    "POST".to_owned(),
                    "/__zclaude/api/on".to_owned(),
                    Value::Null
                ),
                (
                    "POST".to_owned(),
                    "/__zclaude/api/use".to_owned(),
                    json!({"name": "work"})
                ),
            ]
        );
    }

    #[test]
    fn a_lock_and_its_release_call_the_profile_s_lock_path() {
        let (client, seen) = fake();
        assert_eq!(
            Action::Unlock {
                name: "side".into()
            }
            .run(&client)
            .unwrap(),
            "side unlocked"
        );
        assert_eq!(
            Action::Lock {
                name: "side".into(),
                for_ms: Some(3_600_000),
            }
            .run(&client)
            .unwrap(),
            "side locked for a while"
        );
        assert_eq!(
            Action::Lock {
                name: "side".into(),
                for_ms: None,
            }
            .run(&client)
            .unwrap(),
            "side locked until unlocked"
        );
        assert_eq!(
            calls(&seen),
            vec![
                (
                    "DELETE".to_owned(),
                    "/__zclaude/api/profiles/side/lock".to_owned(),
                    Value::Null
                ),
                (
                    "POST".to_owned(),
                    "/__zclaude/api/profiles/side/lock".to_owned(),
                    json!({ "forMs": 3_600_000, "why": "locked from the zclaude bar" })
                ),
                (
                    "POST".to_owned(),
                    "/__zclaude/api/profiles/side/lock".to_owned(),
                    json!({ "why": "locked from the zclaude bar" })
                ),
            ]
        );
    }

    #[test]
    fn an_endpoint_the_daemon_does_not_have_yet_is_said_plainly() {
        let (url, _) = http_server(|_| Answer::status(404, r#"{"error":"no such endpoint"}"#));
        let address = url
            .trim_start_matches("http://")
            .parse::<std::net::SocketAddr>()
            .unwrap();
        let client = Client::at(address, "token");
        let said = Action::Unlock {
            name: "work".into(),
        }
        .run(&client)
        .unwrap_err();
        assert_eq!(said, "no such endpoint");
    }

    #[test]
    fn a_refusal_is_the_daemon_s_message() {
        let (url, _) =
            http_server(|_| Answer::status(409, r#"{"error":"taken","hint":"pick one"}"#));
        let address = url
            .trim_start_matches("http://")
            .parse::<std::net::SocketAddr>()
            .unwrap();
        let client = Client::at(address, "token");
        assert_eq!(
            Action::Use { name: "x".into() }.run(&client).unwrap_err(),
            "taken"
        );
    }
}
