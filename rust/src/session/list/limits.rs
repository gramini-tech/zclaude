//! The limits that a request sets on how something is done, by its words.

use super::asked::points;

/// The words of a text, without their signs.
#[must_use]
pub fn words(text: &str) -> Vec<String> {
    let words = text.split(|c: char| !c.is_alphanumeric());
    words
        .filter(|word| !word.is_empty())
        .map(str::to_lowercase)
        .collect()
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
    fn what_stands_beside_a_list_is_asked_for_too() {
        let request = "# The export\nIt must work for whatever file is there\nwhen it runs. Keep \
                       these:\n1. the old flag\n2. the order of the rows,\n   also of empty \
                       ones\n\nDo not add a dependency.";
        assert_eq!(
            points(request),
            [
                "It must work for whatever file is there\nwhen it runs.",
                "the old flag",
                "the order of the rows,\n   also of empty ones",
                "Do not add a dependency."
            ]
        );
        assert_eq!(limits(request), ["Do not add a dependency."]);
    }

    #[test]
    fn prose_is_read_by_its_sentences() {
        let request = "Hello there. The export drops rows without a name. Keep them, and write \
                       \"unknown\". Version 2.5 must read the file too.";
        assert_eq!(
            points(request),
            [
                "The export drops rows without a name.",
                "Keep them, and write \"unknown\".",
                "Version 2.5 must read the file too."
            ]
        );
    }

    #[test]
    fn code_in_a_sentence_is_not_cut() {
        let request = "Mend `sum`, check `import a; assert a.sum(2) == 5`; then say so. Write a \
                       `note. Add a page. Send it.";
        assert_eq!(
            points(request),
            [
                "Mend `sum`, check `import a; assert a.sum(2) == 5`;",
                "then say so.",
                "Write a `note.",
                "Add a page."
            ]
        );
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
}
