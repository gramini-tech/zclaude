//! A vault folder in memory, with the behaviour sync depends on: ids, creation
//! times that order, and a change feed.

use std::sync::{Mutex, MutexGuard};

use super::{Changes, Drive, DriveFile};
use crate::sync::error::{Result, SyncError};

#[derive(Default)]
pub struct MemoryDrive {
    files: Mutex<Vec<(DriveFile, String)>>,
    next: Mutex<u64>,
    log: Mutex<Vec<String>>,
}

fn held<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

impl MemoryDrive {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Names of every file, in creation order.
    pub fn names(&self) -> Vec<String> {
        held(&self.files)
            .iter()
            .map(|(f, _)| f.name.clone())
            .collect()
    }

    pub fn text(&self, name: &str) -> Option<String> {
        held(&self.files)
            .iter()
            .find(|(f, _)| f.name == name)
            .map(|(_, t)| t.clone())
    }

    /// Plant a file as another machine would have left it.
    pub fn plant(&self, name: &str, text: &str) {
        let _ = self.create(name, text);
    }
}

impl Drive for MemoryDrive {
    fn list(&self) -> Result<Vec<DriveFile>> {
        Ok(held(&self.files).iter().map(|(f, _)| f.clone()).collect())
    }

    fn read(&self, id: &str) -> Result<String> {
        held(&self.files)
            .iter()
            .find(|(f, _)| f.id == id)
            .map(|(_, t)| t.clone())
            .ok_or_else(|| SyncError::Drive("Drive answered 404: no such file".into()))
    }

    fn create(&self, name: &str, text: &str) -> Result<String> {
        let mut next = held(&self.next);
        *next += 1;
        let id = format!("id{next}");
        let created_time = format!("2026-12-20T09:00:{:02}.000Z", *next % 60);
        held(&self.files).push((
            DriveFile {
                id: id.clone(),
                name: name.to_owned(),
                created_time,
            },
            text.to_owned(),
        ));
        held(&self.log).push(name.to_owned());
        Ok(id)
    }

    fn update(&self, id: &str, text: &str) -> Result<()> {
        let mut files = held(&self.files);
        let (file, content) = files
            .iter_mut()
            .find(|(f, _)| f.id == id)
            .ok_or_else(|| SyncError::Drive("Drive answered 404: no such file".into()))?;
        text.clone_into(content);
        held(&self.log).push(file.name.clone());
        Ok(())
    }

    fn remove(&self, id: &str) -> Result<()> {
        let mut files = held(&self.files);
        let before = files.len();
        files.retain(|(f, _)| f.id != id);
        if files.len() == before {
            return Err(SyncError::Drive("Drive answered 404: no such file".into()));
        }
        Ok(())
    }

    fn start_page_token(&self) -> Result<String> {
        Ok(held(&self.log).len().to_string())
    }

    fn changes(&self, page_token: &str) -> Result<Changes> {
        let from: usize = page_token.parse().unwrap_or(0);
        let log = held(&self.log);
        let mut names: Vec<String> = Vec::new();
        for name in log.iter().skip(from) {
            if !names.contains(name) {
                names.push(name.clone());
            }
        }
        Ok(Changes {
            names,
            page_token: log.len().to_string(),
        })
    }
}
