//! The bar on the terminal's bottom row, drawn from the launch picker's own
//! pieces: the ink of `ui::theme` on the same colour decision, the gauges of
//! `ops::table` (the usage table's cell, with its number and reset), and the
//! banner's wordmark at the right edge. One row: as the terminal narrows the
//! least important part goes first (a window gives up its reset, then its
//! gauge, then its number), nothing wraps or overflows, and every measure is
//! in cells. And how the row is drawn without disturbing the child: inside a
//! synchronized-output frame, then the cursor and drawing attributes put back
//! as the shadow screen has them (never with the terminal's one save-cursor
//! slot, which the child may be using itself).

use std::fmt::Write as _;

use crate::host::live::Live;
use crate::model::view;
use crate::ops::table::{self, Options};
use crate::ui::ansi::{char_width, width};
use crate::ui::banner;
use crate::ui::terminal::Colour;
use crate::ui::theme::{Ink, Theme};

/// What stays longest as the terminal narrows: the account always, then the
/// kill switch, an action's result, the gauges, the wordmark, the resets, the
/// router, who ranks next, the models' windows, a lock, the daemon, the menu key.
mod rank {
    pub const ACCOUNT: u16 = 100;
    pub const OFF: u16 = 90;
    pub const NOTICE: u16 = 85;
    pub const FIVE_BAR: u16 = 80;
    pub const FIVE_PCT: u16 = 76;
    pub const WEEK_BAR: u16 = 78;
    pub const WEEK_PCT: u16 = 74;
    pub const BRAND: u16 = 72;
    pub const ROUTER: u16 = 68;
    pub const ROUTER_SHORT: u16 = 66;
    pub const FIVE_CLOCK: u16 = 64;
    pub const WEEK_CLOCK: u16 = 62;
    pub const SCOPED_BAR: u16 = 58;
    pub const SCOPED_PCT: u16 = 56;
    pub const NEXT: u16 = 52;
    pub const LOCK: u16 = 30;
    pub const DAEMON: u16 = 20;
    pub const HINT: u16 = 10;
}

/// How to open the menu.
pub const HINT: &str = "⌥Z or Ctrl-] menu";

/// The cells a separator takes: a space before the first segment, a dim bar between the rest.
const FIRST_GAP: usize = 1;
const GAP: usize = 5;
/// In the search for what goes next: the wordmark, which is no segment.
const WORDMARK: usize = usize::MAX;

/// What the bar says at one width.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Form {
    rank: u16,
    /// The text, styled.
    text: String,
    cells: usize,
}

impl Form {
    fn new(rank: u16, text: String) -> Self {
        let cells = width(&text);
        Self { rank, text, cells }
    }
}

/// One thing the bar says: its forms from the widest to the narrowest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Segment {
    forms: Vec<Form>,
}

impl Segment {
    /// One thing said one way, kept as long as its rank says.
    pub(crate) fn said(rank: u16, text: String) -> Self {
        Self {
            forms: vec![Form::new(rank, text)],
        }
    }

    /// A usage window: the table's cell with its reset (`clock` is `None` for a window the table
    /// never times), without it, then its number alone; the cell's padding is not cells spent.
    fn gauge(
        label: &str,
        window: table::Window,
        clock: Option<u16>,
        bars: u16,
        pct: u16,
        options: &Options<'_>,
    ) -> Self {
        let said = |timed: bool, bars: bool| {
            let cell = table::cell(Some(&window), timed, bars, options);
            format!("{label} {}", cell.trim())
        };
        let mut forms = Vec::new();
        if let Some(rank) = clock {
            forms.push(Form::new(rank, said(true, true)));
        }
        forms.push(Form::new(bars, said(false, true)));
        forms.push(Form::new(pct, said(false, false)));
        Self { forms }
    }
}

/// The bar's own colours: the row's, then the text on it, dim text and the accent.
struct Styles {
    base: String,
    text: String,
    dim: String,
    accent: String,
}

const BACKGROUND: [u8; 3] = [22, 21, 28];
const TEXT: [u8; 3] = [200, 200, 208];
const DIM: [u8; 3] = [107, 107, 120];

