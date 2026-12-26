//! Moving a machine from the old name to the new one, and back.
//!
//! The folder moves by one rename, and the old path stays as a link to it. Claude Code finds a
//! profile's login by the text of its folder's path, and every profile's record holds that
//! text, so through the link nobody signs in again and a session that is open goes on writing
//! where it always did. Nothing is copied: a login that exists twice is refreshed twice, and
//! the second refresh ends both.
//!
//! Windows renames no folder in which a file is open, and an open session and this program's own
//! log are such files. There the folder keeps its place and the new path is the link.
//!
//! Each step looks at what is there and does what is left, so an interrupted move is finished
//! by running `self install` again.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::Value;

use crate::accounts::{shadow, store as keys};
use crate::admin::editor::Editors;
use crate::model::credentials::credential_account;
use crate::model::env::Env;
use crate::model::jsonc;
use crate::model::keychain::{self, Keychain};
use crate::model::paths::Home;
use crate::model::registry::{Profile, Registry};
use crate::model::spelling::real;
use crate::model::store;
use crate::providers::ProviderId;
use crate::service::defs::{self, Def, Schedule};
use crate::service::manager::Run;
use crate::service::names::Place;
use crate::service::system::Parts;

/// What one of the two names is called in each place a machine holds it.
struct Name {
    word: &'static str,
    variables: &'static str,
    extension: &'static str,
    services: [&'static Def; 3],
    renewal: &'static Schedule,
    /// Ends of the lines this version adds to shell profiles.
    shell_marks: [&'static str; 2],
    /// The start of the comment that marks our subagent file.
    agent_mark: &'static str,
}

const OLD_ROUTER: Def = Def {
    label: "com.zclaude.router",
    unit: "zclaude-router.service",
    ..defs::ROUTER
};
const OLD_SYNC: Def = Def {
    label: "com.zclaude.sync",
    unit: "zclaude-sync.service",
    ..defs::SYNC
};
const OLD_KEYS: Def = Def {
    label: "com.zclaude.keys",
    unit: "zclaude-keys.service",
    ..defs::KEYS
};

const OLD: Name = Name {
    word: "zclaude",
    variables: "ZCLAUDE_",
    extension: "gramini-labs.zclaude",
    services: [&OLD_ROUTER, &OLD_SYNC, &OLD_KEYS],
    renewal: &Schedule {
        label: "com.zclaude.renew",
        timer: "zclaude-renew.timer",
        service: "zclaude-renew.service",
        marker: "# zclaude renew",
    },
    shell_marks: [
        "# zclaude: claude follows `zclaude use`",
        "# added by the zclaude installer",
    ],
    agent_mark: "<!-- zclaude: written by ",
};

const NEW: Name = Name {
    word: "cdeck",
    variables: "CDECK_",
    extension: crate::admin::editor::EXTENSION_ID,
    services: defs::SERVICES,
    renewal: &defs::RENEW,
    shell_marks: [
        crate::launch::shims::RC_MARKER,
        crate::admin::install::PATH_MARK,
    ],
    agent_mark: "<!-- cdeck: written by ",
};

/// There while secrets are still to be moved: a session over SSH cannot open the Keychain, so
/// the daemon finishes the job from the desktop session ([`finish_secrets`]).
const SECRETS_LEFT: &str = "secrets-to-move";

/// The accounts that 0.7.0 cannot read and would drop when it next writes `profiles.json`. They
/// wait here for the move back.
const ASIDE: &str = "profiles-aside.json";

/// What a move needs from the machine; a test gives its own.
pub struct Machine<'a, K: Keychain> {
    pub env: &'a Env,
    pub run: &'a dyn Run,
    pub keychain: &'a K,
    pub editors: &'a dyn Editors,
}

/// What was there under the other name, so the caller puts the same back under this one.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Moved {
    pub services: Vec<&'static str>,
    pub renewal: bool,
    pub shims: bool,
    pub extension: bool,
    /// Where the folder was; `None` when an earlier move is being finished.
    pub folder: Option<PathBuf>,
    pub mcp: usize,
    pub secrets: usize,
    /// What could not be done, each with what to do about it.
    pub left: Vec<String>,
}

