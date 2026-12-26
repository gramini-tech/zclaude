//! The two shims that make every claude on the machine follow `cdeck use`
//! (global.js). `~/.cdeck/bin/claude` sits first on PATH, so a plain `claude`
//! typed in any terminal starts through cdeck; `claude-vscode-wrapper` is
//! what Claude Code's editor extension starts its sessions through. Both hand
//! over to `cdeck exec`, which picks the account and runs the real claude.
//! Neither shim holds other logic, so updating cdeck updates them.
//!
//! macOS and Linux: shell scripts, Node's, line for line, except that the
//! lines naming Node and its entry file are gone: the hand-over is
//! `exec <cdeck> exec -- "$@"`. The terminal shim starts claude itself from
//! the launch table when it can (a few milliseconds, no cdeck process). The
//! shim directory goes first on PATH through the shell rc files.
//!
//! Windows ([`windows`]): no shell reads a script, and the editor's extension
//! starts the wrapper without a shell, where Node refuses a `.cmd`, so the
//! shims are the cdeck binary itself under two names, hard-linked
//! (`claude.exe`, `claude-vscode-wrapper.exe`). Started as one, the binary
//! only forwards ([`Shim`]): `cdeck.exe exec [--wrapper] -- <arguments>`
//! beside it, answering with its exit code. The shim directory goes first on
//! the user's PATH, in the registry (`HKCU\Environment`). A link keeps the
//! bytes it was made from, so `self install` and `self update` relink the
//! shims that exist ([`refresh`]) and the doctor fails on a stale one.

#[cfg(any(windows, test))]
use std::ffi::OsStr;
#[cfg(any(windows, test))]
use std::ffi::OsString;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
#[cfg(any(windows, test))]
use std::process::Command;

#[cfg(unix)]
use crate::accounts::settings_sync::INJECT_PREFIX;
use crate::model::paths::Home;

use crate::launch::claude_bin::shim_dir;
#[cfg(unix)]
use crate::launch::editors;
use crate::launch::editors::EditorResult;
use crate::launch::envs::Vars;
#[cfg(unix)]
use crate::launch::table::{AUTO_PICK_SECONDS, TABLE_VERSION};

#[cfg(windows)]
mod windows;

pub const RC_MARKER: &str = "# cdeck: claude follows `cdeck use`";
/// The wrapper's name without an extension: what the editors' setting names, with the platform's own suffix.
pub(crate) const WRAPPER_NAME: &str = "claude-vscode-wrapper";
const TERMINAL_SHIM: &str = if cfg!(windows) {
    "claude.exe"
} else {
    "claude"
};
pub(crate) const WRAPPER_SHIM: &str = if cfg!(windows) {
    "claude-vscode-wrapper.exe"
} else {
    WRAPPER_NAME
};
#[cfg(unix)]
const HEADER: &str = "# Written by cdeck. Starts claude on the account `cdeck use` chose; `cdeck setup shims --remove` removes it.";

#[cfg(unix)]
/// What a shim is written from.
pub struct ShimSpec<'a> {
    /// The cdeck binary the shim hands over to.
    pub program: &'a Path,
    pub table: &'a Path,
    pub off: &'a Path,
}

/// The editor wrapper: it names the binary directly, because an editor started
/// from the dock has a PATH without it. With cdeck off and the editor's own
/// claude first, that claude starts as the editor asked.
#[cfg(unix)]
#[must_use]
pub fn wrapper_script(spec: &ShimSpec<'_>) -> String {
    let program = crate::model::proc::sh_quote(&spec.program.to_string_lossy());
    [
        "#!/bin/sh".to_owned(),
        HEADER.to_owned(),
        format!(
            "if [ -e {} ] && [ -x \"$1\" ]; then exec \"$@\"; fi",
            crate::model::proc::sh_quote(&spec.off.to_string_lossy())
        ),
        format!("exec {program} exec --wrapper -- \"$@\""),
        String::new(),
    ]
    .join("\n")
}

