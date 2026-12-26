//! A question on the screen: a permission with its grants, a form a field at a time, or free
//! text. The same panel serves the session's asks and the screen's own pickers, so there is one
//! way to choose. An answer is checked by `Ask::check`, the one checker.

use std::collections::BTreeSet;
use std::time::Instant;

use serde_json::{Map, Value, json};

use super::compose::Composer;
use crate::session::ask::{self, Ask, Field, FieldKind, Grant, Scope, Stops, Verdict, Want};
use crate::ui::blocks::{Look, folded, render_all};
use crate::ui::keys::{Keypress, Line, Name};
use crate::ui::markdown::{BOLD, DIM, PLAIN, Span, inked, row, wrap};
use crate::ui::prompt::View as _;
use crate::ui::select::{Item, Select};
use crate::ui::theme::Ink;

/// What a key came to.
#[derive(Debug, Clone, PartialEq)]
pub enum Pressed {
    Nothing,
    Redraw,
    Answer(Value),
    /// Not the question's: it is the composer's.
    Pass,
}

/// How many choices are on screen at once.
const SHOWN: usize = 6;
/// How many rows say what the marked option is, its preview with them.
const PREVIEWED: usize = 16;

#[derive(Debug, Clone)]
pub struct Panel {
    pub ask: Ask,
    /// Asked by a member of the team, not by the session on screen.
    pub child: bool,
    field: usize,
    values: Map<String, Value>,
    select: Option<Select>,
    labels: Vec<(String, String)>,
    at: usize,
    ticked: BTreeSet<usize>,
    editor: Composer,
    typing: bool,
    wrong: Option<String>,
}

/// An answer in words, for the scrollback: the grant's button, or the chosen labels. A secret
/// is only said to have been given.
#[must_use]
pub fn words(ask: &Ask, answer: &Value) -> String {
    if matches!(ask.want, Want::Permit { .. }) {
        return match ask.verdict(answer) {
            Verdict::Allow(grant) => grant.label,
            Verdict::Deny(why) if why.is_empty() => "denied".to_owned(),
            Verdict::Deny(why) => format!("denied: {why}"),
        };
    }
    let mut answer = answer.clone();
    if let Some(values) = answer.as_object_mut() {
        for value in values.values_mut().filter(|v| **v == ask::given()) {
            *value = json!("(given)");
        }
    }
    ask.say(&answer)
}

fn scope_words(grant: &Grant) -> String {
    match &grant.scope {
        Scope::Once => "once".to_owned(),
        Scope::Session => "for this session".to_owned(),
        Scope::Project { root, until_ms } => {
            let until = if until_ms.is_some() {
                ", for a time"
            } else {
                ""
            };
            format!("in {root}{until}")
        }
    }
}

impl Panel {
    #[must_use]
    pub fn new(ask: Ask, child: bool) -> Self {
        let mut panel = Self {
            ask,
            child,
            field: 0,
            values: Map::new(),
            select: None,
            labels: Vec::new(),
            at: 0,
            ticked: BTreeSet::new(),
            editor: Composer::default(),
            typing: false,
            wrong: None,
        };
        panel.open();
        panel
    }

    fn current(&self) -> Option<&Field> {
        match &self.ask.want {
            Want::Form { fields } => fields.get(self.field),
            _ => None,
        }
    }

    fn choose_from(&mut self, labels: Vec<(String, String)>, start: usize) {
        let items = (0..labels.len())
            .map(|n| Item::choice(&n.to_string(), None))
            .collect();
        let mut select = Select::new("", items);
        select.default = Some(start.to_string());
        select.start();
        self.at = select.value().parse().unwrap_or(0);
        self.labels = labels;
        self.select = Some(select);
    }

