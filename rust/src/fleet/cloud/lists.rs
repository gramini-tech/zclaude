//! Which fleets somebody has in the store, and which files a fleet has.

use serde::Deserialize;
use serde_json::json;

use super::document::{Document, text};
use super::writing::Write;
use super::{Cloud, Listed};
use crate::fleet::google::Done;

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
struct Page {
    documents: Vec<Document>,
    next_page_token: String,
}

#[derive(Deserialize)]
struct Row {
    document: Option<Document>,
}

impl Document {
    fn listed(&self) -> Listed {
        Listed {
            id: self.id().to_owned(),
            name: self.fields.text("name").unwrap_or_default().to_owned(),
        }
    }
}

impl Cloud {
    /// Write down what the fleet is called, for whoever picks it up.
    ///
    /// # Errors
    ///
    /// It is not written down.
    pub async fn is_called(&self, name: &str) -> Done<()> {
        let fields = json!({ "name": text(name) });
        let write = Write::Put(self.folder(), fields);
        self.writes(vec![write]).await.map(drop)
    }

    /// Take the fleet's name away, so that nobody picks it up any more.
    ///
    /// # Errors
    ///
    /// It may still be there.
    pub async fn is_gone(&self) -> Done<()> {
        self.writes(vec![Write::Gone(self.folder())])
            .await
            .map(drop)
    }

    /// Every fleet of whoever is signed in.
    ///
    /// # Errors
    ///
    /// The store did not name them all.
    pub async fn all(&self) -> Done<Vec<Listed>> {
        let (mut all, mut next) = (Vec::new(), String::new());
        loop {
            let at = format!("{}?pageSize=100&pageToken={next}", self.fleets());
            let page: Page = self.account.list(&at).await?;
            all.extend(page.documents.iter().map(Document::listed));
            if page.next_page_token.is_empty() || page.next_page_token == next {
                return Ok(all);
            }
            next = page.next_page_token;
        }
    }

    /// The files that are called `name`, the oldest first.
    ///
    /// # Errors
    ///
    /// The store did not say.
    pub async fn named(&self, name: &str) -> Done<Vec<String>> {
        let asked = json!({
            "from": [{ "collectionId": "files" }],
            "select": { "fields": [{ "fieldPath": "size" }] },
            "where": { "fieldFilter": {
                "field": { "fieldPath": "name" }, "op": "EQUAL", "value": text(name),
            } },
        });
        let rows: Vec<Row> = self.account.query(&self.folder(), &asked).await?;
        let mut all: Vec<Document> = rows.into_iter().filter_map(|row| row.document).collect();
        all.sort_by(|a, b| a.age_mark().cmp(&b.age_mark()));
        Ok(all.iter().map(|one| one.id().to_owned()).collect())
    }
}