/// The terminal shim: starts claude itself from the launch table, and hands
/// anything the table cannot answer to `cdeck exec`: a claude started by a
/// claude, a header or project env file of the person's own, no table, `auto`
/// with no fresh pick, a router that is not running, a profile the table
/// leaves out (Z.ai).
#[cfg(unix)]
#[must_use]
pub fn terminal_script(spec: &ShimSpec<'_>) -> String {
    let off = crate::model::proc::sh_quote(&spec.off.to_string_lossy());
    let version = TABLE_VERSION;
    let lines = [
        "#!/bin/sh".to_owned(),
        HEADER.to_owned(),
        format!("table={}", crate::model::proc::sh_quote(&spec.table.to_string_lossy())),
        "slow() {".to_owned(),
        format!("  exec {} exec -- \"$@\"", crate::model::proc::sh_quote(&spec.program.to_string_lossy())),
        "}".to_owned(),
        // The kill switch: the next claude on PATH that is not this shim,
        // untouched and without cdeck, so it holds when cdeck is broken.
        format!("if [ -e {off} ]; then"),
        "  set -f; zc_ifs=$IFS; IFS=:".to_owned(),
        "  for zc_dir in $PATH; do".to_owned(),
        "    if [ -n \"$zc_dir\" ] && [ -x \"$zc_dir/claude\" ] && [ ! -d \"$zc_dir/claude\" ] && ! [ \"$zc_dir/claude\" -ef \"$0\" ]; then".to_owned(),
        "      IFS=$zc_ifs; set +f; exec \"$zc_dir/claude\" \"$@\"".to_owned(),
        "    fi".to_owned(),
        "  done".to_owned(),
        "  IFS=$zc_ifs; set +f; slow \"$@\"".to_owned(),
        "fi".to_owned(),
        "if [ -n \"$CDECK_EXEC_DEPTH$ANTHROPIC_CUSTOM_HEADERS$HTTPS_PROXY$https_proxy$HTTP_PROXY$http_proxy\" ] || [ ! -r \"$table\" ] || [ -e .cdeck/env ]; then slow \"$@\"; fi".to_owned(),
        // A settings file cdeck wrote for another session: `exec` takes it off.
        format!("case \"$*\" in *{INJECT_PREFIX}*) slow \"$@\" ;; esac"),
        ". \"$table\"".to_owned(),
        format!("[ \"$ZC_V\" = {version} ] || slow \"$@\""),
        "if [ -n \"$CLAUDE_CONFIG_DIR\" ]; then exec \"$ZC_CLAUDE\" \"$@\"; fi".to_owned(),
        // The physical folder, as pins are kept, without starting a process.
        "cd -P . 2>/dev/null || :".to_owned(),
        "zc_pin \"$PWD\"".to_owned(),
        "name=$pin".to_owned(),
        "[ -n \"$name\" ] || name=$ZC_ACTIVE".to_owned(),
        "if [ \"$name\" = auto ]; then".to_owned(),
        "  name=$ZC_AUTO".to_owned(),
        "  [ -n \"$name\" ] || slow \"$@\"".to_owned(),
        format!("  if [ \"$ZC_ROUTED\" != 1 ] && [ $(( $(date +%s) - ZC_AUTO_AT )) -ge {AUTO_PICK_SECONDS} ]; then slow \"$@\"; fi"),
        "fi".to_owned(),
        "zc_profile \"$name\" || slow \"$@\"".to_owned(),
        "if [ \"$ZC_ROUTED\" = 1 ]; then".to_owned(),
        "  kill -0 \"$ZC_ROUTER_PID\" 2>/dev/null || slow \"$@\"".to_owned(),
        "  ANTHROPIC_BASE_URL=$ZC_BASE_URL".to_owned(),
        "  ANTHROPIC_CUSTOM_HEADERS=\"x-cdeck-token: $ZC_TOKEN".to_owned(),
        "x-cdeck-profile: $name\"".to_owned(),
        "  CDECK_ROUTER=$ZC_PORT".to_owned(),
        "  ENABLE_TOOL_SEARCH=true".to_owned(),
        "  export ANTHROPIC_BASE_URL ANTHROPIC_CUSTOM_HEADERS CDECK_ROUTER ENABLE_TOOL_SEARCH".to_owned(),
        "fi".to_owned(),
        "CDECK_EXEC_DEPTH=1".to_owned(),
        "export CDECK_EXEC_DEPTH".to_owned(),
        "if [ -n \"$dir\" ]; then CLAUDE_CONFIG_DIR=$dir; export CLAUDE_CONFIG_DIR; fi".to_owned(),
        "if [ -n \"$settings\" ]; then exec \"$ZC_CLAUDE\" --settings \"$settings\" \"$@\"; fi".to_owned(),
        "exec \"$ZC_CLAUDE\" \"$@\"".to_owned(),
        String::new(),
    ];
    lines.join("\n")
}

