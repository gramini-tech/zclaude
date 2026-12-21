//! The launcher's questions (Node's ui/profile-menu.js, ui/menu.js and the
//! settings-conflict choice): which profile to launch, with usage filling in
//! behind the list and the keys `a` (add a profile), `s` (sign a broken login
//! back in), `r` (ask again) and `m` (cycle the permission mode); and whether
//! to quit or launch past a settings conflict. The drawing is `ui`'s.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use serde_json::Value;

use crate::launch::profiles::{Choice, ChoiceKind};
use crate::model::api::Client;
use crate::model::cli::{self, CliError, Parsed, Stream, exit};
use crate::model::env::Env;
use crate::model::paths::Home;
use crate::model::registry::{Kind, Registry};
use crate::model::settings;
use crate::ops::table::Counts;
use crate::ui::menu::{Action, Menu, MenuProfile, Pick, Store};
use crate::ui::prompt::{Interrupted, Terminal, run};
use crate::ui::wizard;

/// The profile a launch is for and whether the picker just made it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Picked {
    pub id: String,
    /// The profile was added from the picker (`a`): the caller's list of profiles is out of date.
    pub added: bool,
}

/// The usage numbers, fetched from the daemon on a thread of their own while
/// the list is already on screen. The daemon is the one reader of the usage
/// cache and the one that looks accounts up, so the picker only asks it.
struct Feed {
    home: Home,
    shared: Arc<Mutex<FeedState>>,
}

#[derive(Default)]
struct FeedState {
    readings: BTreeMap<String, Value>,
    loading: bool,
    version: u64,
}

impl Feed {
    /// A feed on the running daemon with its first fetch started; `None` when no daemon runs.
    fn start(home: &Home) -> Option<Self> {
        Client::connect(home).ok()?;
        let mut feed = Self {
            home: home.clone(),
            shared: Arc::new(Mutex::new(FeedState::default())),
        };
        feed.load(false);
        Some(feed)
    }
}

impl Store for Feed {
    fn loading(&self) -> bool {
        self.shared.lock().is_ok_and(|s| s.loading)
    }

    fn reading(&self, id: &str) -> Option<Value> {
        self.shared.lock().ok()?.readings.get(id).cloned()
    }

    fn load(&mut self, force: bool) {
        let Ok(mut state) = self.shared.lock() else {
            return;
        };
        if state.loading {
            return;
        }
        state.loading = true;
        drop(state);
        let (home, shared) = (self.home.clone(), Arc::clone(&self.shared));
        std::thread::spawn(move || {
            let path = if force { "usage?force=1" } else { "usage" };
            let answer = Client::connect(&home).and_then(|client| client.get(path));
            if let Ok(mut state) = shared.lock() {
                match answer {
                    Ok(Value::Object(found)) => state.readings.extend(found),
                    Ok(_) => {}
                    Err(error) => cli::debug(&format!("usage not loaded: {}", error.message)),
                }
                state.loading = false;
                state.version += 1;
            }
        });
    }

    fn version(&self) -> u64 {
        self.shared.lock().map_or(0, |s| s.version)
    }
}

/// What a row is called, as Node's profiles.js labels them: the two built-ins by
/// name, a profile by its label or its name.
fn menu_rows(rows: &[&Choice], home: &Home) -> Vec<MenuProfile> {
    let cwd = std::env::current_dir().unwrap_or_default();
    let (registry, _) = Registry::read(&home.registry(), &cwd);
    rows.iter()
        .map(|row| {
            let registered = registry.get(&row.id);
            let label = match &row.kind {
                ChoiceKind::Auto => super::profiles::AUTO_LABEL.to_owned(),
                ChoiceKind::DefaultLogin => super::profiles::DEFAULT_LOGIN_LABEL.to_owned(),
                _ => registered
                    .and_then(|p| p.label.clone())
                    .unwrap_or_else(|| row.id.clone()),
            };
            let sharing = match registered.map(|p| &p.kind) {
                Some(Kind::Login {
                    share_config,
                    share_history,
                    ..
                }) => {
                    let shared: Vec<&str> =
                        [(*share_config, "config"), (*share_history, "history")]
                            .into_iter()
                            .filter_map(|(on, name)| on.then_some(name))
                            .collect();
                    Some(if shared.is_empty() {
                        "shares nothing".to_owned()
                    } else {
                        format!("shares {}", shared.join(" and "))
                    })
                }
                _ => None,
            };
            MenuProfile {
                id: row.id.clone(),
                label,
                description: Some(row.description.clone()).filter(|d| !d.is_empty()),
                sharing,
                meta: matches!(row.kind, ChoiceKind::Auto),
                builtin: matches!(row.kind, ChoiceKind::DefaultLogin),
            }
        })
        .collect()
}

fn cancelled(_: Interrupted) -> CliError {
    CliError::new(exit::INTERRUPTED, "Cancelled.")
}

