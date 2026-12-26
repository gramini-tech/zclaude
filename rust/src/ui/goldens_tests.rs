//! The terminal interface against what Node's own prompts wrote
//! (`goldens/ui`, recorded from version 0.6.7): the banner in each colour mode and width, and
//! every prompt and the profile menu driven by the same scripted keys, byte
//! for byte after each key.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::io::Write;
use std::rc::Rc;
use std::time::Duration;

use serde_json::Value;

use super::banner::{self, Mode};
use super::input::{Input, Password};
use super::menu::{Menu, MenuProfile, Store};
use super::prompt::{Interrupted, Io, View, run};
use super::theme::Theme;
use super::wizard::{self, ModelChoice, ModelEntry};
use crate::ops::table::Counts;

const BANNER_PATH: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/goldens/ui/banner.json");
const BANNER: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/goldens/ui/banner.json"
));
const COLOUR_PATH: &str = "/goldens/ui/prompts.colour.json";
const COLOUR: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/goldens/ui/prompts.colour.json"
));
const PLAIN_PATH: &str = "/goldens/ui/prompts.plain.json";
const PLAIN: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/goldens/ui/prompts.plain.json"
));

/// 2026-12-20T09:00:00Z, the clock the goldens were written on.
const FIXED_NOW: f64 = 1_797_757_200_000.0;

/// What a scripted run left behind.
struct Run {
    /// What the terminal received before the first key, then after each.
    steps: Vec<String>,
    /// The answer as JSON, or what ended the prompt.
    outcome: Result<Value, Interrupted>,
}

/// An output the test can read while the prompt holds it.
#[derive(Clone, Default)]
struct Shared(Rc<RefCell<Vec<u8>>>);

impl Write for Shared {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.borrow_mut().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Shared {
    fn take(&self) -> String {
        String::from_utf8(std::mem::take(&mut *self.0.borrow_mut())).unwrap()
    }
}

/// Run `body` against an `Io` that feeds `keys` one at a time and notes what is
/// written between them. A prompt that is still open when the keys run out ends as a closed input.
fn scripted<R>(
    keys: &[String],
    columns: usize,
    colour: bool,
    body: impl FnOnce(&mut Io<'_>) -> R,
) -> (Vec<String>, R) {
    let out = Shared::default();
    let steps = Rc::new(RefCell::new(Vec::new()));
    let cut_off = Rc::new(RefCell::new(false));
    let mut remaining = keys.iter();
    let mut read = {
        let (out, steps, cut_off) = (out.clone(), Rc::clone(&steps), Rc::clone(&cut_off));
        move |_: Option<Duration>| {
            steps.borrow_mut().push(out.take());
            let key = remaining.next().cloned();
            *cut_off.borrow_mut() |= key.is_none();
            Some(key.unwrap_or_default())
        }
    };
    let mut writer = out.clone();
    let mut io = Io {
        read: &mut read,
        out: &mut writer,
        columns,
        line_columns: Some(columns),
        theme: Theme { colour },
    };
    let result = body(&mut io);
    let mut taken = steps.borrow().clone();
    let rest = out.take();
    // What the final key made is written after the last read; a prompt cut off by the end of the script writes only its goodbye.
    if !*cut_off.borrow() && !rest.is_empty() {
        taken.push(rest);
    }
    (taken, result)
}

fn run_view<V: View>(
    view: &mut V,
    keys: &[String],
    columns: usize,
    colour: bool,
    answer: impl Fn(V::Answer) -> Value,
) -> Run {
    let (steps, outcome) = scripted(keys, columns, colour, |io| run(view, io));
    Run {
        steps,
        outcome: outcome.map(answer),
    }
}

fn strings(value: &Value) -> Vec<String> {
    value
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap().to_owned())
        .collect()
}

fn text(value: &Value) -> Value {
    Value::String(value.as_str().unwrap_or_default().to_owned())
}

/// A usage store that has only what the goldens give it.
struct Fixed {
    loading: bool,
    readings: BTreeMap<String, Value>,
}

impl Store for Fixed {
    fn loading(&self) -> bool {
        self.loading
    }

