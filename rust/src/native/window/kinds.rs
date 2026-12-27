//! What fills a window.

use std::collections::BTreeMap;

use super::{IMAGE_START, Role, Window, weight};

impl Window {
    /// What there is to read, in bytes, by what it is.
    #[must_use]
    pub fn by_kind(&mut self) -> Vec<(&'static str, usize)> {
        self.speak(self.seq);
        let mut by: BTreeMap<&'static str, usize> = BTreeMap::new();
        for message in &self.messages {
            for block in &message.blocks {
                *by.entry(kind_of(message.role, block)).or_default() += weight(block);
            }
        }
        by.insert("instructions", self.system.len());
        by.insert("tools", self.tools.len());
        let mut by: Vec<(&'static str, usize)> = by.into_iter().collect();
        by.sort_by_key(|(_, bytes)| std::cmp::Reverse(*bytes));
        by
    }
}

/// What an encoded block of a message is, in words.
fn kind_of(role: Role, block: &str) -> &'static str {
    let is = |kind: &str| {
        block
            .strip_prefix(r#"{"type":""#)
            .is_some_and(|b| b.starts_with(kind))
    };
    match role {
        _ if block.contains(IMAGE_START) => "images",
        Role::User if block.contains(r#""type":"tool_result""#) => "results of tools",
        Role::User if block.contains("<harness>") => "facts told by cdeck",
        Role::User => "what was said",
        Role::Assistant if is("text") => "replies",
        Role::Assistant if is("tool_use") => "calls of tools",
        Role::Assistant => "reasoning",
    }
}
