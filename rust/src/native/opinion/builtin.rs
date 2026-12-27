//! The skills, rules and guards that ship with cdeck: a pack in the binary, unpacked into a folder
//! of cdeck's own, and the commands that are made of it. A skill of the same name in the
//! person's folder or the project comes before the one here.

use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::path::{Component, Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use futures_util::stream::{self, StreamExt as _};
use serde_json::{Map, Value, json};
use sha2::{Digest as _, Sha256};

use crate::model::paths::hex;
use crate::model::proc;
use crate::native::boot::skills::Skill;

/// The folder below the cdeck home. cdeck writes it whole: nobody else keeps anything there.
pub const FOLDER: &str = "skills";
/// Which pack is unpacked there.
const VERSION: &str = ".version";
const MAGIC: &[u8] = b"CDSK1\n";
/// No pack of ours comes near this; a larger one is damaged.
const UNPACKED_MAX: usize = 32 * 1024 * 1024;
const PROBE: Duration = Duration::from_secs(10);
/// The guards' registrations, as the skills repository writes them for Claude Code.
pub const SNIPPET: &str = "ai-rules/hooks/settings.snippet.json";
/// The rules, one file an area.
pub const RULES: &str = "ai-rules/rules";
/// What a skill made for itself beside its files, and keeps.
const ENVIRONMENT: &str = "arch-review/.venv";

/// Made by `rust/bench/skills.py`.
const SHIPPED: &[u8] = include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/assets/skills.bin"));

/// What a command of cdeck's own is made of.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Made {
    /// Another name for a skill of the pack.
    Alias(&'static str),
    /// A skill under this very name in the pack.
    Packed,
    /// A skill whose text is written here.
    Ours(&'static str),
}

pub const COMMANDS: [(&str, Made); 10] = [
    ("plan", Made::Packed),
    ("review", Made::Alias("arch-review")),
    ("finish", Made::Ours(FINISH)),
    ("incident", Made::Ours(INCIDENT)),
    ("retro", Made::Ours(RETRO)),
    ("handover", Made::Ours(HANDOVER)),
    ("patent", Made::Alias("patent-builder")),
    ("where", Made::Alias("distributed_caps")),
    ("loop", Made::Ours(LOOP)),
    ("code-review", Made::Ours(REVIEW)),
];

const FINISH: &str = "---
description: Close the batch in hand with evidence, before anything is called done.
---
# Finish

## Considerations
Read `${CLAUDE_SKILL_DIR}/../plan/considerations.md`. In `tmp/finish.md`, under `## Considerations`,
give a table of the rows that the changed paths touch: the row, what was done about it, the call
that shows it. A row that does not apply needs its reason in a few words.

## Checklist
In the same file under `## Checklist`, one row each: the outcome seen in the running system; the
guard of each touched seam green, and shown to fail once; goldens and fixtures that moved; a
duplicate you met, fixed; docs in the same change.

## Reader
Give one fresh child the diff, the asks and the rules of the areas touched, and none of your
reasoning. It quotes file and line. Fix or answer each quote.

## Report
Under `## Report`: how far it got (wired, committed, pushed, released, installed, running), what
ran with its exit codes, what was not verified, what is still owed. Answer every ask.
";

/// The exits of `/finish`, judged like any skill's.
const FINISH_PLAYBOOK: &str = r#"{
  "document": "tmp/finish.md",
  "phases": [
    { "id": "considerations", "section": "Considerations", "exit": [
      { "read": "${CLAUDE_SKILL_DIR}/../plan/considerations.md" },
      { "table": "Considerations" } ] },
    { "id": "checklist", "section": "Checklist", "exit": [ { "table": "Checklist" } ] },
    { "id": "reader", "section": "Reader", "exit": [
      { "reader": "Which rule of the touched areas does this diff break? Quote file and line." } ] },
    { "id": "report", "section": "Report", "exit": [ { "file": { "headings": ["Report"] } } ] }
  ]
}
"#;

const INCIDENT: &str = "---
description: Find and write down the cause of a failure before anything is changed to fix it.
---
# Incident

Before the first edit that fixes: read the failing unit's own logs and state, then write the cause
with its evidence in `tmp/postmortem-<date>.md`, from
`${CLAUDE_SKILL_DIR}/../ai-rules/templates/post-mortem.md`. Read the one unit that failed before
any total. Fix at the source, with a test that fails without the fix and a guard that keeps the
class closed. If you cannot show the cause, say so and name the instrument that would.
";

const RETRO: &str = "---
description: Turn the patterns of a costly stretch of work into guards.
---
# Retro

Look at patterns, not single bugs. Read every figure from git, the open list and the session logs,
never from memory. Write it from `${CLAUDE_SKILL_DIR}/../ai-rules/templates/retro.md` in `tmp/`.
Each pattern ends in a guard, a rule, a lint or a doc change made now, with a planted failure that
proves a guard bites. Say what is not done.
";

const HANDOVER: &str = "---
description: Write what a successor needs, so that nothing is acted on from memory.
---
# Handover

Rewrite `tmp/HANDOVER.md` from `${CLAUDE_SKILL_DIR}/../ai-rules/templates/HANDOVER.md`. Take each
line from a call made now: the released and pushed commits, unpushed commits and why each is held,
uncommitted paths and whose they are, running jobs, open counts, the next three actions, what was
not verified, guards switched off.
";

const REVIEW: &str = "---
description: Have fresh eyes look for what is wrong in a change: /code-review [what] [--fix].
---
# Code review

The words after the command say what to look at: files, a commit, a range. Without them it is what
this session has changed, else what git shows as not committed. Have one child read it that has not
seen how it was made: `task` with the role `reader` for this session's own changes, else one without
paths, whose brief names what to read and what was wanted. Look for what is wrong: a wrong result, a
crash, lost data, a hole, a broken contract, a case that was forgotten. Leave taste out. Check each
finding yourself in the code before you pass it on, and drop what does not hold. Give what is left,
worst first, each with path:line, what goes wrong and with which input. Change nothing, unless
`--fix` is there: then fix what you confirmed and show that it holds.
";

const LOOP: &str = "---
description: Do a piece of work again and again: /loop 5m <what>, or without a time at your own pace.
---
# Loop

The words after the command are a time such as `30s`, `5m` or `2h`, if they begin with one, and what
to do. Do it once now. Then set the next wake with `later`, with the time that was given; without
one, choose it by how soon there can be something new, and by any limit the user has set. Its
`prompt` is what to do, word for word, with \"then set the next wake\" and what the next round
has to know. Where a command can tell whether there is anything to do, give it as `check`. End the
turn. When nothing is left to do, say so and set no wake.
";

#[derive(Debug, PartialEq, Eq)]
struct Entry<'a> {
    /// From the skills folder, with `/`.
    path: &'a str,
    is_program: bool,
    data: &'a [u8],
}