    fn reading(&self, id: &str) -> Option<Value> {
        self.readings.get(id).cloned()
    }

    fn load(&mut self, _force: bool) {}

    fn version(&self) -> u64 {
        0
    }
}

fn menu_profiles(file: &Value) -> Vec<MenuProfile> {
    file["profiles"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| MenuProfile {
            id: p["id"].as_str().unwrap().to_owned(),
            label: p["label"].as_str().unwrap().to_owned(),
            description: p["description"].as_str().map(str::to_owned),
            sharing: p["sharing"].as_str().map(str::to_owned),
            meta: p["meta"].as_bool().unwrap_or(false),
            builtin: p["builtin"].as_bool().unwrap_or(false),
        })
        .collect()
}

fn busy() -> BTreeMap<String, Counts> {
    BTreeMap::from([
        (
            "claude".to_owned(),
            Counts {
                working: 2,
                idle: 0,
                unknown: 0,
                total: 2,
            },
        ),
        (
            "gramini".to_owned(),
            Counts {
                working: 0,
                idle: 1,
                unknown: 0,
                total: 1,
            },
        ),
    ])
}

/// What the writer opened each menu case with: the default row, which readings are known, whether usage is loading or off, the mode.
struct MenuCase {
    default_id: Option<&'static str>,
    known: &'static [&'static str],
    loading: bool,
    usage: bool,
    mode: Option<&'static str>,
}

fn menu_case(name: &str) -> Option<MenuCase> {
    const ALL: &[&str] = &["claude", "work", "gramini", "zai"];
    let base = MenuCase {
        default_id: None,
        known: ALL,
        loading: false,
        usage: true,
        mode: None,
    };
    Some(match name {
        "menu-launch" | "menu-wrap" | "menu-number" | "menu-add" | "menu-refresh"
        | "menu-narrow" | "menu-cancel" => base,
        "menu-default" | "menu-sign-in-not-offered" => MenuCase {
            default_id: Some("gramini"),
            ..base
        },
        "menu-sign-in" => MenuCase {
            default_id: Some("work"),
            ..base
        },
        "menu-mode" => MenuCase {
            mode: Some("claude"),
            ..base
        },
        "menu-missing" => MenuCase {
            known: &["claude"],
            ..base
        },
        "menu-loading" => MenuCase {
            known: &["claude", "work"],
            loading: true,
            ..base
        },
        "menu-no-usage" => MenuCase {
            usage: false,
            ..base
        },
        _ => return None,
    })
}

fn menu_run(file: &Value, name: &str, keys: &[String], columns: usize, colour: bool) -> Run {
    let case = menu_case(name).unwrap();
    let profiles = menu_profiles(file);
    let readings: BTreeMap<String, Value> = file["readings"]
        .as_object()
        .unwrap()
        .iter()
        .filter(|(id, _)| case.known.contains(&id.as_str()))
        .map(|(id, v)| (id.clone(), v.clone()))
        .collect();
    let mut store = Fixed {
        loading: case.loading,
        readings,
    };
    let clock = || FIXED_NOW;
    let mut cycle = {
        let mut now = case.mode.unwrap_or("claude").to_owned();
        move || {
            now = crate::model::settings::next_permission_mode(&now).to_owned();
            now.clone()
        }
    };
    let mut menu = Menu::new(
        &profiles,
        case.default_id,
        case.usage.then_some(&mut store as &mut dyn Store),
        &clock,
    );
    menu.busy = busy();
    menu.console_colour = colour;
    menu.mode = case.mode.map(str::to_owned);
    if case.mode.is_some() {
        menu.cycle_mode = Some(&mut cycle);
    }
    run_view(&mut menu, keys, columns, colour, |pick| {
        serde_json::json!({
            "id": pick.id,
            "action": match pick.action {
                super::menu::Action::Launch => "launch",
                super::menu::Action::SignIn => "signIn",
                super::menu::Action::Add => "add",
            },
        })
    })
}