impl Styles {
    /// The terminal's own colour, or reverse video when it takes none (`NO_COLOR`,
    /// `TERM=dumb`): a bar must stand apart from the child's output either way. The
    /// accent is the theme's cyan (the picker's highlighted row); bold where there is no colour.
    fn of(colour: Colour) -> Self {
        let (accent, _) = Theme {
            colour: colour.on(),
        }
        .ink(Ink::Cyan);
        if colour == Colour::None {
            return Self {
                base: "\x1b[0;7m".into(),
                text: "\x1b[22m".into(),
                dim: "\x1b[2m".into(),
                accent: "\x1b[1m".into(),
            };
        }
        let on = |rgb, foreground| colour.params(rgb, foreground);
        Self {
            base: format!("\x1b[0;{};{}m", on(BACKGROUND, false), on(TEXT, true)),
            text: format!("\x1b[22;{}m", on(TEXT, true)),
            dim: format!("\x1b[{}m", on(DIM, true)),
            accent: format!("\x1b[{accent}m"),
        }
    }
}

/// `text` without control characters: what the daemon says (a profile, a plan, an
/// error, a lock's reason) is data, and an escape or a newline in it would act on the terminal.
fn safe(text: &str) -> String {
    text.chars().filter(|c| !c.is_control()).collect()
}

/// `text` as it can sit in `room` cells: its escape sequences kept whole, cut at
/// the last cell that fits (a wide character is never split).
fn cut(text: &str, room: usize) -> (String, usize) {
    let mut out = String::new();
    let mut used = 0;
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\x1b' {
            // A sequence, copied whole (its letters are not cells); an escape with nothing
            // after it is dropped.
            if chars.peek().is_some() {
                out.push(c);
            }
            for next in chars.by_ref() {
                out.push(next);
                if next.is_ascii_alphabetic() {
                    break;
                }
            }
            continue;
        }
        if c.is_control() {
            continue;
        }
        let cells = char_width(c);
        if used + cells > room {
            break;
        }
        out.push(c);
        used += cells;
    }
    (out, used)
}

/// What the bar says.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Bar {
    pub segments: Vec<Segment>,
    /// The wordmark at the right edge, in the banner's colours, with a cell of space before it.
    brand: Option<Form>,
}

/// What fits: each segment's form (dropped: `None`) and whether the wordmark stays.
struct Fit {
    forms: Vec<Option<Form>>,
    brand: Option<Form>,
}

impl Bar {
    /// Without a word on the router, for a session that always goes through it.
    #[must_use]
    pub fn routed(mut self) -> Self {
        let about = |s: &Segment| s.forms.first().is_some_and(|f| f.rank == rank::ROUTER);
        self.segments.retain(|s| !about(s));
        self
    }