/// The files of a pack: for each a line `x 12 path/of/it`, and its 12 bytes (`-` in place of `x`
/// for one that is no program).
fn entries(mut rest: &[u8]) -> Option<Vec<Entry<'_>>> {
    let is_inside = |path: &&str| {
        let mut parts = Path::new(path).components();
        !path.contains(['\\', ':']) && parts.all(|c| matches!(c, Component::Normal(_)))
    };
    let mut files = Vec::new();
    while !rest.is_empty() {
        let (head, after) = rest.split_at_checked(rest.iter().position(|b| *b == b'\n')?)?;
        let mut words = std::str::from_utf8(head).ok()?.splitn(3, ' ');
        let is_program = words.next()? == "x";
        let len: usize = words.next()?.parse().ok()?;
        let path = words.next().filter(|p| !p.is_empty()).filter(is_inside)?;
        let (data, next) = after.get(1..)?.split_at_checked(len)?;
        files.push(Entry {
            path,
            is_program,
            data,
        });
        rest = next;
    }
    Some(files)
}

fn unpack(pack: &[u8], into: &Path) -> Result<(), String> {
    let damaged = || "the skills that come with cdeck are damaged: install it again".to_owned();
    let packed = pack.strip_prefix(MAGIC).ok_or_else(damaged)?;
    let payload = miniz_oxide::inflate::decompress_to_vec_zlib_with_limit(packed, UNPACKED_MAX)
        .map_err(|_| damaged())?;
    let mut files = entries(&payload).ok_or_else(damaged)?;
    let names: Vec<String> = COMMANDS
        .iter()
        .map(|(name, _)| format!("{name}/SKILL.md"))
        .collect();
    let ours = COMMANDS.iter().zip(&names);
    files.extend(ours.filter_map(|((_, made), path)| match made {
        Made::Ours(text) => Some(Entry {
            path,
            is_program: false,
            data: text.as_bytes(),
        }),
        _ => None,
    }));
    files.push(Entry {
        path: "finish/playbook.json",
        is_program: false,
        data: FINISH_PLAYBOOK.as_bytes(),
    });
    for file in files {
        let path = into.join(file.path);
        let put = || -> std::io::Result<()> {
            std::fs::create_dir_all(path.parent().unwrap_or(into))?;
            std::fs::write(&path, file.data)?;
            if file.is_program {
                crate::accounts::fsx::set_mode(&path, 0o755)?;
            }
            Ok(())
        };
        put().map_err(|error| format!("{}: {error}", path.display()))?;
    }
    Ok(())
}

