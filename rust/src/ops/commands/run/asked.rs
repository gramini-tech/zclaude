//! What `cdeck run` was asked for.

use std::path::PathBuf;

use serde_json::{Map, Value, json};

use super::given::Given;
use super::watch::Tells;
use crate::model::cli::CliError;
use crate::model::spelling::real;
use crate::session::options::{EFFORT, FOLDERS, MODE, SETTINGS, TURNS, WITHIN, folders_in};

#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct Asked {
    pub prompt: String,
    pub json: bool,
    pub on: Option<String>,
    pub tier: Option<String>,
    pub effort: Option<String>,
    pub mode: Option<String>,
    /// The minutes it may take.
    pub within: Option<u32>,
    /// Folders beside this one that it may work in.
    pub folders: Vec<PathBuf>,
    pub profile: Option<String>,
    pub resume: Option<String>,
    /// The machine to open it on: its name, or `any` for the one with the most room.
    pub at: Option<String>,
    /// The container image to work in.
    pub image: Option<String>,
    /// To go on with the session that was opened last in this folder.
    pub goes_on: bool,
    /// One object at the end, in place of the words.
    pub result: bool,
    /// The JSON Schema of the answer: a file, or itself.
    pub schema: Option<String>,
    pub given: Given,
}

/// A time as its minutes.
fn minutes(text: &str) -> Result<u32, CliError> {
    let text = text.trim();
    let (number, each) = match text.strip_suffix('h') {
        Some(hours) => (hours, 60),
        None => (text.strip_suffix('m').unwrap_or(text), 1),
    };
    let count = number.parse::<u32>().ok().filter(|count| *count > 0);
    let all = count.and_then(|count| count.checked_mul(each));
    all.ok_or_else(|| CliError::usage("--within takes minutes or hours, such as 90m or 8h."))
}

/// An argument as its name and the value written with it.
fn split(arg: &str) -> (&str, Option<&str>) {
    let pair = arg.split_once('=').filter(|_| arg.starts_with("--"));
    pair.map_or((arg, None), |(name, value)| (name, Some(value)))
}

pub(super) fn parse(args: &[String]) -> Result<Asked, CliError> {
    let mut asked = Asked::default();
    let mut words: Vec<&str> = Vec::new();
    let mut rest = args.iter().map(String::as_str);
    while let Some(arg) = rest.next() {
        let (name, inline) = split(arg);
        if name == "--" {
            words.extend(rest.by_ref());
        } else if !name.starts_with("--") {
            words.push(name);
        } else if let Some(switch) = asked.switch(name) {
            *switch = true;
        } else {
            asked.take(name, inline.or_else(|| rest.next()).unwrap_or_default())?;
        }
    }
    asked.prompt = words.join(" ");
    Ok(asked)
}

impl Asked {
    /// What goes to standard output while it runs.
    pub const fn tells(&self) -> Tells {
        if self.json {
            Tells::Events
        } else if self.result || self.schema.is_some() {
            Tells::Nothing
        } else {
            Tells::Words
        }
    }

    /// An option without a value.
    fn switch(&mut self, flag: &str) -> Option<&mut bool> {
        match flag {
            "--json" => Some(&mut self.json),
            "--continue" => Some(&mut self.goes_on),
            "--result" => Some(&mut self.result),
            "--trust" => Some(&mut self.given.trusts),
            _ => None,
        }
    }

    /// Keep the value of an option.
    fn take(&mut self, flag: &str, value: &str) -> Result<(), CliError> {
        if flag == "--within" {
            self.within = Some(minutes(value)?);
        } else if flag == "--add-dir" {
            self.folders.push(value.into());
        } else if let Some(into) = self.given.option(flag) {
            into.push(value.to_owned());
        } else {
            *self.option(flag)? = Some(value.to_owned());
        }
        let missing = || CliError::usage(format!("{flag} needs a value."));
        (!value.is_empty()).then_some(()).ok_or_else(missing)
    }

