//! Where cdeck keeps things, spelled exactly as the Node version spells them
//! (src/config.js:80-85, src/profiles/paths.js), because both read and write
//! the same files and Keychain items while machines move from one to the other.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};
use unicode_normalization::UnicodeNormalization;

use crate::model::env::Env;

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum PathError {
    #[error("a config directory path is required")]
    EmptyDir,
    #[error("a profile name is required")]
    EmptyName,
    #[error("profile names are at most {MAX_NAME_LENGTH} characters")]
    TooLong,
    #[error("\"{0}\" contains characters that cannot be used in a profile name")]
    BadCharacters(String),
    #[error(
        "\"{0}\" is not a valid profile name (start with a letter or digit, then letters, digits, dots, dashes or underscores)"
    )]
    BadName(String),
    #[error("\"{0}\" is reserved")]
    Reserved(String),
    #[error("a profile named \"{0}\" already exists")]
    Taken(String),
    #[error("\"{0}\" is not a usable profile name: names may not contain path separators")]
    Separator(String),
    #[error("no home directory: set HOME or CDECK_HOME")]
    NoHome,
}

/// cdeck's home: `CDECK_HOME` as given, else `<home>/.cdeck`, the home being
/// `HOME`, then `USERPROFILE`, then the operating system's idea of it.
pub fn cdeck_home(env: &Env) -> Result<PathBuf, PathError> {
    if let Some(configured) = env.pick("CDECK_HOME") {
        return Ok(PathBuf::from(configured));
    }
    let home = env
        .pick("HOME")
        .or_else(|| env.pick("USERPROFILE"))
        .map(PathBuf::from)
        .or_else(real_home)
        .ok_or(PathError::NoHome)?;
    Ok(home.join(".cdeck"))
}

pub const MAX_NAME_LENGTH: usize = 64;

/// Claude Code's own subcommands: `cdeck <word>` must not shadow them.
pub const CLAUDE_COMMANDS: &[&str] = &[
    "agents",
    "attach",
    "auth",
    "auto-mode",
    "config",
    "doctor",
    "fix",
    "gateway",
    "import",
    "install",
    "logs",
    "mcp",
    "migrate-installer",
    "plugin",
    "plugins",
    "project",
    "respawn",
    "resume",
    "review",
    "rm",
    "serve",
    "sessions",
    "setup-token",
    "stop",
    "ultrareview",
    "update",
    "upgrade",
    "worktree",
];

/// cdeck's own commands, which take the word in front of everything else.
pub const OWN_COMMANDS: &[&str] = &[
    "use", "pin", "account", "usage", "sessions", "router", "setup", "self", "help", "exec", "off",
    "on", "mode", "open", "run", "attach", "move", "box", "house", "remember", "rules", "stats",
    "acp", "machines", "slop", "fleet",
];

/// The built-ins and keywords that are never profile names, before the two command lists.
const KEYWORDS: &[&str] = &[
    "claude", "auto", "default", "none", "all", "host", "keep", "session",
];

#[must_use]
pub fn is_reserved(name: &str) -> bool {
    KEYWORDS
        .iter()
        .chain(OWN_COMMANDS)
        .chain(CLAUDE_COMMANDS)
        .any(|reserved| *reserved == name)
}

/// A profile name checked and in the form used on disk (paths.js:93-119).
pub fn validate_profile_name<'a>(
    raw: &str,
    taken: impl IntoIterator<Item = &'a str>,
) -> Result<String, PathError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(PathError::EmptyName);
    }
    let name = trimmed.to_lowercase();
    // Node counts UTF-16 units; past the next check every character is ASCII, so
    // a count of chars agrees with it wherever the answer matters.
    if name.chars().count() > MAX_NAME_LENGTH {
        return Err(PathError::TooLong);
    }
    if name.nfc().collect::<String>() != name || !name.bytes().all(|b| (b' '..=b'~').contains(&b)) {
        return Err(PathError::BadCharacters(trimmed.to_owned()));
    }
    let mut chars = name.chars();
    let first_ok = chars.next().is_some_and(|c| c.is_ascii_alphanumeric());
    if !first_ok || !chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-')) {
        return Err(PathError::BadName(trimmed.to_owned()));
    }
    if is_reserved(&name) {
        return Err(PathError::Reserved(name));
    }
    if let Some(existing) = taken
        .into_iter()
        .find(|existing| existing.to_lowercase() == name)
    {
        return Err(PathError::Taken(existing.to_owned()));
    }
    Ok(name)
}

