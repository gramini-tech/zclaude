//! What the replies of a run have read and written.

use crate::agui::event::TokenUsage;
use crate::session::event::Counted;
use crate::session::ids::ItemId;

#[derive(Debug, Default)]
pub(super) struct Usage(Vec<(ItemId, TokenUsage)>);

fn told(counted: &Counted) -> TokenUsage {
    let tokens = &counted.tokens;
    let some = |count: u64| Some(count).filter(|count| *count > 0);
    TokenUsage {
        provider: None,
        model: some(counted.model.len() as u64).map(|_| counted.model.clone()),
        input_tokens: Some(tokens.asked()),
        output_tokens: Some(tokens.output),
        cached_input_tokens: some(tokens.cached),
        cache_write_input_tokens: some(tokens.written + tokens.written_for_an_hour),
    }
}

impl Usage {
    /// Another program writes one reply in several pieces, each with the counts of all of it.
    pub(super) fn of(&mut self, reply: &ItemId, counted: &Counted) {
        self.0.retain(|(id, _)| id != reply);
        self.0.push((reply.clone(), told(counted)));
    }

    /// The sum for each model, and from here on the next run's.
    pub(super) fn take(&mut self) -> Vec<TokenUsage> {
        let mut all = Vec::new();
        for (_, usage) in std::mem::take(&mut self.0) {
            TokenUsage::count(&mut all, usage);
        }
        all
    }
}
