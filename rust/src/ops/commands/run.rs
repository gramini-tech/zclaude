//! `cdeck run "<prompt>"`: one prompt to a session, its answer on standard output. The session
//! is one like any other: it can be watched and answered elsewhere meanwhile, and gone on with
//! afterwards.

use std::io::IsTerminal as _;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::model::cli::{self, CliError, Outcome, Parsed, exit};
use crate::model::env::Env;
use crate::session::block::Block;
use crate::session::event::{Fault, TurnEnd};
use crate::session::talk::Talk;

mod answer;
mod asked;
mod given;
mod piped;
mod watch;
mod which;

use answer::Form;
use asked::{Asked, parse};
use piped::piped;
use watch::{End, Watch, print};

/// The session waits for an answer that nobody here can give.
const WAITING: i32 = 3;
/// How long the first of what is piped in may take when there is a prompt without it.
const FIRST: Duration = Duration::from_secs(3);
/// How long the daemon may take to start.
const START: Duration = Duration::from_secs(15);

/// The prompt with what is piped in, which goes with it or is it.
fn prompted(prompt: String) -> Result<String, CliError> {
    let own = Some(prompt)
        .filter(|prompt| prompt != "-")
        .unwrap_or_default();
    let piped = if std::io::stdin().is_terminal() {
        String::new()
    } else {
        piped(std::io::stdin(), (!own.is_empty()).then_some(FIRST))?.unwrap_or_else(|| {
            cli::warn("Nothing was piped in, so the prompt goes as it is.");
            String::new()
        })
    };
    let parts = [own.as_str(), piped.trim_end()].into_iter();
    let whole: Vec<&str> = parts.filter(|part| !part.trim().is_empty()).collect();
    if whole.is_empty() {
        return Err(CliError::usage("There is no prompt.")
            .with_hint("For example: cdeck run \"fix the failing test\""));
    }
    Ok(whole.join("\n\n"))
}

pub fn run(parsed: &Parsed, env: &Env) -> Outcome {
    let mut asked = parse(&parsed.passthrough)?;
    let form = asked.schema.as_deref().map(Form::read).transpose()?;
    asked.prompt = prompted(std::mem::take(&mut asked.prompt))?;
    asked.prompt.extend(form.as_ref().map(Form::wish));
    let home = super::home(env)?;
    let _ = crate::launch::ensure_router(&home, env, START);
    let mut talk = which::session(&home, &asked)?;
    let began = Instant::now();
    let steps = std::io::stderr().is_terminal() && !asked.json && !parsed.flag("quiet");
    let mut watch = followed(&mut talk, &asked, steps)?;
    let value = form.map(|form| fitting(&form, &mut talk, &mut watch));
    let value = value.transpose()?.flatten();
    let end = outcome(watch.end.take(), &talk.name());
    if asked.result {
        let how = end
            .as_ref()
            .map_or_else(ToString::to_string, |code| how(*code).to_owned());
        let seconds = began.elapsed().as_secs();
        let whole = answer::whole(&talk.name(), &watch, value.as_ref(), &how, seconds);
        print(&whole);
    } else if let Some(value) = value.filter(|_| !asked.json) {
        print(&value);
    }
    end
}

/// Say the prompt, and tell what comes of it until it is over.
fn followed(talk: &mut Talk, asked: &Asked, steps: bool) -> Result<Watch, CliError> {
    talk.note.iter().for_each(|note| cli::warn(note));
    let item = talk.say(&[Block::text(&asked.prompt)])?;
    let mut watch = Watch::of(item, asked.tells(), steps);
    stop_on_ctrl_c(talk.clone(), Arc::clone(&watch.is_between));
    if steps && let Ok(Some(waits)) = talk.waits() {
        cli::info(&waits);
    }
    talk.follow(&mut |value| watch.take(value))?;
    if steps {
        let name = talk.name();
        cli::info(&format!("Go on with it: cdeck run --resume {name} \"…\""));
    }
    Ok(watch)
}

