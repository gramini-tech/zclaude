//! Editing JSONC text in place. Settings files carry comments and people keep them, so a
//! property is inserted, replaced or removed by its own text and every other byte stays
//! (Node's jsonc-parser reformats the edited range; this leaves it alone). Used for the
//! editors' wrapper setting, Claude Code's `.claude.json`, and the ACP agent entries of Zed
//! and `JetBrains`.

/// One property of the top-level object: its key and where its text lies.
pub struct Prop {
    pub key: String,
    pub start: usize,
    pub value_start: usize,
    pub value_end: usize,
    /// The byte after the value's trailing comma, when there is one.
    pub comma_end: Option<usize>,
}

pub struct Scan {
    pub open: usize,
    pub close: usize,
    pub props: Vec<Prop>,
}

struct Scanner<'a> {
    text: &'a str,
    at: usize,
}

impl Scanner<'_> {
    fn byte(&self) -> Option<u8> {
        self.text.as_bytes().get(self.at).copied()
    }

    fn skip_trivia(&mut self) {
        while let Some(b) = self.byte() {
            let rest = self.text.get(self.at..).unwrap_or_default();
            if b.is_ascii_whitespace() {
                self.at += 1;
            } else if rest.starts_with("//") {
                self.at += rest.find('\n').unwrap_or(rest.len());
            } else if rest.starts_with("/*") {
                self.at += rest.find("*/").map_or(rest.len(), |end| end + 2);
            } else {
                break;
            }
        }
    }

    /// Past a string literal; `self.at` is on its opening quote.
    fn skip_string(&mut self) -> Option<()> {
        self.at += 1;
        while let Some(b) = self.byte() {
            self.at += 1;
            match b {
                b'\\' => self.at += 1,
                b'"' => return Some(()),
                _ => {}
            }
        }
        None
    }

    /// Past one value of any kind.
    fn skip_value(&mut self) -> Option<()> {
        match self.byte()? {
            b'"' => self.skip_string(),
            b'{' | b'[' => self.skip_nested(),
            _ => {
                while let Some(b) = self.byte() {
                    if b == b',' || b == b'}' || b == b']' || b.is_ascii_whitespace() || b == b'/' {
                        break;
                    }
                    self.at += 1;
                }
                Some(())
            }
        }
    }

    fn skip_nested(&mut self) -> Option<()> {
        let mut depth = 0usize;
        loop {
            self.skip_trivia();
            match self.byte()? {
                b'"' => self.skip_string()?,
                b'{' | b'[' => {
                    depth += 1;
                    self.at += 1;
                }
                b'}' | b']' => {
                    depth = depth.checked_sub(1)?;
                    self.at += 1;
                    if depth == 0 {
                        return Some(());
                    }
                }
                _ => self.at += 1,
            }
        }
    }
}

/// The top-level object's properties, or `None` when the text is not an object.
#[must_use]
pub fn scan(text: &str) -> Option<Scan> {
    let mut s = Scanner { text, at: 0 };
    s.skip_trivia();
    let open = s.at;
    (s.byte()? == b'{').then_some(())?;
    s.at += 1;
    let mut props: Vec<Prop> = Vec::new();
    loop {
        s.skip_trivia();
        match s.byte()? {
            b'}' => {
                return Some(Scan {
                    open,
                    close: s.at,
                    props,
                });
            }
            b'"' => {
                let start = s.at;
                s.skip_string()?;
                let key: String = serde_json::from_str(text.get(start..s.at)?).ok()?;
                s.skip_trivia();
                (s.byte()? == b':').then_some(())?;
                s.at += 1;
                s.skip_trivia();
                let value_start = s.at;
                s.skip_value()?;
                let value_end = s.at;
                s.skip_trivia();
                let comma_end = (s.byte()? == b',').then(|| {
                    s.at += 1;
                    s.at
                });
                props.push(Prop {
                    key,
                    start,
                    value_start,
                    value_end,
                    comma_end,
                });
            }
            _ => return None,
        }
    }
}

/// The indentation a file already uses, so an inserted line matches it.
#[must_use]
pub fn indent_of(text: &str) -> String {
    text.lines()
        .find_map(|line| {
            let rest = line.trim_start_matches([' ', '\t']);
            let lead = line.get(..line.len() - rest.len())?;
            (!lead.is_empty() && rest.starts_with('"')).then(|| lead.to_owned())
        })
        .unwrap_or_else(|| "    ".to_owned())
}

#[must_use]
pub fn quoted(value: &str) -> String {
    serde_json::to_string(value).unwrap_or_default()
}