/// Said after a move; nothing where an earlier one had left nothing to do.
#[must_use]
pub fn moved_line(moved: &Moved) -> Option<String> {
    let secrets = moved.secrets;
    if moved.folder.is_some() {
        let with = match secrets {
            0 => "folder and services".to_owned(),
            _ => format!("folder, services and {secrets} secrets"),
        };
        return Some(format!(
            "Moved zclaude's {with} to cdeck. ~/.zclaude and ~/.cdeck are one folder now, so nobody signs in again and open sessions go on."
        ));
    }
    (secrets > 0).then(|| format!("Moved the {secrets} secrets that were left of zclaude's."))
}

/// Said after going back.
pub const RESTORED: &str = "The folder, settings and secrets are zclaude's again; no service runs.";
pub const AFTER_RESTORE: &str = "Put the 0.7.0 binary at ~/.zclaude/bin/zclaude, then run its `self install`, `setup shims`, `setup services` and `setup renewal`.";

fn user_home(env: &Env) -> Option<PathBuf> {
    env.pick("HOME")
        .or_else(|| env.pick("USERPROFILE"))
        .map(PathBuf::from)
        .or_else(crate::model::paths::real_home)
}

/// The folder of the old version beside `home`, whether or not it exists; `None` when `home`
/// was placed by hand (`CDECK_HOME`), where the folder has no name of ours to change.
fn sibling(home: &Home) -> Option<PathBuf> {
    (home.root().file_name()? == ".cdeck").then(|| home.root().with_file_name(".zclaude"))
}

/// A folder of its own: there, and not the link a move leaves.
fn is_real_dir(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|m| m.is_dir())
}

/// Whether this machine still holds something of the old version to move to `home`.
#[must_use]
pub fn pending(home: &Home) -> bool {
    to_move(home).is_some()
        || home.root().join("bin").join(binary(&OLD)).exists()
        || home.root().join(SECRETS_LEFT).exists()
        || super::node::has_shims(home)
}

/// The old version's folder where it is still a place of its own.
fn to_move(home: &Home) -> Option<PathBuf> {
    sibling(home).filter(|old| is_real_dir(old) && !same_place(old, home.root()))
}

/// Whether both paths lead to one folder: one is the link to the other.
fn same_place(a: &Path, b: &Path) -> bool {
    matches!((real(a), real(b)), (Ok(a), Ok(b)) if a == b)
}

fn binary(name: &Name) -> String {
    if cfg!(windows) {
        format!("{}.exe", name.word)
    } else {
        name.word.to_owned()
    }
}

/// Move everything of the old version to the new name. The services end first, so nothing
/// writes in the folder while it moves and one process at a time refreshes a login.
///
/// # Errors
///
/// The folder could not be moved. Everything else that fails is listed in [`Moved::left`].
pub fn adopt<K: Keychain>(home: &Home, machine: &Machine<'_, K>) -> io::Result<Moved> {
    let old = to_move(home);
    let old_home = old.as_deref().map_or_else(|| home.clone(), Home::at);
    let mut moved = Moved::default();
    end_services(&OLD, home, &old_home, machine, &mut moved);
    let _ = crate::service::system::stop_daemon(&old_home);
    if let Some(old) = &old {
        move_folder(old, home.root())?;
    }
    moved.folder = old;
    fs::write(home.root().join(SECRETS_LEFT), "")?;
    rename_settings(home, &OLD, &NEW)?;
    let bin = home.root().join("bin");
    moved.shims = bin.join("claude").exists()
        || bin.join("claude.exe").exists()
        || super::node::has_shims(home);
    super::node::remove_shims(home);
    clear_traces(&OLD, home, machine, &mut moved);
    put_back(home)?;
    let secrets = move_secrets(home, machine.env, machine.keychain, &OLD, &NEW);
    settle_secrets(home, machine.keychain.is_there(machine.env), &secrets);
    moved.secrets = secrets.moved;
    moved
        .left
        .extend(secrets.what_is_left("The daemon moves the secrets when it starts."));
    Ok(moved)
}