/// The wrapper's path, named in the editors' setting.
#[must_use]
pub fn wrapper_path(home: &Home) -> PathBuf {
    shim_dir(home).join(WRAPPER_SHIM)
}

/// One of the two shims: which cdeck a copy of the binary is started as (Windows).
#[cfg(any(windows, test))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shim {
    /// `claude`: a terminal's plain `claude`.
    Terminal,
    /// The editors' process wrapper.
    Wrapper,
}

#[cfg(any(windows, test))]
impl Shim {
    /// What the shim runs: `program exec [--wrapper] -- arguments`.
    pub(crate) fn command(self, program: &Path, args: &[OsString]) -> Command {
        let mut command = Command::new(program);
        command.arg("exec");
        if self == Self::Wrapper {
            command.arg("--wrapper");
        }
        command.arg("--").args(args);
        command
    }

    /// The shim a binary called `file_name` is; `None` for any other name.
    #[must_use]
    pub fn named(file_name: &OsStr) -> Option<Self> {
        if file_name == TERMINAL_SHIM {
            Some(Self::Terminal)
        } else if file_name == WRAPPER_SHIM {
            Some(Self::Wrapper)
        } else {
            None
        }
    }
}

#[cfg(unix)]
fn rc_files(vars: &Vars) -> Vec<PathBuf> {
    let home = vars
        .get("HOME")
        .filter(|h| !h.is_empty())
        .map(PathBuf::from)
        .or_else(crate::model::paths::real_home)
        .unwrap_or_default();
    [".zshrc", ".bashrc"]
        .iter()
        .map(|n| home.join(n))
        .filter(|p| p.exists())
        .collect()
}

#[cfg(unix)]
fn rc_line(home: &Home) -> String {
    let dir = serde_json::to_string(&shim_dir(home).to_string_lossy()).unwrap_or_default();
    format!("export PATH={dir}:\"$PATH\" {RC_MARKER}")
}

/// The file's text without the PATH line, or `None` when it cannot be read.
#[cfg(unix)]
fn without_marker(path: &Path) -> Option<String> {
    let text = fs::read_to_string(path).ok()?;
    Some(
        text.split('\n')
            .filter(|line| !line.contains(RC_MARKER))
            .collect::<Vec<_>>()
            .join("\n"),
    )
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Installed {
    pub dir: PathBuf,
    pub wrapper: PathBuf,
    /// The shell rc files a PATH line went into (macOS and Linux).
    pub rc: Vec<PathBuf>,
    /// Whether the user's PATH in the registry changed (Windows).
    pub user_path: bool,
    /// Shims written as copies: the shim directory is not on the binary's volume (Windows).
    pub copies: Vec<PathBuf>,
    pub editors: Vec<EditorResult>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Removed {
    pub rc: Vec<PathBuf>,
    pub editors: Vec<EditorResult>,
}

/// What [`refresh`] did to shims that were left behind by an update.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Refreshed {
    /// Shims linked to the current binary again.
    pub relinked: Vec<PathBuf>,
    /// Those that could only be copied (another volume).
    pub copies: Vec<PathBuf>,
    /// Why a shim could not be relinked; it still starts the binary's old bytes.
    pub failed: Option<String>,
}

#[cfg(unix)]
fn write_script(path: &Path, text: &str) -> io::Result<()> {
    fs::write(path, text)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        fs::set_permissions(path, fs::Permissions::from_mode(0o755))?;
    }
    Ok(())
}

