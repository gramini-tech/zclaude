//! The person has looked through a paper: it may go on, or goes back with all that they said of it.

use super::{Given, wrong};
use crate::agui::event::Role;
use crate::inbox::chat::Chat;
use crate::inbox::handed::Reader;
use crate::inbox::post::{How, Post, PostId, What};
use crate::inbox::scribe::message;
use crate::link::inbox::calls::one;
use crate::model::api::ApiError;
use crate::session::ask::{allow, deny};
use crate::session::block::Block;

/// All of it in one message.
fn composed(parts: [&str; 3]) -> String {
    let parts = parts.into_iter().map(str::trim);
    let parts: Vec<&str> = parts.filter(|part| !part.is_empty()).collect();
    parts.join("\n\n")
}

impl Given {
    /// What the person makes of the plan `of`.
    pub(super) fn review(self, chat: &Chat, of: &PostId) -> Result<Vec<Post>, ApiError> {
        let plan = one(chat, of)?;
        let go = self.go.ok_or_else(|| wrong("Say `go`: true or false."))?;
        let comments = Reader::of(chat, plan.room.clone()).comments(of)?;
        match &plan.what {
            What::Paper { title, version, .. } => {
                self.sends(&plan, (go, title, *version), &comments)
            }
            _ => self.settles(chat, &plan, (go, &comments)),
        }
    }

    /// The plan of an agent that waits for leave to go on.
    fn settles(
        self,
        chat: &Chat,
        plan: &Post,
        (go, comments): (bool, &str),
    ) -> Result<Vec<Post>, ApiError> {
        let words = composed(["", self.text.as_deref().unwrap_or_default(), comments]);
        let given = Self {
            value: Some(if go { allow(0) } else { deny(&words) }),
            text: None,
            ..self
        };
        given.answer(chat, &plan.id).map(|post| vec![post])
    }

    /// The words, and that this version was looked through.
    fn sends(
        self,
        plan: &Post,
        (go, title, version): (bool, &str, u32),
        comments: &str,
    ) -> Result<Vec<Post>, ApiError> {
        let (id, text) = (self.id()?, self.text.clone().unwrap_or_default());
        let verdict = if go { "I approve" } else { "Not yet:" };
        let verdict = format!("{verdict} \"{title}\", version {version}.");
        let words = composed([&verdict, &text, comments]);
        let message = message(&id, Role::User, &[Block::text(words)]);
        let looked = PostId(format!("{id}-looked"));
        let how = if go { How::Done } else { How::Not(text) };
        let of = plan.id.clone();
        let became = What::Became { of, version, how };
        let thread = plan.thread.clone().unwrap_or_else(|| plan.id.clone());
        let says = Post {
            thread: Some(thread),
            ..self.post(id, plan.room.clone(), What::Message { message })
        };
        Ok(vec![says, self.post(looked, plan.room.clone(), became)])
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::super::{Written, made};
    use super::*;
    use crate::inbox::post::{By, PaperKind, Source};

    /// An inbox with a plan of the session `s1`, and what the person writes of it.
    fn planned() -> (tempfile::TempDir, Chat) {
        let dir = tempfile::tempdir().unwrap();
        let chat = Chat::open(dir.path().join("inbox"), "den", "home").unwrap();
        let what = What::Paper {
            kind: PaperKind::Plan,
            title: "Faster start".into(),
            summary: String::new(),
            path: "plans/start.md".into(),
            version: 1,
            pile: "h00".into(),
            before: None,
        };
        let by = By::Agent {
            session: "s1".into(),
            child: None,
        };
        let plan = Post::new("plan".into(), "s1".into(), 1, by, what);
        chat.post(vec![plan]).unwrap();
        (dir, chat)
    }

    fn writes(chat: &Chat, path: &[&str], body: Value) -> Result<Vec<Post>, ApiError> {
        let posts = made(chat, Written::of(path).unwrap(), body, &[])?;
        chat.post(posts.clone()).unwrap();
        Ok(posts)
    }

    #[test]
    fn a_plan_goes_back_with_the_words_and_every_comment_and_the_next_time_only_with_new_ones() {
        let (_dir, chat) = planned();
        let quote = json!({
            "of": { "from": "draft", "post": "plan" }, "lines": [3, 4],
            "text": "Load all of it\nat once",
        });
        let comment = json!({
            "id": "ab12cd34ef", "text": "Only what is used", "thread": "plan", "quotes": [quote],
        });
        let comment = writes(&chat, &["s1"], comment).unwrap().remove(0);
        assert!(matches!(comment.quotes[0].of, Source::Draft { .. }));
        let review = ["s1", "plan", "review"];
        assert!(writes(&chat, &review, json!({})).is_err(), "yes or no?");
        let back = json!({ "id": "r1", "go": false, "text": "Too much." });
        let [says, looked] = writes(&chat, &review, back).unwrap().try_into().unwrap();
        let words = [
            "Not yet: \"Faster start\", version 1.",
            "Too much.",
            "- [ab12cd34] lines 3 to 4, \"Load all of it\": Only what is used",
        ];
        assert_eq!(says.say(), words.join("\n\n"));
        assert_eq!(says.thread, Some("plan".into()));
        let How::Not(why) = (match looked.what {
            What::Became { how, .. } => how,
            other => panic!("{other:?}"),
        }) else {
            panic!("it was approved");
        };
        assert_eq!(why, "Too much.");
        std::thread::sleep(std::time::Duration::from_millis(2));
        let again = writes(&chat, &review, json!({ "go": true })).unwrap();
        assert_eq!(again[0].say(), "I approve \"Faster start\", version 1.");
        assert!(chat.waiting().contains(&"r1".into()), "it is on its way");
    }
}