/// Absolute, lexically normalised, Unicode NFC, no trailing separator (paths.js:126-132).
/// The account's home directory from the system, when the environment names none. The one
/// fallback for every path under the user's home (cdeck's own, an editor's settings, the
/// shell rc). In a test build it panics: a test that reaches it would read or write the real
/// home (21 Dec 2026: the shell rc and both editors' wrapper settings on the owner's machine were
/// rewritten at 10:20:53 by a run with a scratch cdeck home).
///
/// # Panics
///
/// In a test build, always: a test must name its home.
#[must_use]
#[allow(clippy::panic)] // test builds only: the guard that keeps tests off the real home
pub fn real_home() -> Option<PathBuf> {
    #[cfg(test)]
    panic!("a test reached the real home directory: give it HOME");
    #[cfg(not(test))]
    std::env::home_dir()
}

/// Pure string work: the filesystem is never consulted, so links are not followed.
pub fn canonical_config_dir(raw: &str, cwd: &Path) -> Result<String, PathError> {
    if raw.trim().is_empty() {
        return Err(PathError::EmptyDir);
    }
    let joined = if Path::new(raw).is_absolute() {
        raw.to_owned()
    } else {
        format!("{}/{raw}", cwd.display())
    };
    // Windows: separators are `/` here, and a verbatim prefix (`\\?\`, what canonicalising
    // gives) is not part of the name.
    let joined = if cfg!(windows) {
        let slashed = joined.replace('\\', "/");
        slashed
            .strip_prefix("//?/")
            .map_or(slashed.clone(), str::to_owned)
    } else {
        joined
    };
    let mut out = normalize_posix(&joined).nfc().collect::<String>();
    while out.len() > 1 && out.ends_with('/') {
        out.pop();
    }
    if cfg!(windows) && out.len() == 2 && out.ends_with(':') {
        // Without it, a drive means the folder that was last open on it.
        out.push('/');
    }
    Ok(out)
}

/// Node's `path.posix.normalize` for an absolute path: `.` and empty segments
/// go, `..` removes the segment before it and stops at the root.
fn normalize_posix(path: &str) -> String {
    // A Windows drive (`C:`) is the root: `C:/Users/u`, not `/C:/Users/u`.
    let (drive, path) = match path.trim_start_matches('/').split_at_checked(2) {
        Some((drive, rest))
            if cfg!(windows)
                && drive.ends_with(':')
                && drive.starts_with(|c: char| c.is_ascii_alphabetic()) =>
        {
            (drive, rest)
        }
        _ => ("", path),
    };
    let mut parts: Vec<&str> = Vec::new();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            other => parts.push(other),
        }
    }
    format!("{drive}/{}", parts.join("/"))
}

/// The Keychain service Claude Code keeps a config directory's login under:
/// `Claude Code-credentials` alone for the default directory (no variable set),
/// else suffixed with the first 8 hex of SHA-256 over the canonical directory.
#[must_use]
pub fn claude_credential_service(canonical_dir: Option<&str>) -> String {
    const BASE: &str = "Claude Code-credentials";
    match canonical_dir.filter(|dir| !dir.is_empty()) {
        None => BASE.to_owned(),
        Some(dir) => {
            let digest = Sha256::digest(dir.as_bytes());
            format!("{BASE}-{}", hex(digest.get(..4).unwrap_or_default()))
        }
    }
}

/// Lowercase hex of some bytes, as Node's `digest("hex")` writes them.
#[must_use]
pub fn hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        let _ = write!(out, "{byte:02x}");
    }
    out
}

/// The bytes that `digits` stand for; `None` where they are no hexadecimal digits in pairs.
#[must_use]
pub fn unhex(digits: &str) -> Option<Vec<u8>> {
    let pairs = digits.as_bytes().chunks(2).map(|pair| {
        let pair = std::str::from_utf8(pair).ok()?;
        let is_one = pair.len() == 2 && pair.bytes().all(|digit| digit.is_ascii_hexdigit());
        is_one.then(|| u8::from_str_radix(pair, 16).ok())?
    });
    pairs.collect()
}

