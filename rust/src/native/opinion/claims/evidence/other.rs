//! The calls that ran no command, as they are named to whoever judges the work.

use super::super::super::{Step, is_scratch};
use super::super::cut;
use super::{RESULT, in_words};
use crate::native::tools::{self, Touch};

const INPUT: usize = 200;
/// As much of what a search found, which shows that something is there or is not.
const FOUND: usize = 300;

/// What a call did that ran no command: the files it changed, or what it asked for outside this
/// machine's files.
pub(super) fn other(step: &Step<'_>) -> Option<String> {
    let touched = step.touched.iter().map(|t| t.path.as_str());
    let paths: Vec<&str> = touched.filter(|path| !is_scratch(path)).collect();
    if !paths.is_empty() {
        let paths = cut(&paths.join(", "), RESULT);
        return Some(format!("[then it changed {paths}]"));
    }
    if step.name == "look" {
        return Some(looked(step));
    }
    let is_seen = tools::find(step.name).is_some_and(|t| t.touch(step.input) != Touch::Read);
    let (what, how) = (cut(&step.input.to_string(), INPUT), in_words(step.how));
    (is_seen && step.touched.is_empty()).then(|| format!("[{} {what}: {how}]", step.name))
}

/// What a call looked at, with what it found where it searched or listed. What a file holds is not
/// repeated.
fn looked(step: &Step<'_>) -> String {
    let asked = step.input.to_string();
    let has_searched = ["\"find\"", "\"glob\"", "\"list\""]
        .iter()
        .any(|word| asked.contains(word));
    let found = if has_searched {
        format!("\n{}", cut(&step.said(), FOUND))
    } else {
        String::new()
    };
    let how = in_words(step.how);
    format!("[look {}: {how}]{found}", cut(&asked, INPUT))
}