    /// Where the value of an option goes.
    fn option(&mut self, flag: &str) -> Result<&mut Option<String>, CliError> {
        Ok(match flag {
            "--on" => &mut self.on,
            "--tier" => &mut self.tier,
            "--effort" => &mut self.effort,
            "--mode" => &mut self.mode,
            "--profile" => &mut self.profile,
            "--resume" => &mut self.resume,
            "--in" => &mut self.image,
            "--at" => &mut self.at,
            "--schema" => &mut self.schema,
            _ => {
                return Err(CliError::usage(format!("`cdeck run` has no {flag}."))
                    .with_hint("`cdeck help run` lists its options."));
            }
        })
    }

    /// On this machine a folder is named as anywhere else in a terminal; on another by its whole path.
    fn whole_folders(&self) -> Result<Vec<PathBuf>, CliError> {
        let is_here = self.at.is_none();
        let whole = |folder: &PathBuf| {
            let folder = if is_here {
                real(folder).ok().filter(|folder| folder.is_dir())
            } else {
                Some(folder.clone()).filter(|folder| folder.is_absolute())
            };
            folder.ok_or_else(|| {
                CliError::usage("--add-dir takes a folder that is there.")
                    .with_hint("On another machine it is named by its whole path.")
            })
        };
        self.folders.iter().map(whole).collect()
    }

    /// The options that were given, beside the tier.
    pub fn set(&self) -> Result<Map<String, Value>, CliError> {
        let all = [
            (EFFORT, json!(self.effort)),
            (MODE, json!(self.mode)),
            (WITHIN, json!(self.within)),
            (FOLDERS, json!(folders_in(&self.whole_folders()?))),
            (TURNS, json!(self.given.turns()?)),
            (SETTINGS, json!(self.given.settings()?)),
        ];
        let given = all.into_iter().filter(|(_, value)| !value.is_null());
        Ok(given.map(|(key, value)| (key.to_owned(), value)).collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::cli::exit;

    fn args(all: &[&str]) -> Vec<String> {
        all.iter().map(|a| (*a).to_owned()).collect()
    }

    #[test]
    fn a_folder_is_named_from_here_and_on_another_machine_whole() {
        let dir = tempfile::tempdir().unwrap();
        let here = real(dir.path()).unwrap();
        let there = here.to_string_lossy();
        let folders = |all: &[&str]| parse(&args(all)).unwrap().whole_folders();
        assert_eq!(folders(&["--add-dir", &there, "go"]).unwrap(), [&*here]);
        assert_eq!(folders(&["--add-dir=src", "go"]).unwrap().len(), 1);
        assert!(folders(&["--add-dir", "no/such", "go"]).is_err());
        assert!(folders(&["--at", "box", "--add-dir", "src", "go"]).is_err());
        let far = ["--at", "box", "--add-dir", &there, "--add-dir", &there];
        assert_eq!(folders(&far).unwrap().len(), 2);
    }

    #[test]
    fn options_stand_anywhere_and_the_rest_is_the_prompt() {
        let asked = parse(&args(&[
            "fix",
            "--tier",
            "T3",
            "it",
            "--json",
            "--on=native",
            "--effort=low",
            "--mode",
            "plan",
            "--at",
            "any",
            "--within=8h",
            "--",
            "--now",
        ]))
        .unwrap();
        assert_eq!(
            asked,
            Asked {
                prompt: "fix it --now".into(),
                json: true,
                on: Some("native".into()),
                tier: Some("T3".into()),
                effort: Some("low".into()),
                mode: Some("plan".into()),
                at: Some("any".into()),
                within: Some(480),
                ..Asked::default()
            }
        );
        for wrong in ["--within=soon", "--within=0m", "--within=h"] {
            assert!(parse(&args(&["x", wrong])).is_err(), "{wrong}");
        }
        assert_eq!(parse(&args(&["--fast"])).unwrap_err().code, exit::USAGE);
        assert_eq!(
            parse(&args(&["x", "--tier"])).unwrap_err().code,
            exit::USAGE
        );
    }
}
