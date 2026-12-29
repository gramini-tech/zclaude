//! The head of a Markdown file, between two `---`, as skills, commands, roles and rules have one.

use serde_json::Value;

use super::yaml;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Page {
    /// All that the head says; null for a page without one.
    pub head: Value,
    pub body: String,
}

impl Page {
    #[must_use]
    pub fn of(text: &str) -> Self {
        let text = text.trim_start_matches('\u{feff}');
        let whole = || Self {
            head: Value::Null,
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
            head: yaml::read(&head.join("\n")),
            body: lines
                .collect::<String>()
                .trim_start_matches('\n')
                .to_owned(),
        }
    }

    /// A field in one line.
    #[must_use]
    pub fn text(&self, key: &str) -> Option<String> {
        let lines = self.entries(key);
        let lines: Vec<&str> = lines.iter().flat_map(|entry| entry.lines()).collect();
        (!lines.is_empty()).then(|| lines.join(" "))
    }

    /// A field's entries, whether it is a list or words between commas.
    #[must_use]
    pub fn list(&self, key: &str) -> Vec<String> {
        let entries = self.entries(key);
        let parts = entries.iter();
        let parts = parts.flat_map(|entry| split_outside(entry, BRACES, |c| c == ','));
        parts.map(str::to_owned).collect()
    }

    fn entries(&self, key: &str) -> Vec<String> {
        let word = |value: &Value| match value {
            Value::Null | Value::Array(_) | Value::Object(_) => None,
            Value::String(text) => Some(text.clone()),
            other => Some(other.to_string()),
        };
        let field = self.head.get(key);
        let list = field.and_then(Value::as_array);
        let one = field.filter(|_| list.is_none());
        list.into_iter()
            .flatten()
            .chain(one)
            .filter_map(word)
            .collect()
    }

    #[must_use]
    pub fn is_on(&self, key: &str) -> bool {
        self.text(key).is_some_and(|v| v == "true")
    }
}

/// What a glob has several endings in.
pub const BRACES: [char; 2] = ['{', '}'];

/// The parts of `text` between ends that are not inside brackets, as the comma in `*.{ts,tsx}` is.
pub fn split_outside(
    text: &str,
    [open, close]: [char; 2],
    is_end: fn(char) -> bool,
) -> impl Iterator<Item = &str> {
    let mut depth = 0_i32;
    let parts = text.split(move |c| {
        depth += i32::from(c == open) - i32::from(c == close);
        is_end(c) && depth <= 0
    });
    parts.map(str::trim).filter(|part| !part.is_empty())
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
