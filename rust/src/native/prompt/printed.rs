//! The output of the commands that the text of a skill wants run before a model reads it.

use std::time::Duration;

use crate::native::boot::skills::fill::commands;
use crate::native::gate::act::Act;
use crate::native::tools::Cx;
use crate::native::tools::shell::{Came, quietly};
use crate::session::block::say_all;
use crate::session::event::RunEnd;

/// A command that takes longer has no output for the text.
const LIMIT: Duration = Duration::from_secs(120);

/// The text with the output of the commands that it wants run first.
pub async fn with_output(text: String, why_not: Option<&str>, cx: &Cx) -> String {
    let mut out = String::with_capacity(text.len());
    let mut at = 0;
    for (place, run) in commands(&text) {
        out.push_str(text.get(at..place.start).unwrap_or_default());
        at = place.end;
        let said = match why_not {
            Some(why) => Err(why.to_owned()),
            None => printed(&run, cx).await,
        };
        out.push_str(&said.unwrap_or_else(|why| format!("[`{run}` was not run: {why}]")));
    }
    out.push_str(text.get(at..).unwrap_or_default());
    out
}

/// What a command prints, if it may be run: it is judged like one of the model's own.
async fn printed(run: &str, cx: &Cx) -> Result<String, String> {
    let act = Act::run(run, None);
    if let Err(done) = cx.gate.foreign(vec![act], None, cx).await {
        return Err(match done.how {
            RunEnd::Denied(why) => why,
            _ => say_all(&done.shown),
        });
    }
    let (came, output) = quietly(run, LIMIT, cx).await;
    let output = output.trim_end();
    Ok(match came {
        Came::Passed => output.to_owned(),
        _ => format!("{output}\n[`{run}` {}]", came.words().0),
    })
}
