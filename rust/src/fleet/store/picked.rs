//! A fleet that is picked up when none of its machines is on, by the key behind its passphrase.

use super::{Done, STORE, Sealed, Store, Trouble, is_signed, seal};
use crate::fleet::age;
use crate::fleet::depot::SignIn;
use crate::fleet::entries::{Entries, Kind};
use crate::fleet::keys::Keys;
use crate::model::time::now_ms;
use crate::wire::made::Head;

/// What `by` reads in `theirs`, if it is the passphrase's own key that a machine of the fleet
/// sealed it to: whoever only has the folder does not know what this passphrase opens.
fn read(theirs: &Sealed, by: &Keys) -> Done<Entries> {
    let file = age::open(&theirs.file, &by.identity).map_err(|why| Trouble::Shut(STORE, why))?;
    let entries: Result<Entries, _> = serde_json::from_slice(&file);
    let entries = entries.map_err(|_| Trouble::Damaged(STORE))?;
    let is_its_own = entries
        .recovery()
        .is_some_and(|recovery| recovery.id == by.id);
    let line = entries.line_of(&theirs.head.signer, &entries, &theirs.head.fleet);
    let is_one = is_its_own && is_signed(&theirs.head, line);
    is_one.then_some(entries).ok_or(Trouble::Stranger)
}

impl Store {
    /// The next version of `theirs` with what is in `others`, which two leaders left of the same
    /// fleet, once this machine let itself in with `by`. It has `sign_in` for that place.
    /// Nothing changes here until it is joined, which it can be once it lies where `theirs` did.
    ///
    /// # Errors
    ///
    /// `by` does not open it, or no machine of the fleet made it.
    pub fn picked(
        &self,
        theirs: &Sealed,
        others: &[Sealed],
        by: &Keys,
        sign_in: &SignIn,
    ) -> Done<Sealed> {
        let mut entries = read(theirs, by)?;
        // One that is sealed with an older passphrase has nothing that the newest has not.
        for other in others.iter().filter_map(|other| read(other, by).ok()) {
            entries.merge(other);
        }
        let me = self.held()?.entries.member(&self.keys.id);
        let me = me.and_then(|me| me.let_in_by(by, &theirs.head.fleet));
        let me = serde_json::to_value(me.ok_or(Trouble::Stranger)?).ok();
        let now = now_ms();
        entries.put(Kind::Member.of(&*self.keys.id), me, &self.keys.id, now);
        for (key, value) in sign_in.alone() {
            entries.put(key, value, &self.keys.id, now);
        }
        let head = Head {
            term: theirs.head.term + 1,
            version: theirs.head.version + 1,
            ..theirs.head.clone()
        };
        seal(&self.keys, head, &entries)
    }
}
