use serde_json::json;

use super::*;
use crate::agui::screen::Screen;
use crate::agui::tell::Teller;
use crate::session::block::{Block, Ref};
use crate::session::event::{
    Author, Body, Call, Event, FORMAT, Fault, Opened, Part, RunEnd, Stop, Touched, TurnEnd, Was,
};
use crate::ui::ansi::width;
use crate::ui::blocks::tests::{fits, looks};
use crate::ui::theme::Theme;

fn plain() -> Look {
    Look::new(Theme::plain(), 100)
}

fn deck(look: Look) -> Deck {
    Deck::new(SessionId::from("s1"), look, Colour::None)
}

fn owner() -> Author {
    Author::Owner {
        at: "terminal".into(),
    }
}

fn said(id: &str, text: &str) -> Body {
    Body::Said {
        id: id.into(),
        by: owner(),
        content: vec![Block::text(text)],
    }
}

fn replied(upto: u64, text: &str, calls: &[(&str, &str, Value)], stop: Stop) -> Body {
    let mut parts = vec![Part::Text { text: text.into() }];
    parts.extend(calls.iter().map(|(id, name, input)| {
        Part::Call(Call {
            id: (*id).into(),
            name: (*name).into(),
            input: input.clone(),
        })
    }));
    Body::Replied {
        id: format!("r{upto}").as_str().into(),
        upto,
        parts,
        stop,
        request: None,
        kept: None,
        used: None,
    }
}

fn permit(id: &str, from: &str) -> Ask {
    Ask {
        id: id.into(),
        ..Ask::new(
            from.into(),
            "Run git push",
            Want::Permit {
                grants: vec![ask::Grant {
                    label: "Allow once".into(),
                    what: "git push".into(),
                    scope: ask::Scope::Once,
                }],
            },
        )
    }
}

fn opened() -> Body {
    Body::Opened(Opened {
        format: FORMAT,
        version: "1".into(),
        id: "s1".into(),
        parent: None,
        root: "s1".into(),
        moved_from: None,
        machine: "m".into(),
        cwd: "/w".into(),
        harness: "native".into(),
        profile: Some("side".into()),
        tier: None,
        image: None,
        path: None,
        begun: None,
        room: None,
        laid: None,
    })
}

/// Feeds events with their numbers, told as the stream brings them.
struct Feed {
    deck: Deck,
    teller: Teller,
    log: Vec<Event>,
    seq: u64,
    now: Instant,
    scrollback: Vec<String>,
}

impl Feed {
    fn new(look: Look) -> Self {
        let mut feed = Self {
            deck: deck(look),
            teller: Teller::of(&"s1".into()),
            log: Vec::new(),
            seq: 0,
            now: Instant::now(),
            scrollback: Vec::new(),
        };
        feed.push(opened());
        feed
    }

    fn push(&mut self, body: Body) {
        self.seq += 1;
        let event = Event {
            seq: self.seq,
            at_ms: 1000,
            ms: None,
            body,
        };
        self.log.push(event.clone());
        self.teller.event(&event, &|| self.log.clone());
        self.hear();
    }

    /// Words of a reply on their way.
    fn word(&mut self, words: &str) {
        let delta = json!({ "item": "r2", "text": words });
        self.teller.word(&serde_json::from_value(delta).unwrap());
        self.hear();
    }

    /// Show what was told.
    fn hear(&mut self) {
        for told in self.teller.take() {
            self.deck.msg(Msg::Told(Box::new(told)), self.now);
        }
        self.scrollback.extend(self.deck.drain());
    }

    /// The line is cut, and the stream begins anew after event `after`.
    fn comes_back(&mut self, after: u64) {
        let mut screen = Screen::default();
        let mut teller = Teller::of(&"s1".into());
        for event in &self.log {
            teller.event(event, &|| self.log.clone());
        }
        teller
            .take()
            .into_iter()
            .for_each(|told| screen.take(told).unwrap());
        self.deck.msg(Msg::Connected(true), self.now);
        for told in screen.again(after) {
            self.deck.msg(Msg::Told(Box::new(told)), self.now);
        }
        self.teller = teller;
        self.scrollback.extend(self.deck.drain());
    }

