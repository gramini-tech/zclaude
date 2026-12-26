//! The one way an address is opened in the person's browser.

use std::process::{Child, Command, Stdio};

/// Open an address: with `program` (`BROWSER`) where one is named, else the system's own opener.
/// The opener shares nothing with this terminal (a failing one must not print into the screen of
/// a program under the host, and a text browser must not take the keyboard) and is not waited for;
/// its child tells a caller that cares whether it worked.
///
/// # Errors
///
/// The opener could not be started: the person opens the printed address by hand.
pub fn open(url: &str, program: Option<&str>) -> std::io::Result<Child> {
    let (program, args): (&str, &[&str]) = match program {
        Some(named) => (named, &[]),
        None if cfg!(target_os = "macos") => ("/usr/bin/open", &[]),
        // `cmd /C start` would cut the address at its first `&`.
        None if cfg!(windows) => ("rundll32", &["url.dll,FileProtocolHandler"]),
        None => ("xdg-open", &[]),
    };
    Command::new(program)
        .args(args)
        .arg(url)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
}

/// [`open`] for a caller that shows the address as well: whatever comes of it is let go.
pub fn show(url: &str, program: Option<&str>) {
    if let Ok(mut child) = open(url, program) {
        std::thread::spawn(move || child.wait());
    }
}
