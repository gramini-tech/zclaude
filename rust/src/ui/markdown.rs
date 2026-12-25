//! Styled text as terminal lines: spans with a face, wrapped at words, and Markdown drawn with
//! them. Every line fits the width given, holds no control character from the text, and ends
//! without spaces, so that what is copied out of the terminal is what was written.

use pulldown_cmark::{CodeBlockKind, Event, Options, Parser, Tag, TagEnd};

use super::ansi::{char_width, strip_vt, width};
use super::blocks::Look;
use super::theme::{Ink, Theme};

/// How a stretch of text is drawn.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Face {
    pub bold: bool,
    pub ink: Option<Ink>,
}

pub const PLAIN: Face = Face {
    bold: false,
    ink: None,
};
pub const BOLD: Face = Face {
    bold: true,
    ink: None,
};
pub const DIM: Face = Face {
    bold: false,
    ink: Some(Ink::Dim),
};

/// A face in one colour.
#[must_use]
pub const fn inked(ink: Ink) -> Face {
    Face {
        bold: false,
        ink: Some(ink),
    }
}

/// A stretch of text in one face. Its text is cleaned when it is made.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Span {
    pub text: String,
    pub face: Face,
}

impl Span {
    #[must_use]
    pub fn new(text: impl AsRef<str>, face: Face) -> Self {
        Self {
            text: clean(text.as_ref()),
            face,
        }
    }

    #[must_use]
    pub fn plain(text: impl AsRef<str>) -> Self {
        Self::new(text, PLAIN)
    }

    #[must_use]
    pub fn dim(text: impl AsRef<str>) -> Self {
        Self::new(text, DIM)
    }
}

/// `text` as data: no escape sequence, no control character and nothing that reorders what is
/// read, because a session's text must not act on the terminal. Newlines stay, tabs become
/// spaces.
#[must_use]
pub fn clean(text: &str) -> String {
    strip_vt(text)
        .replace('\t', "    ")
        .chars()
        .filter(|c| {
            *c == '\n'
                || !(c.is_control()
                    || ('\u{202a}'..='\u{202e}').contains(c)
                    || ('\u{2066}'..='\u{2069}').contains(c))
        })
        .collect()
}

fn paint(theme: Theme, span: &Span) -> String {
    let mut text = span.text.clone();
    if let Some(ink) = span.face.ink {
        text = theme.text(ink, &text);
    }
    if span.face.bold {
        text = theme.text(Ink::Bold, &text);
    }
    text
}

/// Spans side by side, the trailing spaces dropped.
fn painted(theme: Theme, spans: &[Span]) -> String {
    let mut joined: Vec<Span> = Vec::new();
    for span in spans.iter().filter(|s| !s.text.is_empty()) {
        match joined.last_mut() {
            Some(last) if last.face == span.face => last.text.push_str(&span.text),
            _ => joined.push(span.clone()),
        }
    }
    while let Some(last) = joined.last_mut() {
        let kept = last.text.trim_end().len();
        last.text.truncate(kept);
        if !last.text.is_empty() {
            break;
        }
        joined.pop();
    }
    joined.iter().map(|s| paint(theme, s)).collect()
}

/// As much of `text` as sits in `room` cells, and how many cells that is.
fn head(text: &str, room: usize) -> (&str, usize) {
    let mut used = 0;
    for (at, c) in text.char_indices() {
        let cells = char_width(c);
        if used + cells > room {
            return (text.get(..at).unwrap_or_default(), used);
        }
        used += cells;
    }
    (text, used)
}

/// One line: what does not fit is cut, and marked as cut.
#[must_use]
pub fn row(look: Look, spans: &[Span]) -> String {
    let flat: Vec<Span> = spans
        .iter()
        .map(|s| Span {
            text: s.text.replace('\n', " "),
            face: s.face,
        })
        .collect();
    let total: usize = flat.iter().map(|s| width(&s.text)).sum();
    if total <= look.width {
        return painted(look.theme, &flat);
    }
    let more = look.mark("…", "~");
    let mut room = look.width.saturating_sub(width(more));
    let mut out = Vec::new();
    for span in flat {
        let (text, used) = head(&span.text, room);
        let whole = text.len() == span.text.len();
        out.push(Span {
            text: text.to_owned(),
            face: span.face,
        });
        room -= used;
        if !whole {
            break;
        }
    }
    out.push(Span::dim(more));
    painted(look.theme, &out)
}

