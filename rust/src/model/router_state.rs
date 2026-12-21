//! The router's footprint on disk, read by Node's launchers to decide whether
//! a router is up (router/state.js): `router/router.json` (pid, port, token,
//! host) and `router/token`, the admission token every routed session carries
//! for its whole life. A Rust router that wrote these differently would make
//! Node start a second router beside it.

use std::io;
use std::path::PathBuf;

use base64::Engine as _;
use serde_json::{Value, json};

use crate::model::paths::Home;
use crate::model::store::{self, Read};

const STATE_VERSION: u64 = 1;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RouterState {
    pub pid: u32,
    pub port: u16,
    pub token: String,
    pub host: String,
    pub started_at_ms: u64,
}

fn state_path(home: &Home) -> PathBuf {
    home.router_dir().join("router.json")
}

fn token_path(home: &Home) -> PathBuf {
    home.router_dir().join("token")
}

/// The machine's name as Node's `os.hostname()` gives it.
#[must_use]
pub fn hostname() -> String {
    gethostname::gethostname().to_string_lossy().into_owned()
}

impl RouterState {
    /// Node's `readRouterState`: `None` unless the record is well formed, from
    /// this host (a home shared over NFS names other machines' pids) and its
    /// process is alive; a dead router's record is removed.
    #[must_use]
    pub fn read(home: &Home) -> Option<Self> {
        let path = state_path(home);
        let Read::Json(value) = store::read_json(&path) else {
            return None;
        };
        let int = |field: &str| value.get(field).and_then(Value::as_u64);
        let state = Self {
            pid: u32::try_from(int("pid")?).ok()?,
            port: u16::try_from(int("port")?).ok()?,
            token: value
                .get("token")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            host: value
                .get("host")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            started_at_ms: int("startedAt").unwrap_or(0),
        };
        if int("version") != Some(STATE_VERSION) || state.host != hostname() {
            return None;
        }
        if !pid_alive(state.pid) {
            let _ = std::fs::remove_file(&path);
            return None;
        }
        Some(state)
    }

    /// Node's `writeRouterState`, then the launch table goes (its pid and port are in it).
    pub fn write(&self, home: &Home) -> io::Result<()> {
        let value = json!({
            "version": STATE_VERSION,
            "pid": self.pid,
            "port": self.port,
            "token": self.token,
            "host": self.host,
            "startedAt": self.started_at_ms,
        });
        store::write_json_atomic(&state_path(home), &value, 0o600)?;
        crate::model::launch::invalidate_launch_table(home)
    }

    /// The router's own record goes when it stops cleanly.
    pub fn remove(home: &Home) -> io::Result<()> {
        match std::fs::remove_file(state_path(home)) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
            _ => crate::model::launch::invalidate_launch_table(home),
        }
    }
}

/// Whether a token has the shape Node accepts: `zcr_` and at least 20 of `[A-Za-z0-9_-]`.
#[must_use]
pub fn token_shaped(token: &str) -> bool {
    token.strip_prefix("zcr_").is_some_and(|rest| {
        rest.len() >= 20
            && rest
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    })
}

/// Node's `routerToken`: the token on disk when well formed, else a new one
/// (`zcr_` + base64url of 32 random bytes), written once and reused by every
/// router start so sessions already running are never refused.
pub fn router_token(home: &Home) -> io::Result<String> {
    let path = token_path(home);
    if let Ok(held) = std::fs::read_to_string(&path) {
        let held = held.trim();
        if token_shaped(held) {
            return Ok(held.to_owned());
        }
    }
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).map_err(io::Error::other)?;
    let token = format!(
        "zcr_{}",
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
    );
    store::write_text_atomic(&path, &format!("{token}\n"), 0o600)?;
    Ok(token)
}

