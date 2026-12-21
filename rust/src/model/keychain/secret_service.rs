//! Linux: zclaude's own items in the Secret Service, the freedesktop.org API every Linux desktop
//! keyring speaks (`org.freedesktop.secrets` on the session bus: GNOME Keyring, KWallet). An
//! item is found by two attributes, `service` and `account`, the two words an item is named by
//! here, and is listed in the desktop's keyring manager as `<service> (<account>)`.
//!
//! It is reached through the system's own tools, run by [`crate::model::proc`]: `secret-tool`
//! (libsecret's, package `libsecret-tools`) for the items, a secret on its stdin and never in
//! argv, and `busctl --user` to ask whether a daemon is running and whether its collection is
//! locked. A crate for the API (zbus and its session crypto) measured 1.1 MiB on the static
//! binary, over the size budget; these tools are already on every machine that has a keyring
//! to talk to, and where `secret-tool` is missing the file fallback stands and `self doctor`
//! says so.
//!
//! Whether there is a Secret Service is decided per call, never remembered: a machine has one
//! while its user has a desktop session (or an SSH session into one, on the same bus
//! `$XDG_RUNTIME_DIR/bus`) and none on a headless server, where each area's file fallback takes
//! over ([`super::Store::now`]). A daemon that is only installed, not running, is never started:
//! that would raise a keyring nobody unlocked ([`owned`]). A collection that is locked is a
//! refusal ([`KeychainError::ShutOut`]), never "no item", and zclaude never opens a prompt: a
//! command with no desktop to prompt on would wait for a dialog nobody can see.
//!
//! What the tools answer (gnome-keyring 50, libsecret 0.21.7, measured 21 Dec 2026):
//! `lookup` prints the secret and a newline, exit 0; nothing and exit 1 when there is none;
//! `store` takes the secret from stdin (a trailing newline dropped) and replaces an item with
//! the same attributes; `clear` exits 1 when there was nothing to remove.

use std::time::Duration;

use crate::model::credentials::Ran;
use crate::model::keychain::{Keychain, KeychainError, same_secret};
use crate::model::proc;

/// The well-known name a Secret Service owns on the session bus.
const SECRETS: &str = "org.freedesktop.secrets";
/// The collection every desktop keyring keeps secrets in across sign-ins.
const DEFAULT_COLLECTION: &str = "/org/freedesktop/secrets/aliases/default";
const COLLECTION_INTERFACE: &str = "org.freedesktop.Secret.Collection";
/// libsecret's tool for items.
const SECRET_TOOL: &str = "secret-tool";
/// systemd's bus client, on every machine that has systemd user units.
const BUSCTL: &str = "busctl";
/// A tool that has not answered by then is waiting for a prompt nobody can see.
const LIMIT: Duration = Duration::from_secs(5);

/// What the session bus has, for [`super::health`] and [`super::Store::now`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Status {
    /// A Secret Service is running, has a default collection, and `secret-tool` is installed.
    Running,
    /// The same, and the collection is locked.
    Locked,
    /// None of that holds; why, in a sentence for a person.
    Absent(String),
}

/// Runs a system tool with a time limit on its output captured; injectable so tests script it.
pub trait Tool: Send + Sync {
    fn run(&self, program: &str, args: &[&str], stdin: Option<&str>) -> Ran;
}

/// The real one: the program from `PATH`, a 5 s limit (a prompt nobody can answer ends there).
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemTool;

impl Tool for SystemTool {
    fn run(&self, program: &str, args: &[&str], stdin: Option<&str>) -> Ran {
        let failed = |stderr: String| Ran {
            code: -1,
            stdout: String::new(),
            stderr,
        };
        let mut command = std::process::Command::new(program);
        command.args(args);
        match proc::run(&mut command, stdin, LIMIT) {
            Err(_) => failed(format!("{program} could not be started")),
            Ok(ran) if ran.timed_out => failed(format!("{program} timed out")),
            Ok(ran) => Ran {
                code: ran.code.unwrap_or(-1),
                stdout: ran.stdout,
                stderr: ran.stderr,
            },
        }
    }
}

/// The machine's Secret Service, through the system's tools.
#[derive(Debug, Default, Clone, Copy)]
pub struct Store;

impl Keychain for Store {
    fn read(&self, service: &str, account: &str) -> Result<Option<String>, KeychainError> {
        read_with(&SystemTool, service, account)
    }

    fn write(&self, service: &str, account: &str, secret: &str) -> Result<(), KeychainError> {
        write_with(&SystemTool, service, account, secret)
    }

    fn remove(&self, service: &str, account: &str) -> Result<bool, KeychainError> {
        remove_with(&SystemTool, service, account)
    }
}

