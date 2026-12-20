//! The launch table (launch-table.js): what the `claude` shim needs to start
//! claude on the right account without starting zclaude. It is shell code the
//! shim sources, generated whole and never edited; every write that changes an
//! answer deletes it (core's `invalidate_launch_table`) and the next launch
//! that takes the slow path writes a new one, so a stale answer cannot outlive
//! the change that made it stale. The format is Node's: both write it while
//! both run.

use crate::model::paths::Home;
use crate::model::store;

use crate::model::pairs::Pairs;

/// The table's format version, checked by the shims; a shim of another version takes the slow path.
pub const TABLE_VERSION: u32 = 1;
/// How long an `auto` pick stands when nothing else refreshes it (no router).
pub const AUTO_PICK_SECONDS: u64 = 300;

/// A pid no process has, for "routing is on but the router is not running":
/// the shim's liveness check fails on it.
pub const NO_ROUTER: u32 = 2_147_483_647;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TableProfile {
    pub name: String,
    pub dir: String,
    pub settings: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RouterFacts {
    pub url: String,
    pub port: String,
    pub token: String,
    pub pid: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Table {
    pub claude: String,
    /// The account new sessions start on (`claude` is the default login).
    pub active: String,
    /// The account `auto` stands for now, and when that was decided (ms).
    pub auto_pick: Option<(String, u64)>,
    pub pins: Vec<(String, String)>,
    pub profiles: Vec<TableProfile>,
    pub router: Option<RouterFacts>,
    /// The passthrough lines of the user's settings file, given to every launch.
    pub extra: Pairs,
}

/// A name the shell takes as a variable and nothing else; a line that is not one is left out.
fn is_variable(name: &str) -> bool {
    let mut chars = name.chars();
    chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// The table as POSIX shell, sourced by the shim. Pins longest folder first
/// (by UTF-16 length, as Node sorts), so a pin inside another wins.
#[must_use]
pub fn shell_table(table: &Table) -> String {
    let mut pins: Vec<&(String, String)> = table.pins.iter().collect();
    pins.sort_by_key(|(dir, _)| std::cmp::Reverse(dir.encode_utf16().count()));
    let pin_cases = pins.iter().map(|(dir, account)| {
        format!(
            "    {}*) pin={} ;;",
            crate::model::proc::sh_quote(&format!("{dir}/")),
            crate::model::proc::sh_quote(account)
        )
    });
    let profile_cases = table.profiles.iter().map(|p| {
        format!(
            "    {}) dir={}; settings={} ;;",
            crate::model::proc::sh_quote(&p.name),
            crate::model::proc::sh_quote(&p.dir),
            crate::model::proc::sh_quote(p.settings.as_deref().unwrap_or_default())
        )
    });
    let router = table.router.as_ref();
    let (pick_name, pick_at) = table
        .auto_pick
        .as_ref()
        .map_or(("", 0), |(name, at)| (name.as_str(), at / 1000));
    let mut lines = vec![
        "# Written by zclaude: the account a `claude` started here runs on. Generated, never edited; deleting it is safe.".to_owned(),
        format!("ZC_V={TABLE_VERSION}"),
        format!("ZC_CLAUDE={}", crate::model::proc::sh_quote(&table.claude)),
        format!("ZC_ACTIVE={}", crate::model::proc::sh_quote(&table.active)),
        format!("ZC_AUTO={}", crate::model::proc::sh_quote(pick_name)),
        format!("ZC_AUTO_AT={pick_at}"),
        format!("ZC_ROUTED={}", u8::from(router.is_some())),
        format!("ZC_ROUTER_PID={}", router.map_or(0, |r| r.pid)),
        format!("ZC_BASE_URL={}", crate::model::proc::sh_quote(router.map_or("", |r| &r.url))),
        format!("ZC_PORT={}", crate::model::proc::sh_quote(router.map_or("", |r| &r.port))),
        format!("ZC_TOKEN={}", crate::model::proc::sh_quote(router.map_or("", |r| &r.token))),
    ];
    lines.extend(
        table
            .extra
            .iter()
            .filter(|(name, _)| is_variable(name))
            .map(|(name, value)| format!("export {name}={}", crate::model::proc::sh_quote(value))),
    );
    lines.push("zc_pin() {".to_owned());
    lines.push("  case \"$1/\" in".to_owned());
    lines.extend(pin_cases);
    lines.extend([
        "    *) pin='' ;;".to_owned(),
        "  esac".to_owned(),
        "}".to_owned(),
    ]);
    lines.push("zc_profile() {".to_owned());
    lines.push("  case \"$1\" in".to_owned());
    lines.push("    'claude') dir=''; settings='' ;;".to_owned());
    lines.extend(profile_cases);
    lines.extend([
        "    *) return 1 ;;".to_owned(),
        "  esac".to_owned(),
        "}".to_owned(),
        String::new(),
    ]);
    lines.join("\n")
}

/// Write the table, replacing the old one whole.
pub fn write_table(home: &Home, table: &Table) -> std::io::Result<()> {
    store::write_text_atomic(&home.root().join("launch.env"), &shell_table(table), 0o600)
}

/// Whether the table needs writing again: it is missing, from another format
/// version, or holds an `auto` pick past its time, which the shim refuses and
/// sends here. Anything else that changes an answer has removed the table already.
#[must_use]
pub fn table_stale(home: &Home, now_ms: u64) -> bool {
    let Ok(text) = std::fs::read_to_string(home.root().join("launch.env")) else {
        return true;
    };
    stale_text(&text, now_ms)
}

fn stale_text(text: &str, now_ms: u64) -> bool {
    if !text.contains(&format!("ZC_V={TABLE_VERSION}")) {
        return true;
    }
    let picked = text
        .lines()
        .find_map(|l| l.strip_prefix("ZC_AUTO_AT="))
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(0);
    picked > 0 && (now_ms / 1000).saturating_sub(picked) >= AUTO_PICK_SECONDS
}

#[cfg(test)]
mod tests {
    use super::*;

    const ROUTED: &str = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/goldens/launch/table-routed.env"
    ));
    const PLAIN: &str = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/goldens/launch/table-plain.env"
    ));

    fn routed() -> Table {
        Table {
            claude: "/Users/u/.local/bin/claude".into(),
            active: "work".into(),
            auto_pick: Some(("gramini".into(), 1_766_221_200_000)),
            pins: vec![
                ("/Users/u/work".into(), "auto".into()),
                ("/Users/u/work/deep/it's".into(), "gramini".into()),
            ],
            profiles: vec![
                TableProfile {
                    name: "work".into(),
                    dir: "/Users/u/.zclaude/profiles/work/home".into(),
                    settings: Some(
                        "/Users/u/.zclaude/profiles/work/session-settings-abc.json".into(),
                    ),
                },
                TableProfile {
                    name: "gramini".into(),
                    dir: "/Users/u/.zclaude/profiles/gramini/home".into(),
                    settings: None,
                },
            ],
            router: Some(RouterFacts {
                url: "http://127.0.0.1:34317".into(),
                port: "34317".into(),
                token: "zcr_exampletokenexampletoken".into(),
                pid: 4242,
            }),
            extra: [
                ("ZCLAUDE_NO_BANNER", "1"),
                ("BAD-NAME", "x"),
                ("QUOTED", "it's here"),
            ]
            .into_iter()
            .collect(),
        }
    }

    #[test]
    fn the_routed_table_is_nodes_byte_for_byte() {
        assert_eq!(shell_table(&routed()), ROUTED);
    }

    #[test]
    fn the_plain_table_is_nodes_byte_for_byte() {
        let table = Table {
            router: None,
            auto_pick: None,
            pins: vec![],
            extra: Pairs::default(),
            ..routed()
        };
        assert_eq!(shell_table(&table), PLAIN);
    }

    #[test]
    fn a_table_is_stale_when_missing_foreign_or_holding_an_old_auto_pick() {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::at(dir.path());
        assert!(table_stale(&home, 0), "missing");
        write_table(&home, &routed()).unwrap();
        let picked = 1_766_221_200_000;
        assert!(!table_stale(&home, picked + 10_000));
        assert!(
            table_stale(&home, picked + 300_000),
            "the pick is five minutes old"
        );
        assert!(stale_text("ZC_V=2\n", 0), "another format version");
        assert!(!stale_text(PLAIN, u64::MAX), "no pick, no expiry");
    }
}