/// A line cut into rows of the width, with nothing added or dropped: for code and output.
#[must_use]
pub fn chop(text: &str, columns: usize) -> Vec<String> {
    let mut out = Vec::new();
    let mut row = String::new();
    let mut used = 0;
    for c in text.chars() {
        let cells = char_width(c);
        if used + cells > columns && !row.is_empty() {
            out.push(std::mem::take(&mut row));
            used = 0;
        }
        row.push(c);
        used += cells;
    }
    out.push(row);
    out
}

/// Lines being filled with words.
struct Filling<'a> {
    look: Look,
    rest: &'a str,
    out: Vec<String>,
    line: Vec<Span>,
    used: usize,
    words: bool,
}

impl Filling<'_> {
    fn next_line(&mut self) {
        self.out.push(painted(self.look.theme, &self.line));
        self.line = vec![Span::dim(self.rest)];
        self.used = width(self.rest);
        self.words = false;
    }

    fn word(&mut self, space: Option<(Face, usize)>, word: Vec<Span>) {
        let long: usize = word.iter().map(|s| width(&s.text)).sum();
        let gap = space.map_or(0, |(_, n)| n);
        if self.words && self.used + gap + long > self.look.width {
            self.next_line();
        } else if let Some((face, n)) = space {
            // Spaces are kept as written, so that what is copied is what was written.
            let n = n.min(self.look.width.saturating_sub(self.used + 1));
            self.line.push(Span {
                text: " ".repeat(n),
                face,
            });
            self.used += n;
        }
        for piece in word {
            let mut left = piece.text.as_str();
            while !left.is_empty() {
                let (mut fits, mut cells) = head(left, self.look.width.saturating_sub(self.used));
                if fits.is_empty() {
                    if self.words {
                        self.next_line();
                        continue;
                    }
                    // A width too narrow for one character: it goes where it is.
                    let first = left.chars().next().map_or(0, char::len_utf8);
                    fits = left.get(..first).unwrap_or(left);
                    cells = width(fits);
                }
                self.line.push(Span {
                    text: fits.to_owned(),
                    face: piece.face,
                });
                self.used += cells;
                self.words = true;
                left = left.get(fits.len()..).unwrap_or_default();
            }
        }
    }
}

/// Spans wrapped at their spaces, the first line after `first` and the others after `rest`.
#[must_use]
pub fn wrap(look: Look, spans: &[Span], first: &str, rest: &str) -> Vec<String> {
    let mut to = Filling {
        look,
        rest,
        out: Vec::new(),
        line: vec![Span::dim(first)],
        used: width(first),
        words: false,
    };
    let mut space: Option<(Face, usize)> = None;
    let mut word: Vec<Span> = Vec::new();
    for span in spans {
        for c in span.text.chars() {
            if c == ' ' || c == '\n' {
                if !word.is_empty() {
                    to.word(space.take(), std::mem::take(&mut word));
                }
                if c == '\n' {
                    to.next_line();
                    space = None;
                } else {
                    let before = space.map_or(0, |(_, n)| n);
                    space = Some((span.face, before + 1));
                }
            } else {
                match word.last_mut() {
                    Some(last) if last.face == span.face => last.text.push(c),
                    _ => word.push(Span {
                        text: c.to_string(),
                        face: span.face,
                    }),
                }
            }
        }
    }
    if !word.is_empty() {
        to.word(space, word);
    }
    to.out.push(painted(look.theme, &to.line));
    to.out
}

