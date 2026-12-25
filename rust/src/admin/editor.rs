//! `setup editor`: the cdeck item in VS Code-shaped editors (Node's
//! vscode/index.js). Anything that speaks the `code` CLI takes
//! `--install-extension <vsix>`: VS Code, Insiders, Cursor, Windsurf and
//! `VSCodium`. They are separate installs with separate extension directories,
//! so each is asked and installed separately. The packaged extension is
//! embedded in this binary.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use crate::model::env::Env;
use crate::model::paths::Home;
use serde_json::{Value, json};

use crate::model::proc::Ran;

/// `publisher.name` from extension/package.json: what `code` calls it.
pub const EXTENSION_ID: &str = "gramini-labs.cdeck";
const VSIX: &[u8] = include_bytes!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../extension/cdeck.vsix"
));
const MANIFEST: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../extension/package.json"
));

struct Editor {
    id: &'static str,
    label: &'static str,
    app: &'static str,
}

/// In the order they are reported, plain VS Code first.
const EDITORS: [Editor; 5] = [
    Editor {
        id: "code",
        label: "VS Code",
        app: "Visual Studio Code",
    },
    Editor {
        id: "code-insiders",
        label: "VS Code Insiders",
        app: "Visual Studio Code - Insiders",
    },
    Editor {
        id: "cursor",
        label: "Cursor",
        app: "Cursor",
    },
    Editor {
        id: "windsurf",
        label: "Windsurf",
        app: "Windsurf",
    },
    Editor {
        id: "codium",
        label: "VSCodium",
        app: "VSCodium",
    },
];

/// A found editor: its id, label and the CLI that installs into it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    pub id: &'static str,
    pub label: &'static str,
    pub bin: PathBuf,
}

/// The version of the packaged extension.
#[must_use]
pub fn packaged_version() -> Option<String> {
    serde_json::from_str::<Value>(MANIFEST)
        .ok()?
        .get("version")?
        .as_str()
        .map(str::to_owned)
}

/// Where an editor's CLI lives when it is not on `PATH` (a GUI install does not
/// put `code` there until asked, so the app bundle is the second place to look).
fn install_paths(editor: &Editor, env: &Env, os: &str) -> Vec<PathBuf> {
    let home = PathBuf::from(
        env.pick("HOME")
            .or_else(|| env.pick("USERPROFILE"))
            .unwrap_or("."),
    );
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

/// Every editor found on this machine: `PATH` first, then the usual install locations.
#[must_use]
pub fn find_editors(env: &Env, os: &str) -> Vec<Found> {
    let exe_name = |id: &str| {
        if os == "windows" {
            format!("{id}.cmd")
        } else {
            id.to_owned()
        }
    };
    EDITORS
        .iter()
        .filter_map(|editor| {
            let on_path = std::env::split_paths(env.get("PATH").unwrap_or_default())
                .map(|d| d.join(exe_name(editor.id)));
            let bin = on_path
                .chain(install_paths(editor, env, os))
                .find(|candidate| executable(candidate))?;
            Some(Found {
                id: editor.id,
                label: editor.label,
                bin,
            })
        })
        .collect()
}

fn run(bin: &Path, args: &[&str]) -> Ran {
    crate::model::proc::run(Command::new(bin).args(args), None, Duration::from_secs(120))
        .unwrap_or_else(|e| Ran {
            stderr: format!("could not start {}: {e}", bin.display()),
            ..Ran::default()
        })
}

/// Is it installed there, and at which version?
fn installed_version(editor: &Found) -> Value {
    let ran = run(&editor.bin, &["--list-extensions", "--show-versions"]);
    if !ran.ok {
        let detail = ran.text();
        return json!({ "state": "unknown", "detail": if detail.is_empty() { "the editor did not answer".to_owned() } else { detail } });
    }
    let prefix = format!("{}@", EXTENSION_ID.to_lowercase());
    let line = ran
        .stdout
        .lines()
        .find(|l| l.to_lowercase().starts_with(&prefix));
    match line.and_then(|l| l.split_once('@')) {
        Some((_, version)) => json!({ "state": "installed", "version": version.trim() }),
        None => json!({ "state": "absent" }),
    }
}

/// What cdeck asks of the editors on a machine. The live one runs their command-line tools;
/// a test supplies its own, so no check or removal ever runs the person's real editor.
pub trait Editors {
    fn status(&self) -> Value;
    fn install_all(&self, home: &Home) -> std::io::Result<Value>;
    /// Take the extension called `id` out of every editor.
    fn uninstall(&self, id: &str) -> Value;
}

/// The editors this machine has, asked through their own CLIs.
pub struct Installed<'a> {
    pub env: &'a Env,
}