    fn live(&self) -> String {
        self.deck.screen(40, self.now, 73_000).0.join("\n")
    }

    fn type_text(&mut self, text: &str) -> Vec<Out> {
        let mut decoder = compose::Decoder::default();
        let mut inputs = decoder.feed(text);
        inputs.extend(decoder.idle());
        let now = self.now;
        let out = inputs
            .into_iter()
            .flat_map(|i| self.deck.input(i, now))
            // What it looks up while a name is typed: `offer` has its own tests.
            .filter(|out| !matches!(out, Out::Commands | Out::Files(_)))
            .collect();
        self.scrollback.extend(self.deck.drain());
        out
    }

    /// Past the moment in which Enter and digits are typed ahead.
    fn wait(&mut self) {
        self.now += Duration::from_secs(1);
    }
}

fn order_of(out: &[Out]) -> (&SessionId, &Value) {
    match out {
        [Out::Order { to, order }] => (to, order),
        other => panic!("{other:?}"),
    }
}

/// A recorded turn: a prompt, a reply with two calls, a steer, the results, the end.
#[test]
fn the_account_that_answered_last_is_the_one_that_is_named() {
    let mut feed = Feed::new(plain());
    assert_eq!(feed.deck.profile(), "side", "where it was started");
    let rows = json!({"teams": [{"opened": {"id": "s1", "root": "s0"}, "account": "other"}]});
    let now = feed.now;
    feed.deck.msg(Msg::Teams(rows), now);
    assert_eq!(feed.deck.profile(), "other");
}

#[test]
fn a_recorded_turn_gives_this_scrollback_and_these_live_rows() {
    let mut feed = Feed::new(plain());
    feed.push(said("p1", "add the key tip"));
    feed.push(replied(
        2,
        "Looking.",
        &[
            ("c1", "look", json!({"path":"src/theme.rs"})),
            ("c2", "shell", json!({"command":"cargo check"})),
        ],
        Stop::Calls,
    ));
    feed.push(Body::Ran {
        call: "c1".into(),
        how: RunEnd::Ok,
        shown: vec![Block::Code {
            text: "a\nb\nc".into(),
            lang: None,
            at: None,
        }],
        full: None,
        touched: vec![],
    });
    feed.push(said("p2", "and the footer"));
    let live = feed.live();
    assert!(live.contains("shell cargo check - 1 m 12 s"), "{live}");
    assert!(live.contains("> and the footer"), "held until read: {live}");
    assert!(!feed.scrollback.iter().any(|l| l == "> and the footer"));
    feed.push(Body::Ran {
        call: "c2".into(),
        how: RunEnd::Failed { exit: Some(2) },
        shown: vec![
            Block::Code {
                text: "error\n".repeat(9),
                lang: None,
                at: None,
            },
            Block::Output {
                pile: "12".into(),
                from: 0,
                len: 90,
                exit: Some(2),
            },
        ],
        full: None,
        touched: vec![],
    });
    feed.push(replied(6, "Done.", &[], Stop::Done));
    feed.push(Body::Ended {
        said: vec!["p1".into(), "p2".into()],
        how: TurnEnd::Done,
    });
    assert_eq!(
        feed.scrollback,
        [
            "session s1 on native: /w",
            "",
            "> add the key tip",
            "",
            "Looking.",
            "+ look src/theme.rs - 3 lines",
            "! shell cargo check - exit 2 - #12",
            "    error",
            "    error",
            "    error",
            "    ... 6 more",
            "",
            "> and the footer",
            "",
            "Done.",
        ]
    );
    let live = feed.live();
    assert!(
        !live.contains("cargo check") && live.contains("* side"),
        "{live}"
    );
}