/// Unpack the skills into cdeck's folder when another version is there, whole or not at all.
/// Blocking.
pub fn install(home: &Path) -> Result<(), String> {
    install_from(SHIPPED, home)
}

fn install_from(pack: &[u8], home: &Path) -> Result<(), String> {
    let mut hash = Sha256::new();
    hash.update(pack);
    hash.update(FINISH_PLAYBOOK);
    for (_, made) in COMMANDS {
        if let Made::Ours(text) = made {
            hash.update(text);
        }
    }
    let version = hex(&hash.finalize());
    let dir = home.join(FOLDER);
    let is_current = || std::fs::read_to_string(dir.join(VERSION)).is_ok_and(|v| v == version);
    if is_current() {
        return Ok(());
    }
    let beside = |what: &str| home.join(format!("{FOLDER}.{what}-{}", std::process::id()));
    let (new, old) = (beside("new"), beside("old"));
    let failed = |error: std::io::Error| format!("{}: {error}", dir.display());
    let swap = || -> Result<(), String> {
        std::fs::create_dir_all(&new).map_err(failed)?;
        unpack(pack, &new)?;
        std::fs::write(new.join(VERSION), &version).map_err(failed)?;
        if dir.exists() {
            std::fs::rename(&dir, &old).map_err(failed)?;
        }
        let kept = old.join(ENVIRONMENT);
        let place = new.join(ENVIRONMENT);
        if kept.exists() && place.parent().is_some_and(Path::exists) {
            std::fs::rename(kept, place).map_err(failed)?;
        }
        std::fs::rename(&new, &dir).map_err(failed)
    };
    let done = swap();
    if done.is_err() && !dir.exists() {
        // As it was before.
        let _ = std::fs::rename(&old, &dir);
    }
    for gone in [&new, &old] {
        let _ = std::fs::remove_dir_all(gone);
    }
    // Another cdeck may have been first.
    done.or_else(|error| if is_current() { Ok(()) } else { Err(error) })
}

/// The short names, after everybody's skills are in: `/review` runs whichever `arch-review` won.
pub fn alias(found: &mut BTreeMap<String, Skill>) {
    for (name, made) in COMMANDS {
        let Made::Alias(of) = made else {
            continue;
        };
        if let Some(skill) = found.get(of).filter(|_| !found.contains_key(name)) {
            let skill = Skill {
                name: name.to_owned(),
                offered: false,
                ..skill.clone()
            };
            found.insert(name.to_owned(), skill);
        }
    }
}

/// The names of the guards that a hook entry runs: `*.py` in a `hooks` folder.
fn guards_of(hook: &Value) -> Vec<&str> {
    let args = hook.get("args").and_then(Value::as_array);
    let texts = hook
        .get("command")
        .into_iter()
        .chain(args.into_iter().flatten());
    let words = texts
        .filter_map(Value::as_str)
        .flat_map(|text| text.split([' ', '"', '\'']));
    words
        .filter_map(|word| {
            let (folder, file) = word.rsplit_once(['/', '\\'])?;
            let is_script = Path::new(file).extension().is_some_and(|e| e == "py");
            (is_script && folder.ends_with("hooks")).then_some(file)
        })
        .collect()
}

/// Each hook entry of a settings file, with the moment it is for.
fn each_hook(file: &Value) -> impl Iterator<Item = (&str, &Value, &Value)> {
    let events = file.get("hooks").and_then(Value::as_object);
    events.into_iter().flatten().flat_map(|(event, groups)| {
        let groups = groups.as_array().into_iter().flatten();
        groups.flat_map(move |group| {
            let hooks = group.get("hooks").and_then(Value::as_array);
            let hooks = hooks.into_iter().flatten();
            hooks.map(move |hook| (event.as_str(), group, hook))
        })
    })
}

