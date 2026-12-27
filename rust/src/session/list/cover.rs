//! What a request asks for that no item of the list answers. An item quotes the words that it
//! answers, so this is a comparison of words, and nobody's opinion.

/// A request of fewer points needs no list.
const POINTS: usize = 3;
/// So many words in a row are a quote; the whole of a shorter point or quote.
const RUN: usize = 4;

/// The words of a text, without their signs.
#[must_use]
pub fn words(text: &str) -> Vec<String> {
    let words = text.split(|c: char| !c.is_alphanumeric());
    words
        .filter(|word| !word.is_empty())
        .map(str::to_lowercase)
        .collect()
}

/// The points of `request` that are in none of `quotes`, in order.
#[must_use]
pub fn uncovered<'a>(request: &'a str, quotes: &[&str]) -> Vec<&'a str> {
    let points = points(request);
    if points.len() < POINTS {
        return Vec::new();
    }
    let quotes: Vec<Vec<String>> = quotes.iter().map(|quote| words(quote)).collect();
    let is_left = |point: &&str| {
        let point = words(point);
        !quotes.iter().any(|quote| is_quoted(&point, quote))
    };
    points.into_iter().filter(is_left).collect()
}

/// Whether both have a run of words in common: `RUN` of them, or all of the shorter one.
fn is_quoted(point: &[String], quote: &[String]) -> bool {
    let run = RUN.min(point.len()).min(quote.len());
    let is_in_quote = |words: &[String]| quote.windows(run).any(|own| own == words);
    run > 0 && point.windows(run).any(is_in_quote)
}

/// The entries of a request's lists, or its sentences where it has none.
#[must_use]
pub fn points(request: &str) -> Vec<&str> {
    let mut is_code = false;
    let lines: Vec<&str> = request
        .lines()
        .map(str::trim)
        .filter(|line| {
            let is_fence = line.starts_with("```") || line.starts_with("~~~");
            is_code ^= is_fence;
            !is_fence && !is_code && !line.is_empty()
        })
        .collect();
    let entries: Vec<&str> = lines.iter().filter_map(|line| entry(line)).collect();
    if entries.len() >= POINTS {
        return entries;
    }
    let sentences = lines.iter().flat_map(|line| sentences(line));
    // A greeting or a heading asks for nothing.
    sentences.filter(|one| words(one).len() >= 3).collect()
}

/// The text of a line that is an entry of a list.
fn entry(line: &str) -> Option<&str> {
    if let Some(rest) = line.strip_prefix(['-', '*', '•']) {
        return rest.starts_with(' ').then(|| rest.trim());
    }
    let rest = line.trim_start_matches(|c: char| c.is_ascii_digit());
    let is_numbered = rest.len() < line.len();
    let rest = rest.strip_prefix(['.', ')'])?;
    (is_numbered && rest.starts_with(' ')).then(|| rest.trim())
}

/// A line cut after each full stop, question mark or the like that a space follows, and never within
/// `code`.
fn sentences(line: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut from = 0;
    // A sign without its second one quotes nothing.
    let mut signs = line.matches('`').count() / 2 * 2;
    let mut is_code = false;
    let mut marks = line.char_indices().peekable();
    while let Some((at, c)) = marks.next() {
        if c == '`' && signs > 0 {
            signs -= 1;
            is_code = !is_code;
        }
        let is_wide = matches!(c, '。' | '？' | '！');
        let is_end = matches!(c, '.' | '?' | '!' | ';') && marks.peek().is_some_and(|n| n.1 == ' ');
        if !is_code && (is_wide || is_end) {
            let end = at + c.len_utf8();
            out.push(line.get(from..end).unwrap_or_default().trim());
            from = end;
        }
    }
    out.push(line.get(from..).unwrap_or_default().trim());
    out.retain(|one| !one.is_empty());
    out
}

/// Words that make a sentence a limit on how something is done.
const LIMITS: [&str; 11] = [
    "never", "not", "don", "only", "without", "avoid", "except", "nie", "nicht", "ohne", "nur",
];
/// At most so many limits, in so many bytes together.
const LIMITS_MOST: usize = 4;
const LIMITS_BYTES: usize = 400;

/// The limits that a request sets, shortest first: a short sentence is seldom about something else.
#[must_use]
pub fn limits(request: &str) -> Vec<&str> {
    let is_limit = |one: &&str| words(one).iter().any(|w| LIMITS.contains(&w.as_str()));
    let mut found: Vec<&str> = points(request).into_iter().filter(is_limit).collect();
    found.sort_by_key(|one| one.len());
    let mut room = LIMITS_BYTES;
    found.retain(|one| {
        let fits = one.len() <= room;
        room -= if fits { one.len() } else { 0 };
        fits
    });
    found.truncate(LIMITS_MOST);
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_point_that_nobody_quotes_is_found() {
        let request = "Please do this:\n1. read the dates as UTC\n2) keep the old flag\n- and \
                       warn when both are given\n```\n4. not this one\n```";
        assert_eq!(
            uncovered(request, &["dates as UTC", "keep the old flag"]),
            ["and warn when both are given"]
        );
        assert_eq!(uncovered(request, &[request]), Vec::<&str>::new());
        assert_eq!(uncovered(request, &[]).len(), 3);
    }

    #[test]
    fn prose_is_read_by_its_sentences() {
        let request = "Hello there. The export drops rows without a name. Keep them, and write \
                       \"unknown\". Version 2.5 must read the file too.";
        assert_eq!(
            uncovered(request, &["the export drops rows", "write unknown"]),
            ["Version 2.5 must read the file too."]
        );
    }

    #[test]
    fn code_in_a_sentence_is_not_cut() {
        let request = "Mend `sum`, check `import a; assert a.sum(2) == 5`; then say so. Write a \
                       `note. Add a page. Send it.";
        assert_eq!(
            uncovered(request, &[]),
            [
                "Mend `sum`, check `import a; assert a.sum(2) == 5`;",
                "then say so.",
                "Write a `note.",
                "Add a page."
            ]
        );
    }

    #[test]
    fn a_small_request_needs_no_list() {
        assert_eq!(
            uncovered("Fix the export. Then run the tests.", &[]),
            [] as [&str; 0]
        );
        assert_eq!(uncovered("", &[]), [] as [&str; 0]);
    }

    #[test]
    fn limits_are_found_among_the_points() {
        let request = "Rename the flag. Never touch the lock file. Write a test. Use only the \
                       standard library.";
        assert_eq!(
            limits(request),
            [
                "Never touch the lock file.",
                "Use only the standard library."
            ]
        );
    }

    #[test]
    fn it_reads_other_languages() {
        let request = "Lies die Daten als UTC. Behalte die alte Option bei. Warne, wenn beide \
                       da sind.";
        assert_eq!(
            uncovered(request, &["Daten als UTC", "alte Option"]),
            ["Warne, wenn beide da sind."]
        );
    }
}