/// The shim directory, owner only where the system has modes.
fn make_shim_dir(dir: &Path) -> io::Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt as _;
        builder.mode(0o700);
    }
    builder.create(dir)
}

/// Write both shims and put the shim directory first on PATH (the shell rc files).
#[cfg(unix)]
pub fn install_shims(home: &Home, vars: &Vars, program: &Path) -> io::Result<Installed> {
    let dir = shim_dir(home);
    make_shim_dir(&dir)?;
    let table = home.root().join("launch.env");
    let off = home.off_marker();
    let spec = ShimSpec {
        program,
        table: &table,
        off: &off,
    };
    write_script(&dir.join(TERMINAL_SHIM), &terminal_script(&spec))?;
    write_script(&dir.join(WRAPPER_SHIM), &wrapper_script(&spec))?;
    let mut rc = Vec::new();
    for path in rc_files(vars) {
        let rest = without_marker(&path).unwrap_or_default();
        let body = if rest.is_empty() || rest.ends_with('\n') {
            rest
        } else {
            format!("{rest}\n")
        };
        fs::write(&path, format!("{body}{}\n", rc_line(home)))?;
        rc.push(path);
    }
    let wrapper = wrapper_path(home);
    let editors = editors::point_editors_at(Some(&wrapper), vars);
    Ok(Installed {
        dir,
        wrapper,
        rc,
        user_path: false,
        copies: Vec::new(),
        editors,
    })
}

/// Windows: the shims link to the `cdeck.exe` beside them, whichever cdeck is running.
#[cfg(windows)]
pub fn install_shims(home: &Home, vars: &Vars, _program: &Path) -> io::Result<Installed> {
    windows::install(home, vars)
}

/// Put `dir` first on the PATH that Windows keeps for the user, or take it off: whether that
/// changed it. No shell reads a profile there. [`uninstall_shims`] leaves the directory on it,
/// since cdeck itself is found there.
#[cfg(windows)]
pub fn set_user_path(dir: &Path, on: bool) -> io::Result<bool> {
    windows::edit_user_path(dir, on)
}

/// Every other system reads a shell profile.
#[cfg(not(windows))]
#[allow(clippy::unnecessary_wraps)] // the shape of the Windows one
pub fn set_user_path(_dir: &Path, _on: bool) -> io::Result<bool> {
    Ok(false)
}

/// Remove both shims, the rc lines that put them on PATH, and the editors' wrapper setting.
#[cfg(unix)]
pub fn uninstall_shims(home: &Home, vars: &Vars) -> io::Result<Removed> {
    let editors = editors::point_editors_at(None, vars);
    for name in [TERMINAL_SHIM, WRAPPER_SHIM] {
        match fs::remove_file(shim_dir(home).join(name)) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
            _ => {}
        }
    }
    let mut rc = Vec::new();
    for path in rc_files(vars) {
        if fs::read_to_string(&path)?.contains(RC_MARKER) {
            fs::write(&path, without_marker(&path).unwrap_or_default())?;
            rc.push(path);
        }
    }
    Ok(Removed { rc, editors })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Status {
    pub installed: bool,
    pub dir: PathBuf,
    pub wrapper: Option<PathBuf>,
    /// Whether the shell asking already finds the terminal shim before any other claude.
    pub on_path: bool,
    /// Shims that are not the binary's bytes: left by an update (Windows).
    pub stale: Vec<PathBuf>,
    /// Shims that are copies, because the shim directory is on another volume (Windows).
    pub copies: Vec<PathBuf>,
}