#[test]
fn an_event_read_twice_prints_once_and_words_on_their_way_show_until_the_reply() {
    let mut feed = Feed::new(plain());
    feed.push(said("p1", "go"));
    feed.word("Half a sent");
    assert!(feed.live().contains("Half a sent"));
    // Cut there: the words come again, whole.
    feed.comes_back(1);
    assert!(!feed.live().contains("Half"));
    feed.push(replied(2, "Half a sentence.", &[], Stop::Done));
    assert!(!feed.live().contains("Half"));
    let before = feed.scrollback.clone();
    assert_eq!(before.last().unwrap(), "Half a sentence.");
    feed.comes_back(2);
    assert_eq!(feed.scrollback, before, "nothing is printed twice");
    let undone = Body::Rewound {
        to: 2,
        touched: vec![],
        left: vec![],
    };
    feed.push(undone);
    assert_eq!(
        feed.deck.view.prompts(),
        [],
        "and what was held still counts"
    );
}

/// A question that was answered while the line was down says so once it is back, and what was said
/// during a turn is printed where the model has read it.
#[test]
fn what_happened_while_the_line_was_down_is_printed_when_it_is_back() {
    let mut feed = Feed::new(plain());
    feed.push(said("p1", "go"));
    feed.push(Body::Asked(permit("a1", "s1")));
    feed.push(said("p2", "and that"));
    assert!(feed.live().contains("> and that") && feed.live().contains("? Run git push"));
    let answer = Body::Answered {
        ask: "a1".into(),
        by: owner(),
        value: json!({"allow":0}),
        assumed: false,
    };
    for body in [answer, replied(4, "Pushed.", &[], Stop::Done)] {
        feed.seq += 1;
        let event = Event {
            seq: feed.seq,
            at_ms: 1000,
            ms: None,
            body,
        };
        feed.log.push(event);
    }
    feed.comes_back(3);
    let printed = feed.scrollback.join("\n");
    for line in ["? Run git push -> Allow once", "> and that", "Pushed."] {
        assert_eq!(printed.matches(line).count(), 1, "{line} in {printed}");
    }
    assert!(!feed.live().contains("Run git push"));
}

#[test]
fn a_prompt_goes_out_as_an_order_and_waits_with_a_mark_while_it_steers() {
    let mut feed = Feed::new(plain());
    let out = feed.type_text("first\r");
    let (to, order) = order_of(&out);
    assert_eq!(to.as_str(), "s1");
    assert_eq!(order["do"], "say");
    assert_eq!(order["at"], "terminal");
    assert_eq!(order["content"][0]["text"], "first");
    let id = order["id"].as_str().unwrap().to_owned();
    assert!(feed.live().contains("> first (sending)"), "{}", feed.live());
    feed.deck.msg(Msg::Connected(false), feed.now);
    assert!(feed.live().contains("reconnecting - 1 queued"));
    assert!(feed.live().contains("(queued)"));
    feed.push(said(&id, "first"));
    assert!(!feed.live().contains("(queued)"));
}

#[test]
fn a_refused_order_gives_the_draft_back() {
    let mut feed = Feed::new(plain());
    let out = feed.type_text("too long\r");
    let id = order_of(&out).1["id"].as_str().unwrap().to_owned();
    let msg = Msg::Sent {
        order: id,
        result: Err("the session has ended".into()),
    };
    feed.deck.msg(msg, feed.now);
    assert!(
        feed.deck
            .drain()
            .join("\n")
            .contains("the session has ended")
    );
    assert!(feed.live().contains("> too long"));
}