#[must_use]
pub fn insert_property(text: &str, scan: &Scan, key: &str, raw: &str, indent: &str) -> String {
    let line = format!("{indent}{}: {}", quoted(key), raw);
    let (head, tail) = match scan.props.last() {
        None => {
            let inner_start = scan.open + 1;
            return format!(
                "{}\n{line}\n{}",
                text.get(..inner_start).unwrap_or_default(),
                text.get(scan.close..).unwrap_or_default()
            );
        }
        Some(last) => match last.comma_end {
            Some(after) => (after, format!("\n{line},")),
            None => (last.value_end, format!(",\n{line}")),
        },
    };
    format!(
        "{}{tail}{}",
        text.get(..head).unwrap_or_default(),
        text.get(head..).unwrap_or_default()
    )
}

#[must_use]
pub fn remove_property(text: &str, scan: &Scan, index: usize) -> Option<String> {
    let prop = scan.props.get(index)?;
    let line_start = text.get(..prop.start)?.rfind('\n').map_or(0, |n| n + 1);
    let alone = text.get(line_start..prop.start)?.trim().is_empty();
    let from = if alone { line_start } else { prop.start };
    let after = prop.comma_end.unwrap_or(prop.value_end);
    let rest = text.get(after..)?;
    let to = if alone && rest.trim_start_matches([' ', '\t']).starts_with('\n') {
        after + (rest.len() - rest.trim_start_matches([' ', '\t']).len()) + 1
    } else {
        after
    };
    let mut out = format!("{}{}", text.get(..from)?, text.get(to..)?);
    if prop.comma_end.is_none()
        && let Some(previous) = index.checked_sub(1).and_then(|i| scan.props.get(i))
        && let Some(comma) = previous.comma_end
    {
        // The last property goes, so the comma that separated it goes too.
        out.replace_range(comma - 1..comma, "");
    }
    Some(out)
}

/// What [`edit_path`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Edit {
    /// The property is now `raw`.
    Set,
    /// The property was taken out.
    Removed,
    /// Nothing changed (already as asked, absent when removing, or text that is not an object).
    Unchanged,
}

/// `text` as a value with its comments and trailing commas read past (JSONC), or `None`.
#[must_use]
pub fn parse(text: &str) -> Option<serde_json::Value> {
    let mut out = String::with_capacity(text.len());
    let bytes = text.as_bytes();
    let mut at = 0;
    while let Some(&b) = bytes.get(at) {
        let rest = text.get(at..).unwrap_or_default();
        if b == b'"' {
            let mut end = at + 1;
            while let Some(&c) = bytes.get(end) {
                end += 1;
                if c == b'\\' {
                    end += 1;
                } else if c == b'"' {
                    break;
                }
            }
            out.push_str(text.get(at..end.min(text.len()))?);
            at = end;
        } else if rest.starts_with("//") {
            at += rest.find('\n').unwrap_or(rest.len());
        } else if rest.starts_with("/*") {
            at += rest.find("*/").map_or(rest.len(), |e| e + 2);
        } else {
            let ch = rest.chars().next()?;
            out.push(ch);
            at += ch.len_utf8();
        }
    }
    serde_json::from_str(&strip_trailing_commas(&out)).ok()
}

fn strip_trailing_commas(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut in_string = false;
    let mut at = 0;
    while let Some(&b) = bytes.get(at) {
        if in_string {
            if b == b'\\' {
                out.push_str(text.get(at..at + 2).unwrap_or_default());
                at += 2;
                continue;
            }
            in_string = b != b'"';
        } else if b == b'"' {
            in_string = true;
        } else if b == b',' {
            let next = text.get(at + 1..).unwrap_or_default().trim_start();
            if next.starts_with('}') || next.starts_with(']') {
                at += 1;
                continue;
            }
        }
        let ch = text.get(at..).and_then(|r| r.chars().next()).unwrap_or(' ');
        out.push(ch);
        at += ch.len_utf8();
    }
    out
}

fn pretty(raw: &str, unit: &str, base: &str) -> String {
    let Ok(value) = serde_json::from_str::<serde_json::Value>(raw) else {
        return raw.to_owned();
    };
    let formatter = serde_json::ser::PrettyFormatter::with_indent(unit.as_bytes());
    let mut out = Vec::new();
    let mut serializer = serde_json::Serializer::with_formatter(&mut out, formatter);
    if serde::Serialize::serialize(&value, &mut serializer).is_err() {
        return raw.to_owned();
    }
    String::from_utf8(out)
        .unwrap_or_else(|_| raw.to_owned())
        .replace('\n', &format!("\n{base}"))
}

