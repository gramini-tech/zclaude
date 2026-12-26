//! What Claude Code asks (`can_use_tool` of its control protocol) as an ask like any other, and
//! the answer in its own terms.

use std::path::Path;

use serde_json::{Map, Value, json};

use crate::native::files::differs;
use crate::session::ask::{Ask, Choice, Field, FieldKind, Grant, Scope, Stops, Verdict, Want};
use crate::session::block::Block;
use crate::session::ids::{AskId, SessionId};

/// The two tools that are questions themselves.
const QUESTION: &str = "AskUserQuestion";
const PLAN: &str = "ExitPlanMode";

/// A request that waits for its answer.
#[derive(Debug, Clone)]
pub struct Pending {
    pub request_id: String,
    pub ask: Ask,
    input: Value,
    suggestions: Vec<Value>,
}

fn text<'a>(value: &'a Value, key: &str) -> &'a str {
    value.get(key).and_then(Value::as_str).unwrap_or_default()
}

fn list<'a>(value: &'a Value, key: &str) -> &'a [Value] {
    value
        .get(key)
        .and_then(Value::as_array)
        .map_or(&[], Vec::as_slice)
}

/// The ask that `request` is, or `None` when it is no `can_use_tool`.
#[must_use]
pub fn pending(request_id: &str, request: &Value, from: &SessionId, root: &str) -> Option<Pending> {
    if text(request, "subtype") != "can_use_tool" {
        return None;
    }
    let tool = text(request, "tool_name");
    let input = request.get("input").cloned().unwrap_or_default();
    let mut suggestions = Vec::new();
    let (title, why, want) = match tool {
        QUESTION => question(&input),
        PLAN => (
            "Go ahead with this plan?".to_owned(),
            vec![Block::text(text(&input, "plan"))],
            Want::Permit {
                grants: vec![grant("Go ahead", "this plan", Scope::Once)],
            },
        ),
        _ => {
            suggestions = list(request, "permission_suggestions").to_vec();
            permit(tool, request, &input, &suggestions, root)
        }
    };
    Some(Pending {
        request_id: request_id.to_owned(),
        ask: Ask {
            id: AskId::fresh(),
            from: from.clone(),
            about: None,
            title,
            why,
            want,
            recommended: None,
            undoable: tool == PLAN,
            stops: Stops::All,
            until_ms: None,
        },
        input,
        suggestions,
    })
}

fn grant(label: &str, what: &str, scope: Scope) -> Grant {
    Grant {
        label: label.to_owned(),
        what: what.to_owned(),
        scope,
    }
}

fn permit(
    tool: &str,
    request: &Value,
    input: &Value,
    suggestions: &[Value],
    root: &str,
) -> (String, Vec<Block>, Want) {
    // What it is about, by the names Claude Code's tools give it.
    let named = [
        "command",
        "file_path",
        "notebook_path",
        "url",
        "path",
        "pattern",
        "query",
    ]
    .iter()
    .find_map(|key| Some((*key, input.get(key)?.as_str()?)));
    // A file of the project is named from there.
    let about = named.map_or_else(
        || input.to_string(),
        |(_, about)| {
            let inside = Path::new(about).strip_prefix(root).ok();
            inside.map_or_else(|| about.to_owned(), |path| path.display().to_string())
        },
    );
    let shown = match text(request, "display_name") {
        "" => tool,
        name => name,
    };
    let first = about.lines().next().unwrap_or_default();
    let title = match text(request, "title") {
        "" => format!("{shown}: {first}"),
        title => title.to_owned(),
    };
    let mut said = vec![
        text(input, "description"),
        text(request, "description"),
        text(request, "decision_reason"),
    ];
    said.retain(|words| !words.is_empty());
    said.dedup();
    let mut why: Vec<Block> = said.into_iter().map(Block::text).collect();
    // All of what would be done, so that nobody allows what they have not seen.
    let mut fields = input.as_object().cloned().unwrap_or_default();
    fields.remove("description");
    if title.contains(&about)
        && let Some((key, _)) = named
    {
        fields.remove(key);
    }
    why.extend(change(&mut fields).map(|(text, lang)| Block::Code {
        text,
        lang: lang.map(str::to_owned),
        at: None,
    }));
    let more = if fields.len() == 1 && named.is_some_and(|(key, _)| fields.contains_key(key)) {
        about.clone()
    } else {
        whole(&fields)
    };
    if !more.is_empty() {
        why.push(Block::Code {
            text: more,
            lang: None,
            at: None,
        });
    }
    let mut grants = vec![grant(
        "Allow once",
        &format!("{tool}: {about}"),
        Scope::Once,
    )];
    grants.extend(suggestions.iter().map(|s| suggested(s, root)));
    (title, why, Want::Permit { grants })
}

