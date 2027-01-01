//! A person has plugins come from a repository, a marketplace and a folder, sets them up, renews them
//! and sends them away.

use std::process::Command;

use serde_json::json;

use super::desk::{Desk, Wish};
use super::*;
use crate::model::env::Env;
use crate::native::boot::servers;
use crate::native::boot::skills::fill::Around;
use crate::native::boot::testkit::{Scratch, scratch};
use crate::native::mcp::How;

/// A person's machine, and beside it a repository that others write.
struct Rig {
    at: Scratch,
    far: tempfile::TempDir,
}

impl Rig {
    fn new() -> Self {
        let rig = Self {
            at: scratch(""),
            far: tempfile::tempdir().unwrap(),
        };
        rig.git(&["init", "-q", "-b", "main"]);
        rig
    }

    fn git(&self, args: &[&str]) {
        let who = ["-c", "user.name=a", "-c", "user.email=a@b.c", "-C"];
        let mut git = Command::new("git");
        let ran = git.args(who).arg(self.far.path()).args(args).output();
        let ran = ran.unwrap();
        assert!(ran.status.success(), "{args:?}: {ran:?}");
    }

    /// Commit files to the repository.
    fn push(&self, files: &[(&str, &str)]) {
        for (name, text) in files {
            let at = self.far.path().join(name);
            std::fs::create_dir_all(at.parent().unwrap()).unwrap();
            std::fs::write(at, text).unwrap();
        }
        self.git(&["add", "-A"]);
        self.git(&["commit", "-q", "-m", "x"]);
    }

    fn url(&self) -> String {
        url::Url::from_file_path(self.far.path())
            .unwrap()
            .to_string()
    }

    async fn says(&self, line: &str) -> Result<String, String> {
        let desk = Desk {
            at: self.at.places.clone(),
            env: Env::from_pairs([("CDECK_HOME", self.at.places.home.to_str().unwrap())]),
            is_logged: true,
        };
        let words: Vec<&str> = line.split_whitespace().collect();
        desk.does(Wish::of(&words)?).await
    }

    fn settings(&self) -> Settings {
        Settings::read(&self.at.places).unwrap()
    }

    fn on(&self) -> Vec<Arc<Plugin>> {
        on(&self.at.places, &self.settings())
    }
}

