//! A text as its paragraphs.

use super::asked::entry;

/// The paragraphs of a text without its code. An entry of a list is one, with the lines that go on
/// with it.
pub(super) fn blocks(text: &str) -> Vec<&str> {
    let (mut out, mut open) = (Vec::new(), None::<(usize, usize)>);
    let (mut at, mut is_code) = (0, false);
    for whole in text.split_inclusive('\n') {
        let line = whole.trim();
        let from = at + (whole.len() - whole.trim_start().len());
        at += whole.len();
        let is_fence = line.starts_with("```") || line.starts_with("~~~");
        is_code ^= is_fence;
        if is_fence || is_code || line.is_empty() {
            out.extend(open.take());
            continue;
        }
        if line.starts_with('#') || entry(line).is_some() {
            out.extend(open.take());
        }
        let first = open.map_or(from, |(first, _)| first);
        open = Some((first, from + line.len()));
        if line.starts_with('#') {
            out.extend(open.take());
        }
    }
    out.extend(open);
    let cut = out.into_iter().filter_map(|(from, to)| text.get(from..to));
    cut.collect()
}
