//! A language server at work in one project. Files are open in it only while something is asked of
//! them, so that it never holds an older state of one than the disk.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use tokio::io::{AsyncRead, AsyncWrite};
use url::Url;

use super::faults::{self, Fault};
use super::known::Known;
use super::marks::{self, Mark};
use super::seen::{self, Seen, Stamp};
use super::talk::{Talk, locked};
use crate::model::pool::blocking;

/// Whoever asks gives up before that; this only ends what nobody waits for.
const ANSWER: Duration = Duration::from_secs(20);
/// Servers begin to read a project a moment after they have answered for the first time.
const SETTLES: Duration = Duration::from_secs(if cfg!(test) { 0 } else { 2 });

/// The parts of a file, and when it had them.
type Marked = (Stamp, Arc<Vec<Mark>>);

pub struct Client {
    talk: Talk,
    known: Known,
    root: PathBuf,
    /// Whether it is asked for the errors of a file; the others say them by themselves.
    is_asked_for_errors: bool,
    since: Instant,
    version: AtomicI64,
    marks: Mutex<HashMap<PathBuf, Marked>>,
    seen: tokio::sync::Mutex<Seen>,
}

/// What it is told that it can count on.
fn abilities() -> Value {
    json!({
        "general": { "positionEncodings": ["utf-8", "utf-16"] },
        "window": { "workDoneProgress": true },
        "workspace": { "configuration": true, "workspaceFolders": true },
        "textDocument": {
            "documentSymbol": { "hierarchicalDocumentSymbolSupport": true },
            "publishDiagnostics": { "versionSupport": true },
            "diagnostic": {},
        },
    })
}

impl Client {
    /// Greet a server that reads `to` and writes `from`; `None` where it does not answer.
    pub async fn over(
        from: impl AsyncRead + Send + Unpin + 'static,
        to: impl AsyncWrite + Send + Unpin + 'static,
        known: Known,
        root: &Path,
    ) -> Option<Self> {
        let root = known
            .workspace_folder
            .as_ref()
            .map_or_else(|| root.to_owned(), |own| root.join(own));
        let talk = Talk::over(from, to, known.settings.clone());
        let uri = Url::from_directory_path(&root).ok()?;
        let hello = json!({
            "processId": null,
            "clientInfo": { "name": "cdeck", "version": env!("CARGO_PKG_VERSION") },
            "rootUri": uri.as_str(),
            "workspaceFolders": [{ "uri": uri.as_str(), "name": root.file_name()?.to_string_lossy() }],
            "capabilities": abilities(),
            "initializationOptions": known.options(),
        });
        let about = talk.ask("initialize", &hello, known.limit()).await?;
        talk.tell("initialized", &json!({}));
        if !known.settings.is_null() {
            talk.tell(
                "workspace/didChangeConfiguration",
                &json!({ "settings": known.settings }),
            );
        }
        let can = about.pointer("/capabilities/diagnosticProvider");
        let (at, endings) = (root.clone(), known.endings());
        Some(Self {
            talk,
            known,
            root,
            is_asked_for_errors: can.is_some_and(|can| !can.is_null()),
            since: Instant::now(),
            version: AtomicI64::new(1),
            marks: Mutex::default(),
            seen: tokio::sync::Mutex::new(blocking(move || seen::look(&at, &endings)).await),
        })
    }

    pub fn is_gone(&self) -> bool {
        self.talk.is_gone()
    }

    /// Whether it has read the project, so that an error that it finds is one.
    fn is_settled(&self) -> bool {
        self.since.elapsed() >= SETTLES && !self.talk.is_busy()
    }

    /// The parts of a file, as it is on the disk.
    pub async fn marks(&self, path: &Path) -> Option<Arc<Vec<Mark>>> {
        let at = path.to_owned();
        let read = move || Some((seen::stamp(&at)?, std::fs::read_to_string(&at).ok()?));
        let (stamp, text) = blocking(read).await?;
        let known = locked(&self.marks).get(path).cloned();
        if let Some((_, marks)) = known.filter(|(of, _)| *of == stamp) {
            return Some(marks);
        }
        let marks = Arc::new(marks::read(&self.symbols(path, &text).await?));
        locked(&self.marks).insert(path.to_owned(), (stamp, Arc::clone(&marks)));
        Some(marks)
    }

    async fn symbols(&self, path: &Path, text: &str) -> Option<Value> {
        let file = self.open(path, text)?;
        let about = json!({ "textDocument": { "uri": file.uri } });
        let answer = self.talk.ask("textDocument/documentSymbol", &about, ANSWER);
        answer.await
    }

    /// The errors that a file has now and did not have when it was `was`.
    pub async fn new_faults(&self, path: &Path, was: &str) -> Option<Vec<Fault>> {
        if !self.is_settled() {
            return None;
        }
        self.catch_up().await;
        let at = path.to_owned();
        let now = blocking(move || std::fs::read_to_string(at)).await.ok()?;
        let mut file = self.open(path, was)?;
        let before = self.errors(&file).await?;
        file.becomes(&now);
        let after = self.errors(&file).await?;
        let new = faults::new(&before, &after);
        // What it began to read meanwhile may be what they are about.
        self.is_settled().then_some(new)
    }

    /// Tell it which files are others than when it was told last.
    async fn catch_up(&self) {
        let mut seen = self.seen.lock().await;
        let (root, endings) = (self.root.clone(), self.known.endings());
        let now = blocking(move || seen::look(&root, &endings)).await;
        let news = seen::news(&seen, &now);
        if !news.is_empty() {
            let about = json!({ "changes": news });
            self.talk.tell("workspace/didChangeWatchedFiles", &about);
        }
        *seen = now;
    }

    async fn errors(&self, file: &Opened<'_>) -> Option<Vec<Value>> {
        if !self.is_asked_for_errors {
            return Some(self.talk.said_of(&file.uri, file.version).await);
        }
        let about = json!({ "textDocument": { "uri": file.uri } });
        let answer = self.talk.ask("textDocument/diagnostic", &about, ANSWER);
        answer.await?.get("items")?.as_array().cloned()
    }

    fn next(&self) -> i64 {
        self.version.fetch_add(1, Ordering::Relaxed)
    }

    fn open(&self, path: &Path, text: &str) -> Option<Opened<'_>> {
        let language = self.known.extension_to_language.get(&seen::ending(path)?)?;
        let file = Opened {
            uri: Url::from_file_path(path).ok()?.into(),
            version: self.next(),
            client: self,
        };
        self.talk.forget(&file.uri);
        let about = json!({ "textDocument": {
            "uri": file.uri, "languageId": language, "version": file.version, "text": text,
        } });
        self.talk.tell("textDocument/didOpen", &about);
        Some(file)
    }
}

/// A file that the server goes by our word about, for as long as this is there.
struct Opened<'a> {
    client: &'a Client,
    uri: String,
    version: i64,
}

impl Opened<'_> {
    fn becomes(&mut self, text: &str) {
        self.version = self.client.next();
        self.client.talk.forget(&self.uri);
        let about = json!({
            "textDocument": { "uri": self.uri, "version": self.version },
            "contentChanges": [{ "text": text }],
        });
        self.client.talk.tell("textDocument/didChange", &about);
    }
}

impl Drop for Opened<'_> {
    fn drop(&mut self) {
        let about = json!({ "textDocument": { "uri": self.uri } });
        self.client.talk.tell("textDocument/didClose", &about);
    }
}