#[test]
fn a_permission_is_answered_by_a_digit_and_not_by_what_was_typed_ahead() {
    let mut feed = Feed::new(plain());
    feed.push(said("p1", "go"));
    feed.push(Body::Asked(permit("a1", "s1")));
    assert!(feed.live().contains("? Run git push"), "{}", feed.live());
    assert_eq!(feed.type_text("\r"), [], "typed ahead of the question");
    feed.wait();
    let out = feed.type_text("1");
    assert_eq!(order_of(&out).1["do"], "answer");
    assert_eq!(order_of(&out).1["value"], json!({"allow":0}));
    assert!(!feed.live().contains("Run git push"), "gone once answered");
    feed.push(Body::Answered {
        ask: "a1".into(),
        by: owner(),
        value: json!({"allow":0}),
        assumed: false,
    });
    assert_eq!(
        feed.scrollback.last().unwrap(),
        "? Run git push -> Allow once (answered in the terminal)"
    );
}

#[test]
fn what_needs_a_password_is_shown_whole_and_goes_to_a_terminal() {
    let mut feed = Feed::new(plain());
    feed.push(said("p1", "go"));
    let want = json!({
        "kind": "run", "command": "sudo sh fix.sh\u{202e}", "folder": "/w", "led_by_files": "",
        "files": [{ "path": "/w/fix.sh", "text": "echo one\necho two", "sum": "" }],
    });
    let want: Want = serde_json::from_value(want).unwrap();
    let ask = Ask::new("s1".into(), "Run it?", want);
    let id = ask.id.clone();
    feed.push(Body::Asked(ask));
    let printed = feed.scrollback.join("\n");
    for shown in ["sudo sh fix.sh<U+202E>", "/w/fix.sh", "echo two"] {
        assert!(printed.contains(shown), "{printed}");
    }
    feed.wait();
    let out = feed.type_text("1");
    let [Out::Terminal(Hand::Asked { of, ask, command })] = &out[..] else {
        panic!("{out:?}");
    };
    assert_eq!((of.as_str(), ask, &*command.folder), ("s1", &id, "/w"));
    assert!(feed.live().contains("Run it?"), "open until it has begun");

    let mut feed = Feed::new(plain());
    feed.deck
        .msg(Msg::Shown(json!({ "can": { "runs": true } })), feed.now);
    let own = |command: &str| vec![Out::Terminal(Hand::Own(command.to_owned()))];
    assert_eq!(feed.type_text("!sudo true\r"), own("sudo true"));
    assert_eq!(feed.type_text("/terminal\r"), [Out::Terminal(Hand::Shell)]);
    assert_eq!(order_of(&feed.type_text("!ls\r")).1["do"], "run");
}

#[test]
fn a_question_answered_elsewhere_goes_and_says_by_whom() {
    let mut feed = Feed::new(plain());
    feed.push(said("p1", "go"));
    feed.push(Body::Asked(permit("a1", "s1")));
    feed.push(Body::Answered {
        ask: "a1".into(),
        by: Author::Owner {
            at: "console".into(),
        },
        value: json!({"deny":""}),
        assumed: false,
    });
    assert!(!feed.live().contains("? Run git push"));
    assert!(
        feed.scrollback
            .last()
            .unwrap()
            .ends_with("(answered in the console)")
    );
}

#[test]
fn a_member_s_question_is_marked_and_answered_in_its_own_session() {
    let mut feed = Feed::new(plain());
    let team = |asks: Vec<Ask>| {
        Msg::Teams(json!({"teams":[{
            "opened": {"id":"kid","root":"s1","cwd":"/w"},
            "now": {"title":"t","state":"working","asks": asks},
        }]}))
    };
    feed.deck.msg(team(vec![permit("a2", "kid")]), feed.now);
    let live = feed.live();
    assert!(live.contains("? > Run git push"), "{live}");
    assert!(live.contains("members 1/1"), "{live}");
    feed.wait();
    let out = feed.type_text("2");
    assert_eq!(order_of(&out).0.as_str(), "kid");
    assert_eq!(order_of(&out).1["value"], json!({"deny":""}));
    assert_eq!(
        feed.scrollback.last().unwrap(),
        "? Run git push: denied (you)"
    );
    feed.deck.msg(team(vec![permit("a3", "kid")]), feed.now);
    feed.deck.msg(team(vec![]), feed.now);
    assert!(
        feed.deck
            .drain()
            .join("\n")
            .contains("(answered elsewhere)"),
        "a member's question that is gone says so"
    );
}

