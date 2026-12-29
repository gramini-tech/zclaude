//! What is offered while a name is typed: commands after a `/` that begins the draft, files after an
//! `@`. It is asked of the daemon as it is typed, and one key puts it in.

use serde_json::Value;

use super::Out;
use crate::ui::blocks::Look;
use crate::ui::keys::{Key, Name};
use crate::ui::markdown::{BOLD, Span, clean, row};

/// How many are shown at once.
const SHOWN: usize = 6;

/// The screen's own, which no session lists.
const OURS: [[&str; 2]; 6] = [
    ["new", "A new session here"],
    ["resume", "Go on with an earlier session"],
    ["rewind", "Go back to before an earlier prompt"],
    ["compact", "Fold the conversation up to make room"],
    ["copy", "Copy the last reply; /copy 2 the one before it"],
    ["show", "All of an output, by its number"],
];

#[derive(Debug, Clone, PartialEq, Eq)]
struct Row {
    /// Without the sign before it.
    name: String,
    about: String,
}

/// What is being named: the sign before it, where that stands, and what is typed so far.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Naming {
    sign: char,
    from: usize,
    like: String,
}

/// The name that ends at the cursor, if one is being typed.
fn naming(draft: &str, cursor: usize) -> Option<Naming> {
    let before: Vec<char> = draft.chars().take(cursor).collect();
    let from = before
        .iter()
        .rposition(|c| c.is_whitespace())
        .map_or(0, |at| at + 1);
    let (sign, like) = before.get(from..)?.split_first()?;
    let is_alone = from == 0 && !draft.contains(char::is_whitespace);
    let is_one = *sign == '@' || (*sign == '/' && is_alone);
    is_one.then(|| Naming {
        sign: *sign,
        from,
        like: like.iter().collect(),
    })
}

/// What can be called up: the session's, and those of the screen that it does not name.
fn callable(said: &Value) -> Vec<Row> {
    let listed = said.get("commands").and_then(Value::as_array);
    let theirs = listed.into_iter().flatten().map(|one| {
        let text = |key: &str| one.get(key).and_then(Value::as_str).unwrap_or_default();
        Row {
            name: text("name").to_owned(),
            about: format!("{} {}", text("takes"), text("about"))
                .trim()
                .to_owned(),
        }
    });
    let mut all: Vec<Row> = theirs.collect();
    for [name, about] in OURS {
        if !all.iter().any(|row| row.name == name) {
            all.push(Row {
                name: name.to_owned(),
                about: about.to_owned(),
            });
        }
    }
    all
}

/// What a key did to the list.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Did {
    /// It is not the list's.
    Nothing,
    Moved,
    /// The draft with the chosen name in it, and where the cursor goes.
    Put(String, usize),
}

#[derive(Debug, Default)]
pub(super) struct Offer {
    /// Asked for once, when the first `/` is typed.
    commands: Option<Vec<Row>>,
    naming: Option<Naming>,
    rows: Vec<Row>,
    at: usize,
}

impl Offer {
    pub(super) fn close(&mut self) {
        self.naming = None;
        self.rows.clear();
        self.at = 0;
    }

    /// The draft has changed: what is to be asked of the daemon, if anything.
    pub(super) fn typed(&mut self, draft: &str, cursor: usize) -> Option<Out> {
        let now = naming(draft, cursor);
        if now == self.naming {
            return None;
        }
        self.close();
        let Naming { sign, like, .. } = self.naming.insert(now?).clone();
        if sign == '@' {
            return Some(Out::Files(like));
        }
        if self.commands.is_some() {
            self.pick();
            return None;
        }
        self.commands = Some(Vec::new());
        Some(Out::Commands)
    }

    /// The commands that fit what is typed: those that begin so, then those that have it elsewhere.
    fn pick(&mut self) {
        let Some(naming) = self.naming.as_ref().filter(|naming| naming.sign == '/') else {
            return;
        };
        let like = naming.like.to_lowercase();
        let known = self.commands.iter().flatten();
        let (begin, rest): (Vec<&Row>, Vec<&Row>) =
            known.partition(|row| row.name.to_lowercase().starts_with(&like));
        let holds = rest
            .into_iter()
            .filter(|row| row.name.to_lowercase().contains(&like));
        self.rows = begin.into_iter().chain(holds).cloned().collect();
        self.at = 0;
    }

    /// `GET sessions/{id}/commands` has come, or could not be had.
    pub(super) fn commands(&mut self, said: &Value) {
        self.commands = Some(callable(said));
        self.pick();
    }

    /// The files for `like` have come; more may be typed by now.
    pub(super) fn files(&mut self, like: &str, said: &Value) {
        let is_wanted = |naming: &Naming| naming.sign == '@' && naming.like == like;
        if !self.naming.as_ref().is_some_and(is_wanted) {
            return;
        }
        let found = said.get("files").and_then(Value::as_array);
        let found = found.into_iter().flatten().filter_map(Value::as_str);
        self.rows = found
            .map(|name| Row {
                name: name.to_owned(),
                about: String::new(),
            })
            .collect();
        self.at = 0;
    }