/// A table as aligned columns where it fits, and as `column: value` lines where it does not, so
/// that no value is lost on a narrow screen.
#[must_use]
pub fn grid(look: Look, head: &[String], rows: &[Vec<String>]) -> Vec<String> {
    let flat = |text: &String| clean(text).replace('\n', " ");
    let head: Vec<String> = head.iter().map(flat).collect();
    let rows: Vec<Vec<String>> = rows.iter().map(|r| r.iter().map(flat).collect()).collect();
    let count = rows.iter().map(Vec::len).max().unwrap_or(0).max(head.len());
    let wide: Vec<usize> = (0..count)
        .map(|at| {
            std::iter::once(&head)
                .chain(&rows)
                .filter_map(|r| r.get(at))
                .map(|c| width(c))
                .max()
                .unwrap_or(0)
        })
        .collect();
    if wide.iter().sum::<usize>() + 2 * count.saturating_sub(1) <= look.width {
        let line = |cells: &[String], face: Face| {
            let spans: Vec<Span> = wide
                .iter()
                .enumerate()
                .map(|(at, wide)| {
                    let cell = cells.get(at).map_or("", String::as_str);
                    let pad = " ".repeat((wide + 2).saturating_sub(width(cell)));
                    Span::new(format!("{cell}{pad}"), face)
                })
                .collect();
            painted(look.theme, &spans)
        };
        return std::iter::once(line(&head, BOLD))
            .chain(rows.iter().map(|r| line(r, PLAIN)))
            .collect();
    }
    let mut out = Vec::new();
    for (n, cells) in rows.iter().enumerate() {
        if n > 0 {
            out.push(String::new());
        }
        for (at, cell) in cells.iter().enumerate() {
            let label = head.get(at).map_or("", String::as_str);
            let spans = [Span::new(format!("{label}: "), DIM), Span::plain(cell)];
            out.extend(wrap(look, &spans, "", "  "));
        }
    }
    out
}

/// A list's next marker: its number, or a dash.
fn marker(list: &mut Option<u64>) -> String {
    match list {
        Some(n) => {
            let here = format!("{n}. ");
            *n += 1;
            here
        }
        None => "- ".to_owned(),
    }
}

#[derive(Default)]
struct Table {
    head: Vec<String>,
    rows: Vec<Vec<String>>,
    row: Vec<String>,
    cell: String,
}

struct Page {
    look: Look,
    out: Vec<String>,
    spans: Vec<Span>,
    faces: Vec<Face>,
    lists: Vec<Option<u64>>,
    /// The marker of the item whose first line is still to come.
    marker: Option<String>,
    quotes: usize,
    code: Option<String>,
    table: Option<Table>,
    /// Where the open link goes, and where its words began.
    link: Option<(String, usize)>,
}

impl Page {
    fn face(&self) -> Face {
        self.faces.last().copied().unwrap_or(PLAIN)
    }

    /// An empty line before a new block, but not inside a list.
    fn gap(&mut self) {
        if self.lists.is_empty() && self.out.last().is_some_and(|l| !l.is_empty()) {
            self.out.push(String::new());
        }
    }

    fn prefix(&self) -> String {
        let quote = self.look.mark("│ ", "| ").repeat(self.quotes);
        let indent = "  ".repeat(self.lists.len().saturating_sub(1));
        format!("{quote}{indent}")
    }

    fn flush(&mut self) {
        if self.spans.is_empty() && self.marker.is_none() {
            return;
        }
        let prefix = self.prefix();
        let (first, rest) = match self.marker.take() {
            Some(marker) => (
                format!("{prefix}{marker}"),
                format!("{prefix}{}", " ".repeat(marker.len())),
            ),
            None if self.lists.is_empty() => (prefix.clone(), prefix),
            None => (format!("{prefix}  "), format!("{prefix}  ")),
        };
        let spans = std::mem::take(&mut self.spans);
        self.out.extend(wrap(self.look, &spans, &first, &rest));
    }

    fn push(&mut self, text: &str, face: Face) {
        if let Some(table) = &mut self.table {
            table.cell.push_str(text);
        } else if let Some(code) = &mut self.code {
            code.push_str(text);
        } else {
            self.spans.push(Span::new(text, face));
        }
    }