    /// Set up the field, or the permission, or the text that is asked for now.
    fn open(&mut self) {
        self.select = None;
        self.labels.clear();
        self.ticked.clear();
        self.editor = Composer::default();
        self.typing = false;
        match self.ask.want.clone() {
            Want::Permit { grants } => {
                let mut labels: Vec<(String, String)> = grants
                    .iter()
                    .map(|g| (g.label.clone(), format!("{} {}", g.what, scope_words(g))))
                    .collect();
                labels.push(("Deny".to_owned(), String::new()));
                let recommended = self
                    .ask
                    .recommended
                    .as_ref()
                    .and_then(|r| r.get("allow"))
                    .and_then(Value::as_u64)
                    .and_then(|n| usize::try_from(n).ok());
                // What cannot be taken back starts on Deny.
                let start = if self.ask.undoable {
                    recommended.unwrap_or(0)
                } else {
                    grants.len()
                };
                self.choose_from(labels, start);
            }
            Want::Form { .. } => self.open_field(),
            Want::Text => self.typing = true,
            Want::Other(_) => {}
        }
    }

    fn open_field(&mut self) {
        let Some(field) = self.current().cloned() else {
            return;
        };
        let now = field.now.clone().or_else(|| {
            self.ask
                .recommended
                .as_ref()
                .and_then(|r| r.get(&field.key))
                .cloned()
        });
        match &field.is {
            FieldKind::Switch => {
                let labels = vec![
                    ("Yes".to_owned(), String::new()),
                    ("No".to_owned(), String::new()),
                ];
                let on = now.as_ref().and_then(Value::as_bool).unwrap_or(false);
                self.choose_from(labels, usize::from(!on));
            }
            FieldKind::Choice {
                options,
                many,
                free,
            } => {
                let mut labels: Vec<(String, String)> = options
                    .iter()
                    .map(|o| {
                        (
                            o.label.clone(),
                            format!("{}\n{}", o.help, o.preview).trim_end().to_owned(),
                        )
                    })
                    .collect();
                if *free {
                    labels.push(("In my own words".to_owned(), String::new()));
                }
                let chosen = |value: &str| match &now {
                    Some(Value::Array(all)) => all.iter().any(|v| v.as_str() == Some(value)),
                    Some(one) => one.as_str() == Some(value),
                    None => false,
                };
                let mut start = options.iter().position(|o| chosen(&o.value));
                if start.is_none() && !field.required && !many {
                    // It stands for no value: nothing is set that nobody asked for.
                    start = Some(labels.len());
                    labels.push(("Leave it".to_owned(), String::new()));
                }
                let start = start.unwrap_or(0);
                self.choose_from(labels, start);
                if *many {
                    self.ticked = options
                        .iter()
                        .enumerate()
                        .filter_map(|(n, o)| chosen(&o.value).then_some(n))
                        .collect();
                }
            }
            FieldKind::Other(_) => {}
            FieldKind::Secret => self.typing = true,
            _ => {
                self.typing = true;
                if let Some(now) = now {
                    let text = now.as_str().map_or_else(|| now.to_string(), str::to_owned);
                    self.editor.set(&text);
                }
            }
        }
    }

    /// Whether characters typed now are the answer's.
    #[must_use]
    pub const fn is_typing(&self) -> bool {
        self.typing
    }

    pub fn paste(&mut self, text: &str) {
        if self.typing {
            self.editor.insert(text);
        }
    }

    pub fn key(&mut self, keypress: &Keypress) -> Pressed {
        let key = keypress.key;
        if self.typing {
            return match key.name {
                Name::Return if !key.meta => {
                    let text = self.editor.text().to_owned();
                    self.submit(&text)
                }
                Name::Return | Name::Enter => {
                    let several = match self.current().map(|f| &f.is) {
                        Some(FieldKind::Text { lines }) => *lines > 1,
                        _ => self.ask.want == Want::Text,
                    };
                    if several {
                        self.editor.insert("\n");
                    }
                    Pressed::Redraw
                }
                _ => {
                    self.wrong = None;
                    self.editor.edit(keypress);
                    Pressed::Redraw
                }
            };
        }
        if self.select.is_none() {
            return Pressed::Pass;
        }
        let many = matches!(
            self.current().map(|f| &f.is),
            Some(FieldKind::Choice { many: true, .. })
        );
        match key.name {
            Name::Return | Name::Enter => self.confirm(),
            Name::Up | Name::Down => {
                if let Some(select) = &mut self.select {
                    select.key(keypress, &mut Line::default(), Instant::now());
                    self.at = select.value().parse().unwrap_or(0);
                }
                Pressed::Redraw
            }
            Name::Space if many => self.tick(self.at),
            Name::Char(c) if !key.ctrl && !key.meta && c.is_ascii_digit() => {
                let wanted = c.to_digit(10).and_then(|d| usize::try_from(d).ok());
                let Some(n) = wanted.and_then(|d| d.checked_sub(1)) else {
                    return Pressed::Nothing;
                };
                if n >= self.labels.len() {
                    return Pressed::Nothing;
                }
                if many {
                    return self.tick(n);
                }
                self.at = n;
                self.confirm()
            }
            Name::Char(_) if !key.ctrl && !key.meta => Pressed::Pass,
            _ => Pressed::Nothing,
        }
    }

