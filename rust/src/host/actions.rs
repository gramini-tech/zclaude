//! What the menu can do, each one a call of the daemon's API (the same call the
//! command line makes), and the sentence the bar shows for its result. The
//! console opens through the path `cdeck open` takes.

use std::time::Duration;

use serde_json::Value;

use crate::model::api::Client;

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
    /// `PUT profiles/{name}/harness`: what its sessions run on from now on.
    RunOn { name: String, harness: String },
    /// Open the console in the browser.
    Console,
    /// `POST profiles/{name}/lock`: out of contention until unlocked, or for a while.
    Lock { name: String, for_ms: Option<u64> },
    /// `DELETE profiles/{name}/lock`.
    Unlock { name: String },
}

impl Action {
    /// Do it, and say how it came out; `Err` is the daemon's message, for the bar.
    pub fn run(&self, client: &Client) -> Result<String, String> {
        let (done, said) = match self {
            Self::RoutingOn { balanced } => (
                client.routing_on(*balanced),
                if *balanced {
                    "routing on, balanced".to_owned()
                } else {
                    "routing on, sticky".to_owned()
                },
            ),
            Self::RoutingOff => (client.routing_off(), "routing off".to_owned()),
            Self::Off => (client.post("off", &Value::Null), "cdeck is off".to_owned()),
            Self::On => (client.post("on", &Value::Null), "cdeck is on".to_owned()),
            Self::Use { name } => (
                client.use_account(name),
                format!("new sessions start on {name}"),
            ),
            Self::RunOn { name, harness } => (
                client.run_on(name, Some(harness)),
                format!("sessions started on {name} run on {harness}"),
            ),
            Self::Lock { name, for_ms } => (
                client.lock(name, *for_ms, Some(LOCK_WHY)),
                match for_ms {
                    Some(_) => format!("{name} locked for a while"),
                    None => format!("{name} locked until unlocked"),
                },
            ),
            Self::Unlock { name } => (client.unlock(name), format!("{name} unlocked")),
            Self::Console => {
                return super::console::open_quietly()
                    .map(|()| "console opened".to_owned())
                    .map_err(|e| format!("{e:#}"));
            }
        };
        done.map(|_| said).map_err(|e| e.message)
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
            .name("cdeck-bar-action".into())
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

/// What a lock from the bar says for itself.
const LOCK_WHY: &str = "locked from the cdeck bar";

/// How long an action waits for the daemon.
const CALL: Duration = Duration::from_secs(10);

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::testkit::{Answer, Requests, http_server};
    use serde_json::{Value, json};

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
    fn routing_on_posts_the_mode_and_no_consent_flag() {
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
                    "/__cdeck/api/router/on".to_owned(),
                    json!({"balanced": true})
                ),
                (
                    "POST".to_owned(),
                    "/__cdeck/api/router/on".to_owned(),
                    json!({"balanced": false})
                ),
            ]
        );
    }

    #[test]
    fn routing_off_the_kill_switch_and_use_call_their_paths() {
        let (client, seen) = fake();
        assert_eq!(Action::RoutingOff.run(&client).unwrap(), "routing off");
        assert_eq!(Action::Off.run(&client).unwrap(), "cdeck is off");
        assert_eq!(Action::On.run(&client).unwrap(), "cdeck is on");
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
                    "/__cdeck/api/router/off".to_owned(),
                    Value::Null
                ),
                (
                    "POST".to_owned(),
                    "/__cdeck/api/off".to_owned(),
                    Value::Null
                ),
                ("POST".to_owned(), "/__cdeck/api/on".to_owned(), Value::Null),
                (
                    "POST".to_owned(),
                    "/__cdeck/api/use".to_owned(),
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
                    "/__cdeck/api/profiles/side/lock".to_owned(),
                    Value::Null
                ),
                (
                    "POST".to_owned(),
                    "/__cdeck/api/profiles/side/lock".to_owned(),
                    json!({ "forMs": 3_600_000, "why": "locked from the cdeck bar" })
                ),
                (
                    "POST".to_owned(),
                    "/__cdeck/api/profiles/side/lock".to_owned(),
                    json!({ "forMs": null, "why": "locked from the cdeck bar" })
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

    /// The consent to route is the menu's question, never a field on the wire: the daemon's
    /// `router/on` reads only `balanced`, so a flag there would be a consent nobody checks.
    #[test]
    fn no_call_carries_a_field_the_daemon_does_not_read() {
        let (client, seen) = fake();
        for action in [
            Action::RoutingOn { balanced: true },
            Action::RoutingOff,
            Action::Off,
            Action::On,
            Action::Use {
                name: "work".into(),
            },
            Action::Lock {
                name: "work".into(),
                for_ms: None,
            },
            Action::Unlock {
                name: "work".into(),
            },
        ] {
            let _ = action.run(&client);
        }
        for (_, _, body) in calls(&seen) {
            assert!(
                body.get("yes").is_none(),
                "a consent flag on the wire: {body}"
            );
        }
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
