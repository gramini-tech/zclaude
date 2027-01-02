//! Commands that show a person how a machine does, for each system its own (`assets/looks.json`).

use std::sync::LazyLock;

use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Debug, Deserialize)]
struct All {
    looks: Vec<Look>,
}

#[derive(Debug, Deserialize)]
struct Look {
    id: String,
    name: String,
    icon: String,
    /// It says something only where there is a graphics processor.
    #[serde(default)]
    gpu: bool,
    macos: Option<String>,
    linux: Option<String>,
    windows: Option<String>,
}

static ALL: LazyLock<Vec<Look>> = LazyLock::new(|| {
    let all = serde_json::from_str::<All>(include_str!("../../../assets/looks.json"));
    all.map_or_else(|_| Vec::new(), |all| all.looks)
});

impl Look {
    fn on(&self, os: &str) -> Option<&String> {
        let command = match os {
            "macos" => &self.macos,
            "linux" => &self.linux,
            "windows" => &self.windows,
            _ => &None,
        };
        command.as_ref()
    }
}

/// Those of a machine with this system.
pub fn of(os: &str, has_gpu: bool) -> Value {
    let fitting = ALL.iter().filter(|look| has_gpu || !look.gpu);
    let said = fitting.filter_map(|look| {
        let command = look.on(os)?;
        Some(json!({ "id": look.id, "name": look.name, "icon": look.icon, "command": command }))
    });
    said.collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_they_ask_of_cdeck_is_its_own_and_not_passed_on_to_a_harness() {
        for os in ["macos", "linux", "windows"] {
            for command in ALL.iter().filter_map(|look| look.on(os)) {
                let argv: Vec<_> = command.split(' ').map(str::to_owned).collect();
                if let Some(("cdeck", rest)) =
                    argv.split_first().map(|(name, rest)| (&**name, rest))
                {
                    let parsed = crate::model::cli::parse(rest).unwrap();
                    assert_ne!(parsed.command, "launch", "{command}");
                }
            }
        }
    }

    #[test]
    fn every_system_has_its_own_and_one_without_a_card_is_not_sent_to_look_at_it() {
        let ids = |os: &str, has_gpu| {
            let all = of(os, has_gpu);
            let ids = all.as_array().into_iter().flatten();
            let ids = ids.filter_map(|look| look["id"].as_str().map(str::to_owned));
            ids.collect::<Vec<_>>()
        };
        let all = [
            "processors",
            "memory",
            "disk",
            "gpu",
            "services",
            "log",
            "doctor",
        ];
        assert_eq!(ids("linux", true), all);
        assert_eq!(ids("windows", true), all);
        let without = |all: &[&'static str]| -> Vec<&str> {
            all.iter().copied().filter(|id| *id != "gpu").collect()
        };
        assert_eq!(ids("macos", true), without(&all));
        assert_eq!(ids("linux", false), without(&all));
        assert_eq!(ids("plan9", true), Vec::<&str>::new());
    }
}
