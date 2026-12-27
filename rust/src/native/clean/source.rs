//! A file as its judge reads it: line by line what is code, what a comment says and which values
//! are written in it. A reading of signs, no parser: every language here is one of three manners.

/// The manner of a language's comments and strings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Manner {
    Python,
    /// `#` for comments, strings of one line.
    Hash,
    /// `//` and `/* */`.
    Slash,
}

const SLASH: [&str; 24] = [
    "c", "cc", "cjs", "cpp", "cs", "cts", "dart", "go", "h", "hpp", "java", "js", "jsx", "kt",
    "mjs", "mts", "php", "rs", "scala", "svelte", "swift", "ts", "tsx", "vue",
];

impl Manner {
    #[must_use]
    pub fn of(path: &str) -> Option<Self> {
        let end = path.rsplit('/').next()?.rsplit_once('.')?.1;
        match end {
            "py" => Some(Self::Python),
            "rb" | "sh" | "bash" => Some(Self::Hash),
            _ => SLASH.contains(&end).then_some(Self::Slash),
        }
    }
}

/// Rust's compiler tells of much that is looked for elsewhere, and its tests stand in the files that
/// they are about.
#[must_use]
pub fn is_rust(path: &str) -> bool {
    std::path::Path::new(path)
        .extension()
        .is_some_and(|end| end == "rs")
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Line {
    /// Without comments; a string is there as its two quotes.
    pub code: String,
    /// What a comment or a docstring says here.
    pub said: String,
    /// The strings that end on this line.
    pub values: Vec<String>,
}

/// The line where the tests at the end of a Rust file begin, the first at 1.
#[must_use]
pub fn tests_from(path: &str, lines: &[Line]) -> Option<usize> {
    let is_marked = |line: &Line| line.code.trim() == "#[cfg(test)]";
    let opens = |line: &Line| line.code.starts_with("mod ") && line.code.ends_with('{');
    let mut pairs = lines.windows(2).zip(1..);
    pairs
        .find(|(pair, _)| {
            is_rust(path) && matches!(pair, [mark, module] if is_marked(mark) && opens(module))
        })
        .map(|(_, n)| n)
}

impl Line {
    #[must_use]
    pub fn is_only_said(&self) -> bool {
        self.code.trim().is_empty() && !self.said.trim().is_empty()
    }
}

/// Where the reader stands between two characters.
enum At {
    Code,
    /// In a comment that ends with `*/`.
    Block,
    /// In a string that ends with these signs; `docs` is one that stands by itself.
    Text {
        end: String,
        docs: bool,
        so_far: String,
    },
}

struct Reader {
    manner: Manner,
    is_rust: bool,
    at: At,
    line: Line,
}

/// Read a whole file.
#[must_use]
pub fn read(path: &str, text: &str) -> Vec<Line> {
    let Some(manner) = Manner::of(path) else {
        return vec![];
    };
    let is_rust = is_rust(path);
    let mut reader = Reader {
        manner,
        is_rust,
        at: At::Code,
        line: Line::default(),
    };
    text.lines().map(|line| reader.line(line)).collect()
}

impl Reader {
    fn line(&mut self, text: &str) -> Line {
        let mut rest = text;
        while !rest.is_empty() {
            let taken = match &mut self.at {
                At::Code => self.code(rest),
                At::Block => self.block(rest),
                At::Text { .. } => self.text(rest),
            };
            rest = rest.get(taken..).unwrap_or_default();
        }
        self.end_line();
        std::mem::take(&mut self.line)
    }

    /// Only some strings go on over the end of a line.
    fn end_line(&mut self) {
        if let At::Text { end, docs, so_far } = &mut self.at {
            if *docs {
                self.line.said.push_str(&std::mem::take(so_far));
            } else if end.len() == 1 && end != "`" && !self.is_rust {
                self.line.code.push_str(end);
                self.at = At::Code;
            } else {
                so_far.push('\n');
            }
        }
    }

    /// The next piece of code: its length.
    fn code(&mut self, rest: &str) -> usize {
        let hash = self.manner != Manner::Slash;
        if hash && rest.starts_with('#') && !self.line.code.ends_with(['$', '{', '\\']) {
            self.line.said.push_str(rest.trim_start_matches('#').trim());
            return rest.len();
        }
        if !hash && rest.starts_with("//") {
            self.line
                .said
                .push_str(rest.trim_start_matches(['/', '!']).trim());
            return rest.len();
        }
        if !hash && rest.starts_with("/*") {
            self.at = At::Block;
            return 2;
        }
        self.string(rest).unwrap_or_else(|| {
            let sign = rest.chars().next().unwrap_or_default();
            self.line.code.push(sign);
            sign.len_utf8()
        })
    }

    /// The signs that begin a string here, if one begins.
    fn string(&mut self, rest: &str) -> Option<usize> {
        let (start, end) = opens(self.manner, self.is_rust, rest)?;
        let docs =
            self.manner == Manner::Python && end.len() == 3 && self.line.code.trim().is_empty();
        if !docs {
            self.line.code.push_str(end.get(..1).unwrap_or("\""));
        }
        self.at = At::Text {
            end,
            docs,
            so_far: String::new(),
        };
        Some(start)
    }

    fn block(&mut self, rest: &str) -> usize {
        let (said, taken) = match rest.find("*/") {
            Some(at) => {
                self.at = At::Code;
                (rest.get(..at), at + 2)
            }
            None => (Some(rest), rest.len()),
        };
        let said = said.unwrap_or_default().trim().trim_start_matches('*');
        self.line.said.push_str(said.trim());
        taken
    }

    fn text(&mut self, rest: &str) -> usize {
        let At::Text { end, docs, so_far } = &mut self.at else {
            return rest.len();
        };
        let is_raw = end.starts_with("\"#") || end == "`" && !self.is_rust;
        if rest.starts_with('\\') && !is_raw {
            let taken = rest.chars().take(2).map(char::len_utf8).sum();
            so_far.push_str(rest.get(..taken).unwrap_or_default());
            return taken;
        }
        if !rest.starts_with(end.as_str()) {
            let sign = rest.chars().next().unwrap_or_default();
            so_far.push(sign);
            return sign.len_utf8();
        }
        let (taken, value) = (end.len(), std::mem::take(so_far));
        if *docs {
            self.line.said.push_str(&value);
        } else {
            self.line.code.push_str(end.get(..1).unwrap_or("\""));
            self.line.values.push(value);
        }
        self.at = At::Code;
        taken
    }
}

/// How long the signs are that open a string here, and what will end it.
fn opens(manner: Manner, is_rust: bool, rest: &str) -> Option<(usize, String)> {
    for triple in ["\"\"\"", "'''"] {
        if manner == Manner::Python && rest.starts_with(triple) {
            return Some((3, triple.to_owned()));
        }
    }
    if is_rust && (rest.starts_with("r\"") || rest.starts_with("r#")) {
        let signs = rest.get(1..)?.chars().take_while(|c| *c == '#').count();
        if rest.get(1 + signs..)?.starts_with('"') {
            return Some((2 + signs, format!("\"{}", "#".repeat(signs))));
        }
    }
    let sign = rest
        .chars()
        .next()
        .filter(|c| matches!(c, '"' | '\'' | '`'))?;
    // `'a` is a lifetime, and `don't` stands in text that is no code.
    let is_char = || {
        let mut after = rest.chars().skip(1);
        after.next() == Some('\\') || after.next() == Some('\'')
    };
    (!(is_rust && sign == '\'') || is_char()).then(|| (1, sign.to_string()))
}

/// The parts of a name, small: `readAll_files` has `read`, `all` and `files`.
#[must_use]
pub fn parts_of_names(code: &str) -> Vec<String> {
    let mut found: Vec<String> = vec![];
    let mut last = ' ';
    for sign in code.chars() {
        let begins = !last.is_alphanumeric() || (sign.is_uppercase() && last.is_lowercase());
        if sign.is_alphanumeric() {
            if begins {
                found.push(String::new());
            }
            if let Some(part) = found.last_mut() {
                part.extend(sign.to_lowercase());
            }
        }
        last = sign;
    }
    found
}

/// Whole names in `code`, with `_` and `$`.
pub fn names(code: &str) -> impl Iterator<Item = &str> {
    code.split(|c: char| !(c.is_alphanumeric() || c == '_' || c == '$'))
        .filter(|word| !word.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_is_told_apart_into_code_what_is_said_and_values() {
        for (path, text, code, said, values) in [
            (
                "a.py",
                "x = 'a # b'  # why",
                "x = ''  ",
                "why",
                vec!["a # b"],
            ),
            ("a.py", "    \"\"\"Say it.\"\"\"", "    ", "Say it.", vec![]),
            (
                "a.ts",
                "f(`a//b`, \"c\") // why",
                "f(``, \"\") ",
                "why",
                vec!["a//b", "c"],
            ),
            ("a.ts", "g() /* one */ + 1", "g()  + 1", "one", vec![]),
            (
                "a.rs",
                "fn a<'a>(x: &'a str) {} //! why",
                "fn a<'a>(x: &'a str) {} ",
                "why",
                vec![],
            ),
            (
                "a.rs",
                "let a = r#\"x \" y\"#;",
                "let a = \"\";",
                "",
                vec!["x \" y"],
            ),
            (
                "a.sh",
                "echo ${#a} '#' # why",
                "echo ${#a} '' ",
                "why",
                vec!["#"],
            ),
        ] {
            let line = read(path, text).pop().unwrap();
            assert_eq!(
                (line.code.as_str(), line.said.as_str()),
                (code, said),
                "{text}"
            );
            assert_eq!(line.values, values, "{text}");
        }
    }

    #[test]
    fn a_comment_and_a_string_go_on_over_lines_and_an_open_quote_does_not() {
        let said = |path: &str, text: &str| -> Vec<String> {
            read(path, text).into_iter().map(|line| line.said).collect()
        };
        assert_eq!(
            said("a.go", "/* one\n * two\n */\nf()"),
            ["one", "two", "", ""]
        );
        assert_eq!(
            said("a.py", "'''One.\nTwo # it.\n'''\nx = 1"),
            ["One.", "Two # it.", "", ""]
        );
        let lines = read("a.js", "it's\nx = `a\n// b`\ny // z");
        assert_eq!(lines[2].values, ["a\n// b"]);
        assert_eq!(lines[3].said, "z");
    }

    #[test]
    fn names_are_read_whole_and_in_parts() {
        assert_eq!(
            parts_of_names("readAll_files(HTTPServer, x2)"),
            ["read", "all", "files", "httpserver", "x2"]
        );
        assert_eq!(names("a_b.c($d)").collect::<Vec<_>>(), ["a_b", "c", "$d"]);
    }
}
