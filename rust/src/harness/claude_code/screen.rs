//! What Claude Code's screen shows of its input box, which is all that is ever read from it.

use vt100::{Cell, Color, Screen};

use super::seat::Input;

/// What stands in an empty box that is not grey on every terminal.
const HINTS: [&str; 2] = ["Try \"", "Press up to edit"];
/// The colour of what the program writes into an empty box.
const GREY: Color = Color::Idx(244);
/// How it draws the lines above and below the box.
const RULE: &str = "─";
const MARK: &str = "❯";
/// Where the words start.
const FROM: u16 = 2;

/// What is in the box. The cursor's place is in it whenever words would go there, whether the
/// terminal's own cursor is shown or the program draws one, which it does not in a window that
/// somebody else has the focus of. A question of the program's has no such box, and in a search
/// the cursor is below it.
#[must_use]
pub fn input(screen: &Screen) -> Input {
    if !screen.bracketed_paste() {
        return Input::Away;
    }
    let at = |row: u16, col: u16| screen.cell(row, col).map_or("", Cell::contents);
    let (row, col) = screen.cursor_position();
    let (rows, cols): (u16, u16) = (screen.size().0.into(), screen.size().1.into());
    let Some(top) = (1..=row).rev().find(|row| at(row - 1, 0) == RULE) else {
        return Input::Away;
    };
    let end = (row..rows).find(|row| at(*row, 0) == RULE);
    let (MARK, Some(end)) = (at(top, 0), end) else {
        return Input::Away;
    };
    let words = (top..end)
        .map(|row| screen.contents_between(row, FROM, row, cols))
        .collect::<Vec<_>>()
        .join("\n");
    let words = words.trim();
    let is_hint = screen
        .cell(top, FROM)
        .is_some_and(|cell| cell.dim() || cell.fgcolor() == GREY)
        || HINTS.iter().any(|hint| words.starts_with(hint));
    if words.is_empty() || (is_hint && (row, col) == (top, FROM)) {
        Input::Free
    } else {
        Input::Holds(words.to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shown(rows: &[&str], cursor: (u16, u16)) -> Input {
        let mut parser = vt100::Parser::new(8.try_into().unwrap(), 40.try_into().unwrap(), 0);
        parser.process(b"\x1b[?2004h");
        parser.process(rows.join("\r\n").as_bytes());
        parser.process(format!("\x1b[{};{}H", cursor.0 + 1, cursor.1 + 1).as_bytes());
        input(parser.screen())
    }

    #[test]
    fn only_an_empty_box_with_the_cursor_in_it_is_free() {
        let rule = "────────────";
        assert_eq!(shown(&["hello", rule, "❯ ", rule], (2, 2)), Input::Free);
        assert_eq!(
            shown(
                &[rule, "❯ \x1b[38;5;244mTry \"fix it\"\x1b[m", rule],
                (1, 2)
            ),
            Input::Free
        );
        assert_eq!(
            shown(&[rule, "❯ half a line", rule, "  hints"], (1, 2)),
            Input::Holds("half a line".into()),
            "with the cursor taken to its start"
        );
        assert_eq!(
            shown(&[rule, "❯ one", "  two", rule], (2, 5)),
            Input::Holds("one\ntwo".into())
        );
        assert_eq!(
            shown(&[rule, "❯ \x1b[7m \x1b[m\x1b[?25l", rule], (1, 2)),
            Input::Free,
            "it draws its own cursor"
        );
        for (rows, cursor, what) in [
            (vec!["$ ls", "a.txt"], (1, 0), "no box"),
            (vec![rule, " Proceed?", " ❯ 1. Yes"], (2, 1), "a question"),
            (vec![rule, "! ", rule], (1, 2), "a shell command"),
            (vec![rule, "❯ ", rule, "search: "], (3, 8), "a search"),
        ] {
            assert_eq!(shown(&rows, cursor), Input::Away, "{what}");
        }
    }
}
