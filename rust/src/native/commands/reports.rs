//! Answers that are worked out from the session's log and from what it started with.
#![expect(
    clippy::unnecessary_wraps,
    reason = "reports have one shape, and some can fail"
)]

use super::table::ROWS;
use super::{At, Shown};
use crate::model::kinds::Kind;
use crate::native::boot::skills::first_sentence;
use crate::native::compact;
use crate::native::gate::hooks::listed::listed;
use crate::native::wake::{now_ms, span};
use crate::native::{goal, house, team, turn};
use crate::session::block::{Better, Block, Cell, Column, Ref, Unit};
use crate::session::ids::{ItemId, SessionId};
use crate::session::list::{Row, history};
use crate::session::log;
use crate::session::options::Chosen;
use crate::session::reading::{Glance, Reading as _, live, read};

/// The most that is said of one thing in a list.
pub const ABOUT: usize = 120;

fn table(title: &str, columns: &[&str], rows: Vec<Vec<Cell>>) -> Block {
    let columns = columns.iter().map(|label| Column {
        label: (*label).to_owned(),
        unit: None,
    });
    Block::Group {
        title: title.to_owned(),
        blocks: vec![Block::Table {
            columns: columns.collect(),
            rows,
        }],
        folded: false,
    }
}

fn words(text: impl Into<String>) -> Cell {
    Cell::Words(text.into())
}

/// Two columns: what something is called, and what there is to say of it.
pub fn pairs(title: &str, column: &str, rows: impl IntoIterator<Item = (String, String)>) -> Block {
    let rows = rows
        .into_iter()
        .map(|(name, says)| vec![words(name), words(says)]);
    table(title, &["", column], rows.collect())
}

pub fn help(at: &At, _: &str) -> Shown {
    let taken = at.cx.more.skills();
    let ours = ROWS
        .iter()
        .filter(|row| !taken.iter().any(|skill| skill.name == row.name));
    let ours = ours.map(|row| {
        let name = format!("/{} {}", row.name, row.takes);
        let mut says = row.about.to_owned();
        if !row.aliases.is_empty() {
            let also: Vec<String> = row.aliases.iter().map(|name| format!("/{name}")).collect();
            says = format!("{says} (also {})", also.join(", "));
        }
        (name.trim().to_owned(), says)
    });
    let mut blocks = vec![pairs("Commands", "", ours)];
    if !taken.is_empty() {
        blocks.push(Block::text(format!(
            "{} skills can be called up in the same way: /skills lists them. A message that begins with none of these goes to the model.",
            taken.len()
        )));
    }
    Ok(blocks)
}

#[expect(clippy::cast_precision_loss, reason = "a window is far below 2^53")]
pub fn tokens(bytes: usize) -> f64 {
    compact::tokens(bytes) as f64
}

#[expect(clippy::cast_precision_loss, reason = "a part of a hundred")]
const fn percent(part: u64) -> f64 {
    part as f64
}