/// The Secret Service itself.
pub fn read(service: &str, account: &str) -> Result<Option<String>, KeychainError> {
    Store.read(service, account)
}

/// The Secret Service itself.
pub fn write(service: &str, account: &str, secret: &str) -> Result<(), KeychainError> {
    Store.write(service, account, secret)
}

/// The Secret Service itself.
pub fn remove(service: &str, account: &str) -> Result<bool, KeychainError> {
    Store.remove(service, account)
}

/// `lookup` and `clear` take the item's attributes as `name value` pairs after the verb.
fn attributes<'a>(verb: &'a str, service: &'a str, account: &'a str) -> [&'a str; 5] {
    [verb, "service", service, "account", account]
}

/// `secret-tool` with nothing in its stderr and exit 1: "there is no such item".
fn nothing(ran: &Ran) -> bool {
    ran.code == 1 && ran.stderr.trim().is_empty()
}

fn detail(tool: &str, ran: &Ran) -> String {
    let text = ran.stderr.trim();
    if text.is_empty() {
        format!("{tool} exited {}", ran.code)
    } else {
        text.to_owned()
    }
}

/// Whether the running daemon's default collection is locked; an error when it cannot be asked.
fn locked(tool: &impl Tool) -> Result<bool, KeychainError> {
    let ran = tool.run(
        BUSCTL,
        &[
            "--user",
            "get-property",
            SECRETS,
            DEFAULT_COLLECTION,
            COLLECTION_INTERFACE,
            "Locked",
        ],
        None,
    );
    match (ran.code, ran.stdout.trim()) {
        (0, "b true") => Ok(true),
        (0, "b false") => Ok(false),
        _ => Err(KeychainError::Failed(format!(
            "the Secret Service's default collection cannot be asked whether it is locked: {}",
            detail(BUSCTL, &ran)
        ))),
    }
}

/// A refusal before any item is touched: a locked collection would otherwise come back as
/// "no item" from `lookup`, and be taken for "signed out".
fn unlocked(tool: &impl Tool, service: &str) -> Result<(), KeychainError> {
    match locked(tool) {
        Ok(false) => Ok(()),
        Ok(true) => Err(KeychainError::ShutOut(service.to_owned())),
        Err(e) => Err(e),
    }
}

/// An item's text; `None` when there is none.
pub fn read_with(
    tool: &impl Tool,
    service: &str,
    account: &str,
) -> Result<Option<String>, KeychainError> {
    unlocked(tool, service)?;
    let ran = tool.run(SECRET_TOOL, &attributes("lookup", service, account), None);
    if nothing(&ran) {
        return Ok(None);
    }
    if ran.code != 0 {
        return Err(KeychainError::Failed(format!(
            "Could not read the {service} item: {}",
            detail(SECRET_TOOL, &ran)
        )));
    }
    let text = ran
        .stdout
        .strip_suffix('\n')
        .map_or(ran.stdout.as_str(), |s| s.strip_suffix('\r').unwrap_or(s));
    Ok((!text.is_empty()).then(|| text.to_owned()))
}

/// Write an item (replacing any) and read it back.
pub fn write_with(
    tool: &impl Tool,
    service: &str,
    account: &str,
    secret: &str,
) -> Result<(), KeychainError> {
    if secret.contains('\n') {
        return Err(KeychainError::Failed(format!(
            "a {service} item cannot hold a line break (the Secret Service tool reads its secret to the end of a line)"
        )));
    }
    unlocked(tool, service)?;
    // `--label=<name>` is what the keyring manager lists the item under.
    let label = format!("--label={service} ({account})");
    let args = [
        "store",
        label.as_str(),
        "service",
        service,
        "account",
        account,
    ];
    let ran = tool.run(SECRET_TOOL, &args, Some(secret));
    if ran.code != 0 {
        return Err(KeychainError::Failed(format!(
            "Could not write the {service} item: {}",
            detail(SECRET_TOOL, &ran)
        )));
    }
    match read_with(tool, service, account)? {
        Some(stored) if same_secret(stored.as_bytes(), secret.as_bytes()) => Ok(()),
        _ => Err(KeychainError::Failed(format!(
            "The {service} item did not read back as written; nothing was changed elsewhere."
        ))),
    }
}

/// Remove an item; whether there was one (a missing item is not an error).
pub fn remove_with(tool: &impl Tool, service: &str, account: &str) -> Result<bool, KeychainError> {
    unlocked(tool, service)?;
    let ran = tool.run(SECRET_TOOL, &attributes("clear", service, account), None);
    match ran.code {
        0 => Ok(true),
        1 if ran.stderr.trim().is_empty() => Ok(false),
        _ => Err(KeychainError::Failed(format!(
            "Could not remove the {service} item: {}",
            detail(SECRET_TOOL, &ran)
        ))),
    }
}

