//! Layered configuration (Node's settings.js): `./.zclaude/env` over
//! `~/.zclaude/settings` over the built-in defaults. Both are dotenv files that
//! never hold secrets. The permission mode is read from the user's file only
//! (core's `settings`), never a project's.

use std::path::Path;

use crate::model::env::Env;
use crate::model::paths::Home;

use crate::model::pairs::Pairs;

/// The keys zclaude manages itself; everything else is passed to Claude Code.
const MANAGED: [&str; 5] = [
    "ZCLAUDE_MODEL",
    "ZCLAUDE_SUBAGENT_MODEL",
    "ZCLAUDE_FAST_MODEL",
    "ZCLAUDE_PROFILE",
    "ZCLAUDE_PERMISSION_MODE",
];

/// The Z.ai default models (config.js `DEFAULT_MODELS`), used when nothing names one.
const DEFAULT_MODELS: [&str; 3] = ["glm-5.4", "glm-5.3-flash", "glm-5.3-flash"];

#[derive(Debug, Clone, Default)]
pub struct SettingsFile {
    pub values: Pairs,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Default)]
pub struct Layered {
    pub project: SettingsFile,
    pub user: SettingsFile,
}

/// The three model slots of a Z.ai session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Models {
    pub primary: String,
    pub subagent: String,
    pub fast: String,
}

/// Models named on the command line.
#[derive(Debug, Clone, Default)]
pub struct ModelFlags {
    pub primary: Option<String>,
    pub subagent: Option<String>,
    pub fast: Option<String>,
}

#[must_use]
pub fn load(cwd: &Path, home: &Home) -> Layered {
    Layered {
        project: read_file(&cwd.join(".zclaude").join("env")),
        user: read_file(&home.root().join("settings")),
    }
}

fn read_file(path: &Path) -> SettingsFile {
    match std::fs::read_to_string(path) {
        Ok(text) => {
            let (values, warnings) =
                crate::model::settings::parse_dotenv(&text, &path.display().to_string());
            SettingsFile { values, warnings }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => SettingsFile::default(),
        Err(error) => SettingsFile {
            values: Pairs::default(),
            warnings: vec![format!("{}: {error}", path.display())],
        },
    }
}

/// Non-managed `KEY=value` lines, the user file first so the project file wins.
#[must_use]
pub fn extra_env(layered: &Layered) -> Pairs {
    let mut merged = Pairs::default();
    for file in [&layered.user, &layered.project] {
        for (key, value) in file.values.iter() {
            if key != "ZCLAUDE_ZAI" && !MANAGED.contains(&key) {
                merged.set(key, value);
            }
        }
    }
    merged
}

fn first_set<'a>(
    candidates: impl IntoIterator<Item = (&'static str, Option<&'a str>)>,
) -> Option<(&'static str, &'a str)> {
    candidates.into_iter().find_map(|(source, value)| {
        value
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .map(|v| (source, v))
    })
}

/// The profile a configuration names, and where it came from (`resolveProfileDefault`).
#[must_use]
pub fn profile_default(env: &Env, layered: &Layered) -> Option<(&'static str, String)> {
    first_set([
        ("env", env.get("ZCLAUDE_PROFILE")),
        ("project", layered.project.values.get("ZCLAUDE_PROFILE")),
        ("user", layered.user.values.get("ZCLAUDE_PROFILE")),
    ])
    .map(|(source, value)| (source, value.to_owned()))
}

/// The three model slots: flags, then the environment, the project file, the
/// user file and the defaults (`resolveModels`).
#[must_use]
pub fn resolve_models(flags: &ModelFlags, env: &Env, layered: &Layered) -> Models {
    let slot = |flag: &Option<String>, key: &str, default: &str| {
        first_set([
            ("flag", flag.as_deref()),
            ("env", env.get(key)),
            ("project", layered.project.values.get(key)),
            ("user", layered.user.values.get(key)),
        ])
        .map_or(default, |(_, value)| value)
        .to_owned()
    };
    Models {
        primary: slot(&flags.primary, "ZCLAUDE_MODEL", DEFAULT_MODELS[0]),
        subagent: slot(&flags.subagent, "ZCLAUDE_SUBAGENT_MODEL", DEFAULT_MODELS[1]),
        fast: slot(&flags.fast, "ZCLAUDE_FAST_MODEL", DEFAULT_MODELS[2]),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_quotes_comments_and_reports_bad_lines() {
        let text = "# c\nexport A=1 # note\nB=\"x y\\n\\\"z\"\nC='raw # kept'\n1BAD=2\nNOEQ\nD=\"open\nE=\"a\" tail\nF=ok#notcomment\n";
        let (values, warnings) = crate::model::settings::parse_dotenv(text, "f");
        assert_eq!(values.get("A"), Some("1"));
        assert_eq!(values.get("B"), Some("x y\n\"z"));
        assert_eq!(values.get("C"), Some("raw # kept"));
        assert_eq!(values.get("F"), Some("ok#notcomment"));
        assert_eq!(values.get("D"), None);
        assert_eq!(values.get("E"), None);
        assert_eq!(
            warnings,
            [
                "f:5: invalid variable name \"1BAD\"",
                "f:6: expected KEY=value, ignoring \"NOEQ\"",
                "f:7: unterminated quote for D",
                "f:8: unterminated quote for E",
            ]
        );
    }

    #[test]
    fn project_values_win_and_managed_keys_stay_out_of_the_passthrough() {
        let layered = Layered {
            user: SettingsFile {
                values: [("X", "user"), ("ZCLAUDE_MODEL", "m"), ("Y", "u")]
                    .into_iter()
                    .collect(),
                ..SettingsFile::default()
            },
            project: SettingsFile {
                values: [("X", "project")].into_iter().collect(),
                ..SettingsFile::default()
            },
        };
        let extra: Vec<_> = extra_env(&layered)
            .iter()
            .map(|(k, v)| (k.to_owned(), v.to_owned()))
            .collect();
        assert_eq!(
            extra,
            [("X".into(), "project".into()), ("Y".into(), "u".into())]
        );
    }

    #[test]
    fn models_come_from_flag_then_env_then_files_then_defaults() {
        let layered = Layered {
            project: SettingsFile {
                values: [("ZCLAUDE_SUBAGENT_MODEL", "from-project")]
                    .into_iter()
                    .collect(),
                ..SettingsFile::default()
            },
            ..Layered::default()
        };
        let env = Env::from_pairs([("ZCLAUDE_MODEL", "from-env"), ("ZCLAUDE_FAST_MODEL", "  ")]);
        let flags = ModelFlags {
            primary: Some("from-flag".into()),
            ..ModelFlags::default()
        };
        let models = resolve_models(&flags, &env, &layered);
        assert_eq!(models.primary, "from-flag");
        assert_eq!(models.subagent, "from-project");
        assert_eq!(models.fast, DEFAULT_MODELS[2], "a blank value is unset");
        let env_only = resolve_models(&ModelFlags::default(), &env, &Layered::default());
        assert_eq!(env_only.primary, "from-env");
    }

    #[test]
    fn the_profile_default_names_its_source() {
        let env = Env::from_pairs([("ZCLAUDE_PROFILE", "work")]);
        assert_eq!(
            profile_default(&env, &Layered::default()),
            Some(("env", "work".into()))
        );
        assert_eq!(profile_default(&Env::default(), &Layered::default()), None);
    }
}