/// Ask which profile to launch. With the daemon up the rows carry usage and
/// the keys above work; without it (or with `ZCLAUDE_NO_USAGE`) it is a plain
/// list of names and accounts. A profile added or signed in from the picker is
/// carried into: the launch goes on with it, as Node's did.
pub fn pick_profile(
    rows: &[&Choice],
    default_id: Option<&str>,
    busy: &BTreeMap<String, usize>,
    home: &Home,
    env: &Env,
) -> Result<Picked, CliError> {
    let profiles = menu_rows(rows, home);
    let feed = (!env.flag("ZCLAUDE_NO_USAGE"))
        .then(|| Feed::start(home))
        .flatten();
    let terminal = Terminal::detect(env);
    let Some(mut feed) = feed else {
        let plain: Vec<(String, String, String)> = profiles
            .iter()
            .map(|p| {
                (
                    p.id.clone(),
                    p.label.clone(),
                    p.description.clone().unwrap_or_default(),
                )
            })
            .collect();
        let id = terminal
            .with_io(|io| run(&mut wizard::launch_menu(&plain, default_id), io))
            .map_err(cancelled)?;
        return Ok(Picked { id, added: false });
    };
    let clock = crate::model::time::now_js;
    let mut cycle = {
        let home = home.clone();
        move || {
            let next = settings::next_permission_mode(settings::permission_mode(&home));
            match settings::set_permission_mode(&home, next) {
                Ok(()) => next.to_owned(),
                Err(error) => {
                    cli::debug(&format!("mode not saved: {error}"));
                    settings::permission_mode(&home).to_owned()
                }
            }
        }
    };
    let mut menu = Menu::new(
        &profiles,
        default_id,
        Some(&mut feed as &mut dyn Store),
        &clock,
    );
    // Sessions are counted open: the launcher knows how many run on an account, not which are working.
    menu.busy = busy
        .iter()
        .map(|(id, n)| {
            let n = u64::try_from(*n).unwrap_or(u64::MAX);
            let counts = Counts {
                working: 0,
                idle: 0,
                unknown: n,
                total: n,
            };
            (id.clone(), counts)
        })
        .collect();
    menu.mode = Some(settings::permission_mode(home).to_owned());
    menu.cycle_mode = Some(&mut cycle);
    menu.console_colour = cli::color_enabled(Stream::Stderr, env);
    let Pick { id, action } = terminal
        .with_io(|io| run(&mut menu, io))
        .map_err(cancelled)?;
    match (action, id) {
        (Action::Add, _) => add_profile(home, env),
        (Action::SignIn, Some(id)) => {
            sign_in(&id, env);
            Ok(Picked { id, added: false })
        }
        (_, Some(id)) => Ok(Picked { id, added: false }),
        (_, None) => Err(CliError::new(exit::INTERRUPTED, "No profile chosen.")),
    }
}

/// `zclaude account add`, from the picker: the profile it makes is the one to launch.
fn add_profile(home: &Home, env: &Env) -> Result<Picked, CliError> {
    let cwd = std::env::current_dir().unwrap_or_default();
    let before = Registry::read(&home.registry(), &cwd).0.names();
    let parsed = Parsed {
        command: "account".to_owned(),
        args: vec!["add".to_owned()],
        ..Parsed::default()
    };
    crate::accounts::command(&parsed, env)?;
    let added = Registry::read(&home.registry(), &cwd)
        .0
        .names()
        .into_iter()
        .find(|name| !before.contains(name));
    added
        .map(|id| Picked { id, added: true })
        .ok_or_else(|| CliError::new(exit::INTERRUPTED, "No profile was added."))
}

/// `zclaude account login <id>`, from the picker. A sign-in that fails has said
/// so and how to retry, and the launch goes ahead: Claude Code asks for a login
/// itself, which is no worse than before.
fn sign_in(id: &str, env: &Env) {
    let parsed = Parsed {
        command: "account".to_owned(),
        args: vec!["login".to_owned(), id.to_owned()],
        ..Parsed::default()
    };
    if let Err(error) = crate::accounts::command(&parsed, env) {
        cli::warn(&format!("Signing in to \"{id}\" failed: {}", error.message));
    }
}

/// Ask whether to quit (the default) or launch anyway, on a settings conflict.
/// Ctrl-C is a quit.
#[must_use]
pub fn quit_or_continue(question: &str) -> bool {
    wizard::choose(
        &format!("{question} What do you want to do?"),
        &[
            ("Quit so I can edit the settings file", "quit"),
            (
                "Launch anyway with the settings values in effect",
                "continue",
            ),
        ],
        "quit",
    )
    .is_ok_and(|answer| answer == "continue")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::launch::prepare::{LoginRecord, Provider};

    const REGISTRY: &str = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/goldens/model/profiles.json"
    ));

    fn choice(id: &str, kind: ChoiceKind) -> Choice {
        Choice {
            id: id.to_owned(),
            description: format!("about {id}"),
            kind,
        }
    }

    #[test]
    fn rows_are_labelled_and_say_what_they_share_as_node_labelled_them() {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::at(dir.path());
        std::fs::write(home.registry(), REGISTRY).unwrap();
        let (registry, _) = Registry::read(&home.registry(), dir.path());
        let named = registry.names();
        let first = named.first().cloned().unwrap();
        let login = ChoiceKind::Login(LoginRecord {
            name: first.clone(),
            provider: Provider::Anthropic,
            dir: String::new(),
            bound: None,
        });
        let auto = choice("auto", ChoiceKind::Auto);
        let claude = choice("claude", ChoiceKind::DefaultLogin);
        let registered = choice(&first, login);
        let rows = menu_rows(&[&auto, &claude, &registered], &home);
        assert_eq!(
            (rows[0].label.as_str(), rows[0].meta, rows[0].builtin),
            ("Auto", true, false)
        );
        assert_eq!(
            (rows[1].label.as_str(), rows[1].meta, rows[1].builtin),
            ("Claude Code", false, true)
        );
        assert_eq!(rows[2].label, first);
        assert!(
            rows[2]
                .sharing
                .as_deref()
                .is_some_and(|s| s.starts_with("shares ")),
            "{:?}",
            rows[2].sharing
        );
        assert_eq!(
            rows[2].description.as_deref(),
            Some(format!("about {first}").as_str())
        );
    }

    #[test]
    fn a_feed_without_a_daemon_does_not_start() {
        let dir = tempfile::tempdir().unwrap();
        assert!(Feed::start(&Home::at(dir.path())).is_none());
    }
}
