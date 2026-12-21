//! The two shims that make every claude on the machine follow `zclaude use`
//! (global.js). `~/.zclaude/bin/claude` sits first on PATH, so a plain `claude`
//! typed in any terminal starts through zclaude; `claude-vscode-wrapper` is
//! what Claude Code's editor extension starts its sessions through. Both hand
//! over to `zclaude exec`, which picks the account and runs the real claude.
//! The terminal shim starts claude itself from the launch table when it can
//! (a few milliseconds, no zclaude process); neither shim holds other logic,
//! so updating zclaude updates them.
//!
//! The scripts are Node's, line for line, except that the lines naming Node and
//! its entry file are gone: the hand-over is `exec <zclaude> exec -- "$@"`.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::model::paths::Home;

use crate::launch::claude_bin::shim_dir;
use crate::launch::editors::{self, EditorResult};
use crate::launch::envs::Vars;
use crate::launch::table::{AUTO_PICK_SECONDS, TABLE_VERSION};

const RC_MARKER: &str = "# zclaude: claude follows `zclaude use`";
const TERMINAL_SHIM: &str = "claude";
const WRAPPER_SHIM: &str = "claude-vscode-wrapper";
const HEADER: &str = "# Written by zclaude. Starts claude on the account `zclaude use` chose; `zclaude setup shims --remove` removes it.";

/// What a shim is written from.
pub struct ShimSpec<'a> {
    /// The zclaude binary the shim hands over to.
    pub program: &'a Path,
    pub table: &'a Path,
    pub off: &'a Path,
}

/// The editor wrapper: it names the binary directly, because an editor started
/// from the dock has a PATH without it. With zclaude off and the editor's own
/// claude first, that claude starts as the editor asked.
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
/// anything the table cannot answer to `zclaude exec`: a claude started by a
/// claude, a header or project env file of the person's own, no table, `auto`
/// with no fresh pick, a router that is not running, a profile the table
/// leaves out (Z.ai).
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
        // untouched and without zclaude, so it holds when zclaude is broken.
        format!("if [ -e {off} ]; then"),
        "  set -f; zc_ifs=$IFS; IFS=:".to_owned(),
        "  for zc_dir in $PATH; do".to_owned(),
        "    if [ -n \"$zc_dir\" ] && [ -x \"$zc_dir/claude\" ] && [ ! -d \"$zc_dir/claude\" ] && ! [ \"$zc_dir/claude\" -ef \"$0\" ]; then".to_owned(),
        "      IFS=$zc_ifs; set +f; exec \"$zc_dir/claude\" \"$@\"".to_owned(),
        "    fi".to_owned(),
        "  done".to_owned(),
        "  IFS=$zc_ifs; set +f; slow \"$@\"".to_owned(),
        "fi".to_owned(),
        "if [ -n \"$ZCLAUDE_EXEC_DEPTH\" ] || [ -n \"$ANTHROPIC_CUSTOM_HEADERS\" ] || [ ! -r \"$table\" ] || [ -e .zclaude/env ]; then slow \"$@\"; fi".to_owned(),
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
        "  ANTHROPIC_CUSTOM_HEADERS=\"x-zclaude-token: $ZC_TOKEN".to_owned(),
        "x-zclaude-profile: $name\"".to_owned(),
        "  ZCLAUDE_ROUTER=$ZC_PORT".to_owned(),
        "  ENABLE_TOOL_SEARCH=true".to_owned(),
        "  export ANTHROPIC_BASE_URL ANTHROPIC_CUSTOM_HEADERS ZCLAUDE_ROUTER ENABLE_TOOL_SEARCH".to_owned(),
        "fi".to_owned(),
        "ZCLAUDE_EXEC_DEPTH=1".to_owned(),
        "export ZCLAUDE_EXEC_DEPTH".to_owned(),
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

