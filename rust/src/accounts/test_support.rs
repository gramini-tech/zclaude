//! What the tests share: a scratch home, an environment kept off the Keychain,
//! and a Keychain runner that answers from a script.

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use crate::model::api::{Call, Ctx, Reply};
use crate::model::env::Env;
use crate::model::paths::Home;

/// A scratch tree: `<root>/home` is `HOME`, `<root>/cdeck` is `CDECK_HOME`.
pub struct Scratch {
    pub dir: tempfile::TempDir,
    pub home: Home,
    pub env: Env,
}

impl Scratch {
    pub fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::at(dir.path().join("cdeck"));
        let home_dir = dir.path().join("home");
        let cdeck = dir.path().join("cdeck");
        Self {
            home,
            env: Env::from_pairs([
                ("HOME", home_dir.to_str().unwrap()),
                ("CDECK_HOME", cdeck.to_str().unwrap()),
                ("CDECK_NO_KEYCHAIN", "1"),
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
    in_ctx(scratch, |ctx| {
        crate::accounts::api::api(ctx, &Call::new(method, path, body))
            .unwrap_or_else(|| Err(crate::model::api::ApiError::internal("no area answered")))
    })
}

/// What `does` answers on a scratch home, and what was announced.
pub fn in_ctx<T>(
    scratch: &Scratch,
    does: impl FnOnce(&Ctx<'_>) -> T,
) -> (T, Vec<serde_json::Value>) {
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
    let done = does(&ctx);
    let announced = events
        .into_inner()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    (done, announced)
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

/// A session that runs on the account `name`; the file that says so.
pub fn session_on(scratch: &Scratch, name: &str) -> PathBuf {
    let record = crate::model::sessions::SessionRecord {
        id: "s1".into(),
        host: "h".into(),
        started_at_ms: 1,
        profile: name.into(),
        account: None,
        account_key: None,
        config_dir: "/".into(),
        cwd: "/".into(),
        routed: false,
        pid: std::process::id(),
        start_token: None,
    };
    record.write(&scratch.home).unwrap();
    scratch.home.sessions().join("s1.json")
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

/// What Claude Code keeps of a login that it made itself.
pub fn own_text(token: &str) -> String {
    serde_json::json!({ "claudeAiOauth": {
        "accessToken": token, "refreshToken": format!("{token}-renews"),
        "expiresAt": 4_000_000_000_000_i64, "scopes": ["user:inference", "user:profile"],
        "subscriptionType": "max", "rateLimitTier": "default_claude_max_20x" } })
    .to_string()
}

/// Whose a Claude account is, as Claude Code's own file says it.
pub fn identity(account: &str, organization: &str) -> serde_json::Value {
    serde_json::json!({ "emailAddress": "me@example.com", "accountUuid": account,
        "organizationUuid": organization, "organizationName": "Example Inc" })
}

/// A sign-in to a Claude account.
pub fn claude_login(
    token: &str,
    account: &str,
    organization: &str,
) -> crate::accounts::oauth::login::Login {
    let identity = identity(account, organization);
    crate::accounts::oauth::claude::from_claude_code(&own_text(token), Some(identity)).unwrap()
}