fn models_of(file: &Value) -> Vec<ModelEntry> {
    file["models"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| ModelEntry {
            id: m["id"].as_str().unwrap().to_owned(),
            context_window: m["contextWindow"].as_u64().unwrap(),
        })
        .collect()
}

/// What a sharing choice means, as the add flow reads it.
fn sharing_answer(choice: &str) -> Value {
    let (config, history) = match choice {
        "all" => (true, true),
        "config" => (true, false),
        "history" => (false, true),
        _ => (false, false),
    };
    serde_json::json!({"config": config, "history": history})
}

/// The recorded cases that are questions with choices.
fn choice_run(file: &Value, case: &Value, colour: bool) -> Option<Run> {
    let name = case["name"].as_str().unwrap();
    let keys = strings(&case["keys"]);
    let columns = usize::try_from(case["columns"].as_u64().unwrap()).unwrap();
    let pick = Value::String;
    Some(match name {
        n if n.starts_with("provider") => {
            run_view(&mut wizard::provider(), &keys, columns, colour, pick)
        }
        "sharing" => run_view(&mut wizard::sharing(), &keys, columns, colour, |v| {
            sharing_answer(&v)
        }),
        "copy-mcp" => run_view(
            &mut wizard::copy_mcp(
                &["github".to_owned(), "slack".to_owned()],
                &["slack".to_owned()],
            ),
            &keys,
            columns,
            colour,
            |v| Value::Bool(v == "yes"),
        ),
        "which-to-remove" => run_view(
            &mut wizard::which_to_remove(&[
                ("work".to_owned(), "work@example.com".to_owned()),
                ("side".to_owned(), "side@example.com".to_owned()),
            ]),
            &keys,
            columns,
            colour,
            pick,
        ),
        "served-model" => run_view(
            &mut wizard::served_model(&[
                ("qwen3-coder".to_owned(), Some(131_072)),
                ("llama-3.3".to_owned(), None),
            ]),
            &keys,
            columns,
            colour,
            |id| serde_json::json!({"id": id, "contextWindow": if id == "qwen3-coder" { Value::from(131_072) } else { Value::Null }}),
        ),
        "stand-in" => run_view(
            &mut wizard::stand_in("qwen3-coder"),
            &keys,
            columns,
            colour,
            pick,
        ),
        "confirm" => run_view(
            &mut wizard::confirm_choice(
                "Claude Code will apply those settings values. What do you want to do?",
                &[
                    ("Quit so I can edit the settings file", "quit"),
                    (
                        "Launch anyway with the settings values in effect",
                        "continue",
                    ),
                ],
                "quit",
            ),
            &keys,
            columns,
            colour,
            pick,
        ),
        "save-location" => run_view(
            &mut wizard::save_location("/work/app/.cdeck/env", "/h/.cdeck/settings", true),
            &keys,
            columns,
            colour,
            pick,
        ),
        "launch-menu" => run_view(
            &mut wizard::launch_menu(
                &[
                    (
                        "auto".into(),
                        "Auto".into(),
                        "the Anthropic profile the router ranks first".into(),
                    ),
                    (
                        "claude".into(),
                        "Claude Code".into(),
                        "me@example.com (your default login)".into(),
                    ),
                    ("work".into(), "work".into(), "work@example.com".into()),
                ],
                Some("work"),
            ),
            &keys,
            columns,
            colour,
            pick,
        ),
        "model-wizard" => model_wizard_run(file, &keys, columns, colour),
        _ => return None,
    })
}

/// One recorded case, run in Rust.
fn rust_run(file: &Value, case: &Value, colour: bool) -> Run {
    choice_run(file, case, colour).unwrap_or_else(|| text_run(file, case, colour))
}