    /// The bar for a session on `profile`: its account and plan, the five-hour and weekly
    /// windows with their resets, the models' windows, the router and who ranks next, a
    /// lock, the kill switch, the daemon, an action's result, and the menu key.
    #[allow(clippy::cast_precision_loss)] // epoch milliseconds as the API carries them
    #[must_use]
    pub fn for_session(
        live: &Live,
        profile: &str,
        notice: Option<&str>,
        colour: Colour,
        now: u64,
    ) -> Self {
        let styles = Styles::of(colour);
        let theme = Theme {
            colour: colour.on(),
        };
        let close = match theme.ink(Ink::Cyan).1 {
            "" => String::new(),
            close => format!("\x1b[{close}m"),
        };
        let accent = |text: &str| format!("{}{}{close}", styles.accent, safe(text));
        let said = |rank, text: String| Segment::said(rank, format!("{}{}", styles.text, text));
        let dim = |rank, text: &str| Segment::said(rank, format!("{}{}", styles.dim, safe(text)));
        let marks = if colour.on() {
            view::UNICODE
        } else {
            view::ASCII
        };
        // The usage table's colour: the gauge by how full the window is, then the row's text again.
        let text_style = styles.text.clone();
        let paint = move |gauge: &str, pct: f64| {
            if colour.on() {
                format!("{}{gauge}{text_style}", view::severity(pct).code())
            } else {
                gauge.to_owned()
            }
        };
        let options = Options {
            columns: 0,
            now: now as f64,
            heading: "",
            colour: &paint,
            marks,
        };
        let me = live.account(profile);
        let plan = me.map(|a| a.plan.as_str()).unwrap_or_default();
        let account = if plan.is_empty() {
            accent(&format!("● {profile}"))
        } else {
            accent(&format!("● {profile} · {plan}"))
        };
        let mut segments = vec![Segment::said(rank::ACCOUNT, account)];
        if live.off {
            segments.push(said(rank::OFF, safe("cdeck off")));
        }
        // The last action's result shows for a moment, ahead of the numbers.
        if let Some(notice) = notice {
            segments.push(said(rank::NOTICE, safe(notice)));
        }
        if let Some(me) = me {
            for (name, window) in &me.reading.windows {
                let label = table::short_name(name);
                let (clock, bars, pct) = match name.as_str() {
                    "fiveHour" => (Some(rank::FIVE_CLOCK), rank::FIVE_BAR, rank::FIVE_PCT),
                    "weekly" => (Some(rank::WEEK_CLOCK), rank::WEEK_BAR, rank::WEEK_PCT),
                    _ => (None, rank::SCOPED_BAR, rank::SCOPED_PCT),
                };
                segments.push(Segment::gauge(label, *window, clock, bars, pct, &options));
            }
            if let Some(locked) = &me.locked {
                segments.push(dim(rank::LOCK, &locked.text(now)));
            }
        }
        if !live.daemon {
            segments.push(dim(rank::DAEMON, "daemon not running"));
        }
        if live.daemon && !live.off {
            if live.routing {
                segments.push(Segment {
                    forms: vec![
                        Form::new(
                            rank::ROUTER,
                            format!("{}router on · {}", styles.text, live.mode),
                        ),
                        Form::new(rank::ROUTER_SHORT, format!("{}{}", styles.text, live.mode)),
                    ],
                });
                if let Some(next) = live.next_for(profile) {
                    segments.push(said(rank::NEXT, format!("next: {}", safe(next))));
                }
            } else {
                segments.push(said(rank::ROUTER, "router off".to_owned()));
            }
        }
        segments.push(dim(rank::HINT, HINT));
        let brand = if colour.on() {
            banner::wordmark(colour)
        } else {
            "cdeck".to_owned()
        };
        Self {
            segments,
            brand: Some(Form::new(rank::BRAND, brand)),
        }
    }

    /// The form a segment shows at its level (none: dropped).
    fn form(segment: &Segment, at: Option<usize>) -> Option<&Form> {
        at.and_then(|at| segment.forms.get(at))
    }

    /// The cells the shown segments take, separators included.
    fn used(segments: &[Segment], level: &[Option<usize>]) -> usize {
        let mut used = 0;
        let mut first = true;
        for (segment, at) in segments.iter().zip(level) {
            if let Some(form) = Self::form(segment, *at) {
                used += if first { FIRST_GAP } else { GAP } + form.cells;
                first = false;
            }
        }
        used
    }

    /// What fits in `width` cells: everything at its widest when it all does, else the least
    /// important thing shown steps to its next form (or is dropped) until it does. The account
    /// (the first segment) is never dropped: the line cuts it.
    fn fit(&self, width: usize) -> Fit {
        let level: Vec<Option<usize>> = vec![Some(0); self.segments.len()];
        let mut level = level;
        let mut brand = self.brand.is_some();
        loop {
            let used = Self::used(&self.segments, &level);
            let brand_cells = usize::from(brand) * self.brand.as_ref().map_or(0, |b| 2 + b.cells);
            if used + brand_cells <= width {
                break;
            }
            // The least important thing still shown: a segment (never the first) or the wordmark.
            let mut victim: Option<(u16, usize)> = None;
            for (index, (segment, at)) in self.segments.iter().zip(&level).enumerate().skip(1) {
                if let Some(form) = Self::form(segment, *at)
                    && victim.is_none_or(|(rank, _)| form.rank <= rank)
                {
                    victim = Some((form.rank, index));
                }
            }
            if let Some(form) = self.brand.as_ref().filter(|_| brand)
                && victim.is_none_or(|(rank, _)| form.rank <= rank)
            {
                victim = Some((form.rank, WORDMARK));
            }
            match victim {
                Some((_, WORDMARK)) => brand = false,
                Some((_, index)) => {
                    let at = level.get(index).copied().flatten().unwrap_or(0);
                    let next = self
                        .segments
                        .get(index)
                        .and_then(|s| s.forms.get(at + 1))
                        .map(|_| at + 1);
                    if let Some(slot) = level.get_mut(index) {
                        *slot = next;
                    }
                }
                _ => break,
            }
        }
        let forms = self
            .segments
            .iter()
            .zip(&level)
            .map(|(segment, at)| Self::form(segment, *at).cloned())
            .collect();
        Fit {
            forms,
            brand: if brand { self.brand.clone() } else { None },
        }
    }