#[test]
fn stopping_takes_two_escapes_and_control_c_refuses_an_open_permission() {
    let mut feed = Feed::new(plain());
    feed.push(said("p1", "go"));
    assert_eq!(feed.type_text("\x1b"), []);
    assert!(feed.live().contains("stop? esc again"));
    assert_eq!(order_of(&feed.type_text("\x1b")).1["do"], "stop");
    feed.push(Body::Asked(permit("a1", "s1")));
    let out = feed.type_text("\x03");
    let does: Vec<&Value> = out
        .iter()
        .filter_map(|o| match o {
            Out::Order { order, .. } => Some(&order["do"]),
            _ => None,
        })
        .collect();
    assert_eq!(does, ["answer", "stop"]);
    feed.push(Body::Ended {
        said: vec!["p1".into()],
        how: TurnEnd::Failed(Fault::new("no account").with_next("sign in")),
    });
    assert!(
        feed.scrollback
            .join("\n")
            .contains("! no account\n  sign in")
    );
    assert_eq!(feed.type_text("\x03"), []);
    assert_eq!(feed.type_text("\x03"), [Out::Leave]);
    assert_eq!(feed.type_text("\x04"), [Out::Leave]);
}

fn can(rewind: &str, compact: bool) -> Msg {
    Msg::Shown(
        json!({"can":{"steer":"at_next_tool","rewind":rewind,"asks":"all",
        "compact":compact,"images":true,"gate":"us"}}),
    )
}

#[test]
fn a_rewind_shows_the_files_first_and_offers_to_put_them_back() {
    let mut feed = Feed::new(plain());
    feed.deck.msg(can("talk_and_files", true), feed.now);
    feed.push(said("p1", "change it"));
    feed.push(replied(
        2,
        "",
        &[("c1", "edit", json!({"path":"a.rs"}))],
        Stop::Calls,
    ));
    feed.push(Body::Ran {
        call: "c1".into(),
        how: RunEnd::Ok,
        shown: vec![Block::Diff {
            file: Ref::File {
                path: "a.rs".into(),
                line: None,
            },
            before: Some("x".into()),
            after: Some("y".into()),
            added: 3,
            removed: 1,
        }],
        full: None,
        touched: vec![Touched {
            path: "a.rs".into(),
            before: Was::Kept("x".into()),
            after: Was::Kept("y".into()),
        }],
    });
    feed.push(Body::Ended {
        said: vec!["p1".into()],
        how: TurnEnd::Done,
    });
    assert_eq!(feed.type_text("/rewind\r"), []);
    feed.wait();
    assert_eq!(feed.type_text("1"), []);
    assert!(
        feed.scrollback.iter().any(|l| l == "  a.rs +3 -1"),
        "{:?}",
        feed.scrollback
    );
    feed.wait();
    let out = feed.type_text("2");
    assert_eq!(order_of(&out).1["do"], "rewind");
    assert_eq!(order_of(&out).1["to"], 2);
    feed.push(Body::Rewound {
        to: 2,
        touched: vec![],
        left: vec![],
    });
    assert!(feed.live().contains("Put back"));
    assert!(feed.scrollback.iter().any(|l| l.contains("went back")));
    feed.wait();
    let out = feed.type_text("2");
    let to = feed.seq;
    assert_eq!(order_of(&out).1["to"], to);
    feed.push(Body::Rewound {
        to,
        touched: vec![],
        left: vec![],
    });
    let last = feed.scrollback.last().unwrap();
    assert!(last.contains("undone"), "{last}");
}