/// The recorded cases that are typed text, secrets and the menu.
fn text_run(file: &Value, case: &Value, colour: bool) -> Run {
    let name = case["name"].as_str().unwrap();
    let keys = strings(&case["keys"]);
    let columns = usize::try_from(case["columns"].as_u64().unwrap()).unwrap();
    let pick = |value: String| Value::String(value);
    let check_name = |raw: &str| {
        if raw.trim().chars().count() < 3 {
            Err("Names need at least three characters.".to_owned())
        } else {
            Ok(())
        }
    };
    let check_url = |text: &str| {
        let t = text.trim();
        let ok = (t.starts_with("http://") || t.starts_with("https://"))
            && t.split("://").nth(1).is_some_and(|rest| !rest.is_empty())
            && !t.contains(char::is_whitespace);
        if ok {
            Ok(())
        } else {
            Err(
                "An http or https address with host and port, such as ml.lan:8003 over http"
                    .to_owned(),
            )
        }
    };
    match name {
        "name" => run_view(
            &mut wizard::profile_name(&check_name, "work"),
            &keys,
            columns,
            colour,
            |v| text(&Value::String(v)),
        ),
        "name-typed" | "name-edit" => run_view(
            &mut wizard::profile_name(&check_name, ""),
            &keys,
            columns,
            colour,
            |v| text(&Value::String(v.trim().to_lowercase())),
        ),
        "name-tab" => run_view(
            &mut wizard::profile_name(&check_name, "side"),
            &keys,
            columns,
            colour,
            |v| text(&Value::String(v)),
        ),
        "server-url" => run_view(
            &mut wizard::server_url(&check_url),
            &keys,
            columns,
            colour,
            |v| text(&Value::String(v)),
        ),
        "api-key" | "api-key-reveal" => {
            let mut view: Password<'static> = wizard::api_key();
            run_view(&mut view, &keys, columns, colour, |v| {
                text(&Value::String(v.trim().to_owned()))
            })
        }
        "cancel" => run_view(&mut wizard::provider(), &keys, columns, colour, pick),
        n if n.starts_with("menu-") => menu_run(file, n, &keys, columns, colour),
        other => panic!("no Rust run for the recorded case {other}"),
    }
}

/// The model wizard, run on a scripted terminal and answered as JSON.
fn model_wizard_run(file: &Value, keys: &[String], columns: usize, colour: bool) -> Run {
    let models = models_of(file);
    let (steps, outcome) = scripted(keys, columns, colour, |io| model_wizard(io, &models));
    Run {
        steps,
        outcome: outcome.map(
            |m| serde_json::json!({"primary": m.primary, "subagent": m.subagent, "fast": m.fast}),
        ),
    }
}

/// The model wizard on a scripted terminal: three pickers and, when asked, a typed model id.
fn model_wizard(io: &mut Io<'_>, models: &[ModelEntry]) -> Result<ModelChoice, Interrupted> {
    let pick = |io: &mut Io<'_>, message: &str, current: &str| -> Result<String, Interrupted> {
        let value = run(&mut wizard::model_picker(message, models, current), io)?;
        if value != wizard::CUSTOM_MODEL {
            return Ok(value);
        }
        let mut input: Input<'_> = wizard::model_id(current, &wizard::check_model_id);
        Ok(run(&mut input, io)?.trim().to_owned())
    };
    let primary = pick(io, "Primary model (what you talk to):", "glm-5.3")?;
    let subagent = pick(
        io,
        "Subagent model (background agents, Task tool):",
        "glm-5.2",
    )?;
    let flash = models
        .iter()
        .find(|m| m.id.to_lowercase().contains("flash"))
        .map_or(subagent.as_str(), |m| m.id.as_str());
    let fast = pick(io, "Fast model (haiku-class helpers, summaries):", flash)?;
    Ok(ModelChoice {
        primary,
        subagent,
        fast,
    })
}