/// Whether the daemon of this home answers on its recorded port: the one test of "running"
/// that needs no service manager, so Windows, whose `schtasks` reports a task's state in the
/// system's language, uses it too.
#[must_use]
pub fn daemon_answers(home: &Home) -> bool {
    let Some(state) = RouterState::read(home).filter(|s| pid_alive(s.pid)) else {
        return false;
    };
    std::net::TcpStream::connect_timeout(
        &std::net::SocketAddr::from(([127, 0, 0, 1], state.port)),
        std::time::Duration::from_millis(500),
    )
    .is_ok()
}

/// Whether a process exists (signal 0; EPERM means it exists under another user).
#[cfg(unix)]
#[must_use]
pub fn pid_alive(pid: u32) -> bool {
    use nix::errno::Errno;
    use nix::sys::signal::kill;
    use nix::unistd::Pid;
    let Ok(pid) = i32::try_from(pid) else {
        return false;
    };
    // Signal 0 checks existence; EPERM means it exists under another user.
    matches!(kill(Pid::from_raw(pid), None), Ok(()) | Err(Errno::EPERM))
}

#[cfg(not(unix))]
#[must_use]
pub fn pid_alive(pid: u32) -> bool {
    // Windows: `tasklist` lists a process by its pid as `"image","pid",...`; a pid that is not
    // there prints `INFO: No tasks...`. A probe that cannot run trusts the record.
    let mut command = std::process::Command::new("tasklist");
    command.args(["/fi", &format!("PID eq {pid}"), "/fo", "csv", "/nh"]);
    match crate::model::proc::run(&mut command, None, std::time::Duration::from_secs(5)) {
        Ok(ran) if ran.ok && !ran.timed_out => ran.stdout.contains(&format!("\"{pid}\"")),
        _ => true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mints_one_token_and_reuses_it() {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::at(dir.path());
        let first = router_token(&home).unwrap();
        assert!(token_shaped(&first), "{first}");
        assert_eq!(first.len(), 4 + 43, "32 bytes in unpadded base64url");
        assert_eq!(
            router_token(&home).unwrap(),
            first,
            "reused, never re-minted"
        );
        assert_eq!(
            std::fs::read_to_string(token_path(&home)).unwrap(),
            format!("{first}\n")
        );
        std::fs::write(token_path(&home), "zcr_short\n").unwrap();
        assert_ne!(
            router_token(&home).unwrap(),
            "zcr_short",
            "a malformed token is replaced"
        );
    }

    #[test]
    fn trusts_only_a_live_record_from_this_host() {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::at(dir.path());
        let mut state = RouterState {
            pid: std::process::id(),
            port: 34_317,
            token: "zcr_x".into(),
            host: hostname(),
            started_at_ms: 1,
        };
        state.write(&home).unwrap();
        assert_eq!(RouterState::read(&home), Some(state.clone()));
        state.host = "another-machine".into();
        state.write(&home).unwrap();
        assert_eq!(RouterState::read(&home), None, "another host's record");
        state.host = hostname();
        state.pid = 999_999_999;
        state.write(&home).unwrap();
        assert_eq!(RouterState::read(&home), None, "a dead pid");
        assert!(!state_path(&home).exists(), "and its record is removed");
    }

    #[test]
    fn writes_the_record_as_node_does_and_drops_the_launch_table() {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::at(dir.path());
        std::fs::write(dir.path().join("launch.env"), "ZC_V=1\n").unwrap();
        let state = RouterState {
            pid: 7,
            port: 34_317,
            token: "zcr_t".into(),
            host: "h".into(),
            started_at_ms: 1_766_000_000_000,
        };
        state.write(&home).unwrap();
        let text = std::fs::read_to_string(state_path(&home)).unwrap();
        assert_eq!(
            text,
            "{\n  \"version\": 1,\n  \"pid\": 7,\n  \"port\": 34317,\n  \"token\": \"zcr_t\",\n  \"host\": \"h\",\n  \"startedAt\": 1766000000000\n}\n"
        );
        assert!(!dir.path().join("launch.env").exists());
    }
}
