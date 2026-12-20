//! The vault folder: a flat set of small files. [`Drive`] is what sync needs of
//! it; `google::HttpDrive` is Google Drive's appDataFolder and `MemoryDrive`
//! (tests) is a folder in memory, so every round and join is tested without a network.

use crate::sync::error::Result;

/// A file in the folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DriveFile {
    pub id: String,
    pub name: String,
    /// ISO-8601 as Drive reports it; empty where unknown.
    pub created_time: String,
}

/// What changed in the folder since a change token.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Changes {
    pub names: Vec<String>,
    pub page_token: String,
}

pub trait Drive: Sync {
    fn list(&self) -> Result<Vec<DriveFile>>;
    fn read(&self, id: &str) -> Result<String>;
    /// Create a file; returns its id.
    fn create(&self, name: &str, text: &str) -> Result<String>;
    fn update(&self, id: &str, text: &str) -> Result<()>;
    fn remove(&self, id: &str) -> Result<()>;
    fn start_page_token(&self) -> Result<String>;
    fn changes(&self, page_token: &str) -> Result<Changes>;
}

/// Write a file under its name, replacing one of the same name.
pub fn put(drive: &dyn Drive, files: &[DriveFile], name: &str, text: &str) -> Result<()> {
    match files.iter().find(|f| f.name == name) {
        Some(existing) => drive.update(&existing.id, text),
        None => drive.create(name, text).map(|_| ()),
    }
}

/// A file's parsed JSON body, or `None` when it is gone or not JSON.
pub fn body_of(drive: &dyn Drive, file: &DriveFile) -> Option<serde_json::Value> {
    serde_json::from_str(&drive.read(&file.id).ok()?).ok()
}

#[cfg(test)]
pub mod memory;
