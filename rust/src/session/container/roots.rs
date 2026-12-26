//! The certificates by which a box knows the web's servers. A small image has none, and then
//! nothing in it can open an `https` address: it is lent the machine's own. One that has its own
//! keeps them.

use std::path::{Path, PathBuf};

use crate::model::env::Env;
use crate::model::store;

/// Where the machine's are in every box.
pub const INSIDE: &str = "/usr/local/share/cdeck/certificates.pem";
/// The command that a box starts everything with.
pub const VERB: &str = "inside";
/// Named by the person, or read by what they start: these are then used, whatever is in them.
#[cfg(any(unix, test))]
const NAMED: [&str; 2] = ["SSL_CERT_FILE", "SSL_CERT_DIR"];
/// Where systems keep them in one file.
const PLACES: [&str; 5] = [
    "/etc/ssl/certs/ca-certificates.crt",
    "/etc/pki/ca-trust/extracted/pem/tls-ca-bundle.pem",
    "/etc/pki/tls/certs/ca-bundle.crt",
    "/etc/ssl/ca-bundle.pem",
    "/etc/ssl/cert.pem",
];

/// A copy of this machine's in `own`: podman's virtual machine does not see where a Mac has them.
pub fn of_the_machine(env: &Env, own: &Path) -> Option<PathBuf> {
    let named = env.get("SSL_CERT_FILE").filter(|at| !at.is_empty());
    let bytes = named
        .into_iter()
        .chain(PLACES)
        .find_map(|at| std::fs::read(at).ok().filter(|bytes| !bytes.is_empty()))?;
    let at = own.join("certificates.pem");
    if std::fs::read(&at).ok().as_ref() != Some(&bytes) {
        let text = String::from_utf8_lossy(&bytes);
        if let Err(error) = store::write_text_atomic(&at, &text, 0o600) {
            tracing::warn!(%error, "the box gets no certificates");
            return None;
        }
    }
    Some(at)
}

/// Whether what is started here needs the ones that were lent.
#[cfg(any(unix, test))]
fn is_without(env: &Env, lent: &Path, finds_its_own: &dyn Fn() -> bool) -> bool {
    let is_named = NAMED
        .iter()
        .any(|name| env.get(name).is_some_and(|value| !value.is_empty()));
    !is_named && lent.is_file() && !finds_its_own()
}

/// Be the command given, in a box: with the machine's certificates where the image has none.
#[cfg(unix)]
pub fn main(args: &[std::ffi::OsString]) -> std::process::ExitCode {
    use std::os::unix::process::CommandExt as _;
    let Some((program, args)) = args.split_first() else {
        return std::process::ExitCode::FAILURE;
    };
    let mut command = std::process::Command::new(program);
    command.args(args);
    let finds = || reqwest::Client::builder().build().is_ok();
    if is_without(&Env::process(), Path::new(INSIDE), &finds) {
        command.env("SSL_CERT_FILE", INSIDE);
    }
    let error = command.exec();
    crate::model::cli::error(&format!("{}: {error}", program.display()));
    std::process::ExitCode::from(127)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_box_is_lent_the_machines_certificates_as_they_are_now() {
        let dir = tempfile::tempdir().unwrap();
        let theirs = dir.path().join("company.pem");
        let env = Env::from_pairs([("SSL_CERT_FILE", theirs.to_str().unwrap())]);
        for text in ["one", "two"] {
            std::fs::write(&theirs, text).unwrap();
            let lent = of_the_machine(&env, &dir.path().join("own")).unwrap();
            assert_eq!(std::fs::read_to_string(lent).unwrap(), text);
        }
    }

    #[test]
    fn only_an_image_that_has_none_takes_the_lent_ones() {
        let dir = tempfile::tempdir().unwrap();
        let lent = dir.path().join("certificates.pem");
        let bare = Env::from_pairs([("HOME", "/home/x")]);
        assert!(!is_without(&bare, &lent, &|| false), "none were lent");
        std::fs::write(&lent, "x").unwrap();
        assert!(is_without(&bare, &lent, &|| false));
        assert!(!is_without(&bare, &lent, &|| true), "it has its own");
        for name in NAMED {
            let named = Env::from_pairs([(name, "/its/own")]);
            assert!(!is_without(&named, &lent, &|| false), "{name}");
        }
    }
}
