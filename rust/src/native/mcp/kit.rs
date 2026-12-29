//! The MCP servers that cdeck knows by name, from `assets/programs.json`. Open programs, such as a
//! browser: none ships with it, and one is fetched when a person asks for it, the release that is
//! named there, checked against the sum there. And services at an address, such as documentation.

use std::collections::BTreeMap;
use std::env::consts::{ARCH, OS};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use serde::Deserialize;
use serde_json::json;

use super::own;
use crate::model::pool;

mod fetch;
use fetch::{installed, whole};

/// The folder below cdeck's own that has them.
const FOLDER: &str = "programs";
const LIST: &str = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/assets/programs.json"));

static KIT: LazyLock<Kit> = LazyLock::new(|| serde_json::from_str(LIST).unwrap_or_default());

#[derive(Debug, Default, Deserialize)]
struct Kit {
    programs: BTreeMap<String, Program>,
    servers: BTreeMap<String, Known>,
}

#[derive(Debug, Deserialize)]
struct Program {
    version: String,
    /// The address of the release that has its files.
    from: String,
    /// By system and processor.
    files: BTreeMap<String, File>,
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
        env: BTreeMap<String, String>,
    },
}

/// Those that there are, by name.
#[must_use]
pub fn known() -> &'static BTreeMap<String, Known> {
    &KIT.servers
}

/// The program `name`, and its file for this machine.
fn made_for_here(name: &str) -> Result<(&'static Program, &'static File), String> {
    let program = KIT.programs.get(name);
    let file = program.and_then(|p| Some((p, p.files.get(&format!("{OS}-{ARCH}"))?)));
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

/// Fetch `program`, unless it is here; where it is, and what it is called.
async fn fetched(home: &Path, program: &str) -> Result<(PathBuf, String), String> {
    let (about, file) = made_for_here(program)?;
    let dir = home.join(FOLDER).join(program);
    let run = dir.join(file.run.as_ref().unwrap_or(&file.name));
    let place = dir.clone();
    if !pool::blocking(move || whole(&place, about).is_current()).await {
        installed(about, file, &dir).await?;
    }
    Ok((run, format!("{program} {}", about.version)))
}

/// Put the server `name` on the list for everything, with its program fetched where it is one that
/// is not here; what to tell the person.
///
/// # Errors
///
/// It is not known, is not made for this machine, or did not arrive whole.
pub async fn add(home: &Path, name: &str) -> Result<String, String> {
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
            let (run, is) = fetched(home, program).await?;
            let entry = json!({ "type": "stdio", "command": run, "args": args, "env": env });
            (entry, run, is)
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
        let used = own::commands(&ours)?;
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
            assert!(program.from.starts_with("https://github.com/"), "{name}");
            assert_eq!(program.files.len(), 5, "{name}");
            for file in program.files.values() {
                assert_eq!(file.sha256.len(), 64, "{name}");
                let end = Path::new(&file.name).extension();
                let is_archive = end.is_some_and(|end| end == "gz" || end == "zip");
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
    }

    #[test]
    fn a_program_goes_with_the_last_server_that_runs_it() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        let list = own::everywhere(home);
        let folder = home.join(FOLDER).join("agent-browser");
        std::fs::create_dir_all(&folder).unwrap();
        for name in ["browser", "chrome"] {
            let entry = json!({ "type": "stdio", "command": folder.join("run") });
            own::add(&list, name, entry).unwrap();
        }
        assert!(remove(home, &list, "browser").unwrap());
        assert!(folder.exists());
        assert!(!remove(home, &list, "browser").unwrap());
        assert!(remove(home, &list, "chrome").unwrap());
        assert!(!folder.exists());
    }
}