    /// The row's text for a terminal `width` cells wide: what fits, the rest left blank.
    #[must_use]
    pub fn line(&self, width: u16, colour: Colour) -> String {
        let styles = Styles::of(colour);
        let width = usize::from(width);
        let fit = self.fit(width);
        let mut out = String::new();
        let mut used = 0;
        let mut first = true;
        for form in fit.forms.into_iter().flatten() {
            let gap = if first { FIRST_GAP } else { GAP };
            if used + gap > width {
                break;
            }
            if first {
                out.push(' ');
            } else {
                let _ = write!(out, "{}  │  ", styles.dim);
            }
            used += gap;
            first = false;
            let (text, cells) = cut(&form.text, width - used);
            out.push_str(&text);
            used += cells;
        }
        if let Some(brand) = fit.brand {
            let _ = write!(
                out,
                "{}{}{}",
                styles.base,
                " ".repeat(width - used - brand.cells),
                brand.text
            );
            used = width;
        }
        let _ = write!(
            out,
            "{}{}",
            styles.base,
            " ".repeat(width.saturating_sub(used))
        );
        out
    }

    /// Draw the bar on `row` (1-based) and put the cursor and attributes back.
    #[must_use]
    pub fn draw(
        &self,
        row: u16,
        width: u16,
        colour: Colour,
        cursor: (u16, u16),
        attributes: &[u8],
    ) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(b"\x1b[?2026h");
        out.extend_from_slice(
            format!("\x1b[{row};1H{}\x1b[2K", Styles::of(colour).base).as_bytes(),
        );
        out.extend_from_slice(self.line(width, colour).as_bytes());
        out.extend_from_slice(b"\x1b[0m");
        out.extend_from_slice(format!("\x1b[{};{}H", cursor.0 + 1, cursor.1 + 1).as_bytes());
        out.extend_from_slice(attributes);
        out.extend_from_slice(b"\x1b[?2026l");
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::ansi::strip_vt;

    /// `api/state` as the scratch daemon of the scripted pty run answered it (host/live.rs): two
    /// Anthropic profiles, routing on and balanced; `side` has `work` ranking first for opus.
    const RECORDED: &str = include_str!("state.recorded.json");
    /// The recorded ranking's `at`: the resets count down from here.
    const NOW: u64 = 1_797_825_480_337;
    const WIDTHS: [u16; 5] = [200, 120, 80, 60, 40];

    /// The row for a session on `side`, without colour and with it (the same visible text).
    const GOLDEN: [(&str, &str); 5] = [
        (
            "200",
            " ● side · Pro  │  5h =---------   7%  6h  │  week =---------   3%  2d 22h  │  router on · balanced  │  next: work  │  ⌥Z or Ctrl-] menu                                                            cdeck",
        ),
        (
            "120",
            " ● side · Pro  │  5h =---------   7%  6h  │  week =---------   3%  2d 22h  │  router on · balanced  │  next: work  cdeck",
        ),
        (
            "80",
            " ● side · Pro  │  5h =---------   7%  │  week =---------   3%              cdeck",
        ),
        (
            "60",
            " ● side · Pro  │  5h =---------   7%  │  week 3%            ",
        ),
        ("40", " ● side · Pro  │  5h =---------   7%    "),
    ];