#[cfg(windows)]
pub fn uninstall_shims(home: &Home, vars: &Vars) -> io::Result<Removed> {
    windows::uninstall(home, vars)
}

/// Whether the shell asking finds the terminal shim before any other claude: the first
/// directory on PATH that has a claude is the shim directory.
fn on_path(vars: &Vars, home: &Home) -> bool {
    let Some(path) = vars.get("PATH") else {
        return false;
    };
    std::env::split_paths(path)
        .filter(|dir| !dir.as_os_str().is_empty())
        .find_map(|dir| {
            let claude = claude_names()
                .iter()
                .find(|name| dir.join(name).is_file())?;
            Some(crate::launch::claude_bin::is_shim(&dir.join(claude), home))
        })
        .unwrap_or(false)
}

/// The names `claude` goes by when the system starts it: the file on unix; on Windows, where
/// PATHEXT decides, each extension it may have.
fn claude_names() -> &'static [&'static str] {
    if cfg!(windows) {
        &["claude.exe", "claude.cmd", "claude.bat"]
    } else {
        &["claude"]
    }
}

/// Where the shims stand: written, and first on PATH or not.
#[must_use]
pub fn shim_status(home: &Home, vars: &Vars) -> Status {
    let dir = shim_dir(home);
    let wrapper_file = dir.join(WRAPPER_SHIM);
    let terminal = dir.join(TERMINAL_SHIM).exists();
    let wrapper = wrapper_file.exists();
    #[cfg(unix)]
    let (stale, copies) = (Vec::new(), Vec::new());
    #[cfg(windows)]
    let (stale, copies) = windows::out_of_date(&dir);
    Status {
        installed: terminal && wrapper,
        on_path: terminal && on_path(vars, home),
        wrapper: wrapper.then_some(wrapper_file),
        stale,
        copies,
        dir,
    }
}

/// PATH with `dir` first, or `None` when it already is. Entries are told apart as Windows does
/// (whatever their case, a closing separator ignored); every other entry stays as it is.
/// `None` for a PATH that is not set at all.
#[cfg(any(windows, test))]
#[must_use]
fn path_with_first(path: Option<&str>, dir: &str, sep: char) -> Option<String> {
    let first = path
        .filter(|p| !p.is_empty())
        .and_then(|p| p.split(sep).next())
        .is_some_and(|e| same_entry(e, dir));
    if first {
        return None;
    }
    Some(match path {
        None | Some("") => dir.to_owned(),
        Some(path) => format!("{dir}{sep}{path}"),
    })
}

/// A registry string's bytes (UTF-16, little-endian, NUL-terminated) as text, in order.
#[cfg(any(windows, test))]
#[must_use]
fn utf16_text(bytes: &[u8]) -> String {
    let units: Vec<u16> = bytes
        .chunks(2)
        .map(|pair| {
            let byte = |i: usize| pair.get(i).copied().unwrap_or(0);
            u16::from_le_bytes([byte(0), byte(1)])
        })
        .collect();
    let end = units.iter().position(|u| *u == 0).unwrap_or(units.len());
    String::from_utf16_lossy(units.get(..end).unwrap_or(&units))
}

/// Text as a registry string's bytes: UTF-16, little-endian, NUL-terminated.
#[cfg(any(windows, test))]
#[must_use]
fn utf16_bytes(text: &str) -> Vec<u8> {
    text.encode_utf16()
        .chain([0])
        .flat_map(u16::to_le_bytes)
        .collect()
}

