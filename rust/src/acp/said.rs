//! What a person puts into an editor's prompt, as blocks: their words, the files they point at,
//! what the editor holds of one, and images.

use std::path::Path;

use base64::Engine as _;
use serde_json::Value;

use super::wire::Fail;
use crate::native::tools::shown_path;
use crate::session::block::{Block, Ref};
use crate::session::ids::PileId;

/// `keep` takes an image into the session.
pub(super) fn blocks(
    content: &Value,
    cwd: &Path,
    keep: &dyn Fn(&[u8]) -> Result<PileId, Fail>,
) -> Result<Vec<Block>, Fail> {
    let text = |part: &Value, at: &str| {
        part.pointer(at)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned()
    };
    // The words first: a command is known by what the prompt begins with.
    let mut words = String::new();
    let mut rest = Vec::new();
    for part in content.as_array().into_iter().flatten() {
        match text(part, "/type").as_str() {
            "text" => words.push_str(&text(part, "/text")),
            "resource_link" => words.push_str(&pointer(&text(part, "/uri"), cwd)),
            "resource" => {
                let uri = text(part, "/resource/uri");
                words.push_str(&name_of(&uri, cwd));
                if let Some(held) = part.pointer("/resource/text").and_then(Value::as_str) {
                    rest.push(Block::Code {
                        text: held.to_owned(),
                        lang: None,
                        at: Some(Ref::File {
                            path: name_of(&uri, cwd),
                            line: None,
                        }),
                    });
                }
            }
            "image" => {
                let data = text(part, "/data");
                let bytes = base64::engine::general_purpose::STANDARD
                    .decode(data)
                    .map_err(|_| Fail::invalid("The image is not base64."))?;
                rest.push(Block::Image {
                    pile: keep(&bytes)?,
                    alt: "an image from the editor".to_owned(),
                });
            }
            other => {
                return Err(Fail::invalid(format!(
                    "cdeck takes text, files and images, and no {other}."
                )));
            }
        }
    }
    let mut blocks = Vec::new();
    if !words.trim().is_empty() {
        blocks.push(Block::text(words));
    }
    blocks.extend(rest);
    if blocks.is_empty() {
        return Err(Fail::invalid("The prompt is empty."));
    }
    Ok(blocks)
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
