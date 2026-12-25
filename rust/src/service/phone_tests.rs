use std::cell::RefCell;

use super::*;
use crate::service::manager::fake::Fake;

const NAME: &str = "studio.example.ts.net";
const PROXY: &str = "http://127.0.0.1:34317/__cdeck";

/// A daemon that takes everything, and what it was asked.
#[derive(Default)]
struct Took {
    calls: RefCell<Vec<String>>,
    front: Option<&'static str>,
    unreached: bool,
}

impl Daemon for Took {
    fn port(&self) -> u16 {
        34317
    }

    fn ask(&self, method: &str, path: &str, body: Option<&Value>) -> Result<Value, ApiError> {
        let body = body.map(|b| format!(" {b}")).unwrap_or_default();
        self.calls
            .borrow_mut()
            .push(format!("{method} {path}{body}"));
        Ok(match (method, path) {
            ("POST", _) => json!({ "code": "abcdefgh" }),
            ("GET", _) => json!({ "front": self.front, "devices": [{ "name": "iPhone" }] }),
            ("DELETE", _) => json!({ "removed": 2 }),
            _ => json!({}),
        })
    }

    fn answers_at(&self, _: &str) -> Result<(), String> {
        if self.unreached {
            return Err("no such name".to_owned());
        }
        Ok(())
    }
}

fn tailscale(serves: &Value) -> Fake {
    let fake = Fake::default();
    let status = json!({ "BackendState": "Running", "CertDomains": [NAME], "Self": { "DNSName": format!("{NAME}.") } });
    fake.answer(&["tailscale status --json"], Fake::ok(&status.to_string()));
    fake.answer(&["serve status --json"], Fake::ok(&serves.to_string()));
    fake
}

fn served(fake: &Fake) -> Vec<String> {
    let calls = fake.log().into_iter();
    calls.filter(|call| call.contains("--set-path")).collect()
}

#[test]
fn tailscale_passes_the_console_on_and_a_code_is_shown_for_the_address() {
    let (fake, daemon) = (tailscale(&json!({})), Took::default());
    let lines = set_up(&daemon, &fake, None).unwrap().join("\n");
    assert_eq!(
        served(&fake),
        [format!(
            "tailscale serve --bg --https=443 --set-path=/__cdeck {PROXY}"
        )]
    );
    assert!(
        lines.contains(&format!("https://{NAME}/__cdeck/app")),
        "{lines}"
    );
    assert!(
        lines.contains("abcd-efgh") && lines.contains("Signed in: iPhone"),
        "{lines}"
    );
    let front = format!(
        "PUT devices/front {}",
        json!({ "front": format!("https://{NAME}") })
    );
    assert!(daemon.calls.borrow().contains(&front));
}

#[test]
fn what_is_already_served_is_left_and_a_public_or_foreign_port_is_not_taken() {
    let place = |port: u16| format!("{NAME}:{port}");
    let ours = json!({ "TCP": { "443": { "HTTPS": true } }, "Web": { place(443): { "Handlers": { "/__cdeck": { "Proxy": PROXY }, "/": { "Proxy": "http://127.0.0.1:3000" } } } } });
    let fake = tailscale(&ours);
    set_up(&Took::default(), &fake, None).unwrap();
    assert!(served(&fake).is_empty(), "it is there");

    let taken = json!({ "TCP": { "443": { "HTTPS": true }, "8443": { "TCPForward": "127.0.0.1:22" } }, "AllowFunnel": { place(443): true } });
    let fake = tailscale(&taken);
    let lines = set_up(&Took::default(), &fake, None).unwrap().join("\n");
    assert!(
        served(&fake)[0].contains("--https=10000"),
        "{:?}",
        served(&fake)
    );
    assert!(lines.contains(&format!("https://{NAME}:10000/__cdeck/app")));

    let all = json!({ "AllowFunnel": { place(443): true, place(8443): true, place(10000): true } });
    let fake = tailscale(&all);
    let error = set_up(&Took::default(), &fake, None).unwrap_err();
    assert!(error.message.contains("taken"), "{}", error.message);
    assert_eq!(served(&fake), [""; 0]);
}

#[test]
fn what_only_a_person_can_do_is_said_with_where() {
    let hint = |fake: &Fake| {
        let error = set_up(&Took::default(), fake, None).unwrap_err();
        format!("{} {}", error.message, error.hint.unwrap_or_default())
    };
    let none = Fake::default();
    assert!(hint(&none).contains("https://tailscale.com/download"));
    let fake = tailscale(&json!({}));
    fake.answer(
        &["status --json"],
        Fake::ok(r#"{"BackendState":"Stopped"}"#),
    );
    assert!(hint(&fake).contains("tailscale up"));
    let fake = tailscale(&json!({}));
    fake.answer(
        &["tailscale status --json"],
        Fake::ok(r#"{"BackendState":"Running","CertDomains":null}"#),
    );
    assert!(hint(&fake).contains("admin/dns"));
    let fake = tailscale(&json!({}));
    fake.answer(
        &["--set-path"],
        Fake::failed(1, "Access denied: serve config denied"),
    );
    let said = hint(&fake);
    assert!(
        said.contains("Access denied") && said.contains("--operator"),
        "{said}"
    );
}

#[test]
fn an_address_of_your_own_needs_no_tailscale_and_is_kept_for_the_next_phone() {
    let (fake, daemon) = (Fake::default(), Took::default());
    let lines = set_up(&daemon, &fake, Some("https://deck.example.net")).unwrap();
    assert!(lines[0].contains("https://deck.example.net/__cdeck/app"));
    assert_eq!(fake.log(), [""; 0]);
    let again = Took {
        front: Some("https://deck.example.net"),
        unreached: true,
        ..Took::default()
    };
    let lines = set_up(&again, &fake, None).unwrap().join("\n");
    assert!(lines.contains("https://deck.example.net/__cdeck/app"));
    assert!(
        lines.contains("could not open that address: no such name"),
        "{lines}"
    );
}

#[test]
fn one_device_is_signed_out_or_all_with_the_address() {
    let ours = json!({ "Web": { format!("{NAME}:8443"): { "Handlers": { "/__cdeck": { "Proxy": PROXY } } } } });
    let (fake, daemon) = (tailscale(&ours), Took::default());
    remove(&daemon, &fake, Some("iPhone 2")).unwrap();
    assert_eq!(*daemon.calls.borrow(), ["DELETE devices/iPhone%202"]);
    assert_eq!(fake.log(), [""; 0]);
    let lines = remove(&daemon, &fake, None).unwrap().join("\n");
    assert!(lines.contains("2 devices are signed out"), "{lines}");
    assert!(
        daemon
            .calls
            .borrow()
            .contains(&r#"PUT devices/front {"front":null}"#.to_owned())
    );
    assert_eq!(
        served(&fake),
        ["tailscale serve --https=8443 --set-path=/__cdeck off"]
    );
    let theirs = json!({ "Web": { format!("{NAME}:443"): { "Handlers": { "/": { "Proxy": "http://127.0.0.1:3000" } } } } });
    let fake = tailscale(&theirs);
    assert_eq!(take_back(&fake), None, "nothing of ours is there");
    assert_eq!(served(&fake), [""; 0]);
}