    fn start(&mut self, tag: Tag<'_>) {
        match tag {
            Tag::Paragraph if self.marker.is_none() => self.gap(),
            Tag::Heading { .. } => {
                self.gap();
                self.faces.push(BOLD);
            }
            Tag::BlockQuote(_) => {
                self.flush();
                self.gap();
                self.quotes += 1;
            }
            Tag::CodeBlock(kind) => {
                self.flush();
                self.gap();
                if let CodeBlockKind::Fenced(lang) = kind
                    && !lang.is_empty()
                {
                    let label = format!("{} {lang}", self.look.mark("──", "--"));
                    self.out.push(row(self.look, &[Span::dim(label)]));
                }
                self.code = Some(String::new());
            }
            Tag::List(first) => {
                self.flush();
                self.gap();
                self.lists.push(first);
            }
            Tag::Item => self.marker = self.lists.last_mut().map(marker),
            Tag::Strong => self.faces.push(BOLD),
            Tag::Emphasis => self.faces.push(self.face()),
            Tag::Strikethrough => self.faces.push(DIM),
            Tag::Link { dest_url, .. } | Tag::Image { dest_url, .. } => {
                self.link = Some((dest_url.to_string(), self.spans.len()));
            }
            Tag::Table(_) => {
                self.flush();
                self.gap();
                self.table = Some(Table::default());
            }
            _ => {}
        }
    }

    fn end(&mut self, tag: TagEnd) {
        match tag {
            TagEnd::Paragraph | TagEnd::Item => self.flush(),
            TagEnd::Heading(_) => {
                self.flush();
                self.faces.pop();
            }
            TagEnd::BlockQuote(_) => {
                self.flush();
                self.quotes = self.quotes.saturating_sub(1);
            }
            TagEnd::CodeBlock => {
                let code = self.code.take().unwrap_or_default();
                let code = clean(code.strip_suffix('\n').unwrap_or(&code));
                for line in code.split('\n') {
                    // Flush left, so that copied code has no spaces it did not have.
                    for piece in chop(line, self.look.width) {
                        self.out.push(piece.trim_end().to_owned());
                    }
                }
            }
            TagEnd::List(_) => {
                self.flush();
                self.lists.pop();
            }
            TagEnd::Strong | TagEnd::Emphasis | TagEnd::Strikethrough => {
                self.faces.pop();
            }
            TagEnd::Link | TagEnd::Image => {
                if let Some((url, from)) = self.link.take() {
                    let words: String = self
                        .spans
                        .get(from..)
                        .unwrap_or_default()
                        .iter()
                        .map(|s| s.text.as_str())
                        .collect();
                    if !url.is_empty() && words != url {
                        self.push(&format!(" ({url})"), DIM);
                    }
                }
            }
            TagEnd::TableCell => {
                if let Some(table) = &mut self.table {
                    let cell = std::mem::take(&mut table.cell);
                    table.row.push(cell);
                }
            }
            TagEnd::TableHead => {
                if let Some(table) = &mut self.table {
                    table.head = std::mem::take(&mut table.row);
                }
            }
            TagEnd::TableRow => {
                if let Some(table) = &mut self.table {
                    let cells = std::mem::take(&mut table.row);
                    table.rows.push(cells);
                }
            }
            TagEnd::Table => {
                if let Some(table) = self.table.take() {
                    self.out.extend(grid(self.look, &table.head, &table.rows));
                }
            }
            _ => {}
        }
    }

    fn take(&mut self, event: Event<'_>) {
        match event {
            Event::Start(tag) => self.start(tag),
            Event::End(tag) => self.end(tag),
            Event::Text(text) | Event::Html(text) | Event::InlineHtml(text) => {
                self.push(&text, self.face());
            }
            Event::Code(text) => {
                // Without colour the backticks are all that tells code from prose.
                if self.look.theme.colour {
                    self.push(&text, inked(Ink::Cyan));
                } else {
                    self.push(&format!("`{text}`"), self.face());
                }
            }
            Event::SoftBreak => self.push(" ", self.face()),
            Event::HardBreak => self.push("\n", self.face()),
            Event::Rule => {
                self.flush();
                self.gap();
                let line = self.look.mark("─", "-").repeat(self.look.width.min(24));
                self.out.push(row(self.look, &[Span::dim(line)]));
            }
            Event::TaskListMarker(done) => {
                self.push(if done { "[x] " } else { "[ ] " }, self.face());
            }
            _ => {}
        }
    }
}

