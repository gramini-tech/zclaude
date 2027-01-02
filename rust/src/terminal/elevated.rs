//! Administrator rights on Windows. Windows asks for them on the machine's own screen, which nobody
//! sees from afar; but it gives an administrator all of them over `ssh`. So a command that wants them
//! goes through the machine's own `ssh` server, which takes the password of the account.
//!
//! What crosses `ssh` is the name of a file and its sum, never the command: the other end runs
//! nothing but what the holder of the terminal wrote.

use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, ExitStatus};
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use sha2::{Digest as _, Sha256};

use super::Start;
use crate::model::cipher::random;
use crate::model::paths::hex;
use crate::model::proc::run;
use crate::native::keep::group;

/// Before the file and its sum: on this side of `ssh`.
const OVER: &str = "--over-ssh";
/// How long Windows may take to say who listens, and the server to take or refuse a key.
const LOOKS: Duration = Duration::from_secs(20);
/// What a program of an administrator has among its groups: the level High, or System.
const LEVELS: [&str; 2] = ["S-1-16-12288", "S-1-16-16384"];
/// The port of the system's own `ssh` server, where nobody else listens on it too: whoever did would be
/// given the password. Only an administrator can make a service.
const SERVER: &str = "\
$s = Get-CimInstance Win32_Service -Filter \"Name='sshd'\"
if (!$s) { 'none'; exit }
if ($s.State -ne 'Running') { 'stopped'; exit }
$all = @(Get-NetTCPConnection -State Listen)
$port = @($all | Where-Object OwningProcess -eq $s.ProcessId)[0].LocalPort
if ($all | Where-Object { $_.LocalPort -eq $port -and $_.OwningProcess -ne $s.ProcessId }) { 'shared'; exit }
$port";

type Done<T> = Result<T, String>;

/// Write down what to start, and how the first program of the terminal is told of it.
pub(super) fn sealed(start: &Start) -> std::io::Result<Vec<String>> {
    let text = serde_json::to_vec(start)?;
    let name = hex(&random::<8>().map_err(std::io::Error::other)?);
    let file = std::env::temp_dir().join(format!("cdeck-{name}.json"));
    std::fs::write(&file, &text)?;
    let file = file.to_string_lossy().into_owned();
    Ok(vec![OVER.to_owned(), file, hex(&Sha256::digest(&text))])
}

/// What the file holds, if that is still what was written.
fn unsealed(file: &Path, sum: &str) -> Done<Start> {
    let text = std::fs::read(file).map_err(|error| format!("{}: {error}", file.display()))?;
    if hex(&Sha256::digest(&text)) != sum {
        return Err("the command is another one than it was; nothing runs".to_owned());
    }
    serde_json::from_slice(&text).map_err(|error| error.to_string())
}

/// `terminal-run --over-ssh <file> <sum>` in the terminal, and `terminal-run <file> <sum>` at the other
/// end of `ssh`.
pub(super) fn main(args: &[String]) -> ExitCode {
    let ended = match args {
        [over, file, sum] if over == OVER => {
            let ended = asks(file, sum);
            let _ = std::fs::remove_file(file);
            ended
        }
        [file, sum] => unsealed(Path::new(file), sum).and_then(|start| runs(&start)),
        _ => Err("nothing to start".to_owned()),
    };
    match ended {
        Ok(code) => ExitCode::from(u8::try_from(code).unwrap_or(1)),
        Err(why) => {
            eprintln!("cdeck: {why}");
            ExitCode::FAILURE
        }
    }
}

/// A program of the system by its whole name, so that no other one takes its place.
fn of_the_system(path: &str) -> PathBuf {
    let root = std::env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into());
    Path::new(&root).join("System32").join(path)
}

/// As an argument that every shell which `ssh` may start there passes on as it is.
fn encoded(script: &str) -> String {
    let units = script.encode_utf16().flat_map(u16::to_le_bytes);
    STANDARD.encode(units.collect::<Vec<u8>>())
}

fn powershell(script: &str) -> [String; 4] {
    let quiet = ["-NoProfile", "-NonInteractive", "-EncodedCommand"].map(str::to_owned);
    let [profile, asks, command] = quiet;
    [profile, asks, command, encoded(script)]
}

/// The port that `SERVER` said, or why there is none to go to.
fn port_in(said: &str) -> Done<u16> {
    let why = match said.trim() {
        "none" => {
            "Windows' ssh server is not installed here. Add \"OpenSSH Server\" under Settings, System, Optional features."
        }
        "stopped" => {
            "Windows' ssh server does not run here. Start the service \"OpenSSH SSH Server\"."
        }
        "shared" => {
            "another program listens where Windows' ssh server does; it would be given your password"
        }
        said => {
            return said
                .parse()
                .map_err(|_| "Windows did not say where its ssh server listens".to_owned());
        }
    };
    Err(why.to_owned())
}

/// What `ssh` is told to reach this machine as `user`. Nothing of the person's own settings counts: a
/// program of theirs could have put a detour there.
fn to_here(port: u16, user: &str, ways: &str) -> Vec<String> {
    let options = [
        format!("PreferredAuthentications={ways}"),
        "StrictHostKeyChecking=no".to_owned(),
        "UserKnownHostsFile=NUL".to_owned(),
        "LogLevel=ERROR".to_owned(),
    ];
    let options = options
        .into_iter()
        .flat_map(|option| ["-o".to_owned(), option]);
    let begins = ["-F", "none", "-p", &port.to_string(), "-l", user].map(str::to_owned);
    begins.into_iter().chain(options).collect()
}

