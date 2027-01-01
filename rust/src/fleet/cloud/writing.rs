//! Writing files: all of a file is there, or what was before.

use serde_json::{Map, Value, json};

use super::Cloud;
use super::account::Done;
use super::ask::missing;
use super::document::{Cut, text};

/// What is among the fields of a file, but for its name. What a write does not name of it goes, as the
/// bytes of a file that now has pieces.
const PARTS: [&str; 4] = ["parts", "size", "sha", "bytes"];

/// One change of several that hold together or not at all.
pub(super) enum Write {
    /// Only if there is none at that path.
    New(String, Map<String, Value>),
    /// Only if there is one.
    Over(String, Map<String, Value>),
    Put(String, Value),
    Gone(String),
}

impl Write {
    fn said(self) -> Value {
        match self {
            Self::New(path, fields) => json!({
                "update": { "name": path, "fields": fields },
                "currentDocument": { "exists": false },
            }),
            Self::Over(path, fields) => json!({
                "update": { "name": path, "fields": fields },
                "updateMask": { "fieldPaths": PARTS },
                "currentDocument": { "exists": true },
            }),
            Self::Put(path, fields) => json!({ "update": { "name": path, "fields": fields } }),
            Self::Gone(path) => json!({ "delete": path }),
        }
    }
}

impl Cloud {
    pub(super) async fn writes(&self, all: Vec<Write>) -> Done<bool> {
        let all = all.into_iter().map(Write::said).collect();
        self.account.commit(all).await
    }

    /// Bring all pieces but those of the last request, which goes with the document itself.
    async fn brings(&self, id: &str, cut: &Cut<'_>) -> Done<Vec<Write>> {
        let mut last = Vec::new();
        for some in cut.requests() {
            let before = std::mem::take(&mut last);
            if !before.is_empty() {
                self.writes(before).await?;
            }
            let puts = some.into_iter();
            last.extend(puts.map(|(part, fields)| Write::Put(self.part(id, &part), fields)));
        }
        Ok(last)
    }

    /// Make the file `id`; `false`: there is one already.
    ///
    /// # Errors
    ///
    /// The store did not say either.
    pub async fn make(&self, id: &str, name: &str, bytes: &[u8]) -> Done<bool> {
        let cut = Cut::of(bytes);
        let mut fields = cut.head();
        fields.insert("name".to_owned(), text(name));
        let mut writes = self.brings(id, &cut).await?;
        writes.push(Write::New(self.file(id), fields));
        self.writes(writes).await
    }

    /// Write `bytes` over what is in the file `id`.
    ///
    /// # Errors
    ///
    /// It was not written; what was before still is there.
    pub async fn write(&self, id: &str, bytes: Vec<u8>) -> Done<()> {
        let before = self.account.document(&self.file(id)).await?;
        let (before, _) = before.ok_or_else(missing)?;
        let cut = Cut::of(&bytes);
        let mut writes = self.brings(id, &cut).await?;
        writes.push(Write::Over(self.file(id), cut.head()));
        // Pieces of the same bytes have the same names, and stay.
        let old = self.parts_of(id, &before.fields).into_iter();
        let old = old.filter(|_| before.fields.text("sha") != Some(&cut.sha));
        writes.extend(old.map(Write::Gone));
        self.writes(writes).await.map(drop)
    }

    /// Take the file `id` away. One that is gone is as good.
    ///
    /// # Errors
    ///
    /// It may still be there.
    pub async fn remove(&self, id: &str) -> Done<()> {
        let Some((document, _)) = self.account.document(&self.file(id)).await? else {
            return Ok(());
        };
        let mut gone = self.parts_of(id, &document.fields);
        gone.push(self.file(id));
        self.writes(gone.into_iter().map(Write::Gone).collect())
            .await
            .map(drop)
    }
}
