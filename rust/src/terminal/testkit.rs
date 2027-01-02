//! Terminals as the daemon opens them, held in the test itself: the first program in each is this test
//! program again, which then does what `cdeck terminal-run` does, with the `sudo` that the test names.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use super::given::Given;
use super::here::Page;
use super::holder::holds;
use super::kept::Spawn;
use crate::model::env::Env;
use crate::wire::made::{Keys, Typed, View, typed};

/// Answers as `sudo` does, and has no more rights than the test. Its password is `right`.
const SUDO: &str = r#"#!/bin/sh
here=$(dirname "$0")
case "$1" in
-n) test -e "$here/open" ;;
-S)
    read -r typed
    if [ "$typed" = right ]; then touch "$here/open"; exit 0; fi
    echo "Sorry, try again." >&2
    echo "sudo: 1 incorrect password attempt" >&2
    exit 1
    ;;
esac
"#;

/// A `sudo` of its own in the folder `dir`.
pub(crate) fn sudo_in(dir: &Path) -> PathBuf {
    use std::os::unix::fs::PermissionsExt as _;
    let at = dir.join("sudo");
    std::fs::write(&at, SUDO).unwrap();
    std::fs::set_permissions(&at, std::fs::Permissions::from_mode(0o755)).unwrap();
    at
}

/// The first program in a terminal, which unlocks with `sudo`.
pub(crate) fn first_with(sudo: &Path) -> Vec<OsString> {
    let of_test = [
        "--ignored",
        "--exact",
        "--nocapture",
        "terminal::within::tests::be_the_first_program",
    ];
    let program = std::env::current_exe().unwrap();
    let named = std::iter::once(program.into()).chain(of_test.map(OsString::from));
    named.chain([sudo.into()]).collect()
}

/// What starts a terminal for the daemon at `daemon`.
pub(crate) fn spawn_here(daemon: String, sudo: PathBuf) -> Box<Spawn> {
    Box::new(move |given| {
        let given = Given {
            daemon: daemon.clone(),
            ..given
        };
        let first = first_with(&sudo);
        let home = sudo.parent().unwrap().to_string_lossy().into_owned();
        Box::pin(async move {
            let env = Env::from_pairs([("SHELL", "/bin/sh"), ("HOME", &home)]);
            let held = holds(given, &env, first).await;
            held.map_err(std::io::Error::other)
        })
    })
}

/// Type `keys` into the terminal that `page` looks at. What it drew until it ended, and its code.
pub(crate) fn typed_into(mut page: Page, keys: &'static str) -> (String, i32) {
    let says = |is| page.typed.blocking_send(Typed { is: Some(is) }).unwrap();
    says(typed::Is::View(View {
        viewer: "me".to_owned(),
        ..View::default()
    }));
    says(typed::Is::Keys(Keys {
        at: 0,
        typed: keys.into(),
    }));
    let mut drawn = String::new();
    loop {
        let next = page.drawn.blocking_recv().unwrap();
        drawn.push_str(&String::from_utf8_lossy(&next.drawn));
        if let Some(code) = next.ended {
            return (drawn, code);
        }
    }
}