    fn tick(&mut self, n: usize) -> Pressed {
        if self.is_own(n) {
            self.at = n;
            self.typing = true;
        } else if !self.ticked.remove(&n) {
            self.ticked.insert(n);
        }
        Pressed::Redraw
    }

    /// Whether choice `n` is the one for a person's own words.
    fn is_own(&self, n: usize) -> bool {
        matches!(
            self.current().map(|f| &f.is),
            Some(FieldKind::Choice { options, free: true, .. }) if n == options.len()
        )
    }

    fn confirm(&mut self) -> Pressed {
        let at = self.at;
        match &self.ask.want {
            Want::Permit { grants } => Pressed::Answer(if at < grants.len() {
                ask::allow(at)
            } else {
                ask::deny("")
            }),
            Want::Form { .. } => match self.current().map(|f| f.is.clone()) {
                Some(FieldKind::Switch) => self.accept(Some(json!(at == 0))),
                Some(FieldKind::Choice { options, many, .. }) => {
                    if self.is_own(at) && (!many || self.ticked.is_empty()) {
                        self.typing = true;
                        return Pressed::Redraw;
                    }
                    let value = |n: &usize| options.get(*n).map(|o| o.value.clone());
                    if many {
                        let all: Vec<String> = self.ticked.iter().filter_map(value).collect();
                        self.accept((!all.is_empty()).then(|| json!(all)))
                    } else {
                        self.accept(value(&at).map(Value::from))
                    }
                }
                _ => Pressed::Nothing,
            },
            _ => Pressed::Nothing,
        }
    }

    /// What was typed, as the value the field asks for.
    fn submit(&mut self, text: &str) -> Pressed {
        let Some(field) = self.current().cloned() else {
            return if text.trim().is_empty() {
                Pressed::Nothing
            } else {
                Pressed::Answer(json!(text))
            };
        };
        if text.trim().is_empty() {
            return self.accept(field.now);
        }
        match &field.is {
            FieldKind::Number { .. } => match text.trim().parse::<f64>() {
                Ok(n) if n.is_finite() => self.accept(Some(json!(n))),
                _ => {
                    self.wrong = Some(format!("{}: this is a number", field.label));
                    Pressed::Redraw
                }
            },
            FieldKind::Choice {
                options,
                many: true,
                ..
            } => {
                let mut all: Vec<String> = self
                    .ticked
                    .iter()
                    .filter_map(|n| options.get(*n).map(|o| o.value.clone()))
                    .collect();
                all.push(text.to_owned());
                self.accept(Some(json!(all)))
            }
            FieldKind::Date | FieldKind::Path => self.accept(Some(json!(text.trim()))),
            _ => self.accept(Some(json!(text))),
        }
    }

    /// Take the field's value and go to the next, or answer when it was the last.
    fn accept(&mut self, value: Option<Value>) -> Pressed {
        let Some(field) = self.current().cloned() else {
            return Pressed::Nothing;
        };
        let mut one = self.ask.clone();
        one.want = Want::Form {
            fields: vec![field.clone()],
        };
        let given: Map<String, Value> = value
            .iter()
            .map(|v| (field.key.clone(), v.clone()))
            .collect();
        if let Err(wrong) = one.check(&Value::Object(given)) {
            self.wrong = Some(wrong);
            return Pressed::Redraw;
        }
        self.wrong = None;
        if let Some(value) = value {
            self.values.insert(field.key, value);
        }
        self.field += 1;
        if self.current().is_some() {
            self.open();
            return Pressed::Redraw;
        }
        self.field -= 1;
        Pressed::Answer(Value::Object(self.values.clone()))
    }

