//! Items that would wait for each other, so that nobody could begin.

use std::collections::BTreeMap;

use super::List;
use crate::session::ids::ItemId;

impl List {
    /// The way from `id` over `needs` back to it, if there is one.
    #[must_use]
    pub fn circle(&self, id: &ItemId, needs: &[ItemId]) -> Option<Vec<ItemId>> {
        let goal = self.index.at.get(id).copied()?;
        let first = needs.iter().filter_map(|need| self.now_of(need));
        // Each with the one that it was reached from.
        let mut from: BTreeMap<usize, usize> = first.map(|at| (at, goal)).collect();
        let mut next: Vec<usize> = from.keys().copied().collect();
        while let Some(at) = next.pop() {
            if at == goal {
                return Some(self.way(goal, &from));
            }
            let Some(item) = self.items.get(at) else {
                continue;
            };
            for need in self.open_needs(item) {
                from.entry(need).or_insert_with(|| {
                    next.push(need);
                    at
                });
            }
        }
        None
    }

    fn way(&self, goal: usize, from: &BTreeMap<usize, usize>) -> Vec<ItemId> {
        let mut way = vec![goal];
        let mut at = goal;
        while let Some(back) = from.get(&at).copied() {
            way.push(back);
            at = back;
            if at == goal {
                break;
            }
        }
        way.reverse();
        let items = way.into_iter().filter_map(|at| self.items.get(at));
        items.map(|item| item.id.clone()).collect()
    }
}
