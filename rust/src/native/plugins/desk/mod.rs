//! What a person does about plugins, from a session (`/plugin`) or a terminal (`cdeck setup plugin`).

use crate::model::env::Env;
use crate::model::pool;
use crate::native::boot::Places;

mod add;
mod change;
mod get;
mod lacks;
mod look;
mod take;
mod told;
mod update;

pub use told::rows;

pub const TAKES: &str = "add <name>@<marketplace> | add <owner/repo, address or folder> | find <words> | about <name> | update [name] | remove <name> | enable <name> | disable <name> | set <name> <setting> <value>";

/// What is wanted. The words are Claude Code's, or shorter ones.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Wish {
    List,
    Add(String),
    Find(Vec<String>),
    About(String),
    Update(Option<String>),
    Remove(String),
    Switch(String, bool),
    Set {
        name: String,
        key: String,
        value: String,
    },
}

impl Wish {
    /// # Errors
    ///
    /// What there is to say instead.
    pub fn of(words: &[&str]) -> Result<Self, String> {
        let words = match words.split_first() {
            // Marketplaces are added, updated and removed in the same way.
            Some((&("marketplace" | "marketplaces" | "market"), rest)) => rest,
            _ => words,
        };
        let one = |name: &&str| (*name).to_owned();
        let wish = match words {
            [] | ["list" | "ls"] => Self::List,
            ["add" | "install" | "i", what] => Self::Add(one(what)),
            ["find" | "search", rest @ ..] => Self::Find(rest.iter().map(one).collect()),
            ["about" | "details", name] => Self::About(one(name)),
            ["update"] => Self::Update(None),
            ["update", name] => Self::Update(Some(one(name))),
            ["remove" | "uninstall" | "rm", name] => Self::Remove(one(name)),
            ["enable", name] => Self::Switch(one(name), true),
            ["disable", name] => Self::Switch(one(name), false),
            ["set" | "configure" | "config", name, key, value @ ..] if !value.is_empty() => {
                Self::Set {
                    name: one(name),
                    key: one(key),
                    value: value.join(" "),
                }
            }
            _ => return Err(format!("It takes: {TAKES}.")),
        };
        Ok(wish)
    }

    /// Whether something is otherwise afterwards.
    #[must_use]
    pub const fn changes(&self) -> bool {
        !matches!(self, Self::List | Self::Find(_) | Self::About(_))
    }
}

/// Where it is asked, and with what there is.
#[derive(Clone)]
pub struct Desk {
    pub at: Places,
    pub env: Env,
    /// What is typed here is kept in a log.
    pub is_logged: bool,
}

impl Desk {
    /// Do what is wanted; what to tell the person.
    ///
    /// # Errors
    ///
    /// Why it was not done.
    pub async fn does(&self, wish: Wish) -> Result<String, String> {
        match wish {
            Wish::Add(what) => self.add(&what).await,
            Wish::Update(name) => self.update(name.as_deref()).await,
            wish => {
                let desk = self.clone();
                pool::blocking(move || desk.does_here(wish)).await
            }
        }
    }

    /// What needs nothing from elsewhere.
    fn does_here(&self, wish: Wish) -> Result<String, String> {
        match wish {
            Wish::Find(words) => self.find(&words),
            Wish::About(name) => Ok(told::about(&self.named(&name)?)),
            Wish::Remove(name) => self.remove(&name),
            Wish::Switch(name, is_on) => self.switch(&name, is_on),
            Wish::Set { name, key, value } => self.set(&name, &key, value),
            _ => self.list(),
        }
    }
}
