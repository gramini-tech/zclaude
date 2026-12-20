//! Waiting for the browser to hand the authorization back: a `zcode://` redirect
//! captured by a temporary scheme handler on macOS, the URL pasted into the
//! terminal everywhere, whichever comes first, within the login timeout.

use std::io::Write as _;
use std::sync::mpsc;
use std::time::Duration;

use crate::model::cli::{self, CliError, exit};
use crate::model::env::Env;

use super::native;

/// What a receiver needs to know.
#[derive(Debug, Clone, Copy)]
pub struct Receive {
    pub timeout: Duration,
    /// Own the `zcode://` scheme for the login (macOS).
    pub allow_native: bool,
    /// Also accept the URL pasted into the terminal.
    pub allow_paste: bool,
    /// Do not open the browser; the URL was printed.
    pub no_browser: bool,
}

/// What came back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Received {
    pub text: String,
    pub from: &'static str,
}

/// Open a URL in the user's browser. A failure only means the user opens the printed URL by hand.
pub fn open_url(url: &str, env: &Env) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    let (program, args): (&str, Vec<&str>) = match env.pick("BROWSER") {
        Some(custom) => (custom, Vec::new()),
        None => ("/usr/bin/open", Vec::new()),
    };
    #[cfg(not(target_os = "macos"))]
    let (program, args): (&str, Vec<&str>) = match env.pick("BROWSER") {
        Some(custom) => (custom, Vec::new()),
        None if cfg!(windows) => ("cmd", vec!["/c", "start", ""]),
        None => ("xdg-open", Vec::new()),
    };
    let mut command = std::process::Command::new(program);
    command
        .args(&args)
        .arg(url)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    match command.status() {
        Ok(status) if status.success() => Ok(()),
        Ok(status) => Err(format!(
            "{program} exited with status {}",
            status.code().unwrap_or(1)
        )),
        Err(error) => Err(error.to_string()),
    }
}

/// The pasted URL (or bare code), read from the terminal.
fn prompt_for_callback() -> Option<String> {
    let mut stderr = std::io::stderr();
    let _ = write!(
        stderr,
        "Paste the zcode://... URL from the browser (or just the code): "
    );
    let _ = stderr.flush();
    let mut line = String::new();
    std::io::stdin()
        .read_line(&mut line)
        .ok()
        .filter(|n| *n > 0)
        .map(|_| line.trim().to_owned())
        .filter(|text| !text.is_empty())
}

/// Resolve with the first answer, or fail with why nothing came.
pub fn receive(options: Receive, url: &str, env: &Env) -> Result<Received, CliError> {
    let interactive = cli::interactive();
    let paste_available = options.allow_paste && interactive;
    let wanted = options.allow_native
        && cfg!(target_os = "macos")
        && !env.flag("ZCLAUDE_NO_NATIVE_CALLBACK");
    let native = if wanted {
        match native::Receiver::create("zcode", env) {
            Ok(receiver) => Some(receiver),
            Err(error) => {
                cli::warn(&format!(
                    "Automatic zcode:// capture is unavailable ({error})."
                ));
                if !paste_available {
                    return Err(CliError::internal(error));
                }
                cli::warn("You will need to paste the redirect URL instead.");
                None
            }
        }
    } else {
        None
    };
    if native.is_none() && !paste_available {
        return Err(CliError::usage(
            "No way to receive the authorization code: not running in an interactive terminal.",
        )
        .with_hint(
            "Sign in from a terminal, or pass the key in ZAI_API_KEY where there is none.",
        ));
    }
    if native.is_some() {
        cli::info(
            "Waiting for the browser to hand the authorization back (or paste the zcode:// URL below).",
        );
    } else {
        cli::info(
            "After approving, the browser will try to open a zcode:// URL. Copy that URL and paste it below.",
        );
    }
    if !options.no_browser
        && let Err(reason) = open_url(url, env)
    {
        cli::warn(&format!(
            "Could not open a browser automatically ({reason}). Open the URL above by hand."
        ));
    }

    let (send, receive) = mpsc::channel::<Received>();
    if let Some(receiver) = &native {
        let receiver = receiver.clone();
        let send = send.clone();
        std::thread::spawn(move || {
            while receiver.ready() {
                if let Some(text) = receiver.take() {
                    let _ = send.send(Received {
                        text,
                        from: "native",
                    });
                    return;
                }
                std::thread::sleep(Duration::from_millis(250));
            }
        });
    }
    if paste_available {
        let send = send.clone();
        std::thread::spawn(move || {
            if let Some(text) = prompt_for_callback() {
                let _ = send.send(Received {
                    text,
                    from: "paste",
                });
            }
        });
    }
    drop(send);
    let answer = receive.recv_timeout(options.timeout);
    if let Some(receiver) = native {
        receiver.dispose();
    }
    answer.map_err(|_| {
        CliError::new(
            exit::AUTH,
            format!(
                "Timed out after {}s waiting for the browser to finish signing in.",
                options.timeout.as_secs()
            ),
        )
        .with_hint(
            "Run `zclaude account login` again, or set ZCLAUDE_LOGIN_TIMEOUT to wait longer.",
        )
    })
}