/// What a file would hold, or which of its lines would change: taken out of a call's input.
fn change(fields: &mut Map<String, Value>) -> Option<(String, Option<&'static str>)> {
    let words = |key: &str| fields.get(key)?.as_str().map(str::to_owned);
    if let Some(content) = words("content") {
        fields.remove("content");
        return Some((content, None));
    }
    let (old, new) = (words("old_string")?, words("new_string")?);
    fields.remove("old_string");
    fields.remove("new_string");
    let lines = differs(&old, &new).into_iter().map(|line| {
        let mark = if line.is_new { '+' } else { '-' };
        format!("{mark} {}", line.text.trim_end_matches(['\r', '\n']))
    });
    Some((lines.collect::<Vec<_>>().join("\n"), Some("diff")))
}

/// A call's input as a person reads it.
fn whole(fields: &Map<String, Value>) -> String {
    let mut out = String::new();
    for (key, value) in fields {
        if !out.is_empty() {
            out.push('\n');
        }
        out.push_str(key);
        out.push_str(": ");
        match value.as_str() {
            Some(words) => out.push_str(words),
            None => out.push_str(&value.to_string()),
        }
    }
    out
}

/// A change to Claude Code's own rules that it offers with the request.
fn suggested(update: &Value, root: &str) -> Grant {
    let (scope, how_long) = match text(update, "destination") {
        "session" => (Scope::Session, "in this session"),
        "userSettings" => (
            Scope::Project {
                root: "/".to_owned(),
                until_ms: None,
            },
            "in every project",
        ),
        _ => (
            Scope::Project {
                root: root.to_owned(),
                until_ms: None,
            },
            "in this project from now on",
        ),
    };
    let rules = || {
        list(update, "rules")
            .iter()
            .map(|rule| match text(rule, "ruleContent") {
                "" => text(rule, "toolName").to_owned(),
                content => format!("{}({content})", text(rule, "toolName")),
            })
            .collect::<Vec<_>>()
            .join(", ")
    };
    let folders = || {
        list(update, "directories")
            .iter()
            .filter_map(Value::as_str)
            .collect::<Vec<_>>()
            .join(", ")
    };
    let (label, what) = match text(update, "type") {
        "addRules" => (format!("Allow this {how_long}"), rules()),
        "addDirectories" => (format!("Allow this folder {how_long}"), folders()),
        "setMode" => (
            format!("Switch to the mode {} {how_long}", text(update, "mode")),
            text(update, "mode").to_owned(),
        ),
        other => (format!("{other} {how_long}"), update.to_string()),
    };
    grant(&label, &what, scope)
}

fn question(input: &Value) -> (String, Vec<Block>, Want) {
    let questions = list(input, "questions");
    let fields = questions
        .iter()
        .enumerate()
        .map(|(n, question)| Field {
            key: format!("q{n}"),
            label: text(question, "question").to_owned(),
            is: FieldKind::Choice {
                options: list(question, "options")
                    .iter()
                    .map(|option| Choice {
                        value: text(option, "label").to_owned(),
                        label: text(option, "label").to_owned(),
                        help: text(option, "description").to_owned(),
                        preview: text(option, "preview").to_owned(),
                    })
                    .collect(),
                many: question.get("multiSelect").and_then(Value::as_bool) == Some(true),
                free: true,
            },
            required: true,
            now: None,
            help: text(question, "header").to_owned(),
        })
        .collect();
    // Several questions at once are named by their headings: the first one's words name only it.
    let heads: Vec<&str> = questions.iter().map(|q| text(q, "header")).collect();
    let title = if heads.len() > 1 && heads.iter().all(|head| !head.is_empty()) {
        heads.join(", ")
    } else {
        questions
            .first()
            .map_or("", |q| text(q, "question"))
            .to_owned()
    };
    (title, vec![], Want::Form { fields })
}

/// The same ask as a `PermissionRequest` hook is given it.
#[must_use]
pub fn from_hook(event: &Value, from: &SessionId, root: &str) -> Option<Pending> {
    let field = |key: &str| event.get(key).cloned().unwrap_or_default();
    let request = json!({
        "subtype": "can_use_tool",
        "tool_name": field("tool_name"),
        "input": field("tool_input"),
        "permission_suggestions": field("permission_suggestions"),
    });
    pending("", &request, from, root)
}

/// A question that Claude Code told no hook of, by what its window shows.
#[must_use]
pub fn from_window(words: &str, from: &SessionId) -> Pending {
    let title = words.lines().last().unwrap_or_default();
    Pending {
        request_id: String::new(),
        ask: Ask {
            id: AskId::fresh(),
            from: from.clone(),
            about: None,
            title: title.to_owned(),
            why: vec![Block::Code {
                text: words.to_owned(),
                lang: None,
                at: None,
            }],
            want: Want::Permit {
                grants: vec![grant("Allow once", title, Scope::Once)],
            },
            recommended: None,
            undoable: false,
            stops: Stops::All,
            until_ms: None,
        },
        input: Value::Null,
        suggestions: vec![],
    }
}