    /// The same session with everything the bar can say at once: the kill switch, an action's
    /// result, a Fable window, a lock.
    const RICH: [(&str, &str); 6] = [
        (
            "200",
            " ● side · Pro  │  cdeck off  │  routing on, balanced  │  5h =---------   7%  6h  │  week =---------   3%  2d 22h  │  Fable ======----  55%  │  locked (in use on the web)  │  ⌥Z or Ctrl-] menu    cdeck",
        ),
        (
            "120",
            " ● side · Pro  │  cdeck off  │  routing on, balanced  │  5h =---------   7%  6h  │  week =---------   3%  2d 22h   cdeck",
        ),
        (
            "80",
            " ● side · Pro  │  cdeck off  │  routing on, balanced  │  5h =---------   7%     ",
        ),
        (
            "60",
            " ● side · Pro  │  cdeck off  │  routing on, balanced        ",
        ),
        ("40", " ● side · Pro  │  cdeck off             "),
        ("20", " ● side · Pro       "),
    ];

    fn recorded() -> serde_json::Value {
        serde_json::from_str(RECORDED).unwrap()
    }

    fn row(value: serde_json::Value, off: bool, colour: Colour) -> impl Fn(u16) -> String {
        move |width| {
            let machine = Live::read(&value, off);
            strip_vt(&Bar::for_session(&machine, "side", None, colour, NOW).line(width, colour))
        }
    }

    /// Everything at once: the kill switch, a result, a Fable window and a lock on `side`.
    fn rich() -> serde_json::Value {
        let mut state = recorded();
        let side = &mut state["ranking"]["accounts"][1];
        side["windows"]
            .as_array_mut()
            .unwrap()
            .push(serde_json::json!({
                "name": "Fable", "pct": 55.0, "resetsAtMs": null
            }));
        side["locked"] =
            serde_json::json!({ "until": null, "why": "in use on the web", "source": "manual" });
        state
    }

    fn shown(text: &str) -> String {
        strip_vt(text)
    }

    #[test]
    fn the_account_without_a_plan_is_its_name_alone() {
        let mut state = recorded();
        state["ranking"]["accounts"][1]["plan"] = "".into();
        let machine = Live::read(&state, false);
        let row = shown(
            &Bar::for_session(&machine, "side", None, Colour::None, NOW).line(80, Colour::None),
        );
        assert!(row.starts_with(" ● side  │"), "{row:?}");
        let away = shown(
            &Bar::for_session(&Live::AWAY, "work", None, Colour::None, NOW).line(80, Colour::None),
        );
        assert!(
            away.starts_with(" ● work  │  daemon not running  │  ⌥Z or Ctrl-] menu"),
            "{away:?}"
        );
        let mut routing_off = recorded();
        routing_off["router"]["enabled"] = false.into();
        let off = shown(
            &Bar::for_session(
                &Live::read(&routing_off, false),
                "side",
                None,
                Colour::None,
                NOW,
            )
            .line(120, Colour::None),
        );
        assert!(
            off.contains("│  router off  │") && !off.contains("next:"),
            "{off:?}"
        );
        for routing in [true, false] {
            let mut state = recorded();
            state["router"]["enabled"] = routing.into();
            let state = Live::read(&state, false);
            let bar = Bar::for_session(&state, "side", None, Colour::None, NOW).routed();
            let line = shown(&bar.line(200, Colour::None));
            assert!(!line.contains("router"), "{line:?}");
        }
    }

    #[test]
    fn the_row_is_the_golden_text_at_each_width() {
        for (width, text) in GOLDEN {
            let width: u16 = width.parse().unwrap();
            let plain = row(recorded(), false, Colour::None)(width);
            assert_eq!(plain, text, "without colour at {width}");
            let painted = row(recorded(), false, Colour::Truecolor)(width);
            assert_eq!(
                painted,
                text.replace("=---------", "█░░░░░░░░░"),
                "with colour at {width}: the same row in the Unicode marks"
            );
        }
        assert_eq!(WIDTHS.len(), GOLDEN.len());
    }