#[test]
fn commands_ask_what_the_session_can_do() {
    let mut feed = Feed::new(plain());
    feed.deck.msg(can("only_there", false), feed.now);
    assert_eq!(feed.type_text("/rewind\r"), []);
    assert!(feed.live().contains("own window"));
    assert_eq!(feed.type_text("/compact\r"), []);
    assert!(feed.live().contains("cannot be folded"));
    feed.deck.msg(can("talk", true), feed.now);
    assert_eq!(order_of(&feed.type_text("/compact\r")).1["do"], "compact");
    let set = feed.type_text("/model big\r");
    assert_eq!(order_of(&set).1["values"], json!({"model":"big"}));
    for passed in ["/plan", "/loop 5m check", "/simplify"] {
        let out = feed.type_text(&format!("{passed}\r"));
        assert_eq!(order_of(&out).1["content"][0]["text"], passed);
    }
    let out = feed.type_text("/new\r");
    assert!(
        matches!(&out[..], [Out::Open(body)] if body["ground"]["project"] == "/w" && body["profile"] == "side"),
        "{out:?}"
    );
}

#[test]
fn copy_puts_the_last_reply_s_source_on_the_clipboard() {
    let mut feed = Feed::new(plain());
    assert_eq!(feed.type_text("/copy\r"), []);
    feed.push(replied(1, "**hi**", &[], Stop::Done));
    assert_eq!(
        feed.type_text("/copy\r"),
        [Out::Raw("\u{1b}]52;c;KipoaSoq\u{7}".into())]
    );
    feed.push(replied(2, "later", &[], Stop::Done));
    let before = feed.type_text("/copy 2\r");
    assert_eq!(before, [Out::Raw(osc52("**hi**"))]);
    assert_eq!(feed.type_text("/copy 9\r"), []);
}

#[test]
fn a_name_is_picked_from_a_list_and_a_command_of_ones_own_is_an_order() {
    let mut feed = Feed::new(plain());
    feed.type_text("see @ma");
    let files = json!({ "files": ["src/main.rs"] });
    feed.deck.msg(Msg::Files("ma".into(), files), feed.now);
    assert!(feed.live().contains("> @src/main.rs"), "{}", feed.live());
    feed.type_text("\tplease");
    let out = feed.type_text("\r");
    let sent = order_of(&out).1;
    assert_eq!(sent["content"][0]["text"], "see @src/main.rs please");
    let runs = json!({ "can": { "runs": true } });
    feed.deck.msg(Msg::Shown(runs), feed.now);
    let out = feed.type_text("! git status\r");
    let sent = order_of(&out).1;
    assert_eq!(
        (&sent["do"], &sent["command"]),
        (&json!("run"), &json!("git status"))
    );
}

#[test]
fn resume_asks_for_any_session_and_settings_are_a_picker() {
    let mut feed = Feed::new(plain());
    assert_eq!(feed.type_text("/resume\r"), [Out::Resume(String::new())]);
    let named = Out::Resume("lab/parser".to_owned());
    assert_eq!(feed.type_text("/resume lab/parser\r"), [named]);
    feed.type_text("/model\r");
    assert!(feed.live().contains("Nothing to choose"), "{}", feed.live());
    feed.deck.msg(
        Msg::Shown(json!({"can":{},"options":[
            {"key":"effort","label":"Effort","is":{"kind":"choice","options":[
                {"value":"low","label":"Low"},{"value":"high","label":"High"}]}}
        ]})),
        feed.now,
    );
    assert_eq!(feed.type_text("/model\r"), []);
    feed.wait();
    let out = feed.type_text("2");
    assert_eq!(order_of(&out).1["values"], json!({"effort":"high"}));
}