    fn title(&self, look: Look, waiting: usize) -> Vec<String> {
        let mut spans = vec![Span::new("? ", inked(Ink::Yellow))];
        if self.child {
            spans.push(Span::dim(look.mark("↳ ", "> ")));
        }
        spans.push(Span::new(&self.ask.title, BOLD));
        if self.ask.stops == Stops::Nothing {
            spans.push(Span::dim(" (work goes on)"));
        }
        if waiting > 1 {
            spans.push(Span::dim(format!(" (1 of {waiting})")));
        }
        folded(wrap(look, &spans, "", "  "), 3, look)
    }

    /// The choices side by side where they fit, else one a line around the chosen one.
    fn choices(&self, look: Look, focused: bool) -> Vec<String> {
        let many = matches!(
            self.current().map(|f| &f.is),
            Some(FieldKind::Choice { many: true, .. })
        );
        let spans = |n: usize, label: &str| {
            let here = focused && n == self.at;
            let pointer = if here { look.mark("❯ ", "> ") } else { "  " };
            let tick = match (many && !self.is_own(n), self.ticked.contains(&n)) {
                (true, true) => "[x] ",
                (true, false) => "[ ] ",
                _ => "",
            };
            let face = if here { inked(Ink::Cyan) } else { BOLD };
            let number = if n < 9 {
                format!("{} ", n + 1)
            } else {
                "  ".to_owned()
            };
            vec![
                Span::new(pointer, face),
                Span::dim(number),
                Span::new(format!("{tick}{label}"), if here { face } else { PLAIN }),
            ]
        };
        let permit = matches!(self.ask.want, Want::Permit { .. });
        let side: Vec<Span> = self
            .labels
            .iter()
            .enumerate()
            .flat_map(|(n, (label, _))| {
                let mut one = spans(n, label);
                one.push(Span::plain("  "));
                one
            })
            .collect();
        let long: usize = side.iter().map(|s| crate::ui::ansi::width(&s.text)).sum();
        let mut out = Vec::new();
        if permit && long <= look.width {
            out.push(row(look, &side));
        } else {
            let first = (self.at + 1).saturating_sub(SHOWN);
            for (n, (label, _)) in self.labels.iter().enumerate().skip(first).take(SHOWN) {
                out.push(row(look, &spans(n, label)));
            }
            if self.labels.len() > first + SHOWN {
                let left = self.labels.len() - first - SHOWN;
                out.push(row(look, &[Span::dim(format!("    {left} more below"))]));
            }
        }
        if let Some((_, help)) = self.labels.get(self.at).filter(|(_, h)| !h.is_empty()) {
            let allows = if permit { "allows: " } else { "" };
            for (n, line) in help.lines().take(PREVIEWED).enumerate() {
                let said = format!("    {}{line}", if n == 0 { allows } else { "" });
                out.push(row(look, &[Span::dim(said)]));
            }
        }
        out
    }

    /// The panel's rows, and where the cursor goes when an answer is being typed.
    #[must_use]
    pub fn rows(
        &self,
        look: Look,
        focused: bool,
        waiting: usize,
    ) -> (Vec<String>, Option<(usize, usize)>) {
        let mut out = self.title(look, waiting);
        out.extend(folded(
            crate::ui::blocks::indent(render_all(&self.ask.why, look.indented(4)), 4),
            4,
            look,
        ));
        if let Some(field) = self
            .current()
            .filter(|f| !f.label.is_empty() || !f.help.is_empty())
        {
            let need = if field.required { "" } else { " (optional)" };
            let help = if field.help.is_empty() {
                String::new()
            } else {
                format!(" {}", field.help)
            };
            let spans = [
                Span::new(format!("  {}", field.label), BOLD),
                Span::dim(format!("{need}{help}")),
            ];
            out.push(row(look, &spans));
        }
        let mut cursor = None;
        if self.select.is_some() && !self.typing {
            out.extend(self.choices(look, focused));
        } else if self.typing {
            let secret = self.current().is_some_and(|f| f.is == FieldKind::Secret);
            let (lines, at) = self.editor.rows("  = ", look.width, 3, secret);
            if focused {
                cursor = Some((out.len() + at.0, at.1));
            }
            out.extend(lines);
        } else {
            let said = "  This version cannot answer this here; answer it on another surface.";
            out.extend(wrap(look, &[Span::plain(said)], "", "  "));
        }
        if let Some(wrong) = &self.wrong {
            out.push(row(
                look,
                &[Span::new(format!("  {wrong}"), inked(Ink::Red))],
            ));
        }
        if !focused {
            let said = "  tab on an empty line answers it";
            out.push(row(look, &[Span::new(said, DIM)]));
        }
        (out, cursor)
    }