/// The script that the other end runs: this program `own` again, with the file and its sum.
fn there(own: &Path, file: &str, sum: &str) -> String {
    let own = own.to_string_lossy();
    let [own, file, sum] = [&*own, file, sum].map(|text| text.replace('\'', "''"));
    format!("& '{own}' terminal-run '{file}' '{sum}'; exit $LASTEXITCODE")
}

/// Said where a key opens this machine as an administrator.
const A_KEY_DOES: &str = "A key on this machine opens it without a password, so each program of yours can become administrator here. Take it out of administrators_authorized_keys.\n";

/// Whether the person's `ssh` comes in here without a password.
fn opens_by_key(ssh: &Path, port: u16, user: &str) -> bool {
    let mut by_key = Command::new(ssh);
    by_key.args(to_here(port, user, "publickey"));
    by_key.args(["-o", "BatchMode=yes", "127.0.0.1", "exit"]);
    run(&mut by_key, None, LOOKS).is_ok_and(|ran| ran.ok)
}

/// Go through the machine's own `ssh` server, which asks for the password in this terminal.
fn asks(file: &str, sum: &str) -> Done<i32> {
    let shell = of_the_system("WindowsPowerShell\\v1.0\\powershell.exe");
    let said = run(Command::new(&shell).args(powershell(SERVER)), None, LOOKS);
    let port = port_in(&said.map_err(|error| error.to_string())?.stdout)?;
    let user = std::env::var("USERNAME").map_err(|error| format!("USERNAME: {error}"))?;
    let ssh = of_the_system("OpenSSH\\ssh.exe");
    let by_key = opens_by_key(&ssh, port, &user).then_some(A_KEY_DOES);
    let warns = by_key.unwrap_or_default();
    eprintln!("{warns}This runs as an administrator. Windows wants the password of {user}.");
    let own = std::env::current_exe().map_err(|error| error.to_string())?;
    let status = Command::new(&ssh)
        .args(to_here(port, &user, "password,keyboard-interactive"))
        .args(["-tt", "127.0.0.1", "powershell.exe"])
        .args(powershell(&there(&own, file, sum)))
        .status();
    let status = status.map_err(|error| format!("{}: {error}", ssh.display()))?;
    Ok(group::code(status))
}

fn is_high(groups: &str) -> bool {
    LEVELS.iter().any(|level| groups.contains(level))
}

/// Whether this program has all rights, or why not.
fn has_the_rights() -> Done<()> {
    let mut who = Command::new(of_the_system("whoami.exe"));
    let groups = run(who.arg("/groups"), None, LOOKS).map_err(|error| error.to_string())?;
    let why = "this account is no administrator of this machine";
    let is_high = is_high(&groups.stdout);
    is_high.then_some(()).ok_or_else(|| why.to_owned())
}

/// Wait for `child`, which Ctrl-C is for.
async fn ended(mut child: tokio::process::Child) -> std::io::Result<ExitStatus> {
    let interrupts = tokio::signal::ctrl_c();
    tokio::pin!(interrupts);
    loop {
        tokio::select! {
            status = child.wait() => return status,
            _ = &mut interrupts => interrupts.set(tokio::signal::ctrl_c()),
        }
    }
}

/// Be the other end, which has the rights, and start what was written down.
fn runs(start: &Start) -> Done<i32> {
    has_the_rights()?;
    let run = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build();
    let status = run.and_then(|run| run.block_on(async { ended(start.begins()?).await }));
    status.map(group::code).map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_command_that_was_changed_on_the_way_does_not_run() {
        let start = Start {
            argv: vec!["bash".into(), "-c".into(), "echo 'a'".into()],
            folder: "/".into(),
            waits: true,
        };
        let told = sealed(&start).unwrap();
        let [_, file, sum] = &told[..] else {
            panic!("{told:?}")
        };
        let file = Path::new(file);
        assert_eq!(unsealed(file, sum).unwrap().argv, start.argv);
        std::fs::write(file, "{}").unwrap();
        assert!(unsealed(file, sum).is_err_and(|why| why.contains("another one")));
        std::fs::remove_file(file).unwrap();
        assert!(unsealed(file, sum).is_err());
    }

    #[test]
    fn the_password_goes_to_the_systems_own_server_alone() {
        assert_eq!(port_in("2222\r\n"), Ok(2222));
        for said in ["none", "stopped", "shared\r\n", "", "no such thing"] {
            assert!(port_in(said).is_err(), "{said}");
        }
        let line = to_here(22, "me", "password").join(" ");
        assert!(line.starts_with("-F none -p 22 -l me -o PreferredAuthentications=password "));
    }

    #[test]
    fn a_path_cannot_end_its_own_word() {
        let script = there(Path::new("C:\\it's\\cdeck.exe"), "a b", "12");
        assert_eq!(
            script,
            "& 'C:\\it''s\\cdeck.exe' terminal-run 'a b' '12'; exit $LASTEXITCODE"
        );
        assert_eq!(encoded("é"), "6QA=");
        assert!(is_high("x S-1-16-12288 y") && !is_high("x S-1-16-8192 y"));
    }
}