impl Pending {
    #[must_use]
    pub fn allows(&self, answer: &Value) -> bool {
        matches!(self.ask.verdict(answer), Verdict::Allow(_))
    }

    /// Whether a question in Claude Code's window is about this call: it names the file, or
    /// shows the command whole, wherever it wrapped it.
    #[must_use]
    pub fn is_named_in(&self, words: &str) -> bool {
        let plain = |text: &str| text.split_whitespace().collect::<String>();
        let file = ["file_path", "notebook_path"]
            .iter()
            .find_map(|key| self.input.get(key)?.as_str())
            .and_then(|path| path.rsplit(['/', '\\']).next());
        let name = plain(file.unwrap_or_else(|| text(&self.input, "command")));
        !name.is_empty() && plain(words).contains(&name)
    }

    /// What the call is given.
    #[must_use]
    pub const fn input(&self) -> &Value {
        &self.input
    }

    /// The answer to a `can_use_tool`.
    #[must_use]
    pub fn response(&self, answer: &Value) -> Value {
        json!({
            "type": "control_response",
            "response": { "subtype": "success", "request_id": self.request_id, "response": self.decision(answer) },
        })
    }

    /// The answer of a `PermissionRequest` hook.
    #[must_use]
    pub fn output(&self, answer: &Value) -> Value {
        json!({
            "hookSpecificOutput": { "hookEventName": "PermissionRequest", "decision": self.decision(answer) },
        })
    }

    fn decision(&self, answer: &Value) -> Value {
        match &self.ask.want {
            Want::Form { .. } => self.answers(answer),
            _ => match self.ask.verdict(answer) {
                Verdict::Allow(_) => {
                    let update = answer
                        .get("allow")
                        .and_then(Value::as_u64)
                        .and_then(|n| usize::try_from(n).ok()?.checked_sub(1))
                        .and_then(|n| self.suggestions.get(n));
                    json!({
                        "behavior": "allow",
                        "updatedInput": self.input,
                        "updatedPermissions": update.into_iter().collect::<Vec<_>>(),
                    })
                }
                Verdict::Deny(why) => deny(&why),
            },
        }
    }

    fn answers(&self, answer: &Value) -> Value {
        let mut answers = Map::new();
        for (n, question) in list(&self.input, "questions").iter().enumerate() {
            let chosen = match answer.get(format!("q{n}")) {
                Some(Value::String(one)) => one.clone(),
                Some(Value::Array(many)) => many
                    .iter()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join(", "),
                _ => continue,
            };
            answers.insert(text(question, "question").to_owned(), chosen.into());
        }
        if answers.is_empty() {
            return deny("");
        }
        let mut input = self.input.clone();
        if let Some(input) = input.as_object_mut() {
            input.insert("answers".to_owned(), answers.into());
        }
        json!({ "behavior": "allow", "updatedInput": input })
    }
}