fn shop(plugins: &Value) -> String {
    json!({ "name": "shop", "owner": { "name": "a" }, "plugins": plugins }).to_string()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_plugin_of_a_marketplace_comes_is_renewed_and_goes() {
    let rig = Rig::new();
    let list = shop(&json!([
        { "name": "tea", "source": "./tea", "description": "Brews tea.", "dependencies": ["cup"] },
        { "name": "cup", "source": "./cup", "description": "Holds it.",
          "mcpServers": { "shelf": { "command": "shelf" } } },
        { "name": "odd", "source": { "source": "command", "command": "x" } },
    ]));
    let hooks =
        json!({ "hooks": { "Stop": [{ "hooks": [{ "type": "command", "command": "ring" }] }] } });
    rig.push(&[
        (".claude-plugin/marketplace.json", &list),
        (
            "tea/.claude-plugin/plugin.json",
            r#"{"name":"tea","dependencies":["cup"]}"#,
        ),
        (
            "tea/skills/brew/SKILL.md",
            "---\ndescription: Brews.\n---\nBrew it.",
        ),
        ("tea/hooks/hooks.json", &hooks.to_string()),
        ("cup/commands/fill.md", "Fill it."),
    ]);
    let all = rig.says(&format!("add {}", rig.url())).await.unwrap();
    assert!(all.contains("shop is here. It has tea, cup, odd."), "{all}");
    let found = rig.says("find BREWS").await.unwrap();
    assert_eq!(found, "- tea@shop: Brews tea.");

    // It comes with what it needs, and the person hears what will run.
    let tea = rig.says("install tea").await.unwrap();
    assert!(
        tea.contains("tea@shop is here, with 1 skill, 1 hook."),
        "{tea}"
    );
    assert!(tea.contains("- Stop: `ring`"), "{tea}");
    assert!(
        tea.contains("cup@shop is here, with 1 skill, 1 server."),
        "{tea}"
    );
    let names: Vec<String> = rig.on().iter().map(|one| one.id.clone()).collect();
    assert_eq!(names, ["cup@shop", "tea@shop"]);

    let up = rig.says("update").await.unwrap();
    assert!(up.contains("tea@shop is up to date."), "{up}");
    rig.push(&[("tea/skills/pour/SKILL.md", "Pour it.")]);
    let up = rig.says("update").await.unwrap();
    assert!(
        up.contains("tea@shop is renewed") && up.contains("cup@shop is up to date"),
        "{up}"
    );
    assert_eq!(rig.on()[1].skills().len(), 2);

    // The person's word holds, and a project's settings hold where they have none.
    rig.says("disable tea").await.unwrap();
    assert_eq!(rig.on().len(), 1);
    let off = rig.says("list").await.unwrap();
    assert!(off.contains("- tea@shop (off)"), "{off}");
    rig.at.config(
        "settings.json",
        r#"{"enabledPlugins":{"cup@shop":false,"far@away":true}}"#,
    );
    assert_eq!(rig.on().len(), 0);
    let list = rig.says("").await.unwrap();
    assert!(list.contains("- far@away: the settings want it"), "{list}");

    let odd = rig.says("add odd@shop").await.unwrap_err();
    assert!(odd.contains("does not run"), "{odd}");
    let held = rig.says("remove shop").await.unwrap_err();
    assert!(held.contains("Remove them first"), "{held}");
    for name in ["tea", "cup@shop", "shop"] {
        rig.says(&format!("remove {name}")).await.unwrap();
    }
    let home = list::folder(&rig.at.places.home);
    assert_eq!(std::fs::read_dir(home).unwrap().count(), 0);
    let none = rig.says("remove tea").await.unwrap_err();
    assert_eq!(none, "There is no plugin tea here.");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_plugin_of_a_folder_is_used_there_and_is_told_what_was_set() {
    let rig = Rig::new();
    let manifest = json!({
        "name": "kit",
        "userConfig": {
            "place": { "type": "string", "title": "Place", "options": ["north", "south"], "required": true },
            "token": { "type": "string", "title": "Token", "sensitive": true },
        },
        "skills": ["./more"], "commands": "./go.md", "agents": ["./who.md"],
        "mcpServers": "./servers.json",
        "hooks": { "Stop": [{ "hooks": [
            { "type": "command", "command": "${CLAUDE_PLUGIN_ROOT}/ring", "args": ["${user_config.place}"] },
            { "type": "command", "command": "ring ${user_config.place}" },
        ] }] },
    });
    let servers = json!({ "db": { "command": "db", "args": ["${user_config.place}", "${CLAUDE_PLUGIN_DATA}"] } });
    for (name, text) in [
        ("kit/.claude-plugin/plugin.json", manifest.to_string()),
        (
            "kit/skills/a/SKILL.md",
            "At ${user_config.place} with ${user_config.token}.".to_owned(),
        ),
        ("kit/more/b/SKILL.md", "b".to_owned()),
        ("kit/commands/unused.md", "x".to_owned()),
        ("kit/go.md", "Go.".to_owned()),
        (
            "kit/who.md",
            "---\nname: who\ndescription: d\nhooks: {}\n---\nWho.".to_owned(),
        ),
        ("kit/servers.json", servers.to_string()),
    ] {
        rig.at.work(name, &text);
    }
    let here = rig.says("add ./kit").await.unwrap();
    assert!(
        here.contains("It needs place first: `set kit place <value>`."),
        "{here}"
    );
    let wrong = rig.says("set kit place west").await.unwrap_err();
    assert_eq!(wrong, "It has to be one of north, south.");
    rig.says("set kit place north").await.unwrap();
    let secret = rig.says("set kit token abc").await.unwrap_err();
    assert!(
        secret.contains("cdeck setup plugin set kit token"),
        "{secret}"
    );

    let places = &rig.at.places;
    let (settings, plugins) = (rig.settings(), rig.on());
    let skills = crate::native::boot::skills::read(places, &plugins, &settings);
    let its = skills.iter().filter(|skill| skill.name.starts_with("kit:"));
    let names: Vec<&str> = its.map(|skill| skill.name.as_str()).collect();
    assert_eq!(names, ["kit:a", "kit:b", "kit:go"]);
    let first = skills.iter().find(|skill| skill.name == "kit:a").unwrap();
    let text = first.text("", &Around::default()).unwrap();
    assert!(text.contains("At north with (a secret"), "{text}");
    let roles = crate::native::boot::roles::read(places, &plugins);
    assert!(roles.iter().any(|role| role.name == "kit:who"));

    let (servers, _) = servers::read(places, &settings, &plugins, &Env::from_pairs([])).unwrap();
    let How::Program { args, env, .. } = &servers[0].how else {
        panic!("{servers:?}");
    };
    assert_eq!(args[0], "north");
    assert_eq!(Some(&args[1]), env.get("CLAUDE_PLUGIN_DATA"));
    let about = rig.says("about kit").await.unwrap();
    assert!(
        about.contains("place (north): Place") && about.contains("token (not set)"),
        "{about}"
    );
    let same = rig.says("update").await.unwrap();
    assert!(same.contains("is used where it is"), "{same}");
}

#[test]
fn a_plugin_of_claude_code_counts_where_it_was_installed_for() {
    let rig = Rig::new();
    let at = &rig.at;
    let folder = |name: &str| at.places.config.join(name);
    at.config("v1/skills/a/SKILL.md", "a");
    at.config("v2/skills/a/SKILL.md", "a");
    let list = json!({ "version": 2, "plugins": { "kit@shop": [
        { "scope": "user", "installPath": folder("v1") },
        { "scope": "project", "installPath": folder("v2"), "projectPath": "/elsewhere" },
    ] } });
    at.config("plugins/installed_plugins.json", &list.to_string());
    let markets = json!({ "shop": { "installLocation": folder("shop"), "source": { "source": "github", "repo": "a/b" } } });
    at.config("plugins/known_marketplaces.json", &markets.to_string());
    let entry = json!([{ "name": "kit", "source": "./", "strict": false, "mcpServers": { "s": { "url": "https://a.example" } } }]);
    at.config("shop/.claude-plugin/marketplace.json", &shop(&entry));
    assert_eq!(rig.on().len(), 0);
    let set = json!({ "enabledPlugins": { "kit@shop": true }, "pluginConfigs": { "kit@shop": { "options": { "x": 1 } } } });
    at.config("settings.json", &set.to_string());
    let on = rig.on();
    assert_eq!((on.len(), &on[0].at), (1, &folder("v1")));
    assert_eq!(on[0].servers().len(), 1);
    assert_eq!(on[0].data, folder("plugins/data/kit-shop"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_language_server_says_what_it_needs_beforehand() {
    let rig = Rig::new();
    let runs = |name: &str, command: &str| {
        let servers = json!({ name: { "command": command, "extensionToLanguage": { ".x": "x" } } });
        let at = rig.far.path().join(name);
        std::fs::create_dir_all(at.join(".claude-plugin")).unwrap();
        let manifest = json!({ "name": name, "lspServers": servers });
        std::fs::write(at.join(".claude-plugin/plugin.json"), manifest.to_string()).unwrap();
        format!("add {}", at.display())
    };
    let said = rig.says(&runs("rust", "rust-analyzer")).await.unwrap();
    assert!(
        said.contains("`rustup component add rust-analyzer rust-src`"),
        "{said}"
    );
    let said = rig.says(&runs("other", "nobody-has-it")).await.unwrap();
    assert!(
        said.contains("`nobody-has-it`, which is not on this machine"),
        "{said}"
    );
    assert!(!said.contains("It needs what"), "{said}");
}
