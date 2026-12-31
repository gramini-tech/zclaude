//! The MCP servers that cdeck knows by name, from `assets/programs.json`. Open programs, such as a
//! browser: none ships with it, and one is fetched when a person asks for it, the release that is
//! named there, checked against the sum there. And services at an address, such as documentation.

use std::collections::BTreeMap;
use std::env::consts::{ARCH, OS};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use serde::Deserialize;
use serde_json::{Value, json};

use futures_util::future::OptionFuture;

use super::own;
use crate::model::env::Env;
use crate::model::{editors, pool};

mod fetch;
use fetch::{installed, whole};

/// The folder below cdeck's own that has them.
const FOLDER: &str = "programs";
const LIST: &str = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/assets/programs.json"));

/// With it an editor's program is a runtime for JavaScript.
const AS_SCRIPTS: &str = "ELECTRON_RUN_AS_NODE";

type Vars = BTreeMap<String, String>;

static KIT: LazyLock<Kit> = LazyLock::new(|| serde_json::from_str(LIST).unwrap_or_default());

#[derive(Debug, Default, Deserialize)]
struct Kit {
    programs: BTreeMap<String, Program>,
    servers: BTreeMap<String, Known>,
    /// What does a job for which others have a server.
    instead: BTreeMap<String, String>,
}

#[derive(Debug, Deserialize)]
struct Program {
    version: String,
    /// The address of the release that has its files.
    from: String,
    /// By system and processor, or one for `any`.
    files: BTreeMap<String, File>,
    /// It is JavaScript, for the runtime that an editor carries.
    #[serde(default)]
    is_script: bool,
}

#[derive(Debug, Deserialize)]
struct File {
    name: String,
    sha256: String,
    /// The program in it, where it is an archive.
    run: Option<String>,
}

/// A server that is added by its name alone.
#[derive(Debug, Deserialize)]
pub struct Known {
    /// What it is for, in a line.
    pub about: String,
    #[serde(flatten)]
    is: Is,
    /// What the person has to know or do, by system.
    then: BTreeMap<String, String>,
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum Is {
    /// A service at this address.
    There { url: String },
    /// A program, by its name in the list.
    Here {
        program: String,
        args: Vec<String>,
        env: Vars,
    },
}

/// Those that there are, by name.
#[must_use]
pub fn known() -> &'static BTreeMap<String, Known> {
    &KIT.servers
}

/// What is done without a server, by the name that somebody looks for, and how.
#[must_use]
pub fn instead() -> &'static BTreeMap<String, String> {
    &KIT.instead
}

/// The program `name`, and its file for this machine.
fn made_for_here(name: &str) -> Result<(&'static Program, &'static File), String> {
    let program = KIT.programs.get(name);
    let file = program.and_then(|p| {
        let own = p.files.get(&format!("{OS}-{ARCH}"));
        Some((p, own.or_else(|| p.files.get("any"))?))
    });
    file.ok_or_else(|| format!("{name} is not made for {OS} on {ARCH}."))
}

impl Known {
    /// What the person does next, when its program is at `run`.
    fn next(&self, run: &Path) -> String {
        let next = self.then.get(OS).or_else(|| self.then.get("any"));
        let run = format!("\"{}\"", run.display());
        next.map(|text| text.replace("{run}", &run))
            .unwrap_or_default()
    }
}

/// The editor whose runtime runs scripts here.
async fn editor() -> Result<PathBuf, String> {
    let found = pool::blocking(|| editors::runs_scripts(&Env::process(), OS)).await;
    found.ok_or_else(|| {
        "It runs on the JavaScript that VS Code carries, and neither VS Code nor an editor made from it is on this machine.".to_owned()
    })
}

/// What starts the program that lies at `run`, by `script`'s runtime where it is one.
fn started(script: Option<PathBuf>, run: &Path, args: &[String], env: &Vars) -> Value {
    let (mut args, mut env) = (args.to_vec(), env.clone());
    let command = script.map_or_else(
        || run.to_owned(),
        |editor| {
            args.insert(0, run.to_string_lossy().into_owned());
            env.insert(AS_SCRIPTS.to_owned(), "1".to_owned());
            editor
        },
    );
    json!({ "type": "stdio", "command": command, "args": args, "env": env })
}

/// Fetch `program`, unless it is here; where it is, what it is called, and what runs it if it does
/// not run by itself.
async fn fetched(home: &Path, program: &str) -> Result<(PathBuf, String, Option<PathBuf>), String> {
    let (about, file) = made_for_here(program)?;
    let by = OptionFuture::from(about.is_script.then(editor)).await;
    let by = by.transpose()?;
    let dir = home.join(FOLDER).join(program);
    let run = dir.join(file.run.as_ref().unwrap_or(&file.name));
    let place = dir.clone();
    if !pool::blocking(move || whole(&place, about).is_current()).await {
        installed(about, file, &dir).await?;
    }
    Ok((run, format!("{program} {}", about.version), by))
}

