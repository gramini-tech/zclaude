//! The editors made from VS Code: which are on this machine and where. Each carries a runtime for
//! JavaScript, so nothing here needs one of its own.

use std::path::{Path, PathBuf};

use super::env::Env;
use super::spelling::real;

/// An editor made from VS Code.
pub struct Editor {
    id: &'static str,
    pub label: &'static str,
    app: &'static str,
    /// Its program and the folder of its settings are called this.
    pub own: &'static str,
}

/// In the order they are reported, plain VS Code first.
pub const EDITORS: [Editor; 5] = [
    Editor {
        id: "code",
        label: "VS Code",
        app: "Visual Studio Code",
        own: "Code",
    },
    Editor {
        id: "code-insiders",
        label: "VS Code Insiders",
        app: "Visual Studio Code - Insiders",
        own: "Code - Insiders",
    },
    Editor {
        id: "cursor",
        label: "Cursor",
        app: "Cursor",
        own: "Cursor",
    },
    Editor {
        id: "windsurf",
        label: "Windsurf",
        app: "Windsurf",
        own: "Windsurf",
    },
    Editor {
        id: "codium",
        label: "VSCodium",
        app: "VSCodium",
        own: "VSCodium",
    },
];

/// A found editor: its id, label and the CLI that installs into it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    pub id: &'static str,
    pub label: &'static str,
    pub bin: PathBuf,
}

/// Where an editor's CLI lives when it is not on `PATH` (a GUI install does not
/// put `code` there until asked, so the app bundle is the second place to look).
fn install_paths(editor: &Editor, env: &Env, os: &str) -> Vec<PathBuf> {
    let home = PathBuf::from(env.pick("HOME").unwrap_or("."));
    match os {
        "macos" => vec![
            PathBuf::from(format!(
                "/Applications/{}.app/Contents/Resources/app/bin/{}",
                editor.app, editor.id
            )),
            home.join("Applications")
                .join(format!("{}.app", editor.app))
                .join("Contents/Resources/app/bin")
                .join(editor.id),
        ],
        "windows" => {
            let local = env
                .pick("LOCALAPPDATA")
                .map_or_else(|| home.join("AppData/Local"), PathBuf::from);
            let programs = PathBuf::from(env.pick("ProgramFiles").unwrap_or("C:\\Program Files"));
            let cmd = format!("{}.cmd", editor.id);
            vec![
                local
                    .join("Programs")
                    .join(editor.app)
                    .join("bin")
                    .join(&cmd),
                programs.join(editor.app).join("bin").join(&cmd),
            ]
        }
        _ => vec![
            PathBuf::from(format!("/usr/share/{0}/bin/{0}", editor.id)),
            PathBuf::from(format!("/usr/bin/{}", editor.id)),
            PathBuf::from(format!("/snap/bin/{}", editor.id)),
            PathBuf::from(format!(
                "/var/lib/flatpak/exports/bin/com.visualstudio.{}",
                editor.id
            )),
            home.join(".local/share/flatpak/exports/bin")
                .join(format!("com.visualstudio.{}", editor.id)),
            home.join(".local/bin").join(editor.id),
        ],
    }
}

fn executable(path: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        path.metadata()
            .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    }
    #[cfg(not(unix))]
    {
        path.is_file()
    }
}

/// Where the command of `editor` may be, best first.
fn places<'a>(editor: &'a Editor, env: &'a Env, os: &'a str) -> impl Iterator<Item = PathBuf> + 'a {
    let end = if os == "windows" { ".cmd" } else { "" };
    let on_path = std::env::split_paths(env.get("PATH").unwrap_or_default());
    on_path
        .map(move |dir| dir.join(format!("{}{end}", editor.id)))
        .chain(install_paths(editor, env, os))
}

/// The program that the command `bin` of `editor` starts. A command on another machine's behalf, such
/// as in a remote terminal, starts none.
fn program(editor: &Editor, bin: &Path, os: &str) -> Option<PathBuf> {
    let bin = real(bin).ok()?;
    let mut above = bin.ancestors().skip(2);
    let all = match os {
        "macos" => {
            let dir = above.nth(2)?.join("MacOS");
            vec![dir.join(editor.own), dir.join("Electron")]
        }
        "windows" => vec![above.next()?.join(format!("{}.exe", editor.own))],
        _ => vec![above.next()?.join(editor.id)],
    };
    all.into_iter().find(|program| executable(program))
}

/// An editor's program, which runs JavaScript where `ELECTRON_RUN_AS_NODE` is set. Blocking.
#[must_use]
pub fn runs_scripts(env: &Env, os: &str) -> Option<PathBuf> {
    let of = |editor: &'static Editor| {
        let mut commands = places(editor, env, os).filter(|bin| executable(bin));
        commands.find_map(|bin| program(editor, &bin, os))
    };
    EDITORS.iter().find_map(of)
}

/// Every editor found on this machine: `PATH` first, then the usual install locations.
#[must_use]
pub fn find_editors(env: &Env, os: &str) -> Vec<Found> {
    EDITORS
        .iter()
        .filter_map(|editor| {
            let bin = places(editor, env, os).find(|candidate| executable(candidate))?;
            Some(Found {
                id: editor.id,
                label: editor.label,
                bin,
            })
        })
        .collect()
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt as _;

    #[test]
    fn an_editors_program_is_found_from_its_command_and_a_remote_command_has_none() {
        let dir = tempfile::tempdir().unwrap();
        let at = real(dir.path()).unwrap();
        let made = |name: &str| {
            let path = at.join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, "").unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
            path
        };
        made("remote/bin/code");
        made("share/code/bin/code");
        let there = made("share/code/code");
        std::fs::create_dir_all(at.join("bin")).unwrap();
        std::os::unix::fs::symlink(at.join("share/code/bin/code"), at.join("bin/code")).unwrap();
        let path = |dirs: &[&str]| {
            let dirs = dirs.iter().map(|dir| at.join(dir));
            std::env::join_paths(dirs).unwrap().into_string().unwrap()
        };
        let runs = |dirs: &[&str]| {
            let (path, home) = (path(dirs), at.join("home"));
            let env = Env::from_pairs([("PATH", &*path), ("HOME", home.to_str().unwrap())]);
            runs_scripts(&env, "linux").filter(|found| found.starts_with(&at))
        };
        assert_eq!(runs(&["remote/bin", "bin"]), Some(there));
        assert_eq!(runs(&["remote/bin"]), None);

        let app = "home/Applications/Cursor.app/Contents";
        made(&format!("{app}/Resources/app/bin/cursor"));
        let there = made(&format!("{app}/MacOS/Cursor"));
        let cursor = EDITORS.iter().find(|one| one.id == "cursor").unwrap();
        let bin = at.join(app).join("Resources/app/bin/cursor");
        assert_eq!(program(cursor, &bin, "macos"), Some(there));
        let there = made("w/Cursor/Cursor.exe");
        let bin = made("w/Cursor/bin/cursor.cmd");
        assert_eq!(program(cursor, &bin, "windows"), Some(there));
    }
}