fn rc_files(vars: &Vars) -> Vec<PathBuf> {
    let home = vars
        .get("HOME")
        .filter(|h| !h.is_empty())
        .map(PathBuf::from)
        .or_else(std::env::home_dir)
        .unwrap_or_default();
    [".zshrc", ".bashrc"]
        .iter()
        .map(|n| home.join(n))
        .filter(|p| p.exists())
        .collect()
}

fn rc_line(home: &Home) -> String {
    let dir = serde_json::to_string(&shim_dir(home).to_string_lossy()).unwrap_or_default();
    format!("export PATH={dir}:\"$PATH\" {RC_MARKER}")
}

/// The file's text without the PATH line, or `None` when it cannot be read.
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
    pub rc: Vec<PathBuf>,
    pub editors: Vec<EditorResult>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Removed {
    pub rc: Vec<PathBuf>,
    pub editors: Vec<EditorResult>,
}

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
pub fn install_shims(home: &Home, vars: &Vars, program: &Path) -> io::Result<Installed> {
    if cfg!(windows) {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "the shims are shell scripts; Windows has none (start Claude Code with `zclaude`)",
        ));
    }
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
        editors,
    })
}

/// Remove both shims, the rc lines that put them on PATH, and the editors' wrapper setting.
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
}

/// Where the shims stand: written, and first on PATH or not.
#[must_use]
pub fn shim_status(home: &Home, vars: &Vars) -> Status {
    let dir = shim_dir(home);
    let wrapper_file = dir.join(WRAPPER_SHIM);
    let terminal = dir.join(TERMINAL_SHIM).exists();
    let wrapper = wrapper_file.exists();
    let first = vars
        .get("PATH")
        .map_or("", String::as_str)
        .split(':')
        .filter(|d| !d.is_empty())
        .map(PathBuf::from)
        .find(|d| d.join(TERMINAL_SHIM).exists());
    Status {
        installed: terminal && wrapper,
        on_path: first
            .is_some_and(|d| crate::launch::claude_bin::is_shim(&d.join(TERMINAL_SHIM), home)),
        wrapper: wrapper.then_some(wrapper_file),
        dir,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The goldens are Node's own writers' output (`rust/goldens/launch-writers.mjs`).
    const NODE_TERMINAL: &str = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/goldens/launch/shim-claude.sh"
    ));
    const NODE_WRAPPER: &str = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/goldens/launch/shim-wrapper.sh"
    ));
    const NODE_WRAPPER_OFF: &str = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/goldens/launch/shim-wrapper-off.sh"
    ));
    const RUNNER: &str = "/opt/zclaude/zclaude";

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

    fn spec<'a>(table: &'a Path, off: &'a Path) -> ShimSpec<'a> {
        ShimSpec {
            program: Path::new(RUNNER),
            table,
            off,
        }
    }

    #[test]
    fn the_terminal_shim_is_nodes_byte_for_byte_minus_the_node_lines() {
        let script = terminal_script(&spec(
            Path::new("/h/.zclaude/launch.env"),
            Path::new("/h/.zclaude/off"),
        ));
        assert_eq!(script, without_node(NODE_TERMINAL));
    }

    #[test]
    fn the_wrapper_is_nodes_byte_for_byte_minus_the_node_lines() {
        let script = wrapper_script(&spec(
            Path::new("/h/.zclaude/launch.env"),
            Path::new("/h/.zclaude/off"),
        ));
        assert_eq!(script, without_node(NODE_WRAPPER_OFF));
        assert!(
            NODE_WRAPPER.contains("exec '/opt/zclaude/zclaude' exec --wrapper --"),
            "the golden without the kill switch ends the same way"
        );
    }

    #[test]
    #[cfg(unix)]
    fn installs_both_shims_executable_and_one_path_line_that_replaces_itself() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = tempfile::tempdir().unwrap();
        let home = Home::at(dir.path().join(".zclaude"));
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
        let home = Home::at(dir.path().join(".zclaude"));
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
}