/// Set (`Some(raw)`, JSON text) or remove (`None`) the property at `path` in the JSONC object
/// `text`, creating the objects on the way, and leave every other byte alone. `text` that is
/// empty counts as `{}`; text that is not a JSON object comes back unchanged. An object left
/// empty by a removal goes too.
#[must_use]
pub fn edit_path(text: &str, path: &[&str], raw: Option<&str>) -> (String, Edit) {
    let source = if text.trim().is_empty() { "{}\n" } else { text };
    let (edited, edit) = edit_at(source, path, raw, &indent_of(source), 0);
    if edit == Edit::Unchanged {
        (text.to_owned(), edit)
    } else {
        (edited, edit)
    }
}

fn edit_at(
    text: &str,
    path: &[&str],
    raw: Option<&str>,
    unit: &str,
    depth: usize,
) -> (String, Edit) {
    let unchanged = || (text.to_owned(), Edit::Unchanged);
    let Some((first, rest)) = path.split_first() else {
        return unchanged();
    };
    let Some(here) = scan(text) else {
        return unchanged();
    };
    let base = unit.repeat(depth + 1);
    let found = here.props.iter().position(|p| p.key == *first);
    if rest.is_empty() {
        return match (raw, found) {
            (Some(new), None) => (
                insert_property(text, &here, first, &pretty(new, unit, &base), &base),
                Edit::Set,
            ),
            (Some(new), Some(i)) => {
                let Some(p) = here.props.get(i) else {
                    return unchanged();
                };
                let old = text.get(p.value_start..p.value_end).unwrap_or_default();
                if parse(old) == serde_json::from_str(new).ok() {
                    return unchanged();
                }
                (
                    format!(
                        "{}{}{}",
                        text.get(..p.value_start).unwrap_or_default(),
                        pretty(new, unit, &base),
                        text.get(p.value_end..).unwrap_or_default()
                    ),
                    Edit::Set,
                )
            }
            (None, Some(i)) => {
                remove_property(text, &here, i).map_or_else(unchanged, |out| (out, Edit::Removed))
            }
            (None, None) => unchanged(),
        };
    }
    let Some(i) = found else {
        // The object on the way does not exist: make it, holding the whole rest.
        let Some(new) = raw else { return unchanged() };
        let nested = nest(rest, new);
        return (
            insert_property(text, &here, first, &pretty(&nested, unit, &base), &base),
            Edit::Set,
        );
    };
    let Some(child) = here.props.get(i) else {
        return unchanged();
    };
    let inner = text
        .get(child.value_start..child.value_end)
        .unwrap_or_default();
    if scan(inner).is_none() {
        return unchanged();
    }
    let (edited, edit) = edit_at(inner, rest, raw, unit, depth + 1);
    if edit == Edit::Unchanged {
        return unchanged();
    }
    if edit == Edit::Removed && scan(&edited).is_some_and(|s| s.props.is_empty()) {
        return remove_property(text, &here, i).map_or_else(unchanged, |out| (out, Edit::Removed));
    }
    (
        format!(
            "{}{edited}{}",
            text.get(..child.value_start).unwrap_or_default(),
            text.get(child.value_end..).unwrap_or_default()
        ),
        edit,
    )
}

/// `{"a": {"b": raw}}` for the `names` a, b (the last holding `raw`).
fn nest(names: &[&str], raw: &str) -> String {
    names.iter().rev().fold(raw.to_owned(), |inner, name| {
        format!("{{{}: {inner}}}", quoted(name))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_nested_property_is_created_changed_and_removed_leaving_the_rest() {
        let (text, edit) = edit_path("", &["a", "b"], Some("{\"x\":1}"));
        assert_eq!(edit, Edit::Set);
        let v: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(v["a"]["b"]["x"], 1);

        let base = "{\n  // c\n  \"k\": 1,\n  \"a\": {\n    \"o\": 2\n  }\n}\n";
        let (set, edit) = edit_path(base, &["a", "b"], Some("true"));
        assert_eq!(edit, Edit::Set);
        assert!(set.starts_with("{\n  // c\n  \"k\": 1,\n  \"a\": {"));
        assert_eq!(
            edit_path(&set, &["a", "b"], Some("true")).1,
            Edit::Unchanged
        );
        let (back, edit) = edit_path(&set, &["a", "b"], None);
        assert_eq!(edit, Edit::Removed);
        assert_eq!(back, base);
        assert_eq!(edit_path(base, &["a", "b"], None).1, Edit::Unchanged);
        assert_eq!(edit_path("[1]", &["a"], Some("1")).1, Edit::Unchanged);
    }
}
