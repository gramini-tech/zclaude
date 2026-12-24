//! The head of a Markdown file: `key: value` lines between two `---`. Only the forms that skills,
//! commands and rules use are read; a line that is none of them is passed over.

use std::collections::BTreeMap;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Page {
    fields: BTreeMap<String, Vec<String>>,
    pub body: String,
}

impl Page {
    #[must_use]
    pub fn of(text: &str) -> Self {
        let text = text.trim_start_matches('\u{feff}');
        let whole = || Self {
            fields: BTreeMap::new(),
            body: text.to_owned(),
        };
        let mut lines = text.split_inclusive('\n');
        if lines.next().map(str::trim_end) != Some("---") {
            return whole();
        }
        let mut head = Vec::new();
        let mut closed = false;
        for line in lines.by_ref() {
            if line.trim_end() == "---" {
                closed = true;
                break;
            }
            head.push(line.trim_end());
        }
        if !closed {
            return whole();
        }
        Self {
            fields: fields(&head),
            body: lines
                .collect::<String>()
                .trim_start_matches('\n')
                .to_owned(),
        }
    }

    /// A field in one line.
    #[must_use]
    pub fn text(&self, key: &str) -> Option<String> {
        let text = self.fields.get(key)?.join(" ");
        (!text.is_empty()).then_some(text)
    }

    /// A field's entries, whether it is a list or words between commas.
    #[must_use]
    pub fn list(&self, key: &str) -> Vec<String> {
        let entries = self.fields.get(key).map(Vec::as_slice).unwrap_or_default();
        entries
            .iter()
            .flat_map(|entry| split_outside(entry))
            .map(|e| unquoted(e.trim()).to_owned())
            .filter(|e| !e.is_empty())
            .collect()
    }

    #[must_use]
    pub fn is_on(&self, key: &str) -> bool {
        self.text(key).is_some_and(|v| v == "true")
    }
}

/// At commas, but not at those inside braces, as in `*.{ts,tsx}`.
fn split_outside(text: &str) -> Vec<&str> {
    let mut depth = 0_i32;
    text.split(|c| {
        match c {
            '{' => depth += 1,
            '}' => depth -= 1,
            _ => {}
        }
        c == ',' && depth <= 0
    })
    .collect()
}

fn unquoted(text: &str) -> &str {
    for quote in ['"', '\''] {
        if let Some(inner) = text.strip_prefix(quote).and_then(|t| t.strip_suffix(quote)) {
            return inner;
        }
    }
    text
}

fn fields(head: &[&str]) -> BTreeMap<String, Vec<String>> {
    let mut fields: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut open: Option<String> = None;
    for line in head {
        let is_deeper = line.starts_with([' ', '\t', '-']);
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if is_deeper {
            if let Some(entries) = open.as_ref().and_then(|key| fields.get_mut(key)) {
                let entry = trimmed.strip_prefix("- ").unwrap_or(trimmed);
                entries.push(unquoted(entry).to_owned());
            }
            continue;
        }
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        let value = value.trim();
        // `|` and `>` say that the text is in the lines that follow.
        let is_block = matches!(value, "" | "|" | ">" | "|-" | ">-" | "|+" | ">+");
        let entries = if is_block {
            vec![]
        } else if let Some(list) = value.strip_prefix('[').and_then(|v| v.strip_suffix(']')) {
            split_outside(list)
                .into_iter()
                .map(|e| unquoted(e.trim()).to_owned())
                .collect()
        } else {
            vec![unquoted(value).to_owned()]
        };
        fields.insert(key.trim().to_owned(), entries);
        open = Some(key.trim().to_owned());
    }
    fields
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_head_is_read_in_each_form_that_is_in_use() {
        let page = Page::of(
            "---\nname: plan\ndescription: >\n  Two lines\n  of it: here.\npaths:\n  - \"src/**/*.{ts,tsx}\"\n  - lib/*.rs\ntools: Read, Grep\nglobs: [a, 'b']\ndisable-model-invocation: true\n---\n\n# Body\n---\n",
        );
        assert_eq!(page.text("name").unwrap(), "plan");
        assert_eq!(page.text("description").unwrap(), "Two lines of it: here.");
        assert_eq!(page.list("paths"), ["src/**/*.{ts,tsx}", "lib/*.rs"]);
        assert_eq!(page.list("tools"), ["Read", "Grep"]);
        assert_eq!(page.list("globs"), ["a", "b"]);
        assert!(page.is_on("disable-model-invocation"));
        assert_eq!(page.body, "# Body\n---\n");
    }

    #[test]
    fn a_page_without_a_head_is_all_body() {
        for text in ["# Title\ntext", "---\nnever: closed\n", ""] {
            assert_eq!(Page::of(text).body, text);
            assert_eq!(Page::of(text).text("never"), None);
        }
    }
}
