//! What a person puts into an editor's prompt, as blocks: their words, the files they point at,
//! what the editor holds of one, and images.

use std::path::Path;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use serde_json::Value;

use super::wire::Fail;
use crate::native::tools::shown_path;
use crate::session::block::{Block, Ref};
use crate::session::ids::PileId;

/// Takes an image or a PDF into the session.
type Keep<'a> = &'a dyn Fn(&[u8]) -> Result<PileId, Fail>;

/// A prompt's blocks. The words come first: a command is known by what the prompt begins with.
pub(super) fn blocks(content: &Value, cwd: &Path, keep: Keep<'_>) -> Result<Vec<Block>, Fail> {
    let mut words = String::new();
    let mut rest = Vec::new();
    for part in content.as_array().into_iter().flatten() {
        let (said, block) = part_of(part, cwd, keep)?;
        words.push_str(&said);
        rest.extend(block);
    }
    let words = (!words.trim().is_empty()).then(|| Block::text(words));
    let blocks: Vec<Block> = words.into_iter().chain(rest).collect();
    let is_empty = || Fail::invalid("The prompt is empty.");
    (!blocks.is_empty()).then_some(blocks).ok_or_else(is_empty)
}

/// The words of one part, and what goes with them.
fn part_of(part: &Value, cwd: &Path, keep: Keep<'_>) -> Result<(String, Option<Block>), Fail> {
    let text = |at: &str| part.pointer(at).and_then(Value::as_str).unwrap_or_default();
    match text("/type") {
        "text" => Ok((text("/text").to_owned(), None)),
        "resource_link" => Ok((pointer(text("/uri"), cwd), None)),
        "resource" => {
            let name = name_of(text("/resource/uri"), cwd);
            let held = part
                .get("resource")
                .and_then(|held| held_of(held, &name, keep));
            Ok((name, held))
        }
        "image" => {
            let bytes = STANDARD.decode(text("/data"));
            let bytes = bytes.map_err(|_| Fail::invalid("The image is not base64."))?;
            let alt = "an image from the editor".to_owned();
            let image = keep(&bytes).map(|pile| Block::Image { pile, alt });
            image.map(|image| (String::new(), Some(image)))
        }
        other => Err(Fail::invalid(format!(
            "cdeck takes text, files and images, and no {other}."
        ))),
    }
}

/// What an editor holds of a file: its text, or an image or a PDF. Of another file there is only
/// its name.
fn held_of(held: &Value, name: &str, keep: Keep<'_>) -> Option<Block> {
    let at = |key: &str| held.get(key).and_then(Value::as_str);
    let Some(text) = at("text") else {
        let bytes = STANDARD.decode(at("blob")?).ok()?;
        let alt = name.to_owned();
        return keep(&bytes).ok().map(|pile| Block::Image { pile, alt });
    };
    let path = name.to_owned();
    Some(Block::Code {
        text: text.to_owned(),
        lang: None,
        at: Some(Ref::File { path, line: None }),
    })
}

/// A file as a prompt points at one, which brings its text along; anything else by its address.
fn pointer(uri: &str, cwd: &Path) -> String {
    match file_of(uri) {
        Some((path, lines)) => {
            let name = shown_path(cwd, &path);
            // A name with a space in it would end there.
            let at = if name.contains(char::is_whitespace) {
                format!("`{name}`")
            } else {
                format!("@{name}")
            };
            match lines {
                Some(lines) => format!("{at} (lines {lines})"),
                None => at,
            }
        }
        None => uri.to_owned(),
    }
}

fn name_of(uri: &str, cwd: &Path) -> String {
    match file_of(uri) {
        Some((path, Some(lines))) => format!("{}:{lines}", shown_path(cwd, &path)),
        Some((path, None)) => shown_path(cwd, &path),
        None => uri.to_owned(),
    }
}

/// The file of a `file:` address, and the lines it names (`#L10:20`, `#L10-L20`).
fn file_of(uri: &str) -> Option<(std::path::PathBuf, Option<String>)> {
    let url = url::Url::parse(uri).ok().filter(|u| u.scheme() == "file")?;
    let lines = url
        .fragment()
        .and_then(|f| f.strip_prefix('L'))
        .map(|f| f.replace(':', "-").replace("-L", "-"));
    Some((url.to_file_path().ok()?, lines))
}