/// Give the machine back to the old version: the folder at its old path, its names in the
/// settings and the secure store. The old binary then sets up its own services.
///
/// # Errors
///
/// The folder could not be moved.
pub fn restore<K: Keychain>(home: &Home, machine: &Machine<'_, K>) -> io::Result<Moved> {
    let mut moved = Moved::default();
    end_services(&NEW, home, home, machine, &mut moved);
    let _ = crate::service::system::stop_daemon(home);
    let secrets = move_secrets(home, machine.env, machine.keychain, &NEW, &OLD);
    moved.secrets = secrets.moved;
    moved.left.extend(
        secrets.what_is_left(
            "The secrets keep cdeck's names: move back in the machine's own terminal.",
        ),
    );
    rename_settings(home, &NEW, &OLD)?;
    clear_traces(&NEW, home, machine, &mut moved);
    let _ = fs::remove_file(home.root().join(SECRETS_LEFT));
    moved.left.extend(set_aside(home)?);
    if let Some(old) = sibling(home).filter(|_| home.root().is_dir()) {
        return_folder(home.root(), &old)?;
    }
    Ok(moved)
}

/// The folder under its old path alone.
fn return_folder(new: &Path, old: &Path) -> io::Result<()> {
    if !is_real_dir(new) {
        return remove_link(new);
    }
    if is_real_dir(old) {
        return Err(io::Error::other(format!(
            "{} is a folder of its own, not the link to {}; move it away first",
            old.display(),
            new.display()
        )));
    }
    remove_link(old)?;
    fs::rename(new, old)
}

/// Remove the folder and the link that leads to it.
///
/// # Errors
///
/// Something in the folder could not be removed.
pub fn remove_folder(home: &Home) -> io::Result<()> {
    let root = home.root();
    let Some(old) = sibling(home).filter(|old| same_place(old, root)) else {
        return fs::remove_dir_all(root);
    };
    let (real, link) = if is_real_dir(root) {
        (root, old.as_path())
    } else {
        (old.as_path(), root)
    };
    fs::remove_dir_all(real)?;
    remove_link(link)
}

/// What a program in the desktop session does before it reads a secret of cdeck's: move those
/// that a move over SSH could not reach. Whether all are moved. The services start at the same
/// moment and each would take a secret still on its way for a missing one, so the note is locked
/// and the second to come waits for the first.
pub fn finish_secrets(home: &Home, env: &Env, keychain: &impl Keychain) -> bool {
    let note = home.root().join(SECRETS_LEFT);
    let Ok(turn) = fs::File::open(&note) else {
        return true;
    };
    if let Err(error) = turn.lock() {
        tracing::warn!(%error, "no lock on the note about secrets; going on without");
    }
    if !note.exists() {
        return true;
    }
    let done = move_secrets(home, env, keychain, &OLD, &NEW);
    for what in &done.left {
        tracing::warn!(what, "a secret is still under the old name");
    }
    if done.shut_out {
        tracing::warn!("the secure store is shut: secrets are still under the old name");
    }
    settle_secrets(home, keychain.is_there(env), &done);
    done.is_all()
}

/// Return once [`finish_secrets`] has moved all, asking again after each `pause`: a Keychain that
/// is locked now is opened when the person signs in.
pub fn await_secrets(home: &Home, env: &Env, keychain: &impl Keychain, pause: Duration) {
    while !finish_secrets(home, env, keychain) {
        std::thread::sleep(pause);
    }
}

/// Drop the note that secrets are left once none is.
fn settle_secrets(home: &Home, has_store: bool, done: &Secrets) {
    if done.is_all() && has_store {
        let _ = fs::remove_file(home.root().join(SECRETS_LEFT));
    }
}

/// Whether 0.7.0 reads the account: it has none of the provider table, and one way in for each
/// provider.
fn is_known_to_the_old(profile: &Profile) -> bool {
    profile.auth.is_none() && !matches!(profile.provider, ProviderId::Keyed(_))
}