impl Editors for Installed<'_> {
    fn status(&self) -> Value {
        status(self.env, std::env::consts::OS)
    }

    fn install_all(&self, home: &Home) -> std::io::Result<Value> {
        install_all(home, self.env, std::env::consts::OS)
    }

    fn uninstall(&self, id: &str) -> Value {
        uninstall(self.env, std::env::consts::OS, id)
    }
}

/// The packaged version, when some editor has an older copy of the item installed (an update
/// does not touch the copy inside an editor). One reading, for `self update` and `self doctor`.
#[must_use]
pub fn outdated(status: &Value) -> Option<String> {
    let packaged = status.get("packaged").and_then(Value::as_str)?;
    let rows = status.get("editors").and_then(Value::as_array)?;
    rows.iter()
        .any(|row| is_outdated(packaged, row))
        .then(|| packaged.to_owned())
}

/// Whether one editor's row holds the item at a version older than `packaged`.
#[must_use]
pub fn is_outdated(packaged: &str, row: &Value) -> bool {
    row.get("state").and_then(Value::as_str) == Some("installed")
        && row
            .get("version")
            .and_then(Value::as_str)
            .is_none_or(|v| crate::admin::release::compare_versions(packaged, v).is_gt())
}

/// Where each editor stands: `{extension, packaged, editors: [{id, label, bin, state, version?, detail?}]}`.
#[must_use]
pub fn status(env: &Env, os: &str) -> Value {
    let rows: Vec<Value> = find_editors(env, os)
        .iter()
        .map(|editor| {
            let mut row = json!({ "id": editor.id, "label": editor.label, "bin": editor.bin });
            if let (Some(row), Value::Object(state)) =
                (row.as_object_mut(), installed_version(editor))
            {
                row.extend(state);
            }
            row
        })
        .collect();
    json!({ "extension": EXTENSION_ID, "packaged": packaged_version(), "editors": rows })
}

/// Install (or reinstall) the packaged extension into every editor found.
/// `--force` replaces the same version, which an update needs: the extension's
/// version moves only when the extension itself changes.
pub fn install_all(home: &Home, env: &Env, os: &str) -> std::io::Result<Value> {
    let editors = find_editors(env, os);
    let mut results = Vec::new();
    if !editors.is_empty() {
        let vsix = home
            .root()
            .join("tmp")
            .join(format!("cdeck-{}.vsix", std::process::id()));
        write_vsix(&vsix)?;
        for editor in &editors {
            let ran = run(
                &editor.bin,
                &["--install-extension", &vsix.to_string_lossy(), "--force"],
            );
            if !ran.ok {
                tracing::warn!(target: "vscode", editor = editor.label, "install failed");
            }
            results.push(json!({ "id": editor.id, "label": editor.label, "ok": ran.ok, "detail": ran.text() }));
        }
        let _ = std::fs::remove_file(&vsix);
    }
    Ok(json!({ "extension": EXTENSION_ID, "version": packaged_version(), "editors": results }))
}

fn write_vsix(path: &Path) -> std::io::Result<()> {
    let tmp = path.with_extension("vsix.tmp");
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(&tmp, VSIX)?;
    set_private(&tmp);
    std::fs::rename(&tmp, path)?;
    Ok(())
}

#[cfg(unix)]
fn set_private(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
}

#[cfg(not(unix))]
fn set_private(_path: &Path) {}

/// Remove the extension from every editor found; an editor that never had it is not a failure.
#[must_use]
pub fn uninstall(env: &Env, os: &str, id: &str) -> Value {
    let results: Vec<Value> = find_editors(env, os)
        .iter()
        .map(|editor| {
            let ran = run(&editor.bin, &["--uninstall-extension", id]);
            let text = format!("{}{}", ran.stdout, ran.stderr).to_lowercase();
            let absent = !ran.ok && text.contains("not installed");
            json!({
                "id": editor.id,
                "label": editor.label,
                "ok": ran.ok || absent,
                "removed": ran.ok,
                "detail": if absent { String::new() } else { ran.text() },
            })
        })
        .collect();
    json!({ "extension": id, "editors": results })
}

/// Editors a test answers for, so nothing runs the person's real ones.
#[cfg(test)]
pub(crate) mod fake {
    use std::sync::Mutex;

    use serde_json::{Value, json};

    use super::Editors;
    use crate::model::paths::Home;

    pub struct FakeEditors {
        status: Value,
        removal: Value,
        calls: Mutex<Vec<&'static str>>,
    }

    impl FakeEditors {
        /// A machine with no editor.
        pub fn none() -> Self {
            Self::with(&[], &[])
        }

