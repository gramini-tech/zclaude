//! Which commands write build output, and which folders they name for it.

use super::line::Run;

/// The variables that name a build folder.
const VARIABLES: [(&str, &str); 3] = [
    ("CARGO_TARGET_DIR=", "cargo"),
    ("CARGO_BUILD_TARGET_DIR=", "cargo"),
    ("GOCACHE=", "gocache"),
];
/// The options that name one: the program, a word that must be there too, the option, the kind.
const OPTIONS: [(&str, &str, &str, &str); 6] = [
    ("cargo", "", "--target-dir", "cargo"),
    ("cmake", "", "-B", "cmake"),
    ("idf.py", "", "-B", "cmake"),
    ("west", "build", "-d", "cmake"),
    ("make", "", "O=", "kbuild"),
    ("xcodebuild", "", "-derivedDataPath", "xcode"),
];
/// Programs that write build output, with the words one of which follows; none: they always do.
const BUILDS: [(&str, &[&str]); 18] = [
    (
        "cargo",
        &["build", "check", "clippy", "run", "test", "nextest"],
    ),
    ("cmake", &["--build"]),
    ("ninja", &[]),
    ("make", &[]),
    ("bitbake", &[]),
    ("kas", &["build"]),
    ("go", &["build", "install", "test"]),
    ("docker", &["build", "buildx"]),
    ("podman", &["build", "buildx"]),
    ("buildah", &["build", "buildx"]),
    ("gradle", &[]),
    ("gradlew", &[]),
    ("flutter", &["build"]),
    ("xcodebuild", &[]),
    ("idf.py", &[]),
    ("west", &["build"]),
    ("pio", &["run"]),
    ("npm", &["build"]),
];

/// Whether a command writes build output.
pub(super) fn is_build(run: &Run) -> bool {
    let program = run.program();
    let args = run.args();
    let has = |word: &str| args.iter().any(|a| a == word);
    if matches!(program, "docker" | "podman") && has("compose") {
        return has("build");
    }
    // The word after npm is `run`, and the script's name after that.
    if program == "npm" && !has("run") {
        return false;
    }
    BUILDS.iter().any(|(name, verbs)| {
        *name == program && (verbs.is_empty() || verbs.iter().any(|verb| has(verb)))
    })
}

/// The build folders a command names, by kind.
pub(super) fn named(run: &Run) -> Vec<(&'static str, String)> {
    let mut all = by_variable(run);
    let args = run.args();
    for (program, also, option, kind) in OPTIONS {
        if run.program() != program || !(also.is_empty() || args.iter().any(|a| a == also)) {
            continue;
        }
        for (n, word) in args.iter().enumerate() {
            let value = if word == option {
                args.get(n + 1).map(String::as_str)
            } else {
                let joined = word.strip_prefix(option);
                joined.map(|v| v.strip_prefix('=').unwrap_or(v))
            };
            let value = value.filter(|v| !v.is_empty());
            all.extend(value.map(|v| (kind, v.to_owned())));
        }
    }
    all
}

fn by_variable(run: &Run) -> Vec<(&'static str, String)> {
    let words = run.text.split_whitespace();
    let words = words.map(|word| word.strip_prefix("$env:").unwrap_or(word));
    words
        .flat_map(|word| {
            VARIABLES
                .iter()
                .filter_map(|(name, kind)| Some((*kind, word.strip_prefix(name)?.to_owned())))
        })
        .collect()
}