/// The files only cdeck writes at the top of its home (and `router/token` one
/// level down): one of them marks a directory as its.
const OWN_FILES: [&str; 8] = [
    "profiles.json",
    "router.json",
    "usage.json",
    "settings",
    "state.json",
    "launch.env",
    "off",
    "credentials.lock",
];

/// The paths under cdeck's home that the core reads and writes.
#[derive(Debug, Clone)]
pub struct Home {
    root: PathBuf,
}

impl Home {
    pub fn from_env(env: &Env) -> Result<Self, PathError> {
        Ok(Self {
            root: cdeck_home(env)?,
        })
    }

    #[must_use]
    pub fn at(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    #[must_use]
    pub fn registry(&self) -> PathBuf {
        self.root.join("profiles.json")
    }

    #[must_use]
    pub fn route_table(&self) -> PathBuf {
        self.root.join("router.json")
    }

    #[must_use]
    pub fn router_dir(&self) -> PathBuf {
        self.root.join("router")
    }

    #[must_use]
    pub fn usage(&self) -> PathBuf {
        self.root.join("usage.json")
    }

    #[must_use]
    pub fn off_marker(&self) -> PathBuf {
        self.root.join("off")
    }

    /// This machine's key pair.
    #[must_use]
    pub fn keys(&self) -> PathBuf {
        self.root.join("keys")
    }

    /// What this machine has of its fleet.
    #[must_use]
    pub fn fleet(&self) -> PathBuf {
        self.root.join("fleet")
    }

    #[must_use]
    pub fn sessions(&self) -> PathBuf {
        self.root.join("sessions")
    }

    /// What the containers of this machine's sessions have for their own.
    #[must_use]
    pub fn boxes(&self) -> PathBuf {
        self.root.join("boxes")
    }

    /// Where a worker without a network reaches the daemon. In a folder of its own, which a
    /// container is given whole.
    #[must_use]
    pub fn socket(&self) -> PathBuf {
        self.root.join("run/router.sock")
    }

    #[must_use]
    pub fn credentials_lock(&self) -> PathBuf {
        self.root.join("credentials.lock")
    }

    /// Whether this directory is one cdeck made: it holds a file only cdeck writes.
    #[must_use]
    pub fn is_ours(&self) -> bool {
        OWN_FILES
            .iter()
            .map(|name| self.root.join(name))
            .chain(std::iter::once(self.router_dir().join("token")))
            .any(|path| path.is_file())
    }

    #[must_use]
    pub fn usage_lock(&self) -> PathBuf {
        self.root.join("usage.json.lock")
    }

    /// `<home>/profiles/<name>`, refusing a name that would leave that directory.
    pub fn profile_root(&self, name: &str) -> Result<PathBuf, PathError> {
        if name.trim().is_empty()
            || name == "."
            || name == ".."
            || name.contains('/')
            || name.contains('\\')
        {
            return Err(PathError::Separator(name.to_owned()));
        }
        Ok(self.root.join("profiles").join(name))
    }

    /// What Claude Code gets as `CLAUDE_CONFIG_DIR` for a new profile.
    pub fn profile_config_dir(&self, name: &str) -> Result<PathBuf, PathError> {
        Ok(self.profile_root(name)?.join("home"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn derives_the_same_keychain_service_as_claude_code_and_node() {
        // Vectors from test/profile-paths.test.js:29-34 (read out of claude 2.1.273).
        assert_eq!(
            claude_credential_service(Some("/Users/me/.cdeck/accounts/work")),
            "Claude Code-credentials-d194a739"
        );
        assert_eq!(
            claude_credential_service(Some("/Users/me/.cdeck/accounts/personal")),
            "Claude Code-credentials-b9f32e3a"
        );
        assert_eq!(claude_credential_service(None), "Claude Code-credentials");
        assert_eq!(
            claude_credential_service(Some("")),
            "Claude Code-credentials"
        );
    }

    #[cfg(unix)]
    #[test]
    fn spells_one_directory_one_way() {
        let cwd = Path::new("/work");
        let one = canonical_config_dir("/tmp/zc/home", cwd).unwrap();
        for spelling in [
            "/tmp/zc/home/",
            "/tmp/zc//home",
            "/tmp/zc/./home",
            "/tmp/zc/x/../home",
        ] {
            assert_eq!(
                canonical_config_dir(spelling, cwd).unwrap(),
                one,
                "{spelling}"
            );
        }
        assert_eq!(
            canonical_config_dir("rel/dir/", cwd).unwrap(),
            "/work/rel/dir"
        );
        assert_eq!(canonical_config_dir("/", cwd).unwrap(), "/");
        assert_eq!(canonical_config_dir("/a/../..", cwd).unwrap(), "/");
        assert_eq!(
            canonical_config_dir("/caf\u{65}\u{301}", cwd).unwrap(),
            "/caf\u{e9}",
            "NFC"
        );
        assert_eq!(canonical_config_dir("  ", cwd), Err(PathError::EmptyDir));
    }

    #[cfg(windows)]
    #[test]
    fn spells_one_directory_one_way_on_windows() {
        let cwd = Path::new(r"C:\work");
        let spelled = |dir| canonical_config_dir(dir, cwd).unwrap();
        for spelling in [
            r"C:\zc\home",
            r"C:\zc\x\..\home\",
            "C:/zc//home",
            r"\\?\C:\zc\home",
        ] {
            assert_eq!(spelled(spelling), "C:/zc/home", "{spelling}");
        }
        assert_eq!(spelled(r"rel\dir"), "C:/work/rel/dir");
        assert_eq!(spelled(r"C:\a\..\.."), "C:/", "the drive is the root");
    }

    #[test]
    fn checks_profile_names_as_node_does() {
        assert_eq!(validate_profile_name(" Work ", []).unwrap(), "work");
        assert_eq!(
            validate_profile_name("work-max.2_x", []).unwrap(),
            "work-max.2_x"
        );
        assert_eq!(validate_profile_name("", []), Err(PathError::EmptyName));
        assert_eq!(
            validate_profile_name(&"a".repeat(65), []),
            Err(PathError::TooLong)
        );
        assert!(matches!(
            validate_profile_name("-x", []),
            Err(PathError::BadName(_))
        ));
        assert!(matches!(
            validate_profile_name("a/b", []),
            Err(PathError::BadName(_))
        ));
        assert!(matches!(
            validate_profile_name("caf\u{e9}", []),
            Err(PathError::BadCharacters(_))
        ));
        assert_eq!(
            validate_profile_name("Router", []),
            Err(PathError::Reserved("router".into()))
        );
        assert_eq!(
            validate_profile_name("resume", []),
            Err(PathError::Reserved("resume".into()))
        );
        assert_eq!(
            validate_profile_name("max", ["Max"]),
            Err(PathError::Taken("Max".into()))
        );
    }

    #[test]
    fn finds_home_as_node_does() {
        let env = Env::from_pairs([("CDECK_HOME", "  /z  "), ("HOME", "/h")]);
        assert_eq!(cdeck_home(&env).unwrap(), PathBuf::from("/z"));
        let env = Env::from_pairs([("CDECK_HOME", " "), ("HOME", "/h")]);
        assert_eq!(cdeck_home(&env).unwrap(), PathBuf::from("/h/.cdeck"));
        let env = Env::from_pairs([("USERPROFILE", "/u")]);
        assert_eq!(cdeck_home(&env).unwrap(), PathBuf::from("/u/.cdeck"));
        let home = Home::at("/z");
        assert_eq!(
            home.profile_config_dir("work").unwrap(),
            PathBuf::from("/z/profiles/work/home")
        );
        assert!(home.profile_root("..").is_err());
        assert!(home.profile_root("a/b").is_err());
    }

    #[test]
    fn a_directory_is_cdecks_when_it_holds_a_file_only_cdeck_writes() {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::at(dir.path());
        assert!(!home.is_ours());
        std::fs::write(dir.path().join("notes.txt"), "x").unwrap();
        assert!(!home.is_ours(), "a stranger's file is no mark");
        std::fs::create_dir_all(home.router_dir()).unwrap();
        std::fs::write(home.router_dir().join("token"), "t").unwrap();
        assert!(home.is_ours());
        std::fs::remove_file(home.router_dir().join("token")).unwrap();
        std::fs::write(home.registry(), "{}").unwrap();
        assert!(home.is_ours());
    }
}