        /// Editors with these `(label, state, version)` rows (the packaged item is 2.0.0), and
        /// these `(label, ok)` answers to a removal.
        pub fn with(rows: &[(&str, &str, &str)], removal: &[(&str, bool)]) -> Self {
            Self {
                status: json!({ "packaged": "2.0.0", "editors": rows.iter().map(|(label, state, version)| {
                    json!({ "label": label, "state": state, "version": version })
                }).collect::<Vec<_>>() }),
                removal: json!({ "editors": removal.iter().map(|(label, ok)| {
                    json!({ "label": label, "ok": ok, "removed": ok })
                }).collect::<Vec<_>>() }),
                calls: Mutex::new(Vec::new()),
            }
        }

        pub fn calls(&self) -> Vec<&'static str> {
            self.calls.lock().unwrap().clone()
        }

        fn note(&self, call: &'static str) {
            self.calls.lock().unwrap().push(call);
        }
    }

    impl Editors for FakeEditors {
        fn status(&self) -> Value {
            self.note("status");
            self.status.clone()
        }

        fn install_all(&self, _home: &Home) -> std::io::Result<Value> {
            self.note("install");
            Ok(self.removal.clone())
        }

        fn uninstall(&self, _id: &str) -> Value {
            self.note("uninstall");
            self.removal.clone()
        }
    }
}

#[cfg(test)]
#[cfg(unix)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    /// A `code` that records its arguments and answers like the real CLI.
    fn fake_editor(dir: &Path, id: &str, listing: &str) {
        let script = format!(
            "#!/bin/sh\necho \"$@\" >> \"{log}\"\ncase \"$1\" in\n  --list-extensions) printf '%s' '{listing}' ;;\n  --uninstall-extension) echo 'Extension is not installed' >&2; exit 1 ;;\nesac\nexit 0\n",
            log = dir.join(format!("{id}.args")).display()
        );
        let path = dir.join(id);
        std::fs::write(&path, script).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    fn scratch() -> (tempfile::TempDir, Env, Home) {
        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        fake_editor(&bin, "code", "other.ext@1.0.0\ngramini-labs.cdeck@0.0.1\n");
        fake_editor(&bin, "cursor", "other.ext@1.0.0\n");
        let env = Env::from_pairs([
            ("PATH", bin.to_str().unwrap()),
            ("HOME", dir.path().join("h").to_str().unwrap()),
        ]);
        let home = Home::at(dir.path().join("zhome"));
        (dir, env, home)
    }

    #[test]
    fn editors_are_found_on_path_and_asked_their_state() {
        let (_dir, env, _home) = scratch();
        let status = status(&env, "linux");
        let rows = status.get("editors").and_then(Value::as_array).unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows.first().unwrap().get("id").unwrap(), "code");
        assert_eq!(rows.first().unwrap().get("state").unwrap(), "installed");
        assert_eq!(rows.first().unwrap().get("version").unwrap(), "0.0.1");
        assert_eq!(rows.get(1).unwrap().get("state").unwrap(), "absent");
        assert!(status.get("packaged").and_then(Value::as_str).is_some());
    }

    #[test]
    fn install_hands_the_embedded_vsix_to_each_editor_with_force() {
        let (dir, env, home) = scratch();
        let result = install_all(&home, &env, "linux").unwrap();
        let rows = result.get("editors").and_then(Value::as_array).unwrap();
        assert!(rows.iter().all(|r| r.get("ok") == Some(&Value::Bool(true))));
        let args = std::fs::read_to_string(dir.path().join("bin/code.args")).unwrap();
        assert!(args.starts_with("--install-extension "), "{args}");
        assert!(args.contains(".vsix --force"), "{args}");
        assert!(
            !home
                .root()
                .join("tmp")
                .read_dir()
                .unwrap()
                .any(|e| e.is_ok()),
            "the staged vsix is removed"
        );
    }

    #[test]
    fn removing_where_it_was_never_installed_is_not_a_failure() {
        let (_dir, env, _home) = scratch();
        let result = uninstall(&env, "linux", EXTENSION_ID);
        let rows = result.get("editors").and_then(Value::as_array).unwrap();
        assert!(rows.iter().all(|r| r.get("ok") == Some(&Value::Bool(true))));
        assert!(
            rows.iter()
                .all(|r| r.get("removed") == Some(&Value::Bool(false)))
        );
    }

    #[test]
    fn no_editor_means_an_empty_report() {
        // Of the three systems only Windows' places all come from the environment.
        let places = ["PATH", "HOME", "LOCALAPPDATA", "ProgramFiles"];
        let env = Env::from_pairs(places.map(|name| (name, "/nonexistent")));
        assert_eq!(find_editors(&env, "windows"), Vec::new());
        let result = install_all(&Home::at("/nonexistent/z"), &env, "windows").unwrap();
        assert_eq!(
            result
                .get("editors")
                .and_then(Value::as_array)
                .unwrap()
                .len(),
            0
        );
    }
}
