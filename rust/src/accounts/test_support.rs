//! What the tests share: a scratch home, an environment kept off the Keychain,
//! and a Keychain runner that answers from a script.

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use crate::model::api::{Call, Ctx, Reply};
use crate::model::credentials::Ran;
use crate::model::env::Env;
use crate::model::paths::Home;

use crate::accounts::keychain::Keychain;

/// A scratch tree: `<root>/home` is `HOME`, `<root>/zclaude` is `ZCLAUDE_HOME`.
pub struct Scratch {
    pub dir: tempfile::TempDir,
    pub home: Home,
    pub env: Env,
}

impl Scratch {
    pub fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::at(dir.path().join("zclaude"));
        let home_dir = dir.path().join("home");
        let zclaude = dir.path().join("zclaude");
        Self {
            home,
            env: Env::from_pairs([
                ("HOME", home_dir.to_str().unwrap()),
                ("ZCLAUDE_HOME", zclaude.to_str().unwrap()),
                ("ZCLAUDE_NO_KEYCHAIN", "1"),
            ]),
            dir,
        }
    }

    pub fn path(&self, rel: &str) -> PathBuf {
        self.dir.path().join(rel)
    }

    /// The main setup's directory, `HOME/.claude`.
    pub fn default_dir(&self) -> String {
        self.path("home/.claude").to_string_lossy().into_owned()
    }
}

/// Call the accounts API on a scratch home; answers the reply and what was announced.
pub fn call(
    scratch: &Scratch,
    method: &str,
    path: &str,
    body: serde_json::Value,
) -> (Reply, Vec<serde_json::Value>) {
    let events = Mutex::new(Vec::new());
    let emit = |event: serde_json::Value| {
        events
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(event);
    };
    let ctx = Ctx {
        home: &scratch.home,
        env: &scratch.env,
        emit: &emit,
    };
    let reply = crate::accounts::api::api(&ctx, &Call::new(method, path, body))
        .unwrap_or_else(|| Err(crate::model::api::ApiError::internal("no area answered")));
    let announced = events
        .into_inner()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    (reply, announced)
}

/// A profile created through the API, as `account add --no-login` does.
pub fn add(
    scratch: &Scratch,
    name: &str,
    provider: &str,
    extra: &serde_json::Value,
) -> serde_json::Value {
    let mut body = serde_json::json!({ "name": name, "provider": provider });
    if let Some(fields) = extra.as_object() {
        for (key, value) in fields {
            body.as_object_mut()
                .unwrap()
                .insert(key.clone(), value.clone());
        }
    }
    let (reply, _) = call(scratch, "POST", "profiles", body);
    let made = reply.expect("the profile is added");
    made.get("profile")
        .cloned()
        .expect("the daemon answers with the record")
}

/// A Keychain answering from a list of scripted replies, recording what it was asked.
#[derive(Default)]
pub struct Scripted {
    pub answers: Mutex<Vec<Ran>>,
    pub asked: Mutex<Vec<(Vec<String>, Option<String>)>>,
}

impl Keychain for Scripted {
    fn feed(&self, args: &[&str], stdin: Option<&str>) -> Ran {
        self.asked
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push((
                args.iter().map(|a| (*a).to_owned()).collect(),
                stdin.map(str::to_owned),
            ));
        self.answers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .pop()
            .unwrap_or(Ran {
                code: 44,
                stdout: String::new(),
                stderr: String::new(),
            })
    }
}

impl crate::model::credentials::Security for Scripted {
    fn run(&self, args: &[&str]) -> Ran {
        self.feed(args, None)
    }
}

/// A file with some lines in it, and its parent directories.
pub fn put(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

/// The main setup with one of every shared item, for the link tests.
pub fn rich_default(scratch: &Scratch) {
    for dir in crate::accounts::share::SHARED_DIRS
        .iter()
        .chain(crate::accounts::share::HISTORY_DIRS.iter())
    {
        put(&scratch.path(&format!("home/.claude/{dir}/keep")), "");
    }
    for file in crate::accounts::share::SHARED_FILES
        .iter()
        .chain(crate::accounts::share::HISTORY_FILES.iter())
    {
        put(&scratch.path(&format!("home/.claude/{file}")), "one line\n");
    }
    put(
        &scratch.path("home/.claude/settings.json"),
        "{\n  \"permissions\": {\n    \"allow\": [\n      \"Bash(ls)\"\n    ]\n  }\n}\n",
    );
}