/// Guards of the pack that Native holds by itself: `task` takes no ninth child and none without
/// its outcome, evidence and tier.
const HELD: &[&str] = &["agent_cap.py"];

/// The guards that ship, as a settings file, without [`HELD`] and those that `theirs` (settings and plugin
/// files) run already at the same moment; `None` when none is left. `dir` is the unpacked folder.
/// Their command is `python3`, for which the caller puts the one that [`python`] finds.
#[must_use]
pub fn hooks(dir: &Path, theirs: &[&Value]) -> Option<Value> {
    let snippet = std::fs::read(dir.join(SNIPPET)).ok();
    let snippet: Value = snippet
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default();
    let is_theirs = |event: &str, guard: &str| {
        let mut all = theirs.iter().flat_map(|file| each_hook(file));
        all.any(|(at, _, hook)| at == event && guards_of(hook).contains(&guard))
    };
    let left: Vec<_> = each_hook(&snippet)
        .filter(|(event, _, hook)| {
            let guards = guards_of(hook);
            !guards
                .iter()
                .any(|g| HELD.contains(g) || is_theirs(event, g))
        })
        .collect();
    if left.is_empty() {
        return None;
    }
    let placed = |text: &str| {
        text.replace("__AI_RULES__", &dir.join("ai-rules").to_string_lossy())
            .replace("__SKILLS__", &dir.to_string_lossy())
    };
    let mut events: Map<String, Value> = Map::new();
    for (event, group, hook) in left {
        let mut hook = hook.clone();
        for arg in hook
            .get_mut("args")
            .and_then(Value::as_array_mut)
            .into_iter()
            .flatten()
        {
            if let Some(text) = arg.as_str() {
                *arg = placed(text).into();
            }
        }
        let matcher = group.get("matcher").cloned().unwrap_or_else(|| json!(""));
        let of = events.entry(event).or_insert_with(|| json!([]));
        if let Some(of) = of.as_array_mut() {
            of.push(json!({ "matcher": matcher, "hooks": [hook] }));
        }
    }
    Some(json!({ "hooks": events }))
}

/// What is said when the guards of the file that [`hooks`] made have no Python.
#[must_use]
pub fn off(ours: &Value) -> String {
    let mut guards: Vec<&str> = each_hook(ours).flat_map(|(_, _, h)| guards_of(h)).collect();
    guards.sort_unstable();
    guards.dedup();
    format!(
        "There is no Python 3.11 or newer on the PATH, so these guards are off: {}.",
        guards.join(", ")
    )
}

/// Whether a guard that ships has anything to say in this project. The handover's only prints
/// its two files, and at a session's start a person waits for it. What the test guard holds,
/// Native's gate holds by the log (04.2), so it runs where a project has given it settings.
#[must_use]
pub fn has_work(script: &str, root: &Path) -> bool {
    let reads: &[&str] = match script.rsplit(['/', '\\']).next() {
        Some("session_handover.py") => &["tmp/HANDOVER.md", ".cdeck/space.toml"],
        Some("test_scope.py") => &[".cdeck/test_scope.toml"],
        _ => return true,
    };
    reads.iter().any(|file| root.join(file).is_file())
}

/// A Python of 3.11 or newer on `path`, as the program itself and not a shim.
#[must_use]
pub async fn python(path: &OsStr) -> Option<PathBuf> {
    let probe = "import sys; print(sys.executable); sys.exit(sys.version_info < (3, 11))";
    let end = std::env::consts::EXE_SUFFIX;
    let names = [
        "python3",
        "python3.14",
        "python3.13",
        "python3.12",
        "python3.11",
        "python",
    ];
    let folders: Vec<PathBuf> = std::env::split_paths(path).collect();
    let programs = names
        .iter()
        .flat_map(|name| folders.iter().map(move |d| d.join(format!("{name}{end}"))));
    let programs = programs.filter(|program| program.is_file());
    let asked = stream::iter(programs.collect::<Vec<_>>()).filter_map(|program| async move {
        let mut ask = Command::new(program);
        ask.args(["-I", "-c", probe]);
        let ran = proc::awaited(ask, None, PROBE).await.ok()?;
        let found = ran.stdout.trim();
        (ran.ok && !found.is_empty()).then(|| PathBuf::from(found))
    });
    std::pin::pin!(asked).next().await
}

#[cfg(test)]
#[path = "builtin_tests.rs"]
mod tests;
