//! The screen manager (@inquirer/core screen-manager.js): how a frame is put
//! on the terminal so the next one replaces it, with the cursor left where
//! the prompt's typing goes.

use std::io::Write;

use super::ansi::{
    CURSOR_LEFT, CURSOR_SHOW, cursor_down, cursor_to, cursor_up, erase_lines, hard_wrap, signed,
    strip_vt, trim_end, unsigned, width,
};
use super::keys::Line;

/// A wrapped text: its rows, and the geometry of its last logical line.
pub struct Wrapped {
    pub text: String,
    /// The last physical row of the last logical line, not trimmed.
    pub last_row: String,
    /// How many rows the last logical line spans.
    pub final_line_rows: usize,
}

/// Every logical line hard-wrapped to `columns` and trimmed at its end
/// (Node's `wrapContent`).
#[must_use]
pub fn wrap_content(content: &str, columns: usize) -> Wrapped {
    let lines: Vec<Vec<String>> = content
        .split('\n')
        .map(|line| hard_wrap(line, columns))
        .collect();
    let last = lines.last().cloned().unwrap_or_default();
    let text = lines
        .iter()
        .flatten()
        .map(|row| trim_end(row))
        .collect::<Vec<_>>()
        .join("\n");
    Wrapped {
        text,
        last_row: last.last().cloned().unwrap_or_default(),
        final_line_rows: last.len(),
    }
}

/// JavaScript's `content.split("\n").length`.
fn height(text: &str) -> usize {
    text.split('\n').count()
}

/// Draws frames on one output, each in place of the one before.
#[derive(Debug, Default)]
pub struct Screen {
    height: usize,
    extra_lines_under_prompt: usize,
    cursor_pos: (usize, usize),
}

impl Screen {
    /// A screen whose cursor starts at `cursor_pos` (the cursor's column and row when the prompt opened).
    #[must_use]
    pub fn new(cursor_pos: (usize, usize)) -> Self {
        Self {
            height: 0,
            extra_lines_under_prompt: 0,
            cursor_pos,
        }
    }

    /// Put `content` on screen with `bottom` under the line the cursor rests on.
    pub fn render(
        &mut self,
        out: &mut dyn Write,
        rl: &mut Line,
        content: &str,
        bottom: &str,
        columns: usize,
    ) -> std::io::Result<()> {
        // The prompt the line editor shows is the frame's last line, without the typed text.
        let prompt_line = content.rsplit('\n').next().unwrap_or_default();
        let raw_prompt_line = strip_vt(prompt_line);
        let typed = rl.line.chars().count();
        let mut prompt = raw_prompt_line.clone();
        if typed > 0 {
            prompt = raw_prompt_line
                .chars()
                .take(raw_prompt_line.chars().count().saturating_sub(typed))
                .collect();
        }
        rl.set_prompt(&prompt);
        self.cursor_pos = rl.cursor_pos();

        let wrapped = wrap_content(content, columns);
        let mut content = wrapped.text.clone();
        let bottom = wrap_content(bottom, columns).text;
        let at_right_edge = width(&wrapped.last_row) >= columns;
        // A line that fills the terminal wraps by itself, which would put the cursor one row too low.
        if at_right_edge || raw_prompt_line.is_empty() {
            content.push('\n');
        }
        let mut output = content.clone();
        if !bottom.is_empty() {
            output.push('\n');
            output.push_str(&bottom);
        }
        let up = signed(wrapped.final_line_rows) - 1 + isize::from(at_right_edge)
            - signed(self.cursor_pos.1);
        let under = up
            + if bottom.is_empty() {
                0
            } else {
                signed(height(&bottom))
            };
        output.push_str(&cursor_up(unsigned(under)));
        output.push_str(&cursor_to(self.cursor_pos.0));

        let chunk = format!(
            "{}{}{output}",
            cursor_down(self.extra_lines_under_prompt),
            erase_lines(self.height)
        );
        out.write_all(chunk.as_bytes())?;
        self.extra_lines_under_prompt = unsigned(under);
        self.height = height(&output);
        Ok(())
    }

    /// After a key, put the cursor back where the line editor's cursor is.
    pub fn check_cursor_pos(&mut self, out: &mut dyn Write, rl: &Line) -> std::io::Result<()> {
        let pos = rl.cursor_pos();
        if pos.0 != self.cursor_pos.0 {
            out.write_all(cursor_to(pos.0).as_bytes())?;
            self.cursor_pos = pos;
        }
        Ok(())
    }

    /// The prompt is over: step below it (or erase it), show the cursor again.
    pub fn done(&mut self, out: &mut dyn Write, clear_content: bool) -> std::io::Result<()> {
        let output = format!(
            "{}{}{CURSOR_LEFT}{CURSOR_SHOW}",
            cursor_down(self.extra_lines_under_prompt),
            if clear_content {
                erase_lines(self.height)
            } else {
                "\n".to_owned()
            }
        );
        out.write_all(output.as_bytes())?;
        self.height = 0;
        self.extra_lines_under_prompt = 0;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_frame_replaces_the_one_before_and_leaves_the_cursor_on_its_last_line() {
        let mut out = Vec::new();
        let mut rl = Line::default();
        let mut screen = Screen::new((0, 0));
        screen.render(&mut out, &mut rl, "? Name:", "", 80).unwrap();
        rl.insert("ab");
        screen
            .render(&mut out, &mut rl, "? Name: ab", "bad", 80)
            .unwrap();
        screen.done(&mut out, false).unwrap();
        assert_eq!(
            String::from_utf8(out).unwrap(),
            "? Name:\u{1b}[8G\u{1b}[2K\u{1b}[G? Name: ab\nbad\u{1b}[1A\u{1b}[11G\u{1b}[1B\n\u{1b}[G\u{1b}[?25h"
        );
    }

    #[test]
    fn rows_are_trimmed_and_a_full_last_row_gets_its_own_line() {
        let wrapped = wrap_content("a  \nb   ", 80);
        assert_eq!(
            (
                wrapped.text.as_str(),
                wrapped.last_row.as_str(),
                wrapped.final_line_rows
            ),
            ("a\nb", "b   ", 1)
        );
        let mut out = Vec::new();
        let mut rl = Line::default();
        let mut screen = Screen::new((0, 0));
        screen.render(&mut out, &mut rl, "12345678", "", 8).unwrap();
        let text = String::from_utf8(out).unwrap();
        assert!(
            text.starts_with("12345678\n"),
            "a line at the right edge gets a line of its own: {text:?}"
        );
    }
}