/// Take the accounts that the old version would drop out of its sight, and say which.
fn set_aside(home: &Home) -> io::Result<Option<String>> {
    let (mut registry, _) = Registry::read(&home.registry(), Path::new("/"));
    let all = std::mem::take(&mut registry.profiles);
    let (known, aside): (Vec<_>, Vec<_>) = all.into_iter().partition(is_known_to_the_old);
    if aside.is_empty() {
        return Ok(None);
    }
    let aside = Registry { profiles: aside };
    aside.write(&home.root().join(ASIDE))?;
    Registry { profiles: known }.write(&home.registry())?;
    Ok(Some(format!(
        "zclaude 0.7.0 has no use for {}: kept, and there again when you move back to cdeck.",
        aside.names().join(", ")
    )))
}

/// The accounts set aside, among the others again. A name taken since then keeps its new meaning.
fn put_back(home: &Home) -> io::Result<()> {
    let file = home.root().join(ASIDE);
    if !file.is_file() {
        return Ok(());
    }
    let (aside, _) = Registry::read(&file, Path::new("/"));
    let (mut registry, _) = Registry::read(&home.registry(), Path::new("/"));
    for profile in aside.profiles {
        if registry.get(&profile.name).is_none() {
            registry.profiles.push(profile);
        }
    }
    registry.write(&home.registry())?;
    fs::remove_file(file)
}

fn end_services<K: Keychain>(
    name: &Name,
    home: &Home,
    at: &Home,
    machine: &Machine<'_, K>,
    moved: &mut Moved,
) {
    // The account's own home has bare names under either version; any other carries the hash of
    // the path the services were installed from.
    let own = Place::from_env(home, machine.env).scope().is_empty();
    let parts = Parts::new(if own { home } else { at }, machine.env);
    let manager = parts.manager(machine.run);
    for def in name.services {
        if manager.uninstall(def) {
            moved.services.push(def.name);
        }
        if manager.installed(def) {
            moved
                .left
                .push(format!("the service {} is still installed", def.label));
        }
    }
    moved.renewal = !manager.remove_schedule(name.renewal).is_empty();
}

/// The link alone where the system keeps a folder in use from being renamed; elsewhere one rename,
/// then the link. What a running process puts at the old path between the two is folded into the
/// new folder.
fn move_folder(old: &Path, new: &Path) -> io::Result<()> {
    if is_real_dir(new) {
        if Home::at(new).registry().is_file() && Home::at(old).registry().is_file() {
            return Err(io::Error::other(format!(
                "{} and {} both hold profiles; move one of them away, then run this again",
                old.display(),
                new.display()
            )));
        }
        // The installer has put the new binary there already; it joins the old folder's.
        fold(new, old)?;
    }
    if cfg!(windows) {
        return link(old, new);
    }
    fs::rename(old, new)?;
    for _ in 0..20 {
        match link(new, old) {
            Ok(()) => return Ok(()),
            Err(_) if is_real_dir(old) => fold(old, new)?,
            Err(error) => {
                fs::rename(new, old)?;
                return Err(io::Error::other(format!(
                    "no link could be made at {}, so the folder was put back: {error}",
                    old.display()
                )));
            }
        }
    }
    Err(io::Error::other(format!(
        "a program keeps making {}; end the sessions started before this update and run it again",
        old.display()
    )))
}

/// Move what `from` holds into `into` and remove `from`. Where both hold a file, `into`'s stays.
fn fold(from: &Path, into: &Path) -> io::Result<()> {
    fs::create_dir_all(into)?;
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        let target = into.join(entry.file_name());
        if is_real_dir(&entry.path()) && is_real_dir(&target) {
            fold(&entry.path(), &target)?;
        } else if fs::symlink_metadata(&target).is_err() {
            fs::rename(entry.path(), &target)?;
        } else if is_real_dir(&entry.path()) {
            fs::remove_dir_all(entry.path())?;
        } else {
            fs::remove_file(entry.path())?;
        }
    }
    fs::remove_dir(from)
}

#[cfg(unix)]
fn link(to: &Path, at: &Path) -> io::Result<()> {
    std::os::unix::fs::symlink(to, at)
}