/// PATH without the entries that are `dir`, or `None` when there are none: byte for byte what
/// was given otherwise, empty entries and a closing separator included.
#[cfg(any(windows, test))]
#[must_use]
fn path_without(path: &str, dir: &str, sep: char) -> Option<String> {
    if !path.split(sep).any(|e| same_entry(e, dir)) {
        return None;
    }
    Some(
        path.split(sep)
            .filter(|e| !same_entry(e, dir))
            .collect::<Vec<_>>()
            .join(&sep.to_string()),
    )
}

#[cfg(any(windows, test))]
fn same_entry(a: &str, b: &str) -> bool {
    a.trim_end_matches(['\\', '/'])
        .eq_ignore_ascii_case(b.trim_end_matches(['\\', '/']))
}

/// After the binary changed (`self install`, `self update`): link every shim that exists to it
/// again, on Windows, where a shim is the binary under another name. Nothing to do on unix, where
/// the scripts name cdeck by path.
#[cfg(unix)]
#[allow(clippy::unnecessary_wraps)] // the same signature on every platform: Windows can fail
pub fn refresh(_home: &Home, _program: &Path) -> io::Result<Refreshed> {
    Ok(Refreshed::default())
}

#[cfg(windows)]
pub fn refresh(home: &Home, program: &Path) -> io::Result<Refreshed> {
    windows::refresh(&shim_dir(home), program)
}

/// Run a shim this process was started as ([`started_as_shim`]): what [`Shim::command`]
/// stands for, and its exit code. Windows only.
#[cfg(windows)]
pub fn forward_as_shim(shim: Shim, args: &[OsString]) -> std::process::ExitCode {
    match std::env::current_exe() {
        Ok(exe) => windows::forward(shim, &exe, args),
        Err(error) => {
            eprintln!("cdeck: cannot tell where this shim is: {error}");
            std::process::ExitCode::FAILURE
        }
    }
}

