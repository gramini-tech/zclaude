//! Finding files by what they are called.

use serde::Deserialize;

use super::{Drive, FILES, SPACE};
use crate::fleet::google::{Done, heard, read};

/// As many files as Drive names in one answer.
const MOST: &str = "1000";

#[derive(Deserialize)]
struct File {
    id: String,
}

/// Some of the files of a name.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Files {
    files: Vec<File>,
    next_page_token: Option<String>,
}

/// The question for the files that are called `name`, from the page `page` on.
fn called(name: &str, page: &str) -> String {
    let mut query = url::form_urlencoded::Serializer::new(String::new());
    query
        .append_pair("spaces", SPACE)
        .append_pair("orderBy", "createdTime")
        .append_pair("pageSize", MOST)
        .append_pair("fields", "nextPageToken,files(id)")
        .append_pair("q", &format!("name = '{name}'"));
    if !page.is_empty() {
        query.append_pair("pageToken", page);
    }
    format!("?{}", query.finish())
}

impl Drive {
    /// The files that are called `name`, the oldest first.
    ///
    /// # Errors
    ///
    /// Drive did not say.
    pub async fn named(&self, name: &str) -> Done<Vec<String>> {
        let mut all = Vec::new();
        let mut page = String::new();
        loop {
            let found = self.page_of(name, &page).await?;
            all.extend(found.files.into_iter().map(|file| file.id));
            match found.next_page_token {
                Some(next) if next != page => page = next,
                _ => return Ok(all),
            }
        }
    }

    async fn page_of(&self, name: &str, page: &str) -> Done<Files> {
        let at = self.at(FILES, &called(name, page));
        let answer = self.google.ask(|http| http.get(&at)).await?;
        read(heard(answer).await?).await
    }
}
