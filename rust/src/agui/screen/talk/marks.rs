//! What events do to one message.

use crate::agui::event::{Content, Message, Object};

/// What an event says beside its own.
pub(super) struct Marks {
    pub(super) metadata: Option<Object>,
    pub(super) by: Option<String>,
}

impl Marks {
    pub(super) fn on(self, message: &mut Message) {
        merge(&mut message.metadata, self.metadata);
        if let Some(by) = self.by {
            message.more.insert("subagentRunId".to_owned(), by.into());
        }
    }
}

/// Key by key, the last one wins.
pub(super) fn merge(into: &mut Option<Object>, more: Option<Object>) {
    if let Some(more) = more {
        into.get_or_insert_default().extend(more);
    }
}

impl Message {
    pub(super) fn begin(&mut self) {
        self.content
            .get_or_insert_with(|| Content::Words(String::new()));
    }

    pub(super) fn say(&mut self, delta: &str) {
        if let Some(Content::Words(words)) = &mut self.content {
            words.push_str(delta);
        }
    }
}