#[test]
fn a_setting_starts_where_it_is_and_only_what_is_new_is_sent() {
    let mut feed = Feed::new(plain());
    let options = crate::session::options::fields();
    feed.deck
        .msg(Msg::Shown(json!({"can":{},"options":options})), feed.now);
    let set = |key: &str, word: &str| Body::Set {
        values: [(key.to_owned(), json!(word))].into(),
    };
    feed.push(set("tier", "T3"));
    assert!(feed.live().contains("T3"), "{}", feed.live());
    // The tier stands on T3, and what was never set stands on leaving it.
    feed.type_text("/model\r");
    feed.wait();
    assert_eq!(feed.type_text("\r"), []);
    assert!(feed.live().contains("Leave it"), "{}", feed.live());
    assert_eq!(feed.type_text("\r"), []);
    assert_eq!(feed.type_text("\r"), [], "nothing was changed");
    let out = feed.type_text("/model t2\r");
    assert_eq!(order_of(&out).1["values"], json!({"tier":"T2"}));
    let out = feed.type_text("/mode plan\r");
    assert_eq!(order_of(&out).1["values"], json!({"mode":"plan"}));
    assert_eq!(feed.type_text("/model gpt\r"), []);
    assert!(feed.live().contains("There is no `gpt`"), "{}", feed.live());
    feed.type_text("/model\r");
    feed.wait();
    feed.type_text("\r3");
    let out = feed.type_text("\r");
    assert_eq!(order_of(&out).1["values"], json!({"effort":"high"}));
}

#[test]
fn words_typed_at_a_choice_go_to_the_composer() {
    let mut feed = Feed::new(plain());
    feed.deck.msg(
        Msg::Shown(json!({"can":{},"options":[
            {"key":"effort","label":"Effort","is":{"kind":"choice","options":[
                {"value":"low","label":"Low"},{"value":"high","label":"High"}]}}
        ]})),
        feed.now,
    );
    feed.type_text("/model\r");
    assert!(feed.live().contains("High"));
    feed.wait();
    let out = feed.type_text("go on\r");
    assert_eq!(order_of(&out).1["content"][0]["text"], "go on");
    assert!(!feed.live().contains("High"), "{}", feed.live());
}

#[test]
fn plain_mode_takes_lines_and_numbers() {
    let mut feed = Feed::new(plain());
    feed.push(said("p1", "go"));
    feed.push(Body::Asked(permit("a1", "s1")));
    assert!(feed.deck.question().join("\n").contains("1 Allow once"));
    let out = feed.deck.line("1", feed.now);
    assert_eq!(order_of(&out).1["value"], json!({"allow":0}));
    let out = feed.deck.line("carry on", feed.now);
    assert_eq!(order_of(&out).1["do"], "say");
    assert_eq!(order_of(&feed.deck.line("/stop", feed.now)).1["do"], "stop");
    assert_eq!(feed.deck.line("/quit", feed.now), [Out::Leave]);
}

#[test]
fn the_live_rows_stay_within_the_terminal_and_keep_what_matters() {
    for look in looks() {
        let mut feed = Feed::new(look);
        feed.push(said("p1", &"word ".repeat(100)));
        feed.push(replied(
            2,
            "",
            &[("c", "shell", json!({"command": "x".repeat(300)}))],
            Stop::Calls,
        ));
        feed.push(Body::Asked(permit("a1", "s1")));
        feed.type_text("\x1b");
        for n in 0..6 {
            feed.type_text(&format!("line {n} 日本語\n"));
        }
        fits(&feed.scrollback, look);
        for height in [3, 6, 12, 40] {
            let (rows, cursor) = feed.deck.screen(height, feed.now, 5_000);
            assert!(
                rows.len() <= 12.min(height - 1).max(2),
                "{height}: {rows:?}"
            );
            assert!(cursor.0 < rows.len(), "{height}: {cursor:?}");
            for row in &rows {
                assert!(width(row) <= look.width, "{}: {row:?}", look.width);
            }
        }
    }
}