/// A copy of the binary started under a shim's name: which shim it is, from this process's own
/// file name. `None` for `cdeck` itself.
#[cfg(any(windows, test))]
#[must_use]
pub fn started_as_shim() -> Option<Shim> {
    let name = std::env::current_exe().ok()?.file_name()?.to_os_string();
    Shim::named(&name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    /// The goldens are Node's own writers' output (`rust/goldens/launch-writers.mjs`).
    #[cfg(unix)]
    const NODE_TERMINAL: &str = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/goldens/launch/shim-claude.sh"
    ));
    #[cfg(unix)]
    const NODE_WRAPPER: &str = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/goldens/launch/shim-wrapper.sh"
    ));
    #[cfg(unix)]
    const NODE_WRAPPER_OFF: &str = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/goldens/launch/shim-wrapper-off.sh"
    ));
    const RUNNER: &str = "/opt/cdeck/cdeck";

    #[cfg(unix)]
    /// Node's script with the lines that name Node and its entry file dropped.
    fn without_node(script: &str) -> String {
        script
            .split_inclusive('\n')
            .filter(|l| {
                !l.starts_with("node=")
                    && !l.starts_with("entry=")
                    && !l.trim_start().starts_with("if [ -x \"$node\"")
            })
            .collect()
    }

    #[cfg(unix)]
    fn spec<'a>(table: &'a Path, off: &'a Path) -> ShimSpec<'a> {
        ShimSpec {
            program: Path::new(RUNNER),
            table,
            off,
        }
    }

    #[cfg(unix)]
    #[test]
    fn the_terminal_shim_is_nodes_byte_for_byte_but_for_the_node_lines_and_the_settings_guard() {
        let script = terminal_script(&spec(
            Path::new("/h/.cdeck/launch.env"),
            Path::new("/h/.cdeck/off"),
        ));
        // One line Node's never had: another session's settings file goes to `exec`, which drops it.
        let node = without_node(NODE_TERMINAL).replacen(
            ". \"$table\"\n",
            "case \"$*\" in *session-settings-*) slow \"$@\" ;; esac\n. \"$table\"\n",
            1,
        );
        assert_eq!(script, node);
    }

    #[cfg(unix)]
    #[test]
    fn the_wrapper_is_nodes_byte_for_byte_minus_the_node_lines() {
        let script = wrapper_script(&spec(
            Path::new("/h/.cdeck/launch.env"),
            Path::new("/h/.cdeck/off"),
        ));
        assert_eq!(script, without_node(NODE_WRAPPER_OFF));
        assert!(
            NODE_WRAPPER.contains("exec '/opt/cdeck/cdeck' exec --wrapper --"),
            "the golden without the kill switch ends the same way"
        );
    }

    #[test]
    #[cfg(unix)]
    fn installs_both_shims_executable_and_one_path_line_that_replaces_itself() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = tempfile::tempdir().unwrap();
        let home = Home::at(dir.path().join(".cdeck"));
        std::fs::write(dir.path().join(".zshrc"), "alias a=b").unwrap();
        let vars: Vars = [("HOME".to_owned(), dir.path().to_string_lossy().into_owned())]
            .into_iter()
            .collect();
        let done = install_shims(&home, &vars, Path::new(RUNNER)).unwrap();
        let again = install_shims(&home, &vars, Path::new(RUNNER)).unwrap();
        assert_eq!(done.rc, again.rc);
        let rc = std::fs::read_to_string(dir.path().join(".zshrc")).unwrap();
        assert_eq!(rc.matches(RC_MARKER).count(), 1);
        assert!(rc.starts_with("alias a=b\n"));
        let mode = std::fs::metadata(done.dir.join("claude"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o755);
        assert!(shim_status(&home, &vars).installed);
        let removed = uninstall_shims(&home, &vars).unwrap();
        assert_eq!(removed.rc.len(), 1);
        assert_eq!(
            std::fs::read_to_string(dir.path().join(".zshrc")).unwrap(),
            "alias a=b\n"
        );
        assert!(!shim_status(&home, &vars).installed);
        assert!(
            uninstall_shims(&home, &vars).unwrap().rc.is_empty(),
            "removing twice is quiet"
        );
    }

    #[test]
    #[cfg(unix)]
    fn the_status_says_whether_the_shim_comes_first_on_the_path() {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::at(dir.path().join(".cdeck"));
        let mut vars: Vars = [("HOME".to_owned(), dir.path().to_string_lossy().into_owned())]
            .into_iter()
            .collect();
        install_shims(&home, &vars, Path::new(RUNNER)).unwrap();
        let bin = shim_dir(&home);
        vars.insert("PATH".into(), format!("{}:/usr/bin", bin.display()));
        assert!(shim_status(&home, &vars).on_path);
        let other = dir.path().join("other");
        std::fs::create_dir_all(&other).unwrap();
        std::fs::write(other.join("claude"), "").unwrap();
        vars.insert(
            "PATH".into(),
            format!("{}:{}", other.display(), bin.display()),
        );
        assert!(
            !shim_status(&home, &vars).on_path,
            "another claude is found first"
        );
    }

    #[test]
    fn a_shim_runs_cdeck_exec_with_its_arguments_after_a_double_dash() {
        let args = ["--version", "a b", "100%", "c^d", "e\"f"].map(OsString::from);
        for (shim, expected) in [
            (
                Shim::Terminal,
                "/opt/cdeck/cdeck|exec|--|--version|a b|100%|c^d|e\"f",
            ),
            (
                Shim::Wrapper,
                "/opt/cdeck/cdeck|exec|--wrapper|--|--version|a b|100%|c^d|e\"f",
            ),
        ] {
            let command = shim.command(Path::new(RUNNER), &args);
            let line: Vec<String> = std::iter::once(command.get_program().to_string_lossy())
                .chain(command.get_args().map(|a| a.to_string_lossy()))
                .map(String::from)
                .collect();
            assert_eq!(line.join("|"), expected);
        }
        assert_eq!(
            Shim::Terminal
                .command(Path::new(RUNNER), &[])
                .get_args()
                .count(),
            2,
            "no arguments: `exec --` only"
        );
    }

    #[test]
    fn a_registry_path_reads_in_order_and_writes_back_byte_for_byte() {
        // 21 Dec 2026: the decoder read the UTF-16 units backwards, so `setup shims` on lt2 wrote
        // the shim directory, a NUL and the old PATH reversed: the user's PATH was lost.
        let path = r"C:\Users\robin\AppData\Local\Programs\Python\Python312\Scripts\;C:\Users\robin\.cargo\bin;%USERPROFILE%\bin";
        let bytes = utf16_bytes(path);
        assert_eq!(
            bytes.len(),
            (path.encode_utf16().count() + 1) * 2,
            "NUL-terminated UTF-16"
        );
        assert_eq!(utf16_text(&bytes), path);
        assert_eq!(utf16_bytes(&utf16_text(&bytes)), bytes);
        let first = path_with_first(Some(&utf16_text(&bytes)), r"C:\z\bin", ';').unwrap();
        assert!(
            first.starts_with(r"C:\z\bin;C:\Users\robin\AppData"),
            "{first}"
        );
        assert_eq!(utf16_text(&utf16_bytes(&first)), first);
        assert_eq!(
            path_without(&first, r"C:\z\bin", ';').as_deref(),
            Some(path)
        );
        assert_eq!(utf16_text(&[]), "", "an empty value");
        assert_eq!(utf16_text(&utf16_bytes("é ü 中")), "é ü 中");
    }

    #[test]
    fn the_shim_directory_goes_first_once_and_comes_off_leaving_the_rest_as_it_was() {
        let dir = r"C:\Users\a\.cdeck\bin";
        assert_eq!(path_with_first(None, dir, ';').as_deref(), Some(dir));
        assert_eq!(path_with_first(Some(""), dir, ';').as_deref(), Some(dir));
        assert_eq!(path_without(dir, dir, ';').as_deref(), Some(""));
        let path = r"C:\Windows;C:\Program Files (x86)\x;;D:\;";
        let once = path_with_first(Some(path), dir, ';').unwrap();
        assert_eq!(once, format!("{dir};{path}"));
        assert_eq!(
            path_with_first(Some(&once), dir, ';'),
            None,
            "already first: nothing is written a second time"
        );
        assert_eq!(
            path_without(&once, dir, ';').as_deref(),
            Some(path),
            "taking it off gives the PATH back byte for byte"
        );
        assert_eq!(path_without(path, dir, ';'), None, "nothing of ours there");
        let theirs = r"c:\USERS\a\.cdeck\bin\;C:\Windows;c:\users\a\.cdeck\bin";
        assert_eq!(
            path_without(theirs, dir, ';').as_deref(),
            Some(r"C:\Windows"),
            "ours in another case and with its closing separator"
        );
        let long: String = (0..200)
            .map(|i| format!(r"C:\very\long\directory\number\{i}\of\the\path"))
            .collect::<Vec<_>>()
            .join(";");
        assert!(long.len() > 4096);
        assert_eq!(
            path_without(&path_with_first(Some(&long), dir, ';').unwrap(), dir, ';').as_deref(),
            Some(long.as_str()),
            "a long PATH is kept whole"
        );
    }

    #[test]
    fn a_binary_is_a_shim_only_under_one_of_the_two_names() {
        assert_eq!(Shim::named(OsStr::new(TERMINAL_SHIM)), Some(Shim::Terminal));
        assert_eq!(Shim::named(OsStr::new(WRAPPER_SHIM)), Some(Shim::Wrapper));
        for other in [
            "cdeck",
            "cdeck.exe",
            "claude.cmd",
            "claude.exe.old",
            "claude-vscode-wrapper.exe.bak",
        ] {
            assert_eq!(Shim::named(OsStr::new(other)), None, "{other}");
        }
        assert_eq!(started_as_shim(), None, "the test binary is not a shim");
    }
}