/// Put the server `name` on the list for everything, with its program fetched where it is one that
/// is not here; what to tell the person.
///
/// # Errors
///
/// It is not known, is not made for this machine, or did not arrive whole.
pub async fn add(home: &Path, name: &str) -> Result<String, String> {
    if let Some(how) = instead().get(name) {
        return Err(how.clone());
    }
    let known = known().get(name).ok_or_else(|| {
        let names: Vec<&str> = known().keys().map(String::as_str).collect();
        format!(
            "Of its own cdeck knows {}. Any other needs its address or its command.",
            names.join(", ")
        )
    })?;
    let (entry, run, is) = match &known.is {
        Is::There { url } => {
            let entry = json!({ "type": "http", "url": url });
            (entry, PathBuf::new(), url.clone())
        }
        Is::Here { program, args, env } => {
            let (run, is, by) = fetched(home, program).await?;
            (started(by, &run, args, env), run, is)
        }
    };
    let (list, of) = (own::everywhere(home), name.to_owned());
    let had = pool::blocking(move || own::add(&list, &of, entry)).await?;
    let done = if had { "Renewed" } else { "Added" };
    let next = known.next(&run);
    Ok(format!("{done} {name} ({is}). {next}")
        .trim_end()
        .to_owned())
}

/// Whether `entry` runs a program that cdeck fetched.
#[must_use]
pub fn is_its_own(home: &Path, entry: &Value) -> bool {
    let folder = home.join(FOLDER);
    own::run_by(entry).any(|run| run.starts_with(&folder))
}

/// Take a server off the `list`, and its program from the disk where cdeck fetched it and no other
/// server of the list runs it; whether there was one. Blocking.
///
/// # Errors
///
/// The list is not read or not written.
pub fn remove(home: &Path, list: &Path, name: &str) -> Result<bool, String> {
    let had = own::remove(list, name)?;
    let ours = own::everywhere(home);
    if had && list == ours {
        let used = own::runs(&ours)?;
        let folders = std::fs::read_dir(home.join(FOLDER)).into_iter().flatten();
        let folders: Vec<PathBuf> = folders.flatten().map(|entry| entry.path()).collect();
        let is_used = |dir: &PathBuf| used.iter().any(|run| run.starts_with(dir));
        for gone in folders.iter().filter(|dir| !is_used(dir)) {
            // On Windows one that still runs stays, until the next is taken off.
            let _ = std::fs::remove_dir_all(gone);
        }
    }
    Ok(had)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_known_server_has_an_address_or_a_program_with_a_sum_for_each_system() {
        for (name, known) in known() {
            let program = match &known.is {
                Is::There { url } => {
                    assert!(url.starts_with("https://"), "{name}");
                    continue;
                }
                Is::Here { program, .. } => KIT.programs.get(program).unwrap(),
            };
            let (from, files) = if program.is_script {
                ("https://registry.npmjs.org/", 1)
            } else {
                ("https://github.com/", 5)
            };
            assert!(program.from.starts_with(from), "{name}");
            assert_eq!(program.files.len(), files, "{name}");
            for file in program.files.values() {
                assert_eq!(file.sha256.len(), 64, "{name}");
                let end = Path::new(&file.name).extension();
                let is_archive =
                    end.is_some_and(|end| ["gz", "tgz", "zip"].iter().any(|one| end == *one));
                assert_eq!(is_archive, file.run.is_some(), "{name}");
            }
        }
        let steps = known()["browser"].next(Path::new("/p/run"));
        assert!(steps.contains("`\"/p/run\" install`"), "{steps}");
    }

    #[tokio::test]
    async fn a_service_goes_on_the_list_by_its_name() {
        let dir = tempfile::tempdir().unwrap();
        let said = add(dir.path(), "linear").await.unwrap();
        assert!(said.starts_with("Added linear (https://"), "{said}");
        assert!(said.contains("/mcp login linear"), "{said}");
        let list = std::fs::read_to_string(own::everywhere(dir.path())).unwrap();
        assert!(list.contains("\"type\": \"http\""), "{list}");
        assert!(
            add(dir.path(), "nobody")
                .await
                .unwrap_err()
                .contains("deepwiki")
        );
        let github = add(dir.path(), "github").await.unwrap_err();
        assert!(github.contains("`gh auth login`"), "{github}");
    }

    #[test]
    fn a_program_goes_with_the_last_server_that_runs_it() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        let list = own::everywhere(home);
        let folder = home.join(FOLDER).join("agent-browser");
        std::fs::create_dir_all(&folder).unwrap();
        let run = folder.join("run");
        let by_editor = started(Some("/editor".into()), &run, &["-x".into()], &Vars::new());
        assert_eq!(by_editor["args"], json!([run, "-x"]));
        assert_eq!(by_editor["env"], json!({ AS_SCRIPTS: "1" }));
        own::add(&list, "browser", started(None, &run, &[], &Vars::new())).unwrap();
        own::add(&list, "chrome", by_editor).unwrap();
        assert!(remove(home, &list, "browser").unwrap());
        assert!(folder.exists());
        assert!(!remove(home, &list, "browser").unwrap());
        assert!(remove(home, &list, "chrome").unwrap());
        assert!(!folder.exists());
    }
}