    /// A typed line in plain mode: a number (or several, with commas) chooses; anything else
    /// is the answer where words are asked for.
    pub fn answer_line(&mut self, text: &str) -> Pressed {
        if self.typing {
            return self.submit(text);
        }
        if self.select.is_none() {
            return Pressed::Pass;
        }
        let numbers: Option<Vec<usize>> = text
            .split(',')
            .map(|n| {
                n.trim()
                    .parse::<usize>()
                    .ok()
                    .and_then(|n| n.checked_sub(1))
            })
            .collect();
        let Some(numbers) = numbers.filter(|n| n.iter().all(|n| *n < self.labels.len())) else {
            return Pressed::Pass;
        };
        self.ticked.clear();
        let many = matches!(
            self.current().map(|f| &f.is),
            Some(FieldKind::Choice { many: true, .. })
        );
        if many {
            self.ticked.extend(numbers.iter().copied());
        }
        self.at = numbers.first().copied().unwrap_or(0);
        self.confirm()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::ask::Choice;
    use crate::session::block::Block;
    use crate::ui::blocks::tests::{fits, looks};
    use crate::ui::keys::{named, typed};

    fn ask(want: Want) -> Ask {
        Ask {
            id: "a".into(),
            from: "s".into(),
            about: None,
            title: format!("Run {} 日本語日本語日本語?", "x".repeat(150)),
            why: vec![Block::text("because ".repeat(60))],
            want,
            recommended: None,
            undoable: false,
            stops: Stops::All,
            until_ms: None,
        }
    }

    fn grants() -> Want {
        let grant = |label: &str, scope| Grant {
            label: label.into(),
            what: "git push origin main".into(),
            scope,
        };
        Want::Permit {
            grants: vec![
                grant("Allow once", Scope::Once),
                grant("Allow this session", Scope::Session),
                grant(
                    "Always here",
                    Scope::Project {
                        root: "/w".into(),
                        until_ms: Some(1),
                    },
                ),
            ],
        }
    }

    fn field(key: &str, is: FieldKind) -> Field {
        Field {
            key: key.into(),
            label: format!("Label {key}"),
            is,
            required: true,
            now: None,
            help: "help ".repeat(30),
        }
    }

    fn choice(many: bool, free: bool) -> FieldKind {
        FieldKind::Choice {
            options: (0..12)
                .map(|n| Choice {
                    value: format!("v{n}"),
                    label: format!("Option {n} {}", "long ".repeat(20)),
                    help: "why".into(),
                    preview: if n == 0 {
                        "┌──┐\n└──┘".into()
                    } else {
                        String::new()
                    },
                })
                .collect(),
            many,
            free,
        }
    }

    fn kinds() -> Vec<FieldKind> {
        vec![
            FieldKind::Text { lines: 3 },
            FieldKind::Number {
                min: Some(1.0),
                max: Some(9.0),
                step: None,
            },
            FieldKind::Switch,
            choice(false, false),
            choice(true, true),
            FieldKind::Date,
            FieldKind::Path,
            FieldKind::Secret,
            serde_json::from_value(json!({"kind":"colour"})).unwrap(),
        ]
    }

    #[test]
    fn every_ask_kind_fits_in_every_look() {
        let mut all = vec![ask(grants()), ask(Want::Text)];
        all.push(ask(serde_json::from_value(json!({"kind":"sign"})).unwrap()));
        all.extend(kinds().into_iter().map(|is| {
            ask(Want::Form {
                fields: vec![field("f", is)],
            })
        }));
        for look in looks() {
            for one in &all {
                for focused in [true, false] {
                    let (rows, _) = Panel::new(one.clone(), true).rows(look, focused, 3);
                    assert!(rows.len() > 1);
                    fits(&rows, look);
                }
            }
        }
    }

    #[test]
    fn what_cannot_be_undone_starts_on_deny_and_a_digit_allows() {
        let mut panel = Panel::new(ask(grants()), false);
        assert_eq!(
            panel.key(&named(Name::Return)),
            Pressed::Answer(ask::deny(""))
        );
        assert_eq!(panel.key(&typed('2')), Pressed::Answer(ask::allow(1)));
        assert_eq!(panel.key(&typed('9')), Pressed::Nothing);
        assert_eq!(panel.key(&typed('h')), Pressed::Pass);
        let mut safe = ask(grants());
        safe.undoable = true;
        safe.recommended = Some(ask::allow(1));
        let mut panel = Panel::new(safe, false);
        assert_eq!(
            panel.key(&named(Name::Return)),
            Pressed::Answer(ask::allow(1))
        );
        panel.key(&named(Name::Down));
        assert_eq!(
            panel.key(&named(Name::Return)),
            Pressed::Answer(ask::allow(2))
        );
    }

    #[test]
    fn a_form_goes_field_by_field_and_says_what_is_wrong() {
        let fields = vec![
            field("n", kinds()[1].clone()),
            field("on", FieldKind::Switch),
            field("pick", choice(true, true)),
            field("key", FieldKind::Secret),
        ];
        let form = ask(Want::Form { fields });
        let mut panel = Panel::new(form.clone(), false);
        assert_eq!(panel.answer_line("twelve"), Pressed::Redraw);
        assert_eq!(panel.answer_line("12"), Pressed::Redraw);
        let look = looks()[1];
        assert!(
            panel
                .rows(look, true, 1)
                .0
                .join("\n")
                .contains("between 1 and 9")
        );
        panel.editor.set("3");
        assert_eq!(panel.key(&named(Name::Return)), Pressed::Redraw);
        assert_eq!(panel.key(&typed('1')), Pressed::Redraw);
        assert_eq!(panel.key(&typed('2')), Pressed::Redraw, "a tick");
        assert_eq!(panel.key(&typed('3')), Pressed::Redraw);
        assert_eq!(panel.key(&named(Name::Return)), Pressed::Redraw);
        panel.paste("s3cret");
        assert!(!panel.rows(look, true, 1).0.join("\n").contains("s3cret"));
        let answer = json!({"n":3.0,"on":true,"pick":["v1","v2"],"key":"s3cret"});
        assert_eq!(
            panel.key(&named(Name::Return)),
            Pressed::Answer(answer.clone())
        );
        assert_eq!(form.check(&answer), Ok(()));
        let said = words(&form, &form.loggable(&answer));
        assert!(
            said.contains("(given)") && !said.contains("s3cret"),
            "{said}"
        );
    }

    #[test]
    fn free_text_and_ones_own_choice() {
        let mut panel = Panel::new(ask(Want::Text), false);
        assert_eq!(panel.key(&named(Name::Return)), Pressed::Nothing);
        panel.key(&typed('n'));
        panel.key(&typed('o'));
        assert_eq!(
            panel.key(&named(Name::Return)),
            Pressed::Answer(json!("no"))
        );
        let fields = vec![field("p", choice(false, true))];
        let mut panel = Panel::new(ask(Want::Form { fields }), false);
        assert_eq!(panel.answer_line("13"), Pressed::Redraw);
        assert!(panel.is_typing());
        assert_eq!(
            panel.answer_line("mine"),
            Pressed::Answer(json!({"p":"mine"}))
        );
    }

    #[test]
    fn answers_read_as_the_buttons_do() {
        let ask = ask(grants());
        assert_eq!(words(&ask, &ask::allow(0)), "Allow once");
        assert_eq!(words(&ask, &ask::deny("")), "denied");
        assert_eq!(words(&ask, &ask::deny("no")), "denied: no");
    }
}