/// Whether some process on the session bus already owns `org.freedesktop.secrets`: a lookup,
/// never an activation.
fn owned(tool: &impl Tool) -> Result<bool, String> {
    let ran = tool.run(
        BUSCTL,
        &[
            "--user",
            "call",
            "org.freedesktop.DBus",
            "/org/freedesktop/DBus",
            "org.freedesktop.DBus",
            "NameHasOwner",
            "s",
            SECRETS,
        ],
        None,
    );
    match (ran.code, ran.stdout.trim()) {
        (0, "b true") => Ok(true),
        (0, "b false") => Ok(false),
        _ => Err(detail(BUSCTL, &ran)),
    }
}

/// Whether `program` is an executable on this process's `PATH` (what [`SystemTool`] would run).
#[must_use]
pub fn installed(program: &str) -> bool {
    let Some(path) = std::env::var_os("PATH") else {
        return false;
    };
    std::env::split_paths(&path).any(|dir| {
        let candidate = dir.join(program);
        candidate.is_file()
            && std::fs::metadata(&candidate).is_ok_and(|m| {
                use std::os::unix::fs::PermissionsExt as _;
                !m.is_dir() && m.permissions().mode() & 0o111 != 0
            })
    })
}

/// One look at the session bus, each call: nothing of this is remembered, so a daemon that
/// starts or stops is seen at the next call.
fn look(tool: &impl Tool, has_tool: bool) -> Status {
    match owned(tool) {
        Ok(true) => {}
        Ok(false) => {
            return Status::Absent(
                "no Secret Service is running on the session bus (a headless server, or no desktop session for this user)"
                    .to_owned(),
            );
        }
        Err(_) => {
            return Status::Absent(
                "there is no session bus here to reach a Secret Service on".to_owned(),
            );
        }
    }
    if !has_tool {
        return Status::Absent(format!(
            "a Secret Service is running but {SECRET_TOOL} is not installed (the libsecret-tools package), so its keyring cannot be used"
        ));
    }
    match locked(tool) {
        Ok(true) => Status::Locked,
        Ok(false) => Status::Running,
        Err(_) => Status::Absent(
            "the Secret Service has no default collection to keep secrets in".to_owned(),
        ),
    }
}

/// One look at the session bus: a running daemon with an unlocked default collection, the same
/// locked, or none (with the reason, for a person).
#[must_use]
pub fn status() -> Status {
    look(&SystemTool, installed(SECRET_TOOL))
}