const fn how(code: i32) -> &'static str {
    if code == exit::OK { "done" } else { "stopped" }
}

/// The answer in its form, asked for again where it is not; `None` for a run that did not get to one.
fn fitting(form: &Form, talk: &mut Talk, watch: &mut Watch) -> Result<Option<Value>, CliError> {
    let mut tries = 0;
    loop {
        if watch.end != Some(End::Turn(TurnEnd::Done)) {
            return Ok(None);
        }
        let whole = form.value(&watch.answer());
        let why = match whole.or_else(|_| form.value(&watch.last)) {
            Ok(value) => return Ok(Some(value)),
            Err(why) => why,
        };
        if tries == answer::TRIES {
            return Err(CliError::internal(format!(
                "The answer does not have the form that was asked for. {why}"
            ))
            .with_hint(format!("The session is {}; its work is done.", talk.name())));
        }
        tries += 1;
        watch.next(talk.say(&[Block::text(answer::again(&why))])?);
        talk.follow(&mut |value| watch.take(value))?;
    }
}

/// What this command answers with.
fn outcome(end: Option<End>, name: &str) -> Outcome {
    match end {
        Some(End::Turn(TurnEnd::Done)) | None => Ok(exit::OK),
        Some(End::Turn(TurnEnd::Stopped)) => Ok(exit::INTERRUPTED),
        Some(End::Closed) => {
            cli::warn("The session was ended before this was done.");
            Ok(exit::INTERRUPTED)
        }
        Some(End::Turn(TurnEnd::Failed(fault))) => Err(failed(fault)),
        Some(End::Turn(other)) => Err(CliError::internal(format!(
            "The turn ended: {}",
            word_of(&other)
        ))),
        Some(End::Asked(title)) => Err(CliError::new(
            WAITING,
            format!("It waits for an answer: {title}"),
        )
        .with_hint(format!("The session is {name}; answer it in `cdeck open`."))),
    }
}

fn word_of(end: &TurnEnd) -> String {
    match serde_json::to_value(end) {
        Ok(Value::String(word)) => word,
        Ok(other) => other.to_string(),
        Err(_) => String::new(),
    }
}

fn failed(fault: Fault) -> CliError {
    let error = CliError::internal(fault.what);
    if fault.next.is_empty() {
        error
    } else {
        error.with_hint(fault.next)
    }
}

/// Ctrl-C ends the turn and lets its end be read; a second one leaves at once, and so does the
/// first where no turn runs.
fn stop_on_ctrl_c(talk: Talk, is_between: Arc<AtomicBool>) {
    std::thread::spawn(move || {
        let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
        else {
            return;
        };
        if runtime.block_on(tokio::signal::ctrl_c()).is_err() {
            return;
        }
        let has_turn = !is_between.load(Ordering::SeqCst);
        if has_turn && talk.stop().is_ok() && runtime.block_on(tokio::signal::ctrl_c()).is_err() {
            return;
        }
        std::process::exit(exit::INTERRUPTED);
    });
}

#[cfg(test)]
mod tests {
    use std::io::Write as _;

    use super::*;

    #[test]
    fn a_pipe_that_is_left_open_does_not_hold_the_prompt_up() {
        let soon = Some(Duration::from_millis(50));
        let (open, held) = std::io::pipe().unwrap();
        assert_eq!(piped(open, soon).unwrap(), None);
        drop(held);
        let (open, mut slow) = std::io::pipe().unwrap();
        slow.write_all(b"a").unwrap();
        let late = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(200));
            slow.write_all(b"b").unwrap();
        });
        assert_eq!(piped(open, soon).unwrap(), Some("ab".to_owned()));
        late.join().unwrap();
        assert_eq!(piped(&b""[..], soon).unwrap(), Some(String::new()));
        assert_eq!(piped(&b"all"[..], None).unwrap(), Some("all".to_owned()));
        assert!(piped(&b"\xff"[..], None).is_err());
    }
}
