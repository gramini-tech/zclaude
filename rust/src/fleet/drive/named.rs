//! Finding files by what they are called.

use serde::Deserialize;

use super::{Drive, SPACE, well};
use crate::fleet::google::{Done, form, read};
use crate::fleet::offsite::{CLAIM, STORE};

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

impl Drive {
    /// What files with `what` in them are called. Stores say themselves of which fleet they are, so that whoever
    /// picks one up finds them all, and a claim says nothing to anybody else.
    pub(super) fn called(&self, what: &str) -> String {
        match what {
            STORE => "cdeck-fleet".to_owned(),
            CLAIM => "cdeck-claim".to_owned(),
            _ => format!("cdeck-{what}-{}", self.fleet),
        }
    }

    /// The files with `what` in them, the oldest first.
    ///
    /// # Errors
    ///
    /// Drive did not say.
    pub async fn named(&self, what: &str) -> Done<Vec<String>> {
        let name = self.called(what);
        let (mut all, mut next) = (Vec::new(), String::new());
        loop {
            let page = self.page_of(&name, &next).await?;
            all.extend(page.files.into_iter().map(|file| file.id));
            match page.next_page_token {
                Some(token) if token != next => next = token,
                _ => return Ok(all),
            }
        }
    }

    async fn page_of(&self, name: &str, page: &str) -> Done<Files> {
        let is = format!("name = '{name}'");
        let mut query = vec![
            ("spaces", SPACE),
            ("orderBy", "createdTime"),
            ("pageSize", MOST),
            ("fields", "nextPageToken,files(id)"),
            ("q", &is),
        ];
        query.extend((!page.is_empty()).then_some(("pageToken", page)));
        let answer = self.get(&format!("?{}", form(&query))).await?;
        read(well(answer).await?).await
    }
}