/// Whether a Secret Service is running on the session bus this process can reach, with a
/// default collection and the tool to use it ([`status`] without the reason).
#[must_use]
pub fn running() -> bool {
    !matches!(status(), Status::Absent(_))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    /// The two tools in memory: a bus with an owner and a lockable collection, items by
    /// attributes, and every call recorded.
    #[derive(Default)]
    struct Fake {
        owner: bool,
        locked: bool,
        no_collection: bool,
        items: Mutex<Vec<(String, String, String)>>,
        calls: Mutex<Vec<String>>,
        /// Exit code `store` answers, whatever it then does.
        store_exit: i32,
    }

    impl Tool for Fake {
        fn run(&self, program: &str, args: &[&str], stdin: Option<&str>) -> Ran {
            self.calls.lock().unwrap().push(format!(
                "{program} {}{}",
                args.join(" "),
                stdin.map_or(String::new(), |s| format!(" <<{s}"))
            ));
            let answer = |code: i32, stdout: &str| Ran {
                code,
                stdout: stdout.to_owned(),
                stderr: String::new(),
            };
            match args {
                ["--user", "call", ..] => answer(0, if self.owner { "b true" } else { "b false" }),
                ["--user", "get-property", .., "Locked"] => {
                    if self.no_collection {
                        Ran {
                            code: 1,
                            stdout: String::new(),
                            stderr: "Object does not exist".to_owned(),
                        }
                    } else {
                        answer(0, if self.locked { "b true" } else { "b false" })
                    }
                }
                ["lookup", "service", s, "account", a] => self
                    .items
                    .lock()
                    .unwrap()
                    .iter()
                    .find(|(service, account, _)| service == s && account == a)
                    .map_or(answer(1, ""), |(_, _, secret)| {
                        answer(0, &format!("{secret}\n"))
                    }),
                ["store", label, "service", s, "account", a] if label.starts_with("--label=") => {
                    if self.store_exit == 0 {
                        let mut items = self.items.lock().unwrap();
                        items.retain(|(service, account, _)| !(service == s && account == a));
                        items.push((
                            (*s).to_owned(),
                            (*a).to_owned(),
                            stdin.unwrap_or_default().to_owned(),
                        ));
                    }
                    answer(self.store_exit, "")
                }
                ["clear", "service", s, "account", a] => {
                    let mut items = self.items.lock().unwrap();
                    let before = items.len();
                    items.retain(|(service, account, _)| !(service == s && account == a));
                    answer(i32::from(items.len() == before), "")
                }
                _ => Ran {
                    code: 2,
                    stdout: String::new(),
                    stderr: "usage".to_owned(),
                },
            }
        }
    }

    fn scratch(owner: bool) -> Fake {
        Fake {
            owner,
            ..Fake::default()
        }
    }

    #[test]
    fn an_item_round_trips_and_replaces_through_secret_tool_with_the_secret_on_stdin() {
        let tool = scratch(true);
        assert_eq!(read_with(&tool, "zclaude", "zai:work").unwrap(), None);
        write_with(&tool, "zclaude", "zai:work", "first").unwrap();
        write_with(&tool, "zclaude", "zai:work", "second").unwrap();
        assert_eq!(
            read_with(&tool, "zclaude", "zai:work").unwrap().as_deref(),
            Some("second")
        );
        assert!(remove_with(&tool, "zclaude", "zai:work").unwrap());
        assert!(!remove_with(&tool, "zclaude", "zai:work").unwrap());
        assert_eq!(
            tool.calls
                .lock()
                .unwrap()
                .iter()
                .filter(|c| c.starts_with("secret-tool"))
                .collect::<Vec<_>>(),
            [
                "secret-tool lookup service zclaude account zai:work",
                "secret-tool store --label=zclaude (zai:work) service zclaude account zai:work <<first",
                "secret-tool lookup service zclaude account zai:work",
                "secret-tool store --label=zclaude (zai:work) service zclaude account zai:work <<second",
                "secret-tool lookup service zclaude account zai:work",
                "secret-tool lookup service zclaude account zai:work",
                "secret-tool clear service zclaude account zai:work",
                "secret-tool clear service zclaude account zai:work",
            ]
        );
    }

    #[test]
    fn a_locked_collection_is_a_refusal_on_every_operation_never_absence() {
        let tool = Fake {
            locked: true,
            ..scratch(true)
        };
        assert!(matches!(
            read_with(&tool, "zclaude", "a"),
            Err(KeychainError::ShutOut(_))
        ));
        assert!(matches!(
            write_with(&tool, "zclaude", "a", "s"),
            Err(KeychainError::ShutOut(_))
        ));
        assert!(matches!(
            remove_with(&tool, "zclaude", "a"),
            Err(KeychainError::ShutOut(_))
        ));
        assert!(
            tool.calls
                .lock()
                .unwrap()
                .iter()
                .all(|c| c.starts_with("busctl")),
            "nothing reaches the items while the collection is locked"
        );
    }

    #[test]
    fn a_write_the_tool_drops_or_a_secret_with_a_line_break_is_an_error() {
        let tool = Fake {
            store_exit: 1,
            ..scratch(true)
        };
        assert!(matches!(
            write_with(&tool, "zclaude", "a", "s"),
            Err(KeychainError::Failed(_))
        ));
        let tool = scratch(true);
        assert!(matches!(
            write_with(&tool, "zclaude", "a", "two\nlines"),
            Err(KeychainError::Failed(_))
        ));
    }

    #[test]
    fn the_status_names_what_the_bus_has() {
        assert_eq!(
            look(&scratch(false), true),
            Status::Absent(
                "no Secret Service is running on the session bus (a headless server, or no desktop session for this user)"
                    .to_owned()
            )
        );
        assert_eq!(look(&scratch(true), true), Status::Running);
        assert!(matches!(
            look(&scratch(true), false),
            Status::Absent(why) if why.contains("secret-tool is not installed")
        ));
        assert_eq!(
            look(
                &Fake {
                    locked: true,
                    ..scratch(true)
                },
                true
            ),
            Status::Locked
        );
        assert!(matches!(
            look(
                &Fake {
                    no_collection: true,
                    ..scratch(true)
                },
                true
            ),
            Status::Absent(_)
        ));
    }

    /// Through the real daemon and the real tools when this machine's session bus has both (a
    /// developer's desktop, or a build host with one started for the run); nothing elsewhere.
    #[test]
    fn a_secret_round_trips_through_the_secret_service() {
        let Status::Running = status() else {
            return;
        };
        let store = Store;
        let service = "zclaude-test-platforms-lane";
        let account = "scratch";
        assert_eq!(store.read(service, account).unwrap(), None);
        store.write(service, account, "first").unwrap();
        store.write(service, account, "replaced").unwrap();
        assert_eq!(
            store.read(service, account).unwrap().as_deref(),
            Some("replaced")
        );
        assert!(store.remove(service, account).unwrap());
        assert!(!store.remove(service, account).unwrap());
    }
}