    #[test]
    fn the_least_important_part_goes_first() {
        let at = |width: u16| {
            let machine = Live::read(&rich(), true);
            strip_vt(
                &Bar::for_session(
                    &machine,
                    "side",
                    Some("routing on, balanced"),
                    Colour::None,
                    NOW,
                )
                .line(width, Colour::None),
            )
        };
        for (width, text) in RICH {
            assert_eq!(at(width.parse().unwrap()), text, "at {width}");
        }
        // The order of it: the menu key goes first (gone at 190 with a lock to show), then
        // the lock and Fable's gauge (gone at 120), then the wordmark (gone at 60, while the
        // result stays), then the result (gone at 40, where the kill switch stays); the
        // account is always there, and the kill switch outlives the windows.
        assert!(
            at(190).contains("locked (in use")
                && at(190).contains("Fable")
                && !at(190).contains("⌥Z")
        );
        assert!(
            !at(120).contains("locked")
                && !at(120).contains("Fable")
                && at(120).contains("cdeck off")
        );
        assert!(
            at(80).contains("routing on, balanced") && !at(80).contains("cdeck off │"),
            "{:?}",
            at(80)
        );
        assert!(
            !at(60).contains("5h") && at(60).contains("routing on, balanced"),
            "{:?}",
            at(60)
        );
        assert!(!at(40).contains("routing on") && at(40).contains("cdeck off"));
        assert_eq!(at(20), " ● side · Pro       ");
    }

    /// With colour the row is the theme's cyan on the account, the usage table's severity on
    /// each gauge, the banner's own wordmark at the right edge; a 256-colour terminal never
    /// sees a truecolor sequence.
    #[test]
    fn with_colour_the_row_is_drawn_in_the_picker_s_pieces() {
        let machine = Live::read(&recorded(), false);
        let bar = Bar::for_session(&machine, "side", None, Colour::Truecolor, NOW);
        assert_eq!(
            bar.line(80, Colour::Truecolor),
            " \x1b[36m● side · Pro\x1b[39m\x1b[38;2;107;107;120m  │  5h \x1b[32m█░░░░░░░░░\x1b[22;38;2;200;200;208m   7%\x1b[38;2;107;107;120m  │  week \x1b[32m█░░░░░░░░░\x1b[22;38;2;200;200;208m   3%\x1b[0;48;2;22;21;28;38;2;200;200;208m              \x1b[38;2;94;196;255mc\x1b[0m\x1b[38;2;236;102;84mdeck\x1b[0m\x1b[0;48;2;22;21;28;38;2;200;200;208m",
            "the gauge is the usage table's cell, closed back to the row's text; the wordmark is the banner's"
        );
        let palette = Bar::for_session(&machine, "side", None, Colour::Palette256, NOW)
            .line(120, Colour::Palette256);
        assert!(
            palette.contains("\x1b[36m● side")
                && palette.contains("\x1b[38;5;")
                && palette.contains("\x1b[32m█"),
            "{palette:?}"
        );
        assert!(
            !palette.contains(";2;"),
            "no truecolor on a 256-colour terminal: {palette:?}"
        );
        // A window nearly spent is red, as the usage table paints it.
        let mut spent = recorded();
        spent["ranking"]["accounts"][1]["windows"][0]["pct"] = 96.0.into();
        let hot = Bar::for_session(
            &Live::read(&spent, false),
            "side",
            None,
            Colour::Truecolor,
            NOW,
        )
        .line(120, Colour::Truecolor);
        assert!(hot.contains("\x1b[31m██████████\x1b[22;"), "{hot:?}");
        assert!(hot.contains("\x1b[38;2;94;196;255mc\x1b[0m\x1b[38;2;236;102;84mdeck\x1b[0m"));
    }

    /// Without colour: reverse video marks the row, the gauges are ASCII (filled by how full the
    /// window is), the wordmark is plain, and no colour code at all.
    #[test]
    fn without_colour_the_row_is_reverse_video_and_ascii() {
        let machine = Live::read(&recorded(), false);
        let row =
            Bar::for_session(&machine, "side", None, Colour::None, NOW).line(80, Colour::None);
        assert!(row.starts_with(" \x1b[1m● side · Pro"), "{row:?}");
        assert!(
            row.contains("\x1b[0;7m") && row.ends_with("cdeck\x1b[0;7m"),
            "{row:?}"
        );
        assert!(
            !row.contains("38;") && !row.contains("48;") && !row.contains("\x1b[36m"),
            "{row:?}"
        );
        assert!(shown(&row).contains("5h =---------   7%"));
    }