/// What fills the window, by kind.
fn filled(parts: &[(&'static str, usize)], all: usize) -> Block {
    let column = |label: &str, unit: Option<Unit>| Column {
        label: label.to_owned(),
        unit,
    };
    let rows = parts.iter().filter(|(_, bytes)| *bytes > 0);
    let rows = rows.map(|(what, bytes)| {
        let part = 100 * bytes / all.max(1);
        vec![
            words(*what),
            Cell::Number(tokens(*bytes)),
            Cell::Number(percent(part as u64)),
        ]
    });
    Block::Table {
        columns: vec![
            column("what", None),
            column("about", Some(Unit::Tokens)),
            column("part", Some(Unit::Percent)),
        ],
        rows: rows.collect(),
    }
}

pub fn context(at: &At, _: &str) -> Shown {
    let events = at.events()?;
    let events = live(&events);
    let parts = at.window(&events)?.by_kind();
    let all: usize = parts.iter().map(|(_, bytes)| bytes).sum();
    let full = Glance::of(events.iter().copied()).out().room;
    let gauge = full.map(|full| Block::Measure {
        label: "the model's window".to_owned(),
        value: percent(full),
        unit: Unit::Percent,
        of: Some(100.0),
        marks: vec![],
        good: Better::Low,
    });
    let told = format!(
        "About {} in all, by the length of the text; what the provider counts is under /usage. /compact folds the conversation up.",
        Unit::Tokens.say(tokens(all))
    );
    let rest = [filled(&parts, all), Block::text(told)];
    Ok(gauge.into_iter().chain(rest).collect())
}

/// The daemon has the record, wherever this session runs.
pub async fn usage(at: &At) -> Shown {
    at.cx.team.used(&at.cx.journal.opened().id).await
}

pub fn status(at: &At, _: &str) -> Shown {
    let events = at.events()?;
    let opened = at.cx.journal.opened();
    let chosen = read::<Chosen>(&events);
    let now = at.cx.journal.now();
    let or = |word: Option<String>, none: &str| word.unwrap_or_else(|| none.to_owned());
    let mut rows = vec![
        ("name", now.title),
        ("session", opened.id.to_string()),
        ("state", now.state.word().to_owned()),
        (
            "harness",
            format!("{} {}", opened.harness, env!("CARGO_PKG_VERSION")),
        ),
        ("model", or(chosen.tier, turn::TIER)),
        (
            "effort",
            or(
                chosen.effort,
                "as the settings have it, else as the work asks",
            ),
        ),
        ("mode", at.cx.gate.mode().word().to_owned()),
        (
            "account",
            or(opened.profile.clone(), "whichever the router chooses"),
        ),
        ("folder", opened.cwd.display().to_string()),
        ("machine", opened.machine.clone()),
    ];
    let own = [
        chosen.writer,
        chosen
            .writer_effort
            .map(|effort| format!("{effort} effort")),
    ];
    let own: Vec<String> = own.into_iter().flatten().collect();
    if !own.is_empty() {
        rows.push(("written with", own.join(", ")));
    }
    if let Some(image) = &opened.image {
        rows.push(("container", image.clone()));
    }
    if let Some(full) = now.room {
        rows.push(("window", format!("{full}% full")));
    }
    if let Some(goal) = goal::standing(&live(&events)) {
        rows.push(("goal", goal.words()));
    }
    let rows = rows.into_iter().map(|(name, says)| (name.to_owned(), says));
    Ok(vec![pairs("This session", "", rows)])
}

/// How long ago something was.
fn ago(at_ms: u64) -> String {
    format!("{} ago", span(now_ms().saturating_sub(at_ms)))
}

fn child(at: &At, id: &SessionId, outcome: &str, at_work: bool) -> Vec<Cell> {
    let events = log::read(at.cx.journal.home(), id, 0).unwrap_or_default();
    let events_now = live(&events);
    let now = Glance::of(events_now.iter().copied()).out();
    let tries: Vec<String> = team::tries(&events_now)
        .into_iter()
        .map(|(tier, passed)| format!("{tier} {}", if passed { "passed" } else { "failed" }))
        .collect();
    let how = match (at_work, events.is_empty()) {
        (_, true) => "not on this machine",
        // It has asked something, or waits for a place.
        (true, _) => now.state.word(),
        (false, _) => "answered",
    };
    let link = Ref::Session {
        session: id.clone(),
    };
    vec![
        Cell::Link {
            text: outcome.to_owned(),
            link,
        },
        words(how),
        words(read::<Chosen>(&events).tier.unwrap_or_default()),
        words(tries.join(", ")),
        words(if events.is_empty() {
            String::new()
        } else {
            ago(now.at_ms)
        }),
    ]
}

pub fn agents(at: &At, _: &str) -> Shown {
    let events = at.events()?;
    let glance = Glance::of(live(&events));
    let rows: Vec<Vec<Cell>> = glance
        .children()
        .iter()
        .map(|(id, one)| child(at, id, &one.outcome, one.at_work))
        .collect();
    let mut blocks = Vec::new();
    if rows.is_empty() {
        blocks.push(Block::text("This session has started no children."));
    } else {
        blocks.push(table(
            "Children",
            &["outcome", "state", "model", "checks", "last sign of life"],
            rows,
        ));
    }
    Ok(blocks)
}

/// How long an item took, of what it was given.
fn took(row: &Row) -> String {
    format!("{} of {}", span(row.spent_ms), span(row.within_ms))
}

pub fn list(at: &At, item: &str) -> Shown {
    if !item.is_empty() {
        return life(at, item);
    }
    let rows = at.cx.journal.list(|list| list.at(now_ms()).rows());
    if rows.is_empty() {
        return Ok(vec![Block::text("Nothing is on the list.")]);
    }
    let rows = rows.iter().map(|row| {
        let state = match &row.why {
            Some(why) => format!("{} ({})", row.state, first_sentence(why, ABOUT)),
            None => row.state.to_owned(),
        };
        vec![
            words(row.id.0.clone()),
            words(row.rank.to_string()),
            words(first_sentence(&row.text, ABOUT)),
            words(row.kind.map_or("", Kind::as_str)),
            words(state),
            words(ago(row.since_ms)),
            words(took(row)),
            words(first_sentence(
                row.check.as_deref().unwrap_or_default(),
                ABOUT,
            )),
        ]
    });
    let columns = [
        "item", "priority", "what", "kind", "state", "since", "time", "check",
    ];
    Ok(vec![table(
        "The list, the next first",
        &columns,
        rows.collect(),
    )])
}

/// All that happened to one item, with who said it and when.
fn life(at: &At, item: &str) -> Shown {
    let id = ItemId::from(item);
    let row = at.cx.journal.list(|list| {
        let item = list.get(&id)?;
        Some(list.at(now_ms()).row(item))
    });
    let row = row.ok_or_else(|| format!("There is no item {item:?}: /list shows all."))?;
    let events = at.events()?;
    let steps = history(&live(&events), &id);
    let steps = steps.into_iter().map(|step| {
        let cells = [ago(step.at_ms), step.by, step.said];
        cells.map(words).into()
    });
    let mut blocks = vec![table(&row.text, &["when", "who", "what"], steps.collect())];
    let facts = [
        ("answers", row.words.clone().unwrap_or_default()),
        ("check", row.check.clone().unwrap_or_default()),
        ("time", took(&row)),
        ("attempts", row.tries.to_string()),
    ];
    let facts = facts.into_iter().filter(|(_, says)| !says.is_empty());
    blocks.push(pairs(
        "",
        "",
        facts.map(|(name, says)| (name.to_owned(), says)),
    ));
    Ok(blocks)
}

pub fn tasks(at: &At, _: &str) -> Shown {
    let events = at.events()?;
    let glance = Glance::of(live(&events));
    let mut blocks = Vec::new();
    let jobs = at.cx.jobs.running();
    if !jobs.is_empty() {
        let rows = jobs.iter().map(|job| {
            let since = u64::try_from(job.began.elapsed().as_millis()).unwrap_or(u64::MAX);
            vec![
                words(format!("#{}", job.pile)),
                words(first_sentence(&job.command, ABOUT)),
                words(span(since)),
            ]
        });
        let columns = ["output", "command", "for"];
        blocks.push(table("Commands that run", &columns, rows.collect()));
    }
    let laters = glance.laters();
    if !laters.is_empty() {
        let rows = laters.values().map(|later| {
            let left = later.due_ms.saturating_sub(now_ms());
            (
                format!("in {}", span(left)),
                first_sentence(&later.prompt, ABOUT),
            )
        });
        blocks.push(pairs("Wakes to come", "", rows));
    }
    let at_work = glance.children().values().filter(|one| one.at_work);
    let rows: Vec<_> = at_work
        .map(|one| (one.outcome.clone(), "at work".to_owned()))
        .collect();
    if !rows.is_empty() {
        blocks.push(pairs("Children (more under /agents)", "", rows));
    }
    if let Some(goal) = goal::standing(&live(&events)) {
        blocks.push(Block::text(format!("The goal: {}", goal.words())));
    }
    if blocks.is_empty() {
        blocks.push(Block::text(
            "Nothing runs in the background, and no wake is set.",
        ));
    }
    Ok(blocks)
}

pub fn mcp(at: &At, _: &str) -> Shown {
    let stands = at.cx.more.stands();
    if stands.is_empty() {
        return Ok(vec![Block::text(
            "No MCP server is set up here. Native reads those of Claude Code: .mcp.json in the project, and `claude mcp add`.",
        )]);
    }
    Ok(vec![pairs("MCP servers", "", stands)])
}

pub fn skills(at: &At, _: &str) -> Shown {
    let skills = at.cx.more.skills();
    if skills.is_empty() {
        return Ok(vec![Block::text("There are no skills here.")]);
    }
    let rows = skills.iter().map(|skill| {
        let by = if skill.offered {
            ""
        } else {
            " (only you call it up)"
        };
        let about = first_sentence(&skill.about, ABOUT);
        (format!("/{}", skill.name), format!("{about}{by}"))
    });
    Ok(vec![pairs("Skills", "", rows)])
}

pub fn hooks(at: &At, _: &str) -> Shown {
    let laws = at.cx.gate.laws();
    let rows: Vec<Vec<Cell>> = listed(&laws.hooks).into_iter().map(row_of).collect();
    let mut blocks = vec![if rows.is_empty() {
        Block::text("No hook runs here.")
    } else {
        table("Hooks", &["when", "for", "runs", "whose"], rows)
    }];
    blocks.extend(laws.hooks.notes.iter().map(Block::text));
    Ok(blocks)
}

fn row_of(four: [String; 4]) -> Vec<Cell> {
    four.into_iter().map(Cell::Words).collect()
}

pub fn permissions(at: &At, _: &str) -> Shown {
    let laws = at.cx.gate.laws();
    let list = |all: Vec<String>| {
        if all.is_empty() {
            "nothing".to_owned()
        } else {
            all.join(", ")
        }
    };
    let [deny, ask, allow] = laws.rules.texts();
    let roots: Vec<String> = laws
        .fence
        .roots()
        .map(|r| r.display().to_string())
        .collect();
    let rows = [
        ("mode", at.cx.gate.mode().word().to_owned()),
        ("always refused", list(deny)),
        ("asked about", list(ask)),
        ("allowed", list(allow)),
        ("you allowed here", list(at.cx.gate.grants.words())),
        ("commands may write in", list(roots)),
    ];
    let rows = rows.map(|(name, says)| (name.to_owned(), says));
    Ok(vec![
        pairs("What may be done", "", rows),
        Block::text(
            "The rules are those of Claude Code's settings files; /mode changes how much is asked.",
        ),
    ])
}

pub fn remember(at: &At, rest: &str) -> Shown {
    house::answers(&format!("remember {rest}"), &at.places(), &at.env)
}

pub fn rules(at: &At, rest: &str) -> Shown {
    house::answers(&format!("rules {rest}"), &at.places(), &at.env)
}

pub fn the_house(at: &At, rest: &str) -> Shown {
    house::answers(&format!("house {rest}"), &at.places(), &at.env)
}