/// A junction, which needs no privilege as a symbolic link does.
#[cfg(windows)]
fn link(to: &Path, at: &Path) -> io::Result<()> {
    let ran = crate::model::proc::run(
        std::process::Command::new("cmd")
            .args(["/D", "/C", "mklink", "/J"])
            .arg(at)
            .arg(to),
        None,
        std::time::Duration::from_secs(10),
    )?;
    if ran.ok {
        Ok(())
    } else {
        Err(io::Error::other(ran.text()))
    }
}

fn remove_link(at: &Path) -> io::Result<()> {
    if fs::symlink_metadata(at).is_err() {
        return Ok(());
    }
    crate::accounts::fsx::unlink(at)
}

/// The variables' prefix, in the two files that hold variables.
fn rename_settings(home: &Home, from: &Name, to: &Name) -> io::Result<()> {
    for file in ["settings", "launch.env"] {
        let path = home.root().join(file);
        let Ok(text) = fs::read_to_string(&path) else {
            continue;
        };
        let renamed = text.replace(from.variables, to.variables);
        if renamed != text {
            store::write_text_atomic(&path, &renamed, 0o600)?;
        }
    }
    Ok(())
}

/// What the version called `name` left outside its folder: the binary's link, lines in shell
/// profiles, the editor extension and the MCP entry in each profile.
fn clear_traces<K: Keychain>(
    name: &Name,
    home: &Home,
    machine: &Machine<'_, K>,
    moved: &mut Moved,
) {
    let _ = fs::remove_file(home.root().join("bin").join(binary(name)));
    if let Some(user) = user_home(machine.env) {
        for dir in [".local/bin", "bin"] {
            let at = user.join(dir).join(binary(name));
            // `app` held the program when it was written in Node.
            let ours = fs::read_link(&at).is_ok_and(|to| {
                ["bin", "app"]
                    .iter()
                    .any(|dir| to.ends_with(Path::new(dir).join(binary(name))))
            });
            if ours {
                let _ = fs::remove_file(at);
            }
        }
        for file in [".zshrc", ".bashrc", ".bash_profile", ".profile"] {
            let path = user.join(file);
            if let Err(error) = drop_lines(&path, &name.shell_marks) {
                moved.left.push(format!(
                    "{}: {error}; take the line that ends in `{}` out by hand",
                    path.display(),
                    name.shell_marks[0]
                ));
            }
        }
    }
    moved.mcp = profile_dirs(home)
        .iter()
        .filter(|dir| drop_mcp(dir, name))
        .count();
    moved.extension = machine
        .editors
        .uninstall(name.extension)
        .get("editors")
        .and_then(Value::as_array)
        .is_some_and(|rows| {
            rows.iter()
                .any(|r| r.get("removed") == Some(&Value::Bool(true)))
        });
}

/// Take the lines ending in one of `marks` out of a shell profile, which may be a link into the
/// person's own dotfiles: it is written in place.
fn drop_lines(path: &Path, marks: &[&str]) -> io::Result<()> {
    let Ok(text) = fs::read_to_string(path) else {
        return Ok(());
    };
    let kept: Vec<&str> = text
        .split('\n')
        .filter(|line| !marks.iter().any(|mark| line.trim_end().ends_with(mark)))
        .collect();
    let kept = kept.join("\n");
    if kept == text {
        return Ok(());
    }
    fs::write(path, kept)
}

/// Every profile's Claude Code folder, as its record spells it.
fn profile_dirs(home: &Home) -> Vec<String> {
    let (registry, _) = Registry::read(&home.registry(), Path::new("/"));
    registry
        .profiles
        .iter()
        .filter_map(|p| p.dir().map(str::to_owned))
        .collect()
}