/// Markdown as terminal lines.
#[must_use]
pub fn render(text: &str, look: Look) -> Vec<String> {
    let mut page = Page {
        look,
        out: Vec::new(),
        spans: Vec::new(),
        faces: Vec::new(),
        lists: Vec::new(),
        marker: None,
        quotes: 0,
        code: None,
        table: None,
        link: None,
    };
    let options =
        Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS;
    // Before it is parsed, since an escape sequence does not survive in one piece; and each piece
    // again, for what an entity stands for.
    let text = clean(text);
    for event in Parser::new_ext(&text, options) {
        page.take(event);
    }
    page.flush();
    while page.out.last().is_some_and(String::is_empty) {
        page.out.pop();
    }
    page.out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn look(width: usize, colour: bool) -> Look {
        Look::new(Theme { colour }, width)
    }

    const DOC: &str = "# Title\n\nSome **bold** and `code` with a [link](https://example.org/a).\n\n- one\n- two\n  1. nested\n\n> quoted words\n\n```rust\nfn a() {\n\tb();\n}\n```\n\n| name | n |\n|---|---|\n| a | 1 |\n\n---\n\n- [x] done\n";

    #[test]
    fn every_line_fits_and_ends_without_spaces() {
        let wide = format!(
            "{DOC}\n\n日本語の長い文章です日本語の長い文章です日本語の長い文章です {}",
            "x".repeat(250)
        );
        for columns in [20, 60, 100] {
            for colour in [false, true] {
                for line in render(&wide, look(columns, colour)) {
                    assert!(width(&line) <= columns, "{columns}: {line:?}");
                    assert_eq!(line, line.trim_end(), "{line:?}");
                }
            }
        }
    }

    #[test]
    fn without_colour_the_marks_are_ascii_and_there_is_no_escape() {
        let lines = render(DOC, look(60, false));
        let text = lines.join("\n");
        assert!(!text.contains('\u{1b}'), "{text:?}");
        assert!(text.contains("Title\n\nSome bold and `code` with a link"));
        assert!(text.contains("(https://example.org/a)"));
        assert!(text.contains("- one\n- two\n  1. nested"), "{text}");
        assert!(text.contains("| quoted words"), "{text}");
        assert!(text.contains("-- rust\nfn a() {\n    b();\n}"), "{text}");
        assert!(text.contains("name  n\na     1"), "{text}");
        assert!(text.contains("- [x] done"), "{text}");
    }

    #[test]
    fn with_colour_bold_and_code_are_drawn() {
        let line = &render("a **b** `c`", look(60, true))[0];
        assert!(line.contains("\u{1b}[1mb\u{1b}[22m"), "{line:?}");
        assert!(line.contains("\u{1b}[36mc\u{1b}[39m"), "{line:?}");
    }

    #[test]
    fn words_wrap_whole_and_a_word_longer_than_the_line_is_broken() {
        let lines = render("alpha beta gamma delta epsilon zeta", look(20, false));
        assert_eq!(lines, ["alpha beta gamma", "delta epsilon zeta"]);
        let lines = render(&"y".repeat(45), look(20, false));
        assert_eq!(lines.len(), 3);
        assert_eq!(lines.concat(), "y".repeat(45));
        let spaced = wrap(
            look(40, false),
            &[Span::plain("  if a:\n      b  c")],
            "> ",
            "  ",
        );
        assert_eq!(spaced, [">   if a:", "        b  c"]);
    }

    #[test]
    fn text_cannot_act_on_the_terminal() {
        let text = render("a\u{1b}[2Jb\u{1b}]0;t\u{7}c\u{202e}d", look(60, false)).join("");
        assert_eq!(text, "abcd");
    }

    #[test]
    fn a_table_too_wide_keeps_every_value() {
        let md = "| first column | second column |\n|---|---|\n| a long value here | another long value |\n";
        let lines = render(md, look(24, false));
        let text = lines.join(" ");
        assert!(
            text.contains("first column:") && text.contains("another") && text.contains("here"),
            "{lines:?}"
        );
    }

    #[test]
    fn a_row_is_cut_with_a_mark() {
        assert_eq!(
            row(look(20, false), &[Span::plain("z".repeat(30))]).len(),
            20
        );
        assert!(row(look(20, false), &[Span::plain("z".repeat(30))]).ends_with('~'));
    }
}