fn deny(why: &str) -> Value {
    let message = if why.is_empty() {
        "The user said no. Do not go for the same end another way; go on with what does not need it, or say what is missing."
    } else {
        why
    };
    json!({ "behavior": "deny", "message": message })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::ask::{allow, deny as refuse};

    fn bash() -> Pending {
        let request = json!({
            "subtype":"can_use_tool","tool_name":"Bash","input":{"command":"touch a","description":"Make a"},
            "description":"Make a",
            "permission_suggestions":[
                {"type":"addRules","rules":[{"toolName":"Bash","ruleContent":"touch a"}],"behavior":"allow","destination":"localSettings"},
                {"type":"setMode","mode":"acceptEdits","destination":"session"}],
        });
        pending("r1", &request, &"s".into(), "/w").unwrap()
    }

    #[test]
    fn a_permission_is_given_as_far_as_the_button_says() {
        let bash = bash();
        let Want::Permit { grants } = &bash.ask.want else {
            panic!("a permission")
        };
        let said: Vec<_> = grants
            .iter()
            .map(|g| (g.label.as_str(), g.what.as_str()))
            .collect();
        assert_eq!(
            said,
            [
                ("Allow once", "Bash: touch a"),
                ("Allow this in this project from now on", "Bash(touch a)"),
                (
                    "Switch to the mode acceptEdits in this session",
                    "acceptEdits"
                ),
            ]
        );
        assert_eq!(bash.ask.title, "Bash: touch a");
        assert_eq!(
            bash.ask.why,
            [Block::text("Make a")],
            "what the title shows whole is not shown again"
        );
        let given = |answer: &Value| bash.response(answer)["response"]["response"].clone();
        assert_eq!(given(&allow(0))["updatedPermissions"], json!([]));
        assert_eq!(
            given(&allow(2))["updatedPermissions"][0]["mode"],
            "acceptEdits"
        );
        assert_eq!(given(&refuse("later"))["message"], "later");
        assert_eq!(
            given(&json!("yes"))["behavior"],
            "deny",
            "nothing unknown allows"
        );
    }

    #[test]
    fn a_question_in_the_window_is_known_by_its_file_or_its_whole_command() {
        let of = |input: Value| {
            let event = json!({"tool_name":"X","tool_input":input});
            from_hook(&event, &SessionId("s".into()), "/w").unwrap()
        };
        let write = of(json!({"file_path":"/w/.claude/settings.json","content":"x"}));
        assert!(write.is_named_in("Create file\nDo you want to create settings.json?"));
        assert!(!write.is_named_in("Do you want to create other.json?"));
        let run = of(json!({"command":"cp a .git/b"}));
        assert!(run.is_named_in("Bash command\ncp a .gi\nt/b\nDo you want to proceed?"));
        assert!(!run.is_named_in("Bash command\ncp a\nDo you want to proceed?"));
        assert!(!of(json!({"url":"http://a"})).is_named_in("anything"));
    }

    #[test]
    fn a_permission_shows_all_that_its_title_leaves_out() {
        let shown = |input: Value| {
            let request = json!({"subtype":"can_use_tool","tool_name":"Bash","input":input});
            pending("r1", &request, &"s".into(), "/w").unwrap().ask.why
        };
        let code = |text: &str| Block::Code {
            text: text.to_owned(),
            lang: None,
            at: None,
        };
        assert_eq!(
            shown(json!({"command":"cd a\nrm -r b"})),
            [code("cd a\nrm -r b")]
        );
        assert_eq!(
            shown(json!({"command":"make","timeout":9})),
            [code("timeout: 9")],
            "the command is the title"
        );
        let file = |input: Value| {
            let request = json!({"subtype":"can_use_tool","tool_name":"Write","input":input});
            pending("r1", &request, &"s".into(), "/w").unwrap().ask
        };
        let ask = file(json!({"file_path":"/w/a/b.md","content":"# b\ntext"}));
        assert_eq!(ask.title, "Write: a/b.md", "from the project's folder");
        assert_eq!(ask.why, [code("# b\ntext")]);
        let ask = file(
            json!({"file_path":"/etc/b","old_string":"a\nb","new_string":"a\nc","replace_all":true}),
        );
        assert_eq!(ask.title, "Write: /etc/b");
        let diff = Block::Code {
            text: "- b\n+ c".into(),
            lang: Some("diff".into()),
            at: None,
        };
        assert_eq!(ask.why[0], diff);
        assert_eq!(ask.why[1], code("replace_all: true"));
    }

    #[test]
    fn a_question_is_a_form_and_its_answers_go_back_under_their_questions() {
        let request = json!({"subtype":"can_use_tool","tool_name":"AskUserQuestion","input":{"questions":[
            {"question":"Which colour?","header":"Colour","options":[{"label":"Red","description":"warm","preview":"# red"},{"label":"Blue"}]},
            {"question":"Which days?","header":"Days","multiSelect":true,"options":[{"label":"Mon"},{"label":"Tue"}]}]}});
        let asked = pending("r2", &request, &"s".into(), "/w").unwrap();
        assert_eq!(
            asked.ask.title, "Colour, Days",
            "several go by their headings"
        );
        let one = json!({"subtype":"can_use_tool","tool_name":"AskUserQuestion","input":{"questions":[
            {"question":"Which colour?","header":"Colour","options":[]}]}});
        let one = pending("r4", &one, &"s".into(), "/w").unwrap();
        assert_eq!(
            one.ask.title, "Which colour?",
            "one is asked in its own words"
        );
        let Want::Form { fields } = &asked.ask.want else {
            panic!("a form")
        };
        let FieldKind::Choice { options, .. } = &fields[0].is else {
            panic!("a choice")
        };
        assert_eq!(options[0].preview, "# red");
        let answer = json!({"q0":"green, please","q1":["Mon","Tue"]});
        assert_eq!(asked.ask.check(&answer), Ok(()));
        assert!(
            asked.ask.check(&json!({"q0":"Red"})).is_err(),
            "both are asked"
        );
        let input = &asked.response(&answer)["response"]["response"]["updatedInput"];
        assert_eq!(
            input["answers"],
            json!({"Which colour?":"green, please","Which days?":"Mon, Tue"})
        );
        assert_eq!(input["questions"].as_array().unwrap().len(), 2);
        assert_eq!(
            asked.response(&Value::Null)["response"]["response"]["behavior"],
            "deny"
        );
        assert!(pending("r3", &json!({"subtype":"elicitation"}), &"s".into(), "/w").is_none());
    }
}
