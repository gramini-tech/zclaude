//! How the person wants a session to speak: in which language, in which style, and in words that they give one
//! session alone.

use std::path::PathBuf;
use std::sync::Arc;

use super::Places;
use super::front::Page;
use super::settings::{Settings, managed};
use crate::native::plugins::Plugin;

/// The styles that are there without a file.
const OURS: [(&str, &str); 4] = [
    (
        "proactive",
        "Begin at once and go on by yourself. Take the sensible choice and name it instead of asking, unless what follows cannot be taken back.",
    ),
    (
        "concise",
        "Say the result and what the user has to know or decide, in as few words as that takes. No introduction, no account of the steps.",
    ),
    (
        "explanatory",
        "Beside the work, explain why it is done this way: what in this code base speaks for it, and what the alternatives would cost. Two or three points at a time, where they arise.",
    ),
    (
        "learning",
        "The user wants to learn by doing. Where a piece of the work teaches something, such as a decision or a function of five to ten lines, prepare everything around it, mark the place with TODO(human), say what matters there, and wait for them to write it. Then go on with what they wrote.",
    ),
];

/// The text of the style that is named like this: the person's own file, the project's, one of a plugin's or one of ours.
fn style(name: &str, at: &Places, plugins: &[Arc<Plugin>]) -> Option<String> {
    let project = at.root.join(".claude");
    let own = [managed(), &at.config, &project].map(|folder| {
        (
            String::new(),
            super::markdown_in(&folder.join("output-styles")),
        )
    });
    let theirs = plugins
        .iter()
        .map(|plugin| (format!("{}:", plugin.name), plugin.styles()));
    let found = own
        .into_iter()
        .chain(theirs)
        .find_map(|(prefix, pages)| of_pages(pages, name.strip_prefix(&prefix)?));
    let ours = || {
        let ours = OURS
            .iter()
            .find(|(ours, _)| ours.eq_ignore_ascii_case(name));
        ours.map(|(_, text)| (*text).to_owned())
    };
    found.or_else(ours)
}

fn of_pages(pages: Vec<PathBuf>, name: &str) -> Option<String> {
    pages.into_iter().find_map(|path| {
        let page = Page::of(&std::fs::read_to_string(&path).ok()?);
        let stem = path.file_stem()?.to_string_lossy();
        let is_it = page.text("name").as_deref() == Some(name) || stem == name;
        is_it.then(|| page.body.trim().to_owned())
    })
}

/// All of it as the session is told.
pub(super) fn manner(at: &Places, plugins: &[Arc<Plugin>], settings: &Settings) -> String {
    let word = |key: &str| {
        settings
            .get(key)
            .and_then(|word| word.as_str())
            .map(str::trim)
    };
    let said = |title: &str, text: String| format!("\n# {title}\n\n{text}\n");
    let language = word("/language").filter(|word| !word.is_empty());
    let language = language.map(|name| {
        said(
            "Language",
            format!(
                "Write to the user in {name}; code and its comments stay as the project has them."
            ),
        )
    });
    let style = word("/outputStyle").and_then(|name| style(name, at, plugins));
    let own = settings
        .persons("/appendSystemPrompt")
        .and_then(|word| word.as_str());
    let own = own.map(|text| said("For this session", text.trim().to_owned()));
    let style = style.map(|text| said("How to answer", text));
    [language, style, own].into_iter().flatten().collect()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::super::testkit::scratch;
    use super::*;

    #[test]
    fn a_session_speaks_as_it_was_asked_to() {
        let mut at = scratch("");
        let told = |at: &Places| manner(at, &[], &Settings::read(at).unwrap());
        assert_eq!(told(&at.places), "");
        at.config(
            "settings.json",
            r#"{"outputStyle": "Explanatory", "language": "Dutch"}"#,
        );
        let said = told(&at.places);
        assert!(
            said.contains("in Dutch") && said.contains(OURS[2].1),
            "{said}"
        );
        // A file of that name takes the place of ours, and what is given to the session counts most.
        at.config(
            "output-styles/calm.md",
            "---\nname: Explanatory\ndescription: d\n---\nBe calm.\n",
        );
        at.places.given = Some(json!({"language": "Welsh", "appendSystemPrompt": "Hurry."}));
        let said = told(&at.places);
        assert!(
            said.contains("in Welsh") && said.contains("Be calm."),
            "{said}"
        );
        assert!(said.ends_with("# For this session\n\nHurry.\n"), "{said}");
    }
}