/// Take our MCP server and its subagent out of one profile; whether the server was there.
fn drop_mcp(dir: &str, name: &Name) -> bool {
    let dir = Path::new(dir);
    let agent = dir.join("agents").join(crate::mcp::register::AGENT_FILE);
    if fs::read_to_string(&agent).is_ok_and(|text| text.contains(name.agent_mark)) {
        let _ = fs::remove_file(agent);
    }
    let path = dir.join(".claude.json");
    let Ok(before) = fs::read_to_string(&path) else {
        return false;
    };
    let ours = jsonc::parse(&before)
        .and_then(|v| v.pointer(&format!("/mcpServers/{}", name.word)).cloned())
        .is_some_and(|entry| crate::mcp::register::is_our_entry(&entry));
    if !ours {
        return false;
    }
    let (text, _) = jsonc::edit_path(&before, &["mcpServers", name.word], None);
    store::write_text_atomic(&path, &text, 0o600).is_ok()
}

#[derive(Default)]
struct Secrets {
    moved: usize,
    left: Vec<String>,
    /// The store let this process read nothing: one fact, however many items there are.
    shut_out: bool,
}

impl Secrets {
    fn is_all(&self) -> bool {
        self.left.is_empty() && !self.shut_out
    }

    /// What stayed, for the person, with what happens or is to do about a store that is shut.
    fn what_is_left(self, if_shut_out: &str) -> Vec<String> {
        let shut_out = self.shut_out.then(|| {
            format!("The secure store is closed to this session (it came over SSH, or the store is locked). {if_shut_out}")
        });
        self.left.into_iter().chain(shut_out).collect()
    }
}

/// Every item of ours the secure store can hold, as what follows the name in its service and
/// its account: a key per profile folder, a shadow per profile, and sync's three.
fn items(home: &Home, env: &Env) -> Vec<(String, String)> {
    let account = credential_account(env);
    let (registry, _) = Registry::read(&home.registry(), Path::new("/"));
    let mut roots: Vec<PathBuf> = registry
        .profiles
        .iter()
        .map(|p| keys::key_home(home, &registry, &p.name).0)
        .collect();
    // A folder whose profile is no longer in the registry may still have its key.
    roots.extend(
        fs::read_dir(home.root().join("profiles"))
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path()),
    );
    let mut out: Vec<(String, String)> = roots
        .iter()
        .map(|root| (String::new(), keys::key_account(root)))
        .collect();
    out.extend(
        registry
            .profiles
            .iter()
            .filter_map(Profile::dir)
            .map(|d| (format!("-shadow-{}", shadow::tag(d)), account.clone())),
    );
    out.extend(["google", "vault", "device"].map(|s| (format!("-sync-{s}"), account.clone())));
    out.sort();
    out.dedup();
    out
}

/// Move each item: written under the new name and read back, then removed under the old. An
/// item already there under the new name is newer and stays.
fn move_secrets(
    home: &Home,
    env: &Env,
    keychain: &impl Keychain,
    from: &Name,
    to: &Name,
) -> Secrets {
    let mut done = Secrets::default();
    if !keychain.is_there(env) {
        return done;
    }
    for (suffix, account) in items(home, env) {
        let old = format!("{}{suffix}", from.word);
        let new = format!("{}{suffix}", to.word);
        match move_secret(keychain, &old, &new, &account) {
            Ok(true) => done.moved += 1,
            Ok(false) => {}
            Err(keychain::KeychainError::ShutOut(_)) => done.shut_out = true,
            Err(error) => done.left.push(format!("{old} ({account}): {error}")),
        }
    }
    done
}

fn move_secret(
    keychain: &impl Keychain,
    old: &str,
    new: &str,
    account: &str,
) -> Result<bool, keychain::KeychainError> {
    let Some(secret) = keychain.read(old, account)? else {
        return Ok(false);
    };
    if keychain.read(new, account)?.is_none() {
        keychain.write(new, account, &secret)?;
        let back = keychain.read(new, account)?.unwrap_or_default();
        if !keychain::same_secret(back.as_bytes(), secret.as_bytes()) {
            return Err(keychain::KeychainError::Failed(
                "it did not read back as written; the old one is kept".to_owned(),
            ));
        }
    }
    keychain.remove(old, account)?;
    Ok(true)
}

#[cfg(test)]
#[cfg(unix)]
#[path = "adopt_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "folder_tests.rs"]
mod folder_tests;