fn expected(case: &Value) -> Result<Value, Interrupted> {
    if case.get("failed").is_some() || case.get("pending").is_some() {
        return Err(Interrupted);
    }
    Ok(case["answer"].clone())
}

/// Set to write what the prompts draw now into the golden files instead of comparing
/// (Node, which first recorded them, is gone; review the diff before committing it).
const RECORD: &str = "CDECK_RECORD_UI_GOLDENS";

fn check_file(raw: &str, path: &str, colour: bool) {
    let file: Value = serde_json::from_str(raw).unwrap();
    if std::env::var_os(RECORD).is_some() {
        record(&file, path, colour);
        return;
    }
    for case in file["cases"].as_array().unwrap() {
        let name = case["name"].as_str().unwrap();
        let mut got = rust_run(&file, case, colour);
        let steps = case["steps"].as_array().unwrap();
        // Node's last step holds whatever the final key wrote; so does ours.
        let want: Vec<&str> = steps.iter().map(|s| s["out"].as_str().unwrap()).collect();
        // Keys sent after the prompt has answered make nothing on screen.
        while got.steps.len() < want.len() && want[got.steps.len()].is_empty() {
            got.steps.push(String::new());
        }
        assert_eq!(
            got.steps.len(),
            want.len(),
            "{name}: the number of recorded steps"
        );
        for (n, (got, want)) in got.steps.iter().zip(&want).enumerate() {
            let key = if n == 0 {
                "(opening)".to_owned()
            } else {
                format!("{:?}", steps[n]["keys"])
            };
            assert_eq!(got, want, "{name}: bytes after step {n} {key}");
        }
        assert_eq!(got.outcome, expected(case), "{name}: the answer");
    }
}

/// Each case's steps replaced by what the prompts write now, keys and answers kept.
fn record(file: &Value, path: &str, colour: bool) {
    let mut out = file.clone();
    for case in out["cases"].as_array_mut().unwrap() {
        let got = rust_run(file, case, colour);
        let name = case["name"].as_str().unwrap_or_default().to_owned();
        let steps = case["steps"].as_array_mut().unwrap();
        assert!(
            got.steps.len() <= steps.len(),
            "{name}: more steps than recorded"
        );
        // Keys sent after the prompt has answered make nothing on screen.
        let mut drawn = got.steps.into_iter();
        for step in steps.iter_mut() {
            step["out"] = Value::String(drawn.next().unwrap_or_default());
        }
    }
    let path = format!("{}{path}", env!("CARGO_MANIFEST_DIR"));
    std::fs::write(&path, serde_json::to_string_pretty(&out).unwrap() + "\n").unwrap();
}

#[test]
fn every_prompt_and_menu_draws_what_was_recorded_with_colour() {
    check_file(COLOUR, COLOUR_PATH, true);
}

#[test]
fn every_prompt_and_menu_draws_what_was_recorded_without_colour() {
    check_file(PLAIN, PLAIN_PATH, false);
}

#[test]
fn the_banner_is_as_recorded_in_each_colour_mode_and_width() {
    let mut cases: Vec<Value> = serde_json::from_str(BANNER).unwrap();
    assert_eq!(cases.len(), 15);
    let recording = std::env::var_os(RECORD).is_some();
    for case in &mut cases {
        let mode = match case["mode"].as_str().unwrap() {
            "none" => Mode::None,
            "256" => Mode::Palette256,
            _ => Mode::Truecolor,
        };
        let columns = usize::try_from(case["columns"].as_u64().unwrap()).unwrap();
        let version = case["version"].as_str().unwrap();
        let drawn = banner::render_banner(columns, mode, version);
        if recording {
            case["text"] = drawn.into();
            continue;
        }
        assert_eq!(
            drawn,
            case["text"].as_str().unwrap(),
            "{mode:?} at {columns} columns"
        );
    }
    if recording {
        let text = serde_json::to_string_pretty(&cases).unwrap() + "\n";
        std::fs::write(BANNER_PATH, text).unwrap();
    }
}