    pub(super) fn key(&mut self, key: Key, draft: &str) -> Did {
        if self.rows.is_empty() || key.ctrl || key.meta {
            return Did::Nothing;
        }
        match key.name {
            Name::Up => self.at = (self.at + self.rows.len() - 1) % self.rows.len(),
            Name::Down => self.at = (self.at + 1) % self.rows.len(),
            Name::Escape => self.rows.clear(),
            Name::Tab | Name::Return => return self.put(key, draft),
            _ => return Did::Nothing,
        }
        Did::Moved
    }

    /// Put the chosen name where it was being typed. Enter sends one that is typed in full.
    fn put(&mut self, key: Key, draft: &str) -> Did {
        let (Some(naming), Some(row)) = (&self.naming, self.rows.get(self.at)) else {
            return Did::Nothing;
        };
        let is_whole = self.rows.iter().any(|row| row.name == naming.like);
        if key.name == Name::Return && is_whole {
            self.close();
            return Did::Nothing;
        }
        // Inside a folder there is more to name.
        let end = if row.name.ends_with('/') { "" } else { " " };
        let name = format!("{}{}{end}", naming.sign, row.name);
        let typed = naming.like.chars().count() + 1;
        let (from, cursor) = (naming.from, naming.from + name.chars().count());
        let head: String = draft.chars().take(from).collect();
        let tail: String = draft.chars().skip(from + typed).collect();
        self.close();
        Did::Put(format!("{head}{name}{tail}"), cursor)
    }

    /// The list, with the chosen one marked and always in sight.
    pub(super) fn drawn(&self, look: Look) -> Vec<String> {
        let sign = self.naming.as_ref().map_or('/', |naming| naming.sign);
        let from = (self.at + 1).saturating_sub(SHOWN);
        let rows = self.rows.iter().enumerate().skip(from).take(SHOWN);
        let line = |(at, one): (usize, &Row)| {
            let is_chosen = at == self.at;
            let mark = if is_chosen {
                look.mark("❯ ", "> ")
            } else {
                "  "
            };
            let name = clean(&format!("{sign}{}", one.name));
            let name = if is_chosen {
                Span::new(name, BOLD)
            } else {
                Span::plain(name)
            };
            row(
                look,
                &[
                    Span::plain(mark),
                    name,
                    Span::dim(format!("  {}", clean(&one.about))),
                ],
            )
        };
        rows.map(line).collect()
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn key(name: Name) -> Key {
        Key {
            name,
            ctrl: false,
            meta: false,
            shift: false,
        }
    }

    #[test]
    fn a_name_is_what_stands_between_its_sign_and_the_cursor() {
        let like = |draft: &str, cursor| naming(draft, cursor).map(|n| (n.sign, n.like));
        assert_eq!(like("/mo", 3), Some(('/', "mo".into())));
        assert_eq!(like("/mo x", 3), None, "a command that has its words");
        assert_eq!(like("see @src/m now", 10), Some(('@', "src/m".into())));
        assert_eq!(like("see @src/m now", 14), None);
        assert_eq!(like("me@home /x", 10), None);
        assert_eq!(like("", 0), None);
    }

    #[test]
    fn a_command_is_chosen_by_key_and_one_typed_in_full_is_sent() {
        let mut offer = Offer::default();
        assert_eq!(offer.typed("/co", 3), Some(Out::Commands));
        let listed = json!({ "commands": [
            { "name": "context", "about": "What fills it" }, { "name": "compact", "takes": "[what]" },
            { "name": "recover", "about": "" }, { "name": "contextual", "about": "" },
        ] });
        offer.commands(&listed);
        let names: Vec<&str> = offer.rows.iter().map(|row| row.name.as_str()).collect();
        assert_eq!(
            names,
            ["context", "compact", "contextual", "copy", "recover"]
        );
        assert_eq!(offer.key(key(Name::Down), "/co"), Did::Moved);
        assert_eq!(
            offer.key(key(Name::Tab), "/co"),
            Did::Put("/compact ".into(), 9)
        );
        offer.typed("/context", 8);
        offer.key(key(Name::Down), "/context");
        let sent = offer.key(key(Name::Return), "/context");
        assert_eq!(
            sent,
            Did::Nothing,
            "it is sent although a longer one is chosen"
        );
        assert_eq!(offer.typed("/copy", 5), None, "the list is asked for once");
        assert_eq!(offer.key(key(Name::Return), "/copy"), Did::Nothing);
        assert_eq!(
            offer.drawn(Look::new(crate::ui::theme::Theme::plain(), 60)),
            Vec::<String>::new()
        );
    }

    #[test]
    fn a_file_goes_where_it_was_named_and_late_news_is_passed_over() {
        let mut offer = Offer::default();
        assert_eq!(offer.typed("fix @ma now", 7), Some(Out::Files("ma".into())));
        offer.files("m", &json!({ "files": ["old.rs"] }));
        assert_eq!(offer.key(key(Name::Tab), "fix @ma now"), Did::Nothing);
        offer.files("ma", &json!({ "files": ["src/", "src/main.rs"] }));
        assert_eq!(offer.key(key(Name::Up), "fix @ma now"), Did::Moved);
        let put = Did::Put("fix @src/main.rs  now".into(), 17);
        assert_eq!(offer.key(key(Name::Return), "fix @ma now"), put);
    }
}