    /// The wordmark sits at the right edge with two cells of space before it: it stays at 80 and
    /// gives way at 40, after the account and the two windows and before the rest.
    #[test]
    fn the_wordmark_is_right_aligned_and_gives_way_after_the_windows() {
        let machine = Live::read(&recorded(), false);
        for width in [80u16, 100, 120, 200] {
            let row = shown(
                &Bar::for_session(&machine, "side", None, Colour::Truecolor, NOW)
                    .line(width, Colour::Truecolor),
            );
            assert!(row.ends_with("cdeck"), "{width}: {row:?}");
            assert!(row.contains("  cdeck"), "space before it: {row:?}");
        }
        for width in [40u16, 20, 12] {
            let row = shown(
                &Bar::for_session(&machine, "side", None, Colour::Truecolor, NOW)
                    .line(width, Colour::Truecolor),
            );
            assert!(!row.contains("cdeck"), "{width}: {row:?}");
        }
    }

    /// Cells, not characters: a wide character takes two, the row is always exactly the
    /// terminal's width (so it never wraps), and nothing overflows at any width.
    #[test]
    fn the_row_is_measured_in_cells_and_never_wraps() {
        let mut wide = recorded();
        wide["ranking"]["accounts"][1]["name"] = "日本語日本語".into();
        wide["ranking"]["accounts"][1]["plan"] = "Max 5x".into();
        wide["ranking"]["tiers"]["T2"] = serde_json::json!([{ "name": "work" }]);
        let machine = Live::read(&wide, false);
        for colour in [Colour::None, Colour::Truecolor] {
            let bar = Bar::for_session(&machine, "日本語日本語", None, colour, NOW);
            for width in 1..=200u16 {
                let row = bar.line(width, colour);
                assert_eq!(
                    crate::ui::ansi::width(&row),
                    usize::from(width),
                    "width {width}: {:?}",
                    shown(&row)
                );
            }
        }
        let everything = Bar::for_session(
            &Live::read(&rich(), true),
            "side",
            Some("failed: x"),
            Colour::Palette256,
            NOW,
        );
        for width in 1..=200u16 {
            let row = everything.line(width, Colour::Palette256);
            assert_eq!(
                crate::ui::ansi::width(&row),
                usize::from(width),
                "width {width}"
            );
        }
    }

    /// What the daemon says (a profile, an error, a lock's reason) is data: an escape or a
    /// newline in it never acts on the terminal.
    #[test]
    fn control_characters_never_reach_the_bar() {
        let mut state = rich();
        state["ranking"]["accounts"][1]["name"] =
            "failed: x\x1b[2J\x1b]0;t\x07y\nz\u{9b}2J\x7f".into();
        state["ranking"]["accounts"][1]["locked"]["why"] = "why\x1b[2J\n".into();
        let row = Bar::for_session(
            &Live::read(&state, false),
            "failed: x\x1b[2J\x1b]0;t\x07y\nz\u{9b}2J\x7f",
            Some("failed: \x1b[2Jx\n"),
            Colour::Truecolor,
            NOW,
        )
        .line(200, Colour::Truecolor);
        assert!(
            !row.contains("\x1b[2J") && !row.contains('\n') && !row.contains("\x1b]0;"),
            "{row:?}"
        );
        assert!(!row.contains('\u{9b}') && !row.contains('\x7f') && !row.contains('\x07'));
        assert!(
            row.contains("\x1b[36m"),
            "the bar's own styling is there: {row:?}"
        );
        assert!(
            shown(&row).contains("failed: x[2J]0;tyz2J"),
            "the text stays, harmless: {:?}",
            shown(&row)
        );
        assert!(shown(&row).contains("why[2J"));
    }

    #[test]
    fn draws_in_a_frame_and_puts_the_cursor_back_where_the_shadow_has_it() {
        let machine = Live::read(&recorded(), false);
        let bar = Bar::for_session(&machine, "side", None, Colour::Truecolor, NOW);
        let drawn =
            String::from_utf8(bar.draw(24, 20, Colour::Truecolor, (4, 9), b"\x1b[1m")).unwrap();
        assert!(drawn.starts_with("\x1b[?2026h\x1b[24;1H"));
        assert!(drawn.ends_with("\x1b[0m\x1b[5;10H\x1b[1m\x1b[?2026l"));
        assert!(
            !drawn.contains("\x1b7") && !drawn.contains("\x1b8"),
            "never the terminal's save-cursor slot"
        );
    }
}
