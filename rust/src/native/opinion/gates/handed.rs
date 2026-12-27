//! What a command hands on to be run, a string or a shell script, so that it is judged too.

use std::path::PathBuf;

use super::line::{Run, SHELLS};
use crate::native::tools::resolve;

/// How large a script may be.
const SCRIPT_MAX: u64 = 512 * 1024;

/// The command line that a shell or another machine is handed as text.
pub(super) fn given(part: &str, words: &[String]) -> Option<String> {
    let program = words.first()?.as_str();
    let takes_text = program == "eval"
        || (SHELLS.contains(&program)
            && words
                .iter()
                .any(|w| w.starts_with('-') && !w.starts_with("--") && w.contains('c')));
    if (takes_text || program == "ssh")
        && let Some(text) = quoted(part)
    {
        return Some(text);
    }
    if program != "ssh" {
        return None;
    }
    // Without quotes: what follows the host.
    let mut rest = words.iter().skip(1).skip_while(|w| w.starts_with('-'));
    rest.next()?;
    let rest: Vec<&str> = rest.map(String::as_str).collect();
    (!rest.is_empty()).then(|| rest.join(" "))
}

/// From the first quote of the command to the last one of its kind.
fn quoted(part: &str) -> Option<String> {
    let start = part.find(['"', '\''])?;
    let quote = part.get(start..)?.chars().next()?;
    let end = part.rfind(quote)?;
    part.get(start + 1..end).map(str::to_owned)
}

/// The shell script a command runs, with its text.
pub(super) fn script_of(run: &Run) -> Option<(PathBuf, String)> {
    let program = run.program();
    let name = if SHELLS.contains(&program) || matches!(program, "source" | ".") {
        run.args().iter().find(|w| !w.starts_with('-'))?.clone()
    } else if [".sh", ".bash", ".zsh"]
        .iter()
        .any(|end| program.ends_with(end))
    {
        let written = run.text.split_whitespace().find(|w| w.ends_with(program));
        written?.to_owned()
    } else {
        return None;
    };
    let path = resolve(&run.at, &name);
    let is_small = path
        .metadata()
        .is_ok_and(|m| m.is_file() && m.len() <= SCRIPT_MAX);
    let text = is_small.then(|| std::fs::read_to_string(&path).ok())??;
    Some((path, text))
}
