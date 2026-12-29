//! What is said to an agent, in the blocks of its protocol.

use base64::Engine as _;
use serde_json::{Value, json};

use super::skills::Skills;
use crate::native::tools::look::kind_of;
use crate::session::block::Block;
use crate::session::pile::Piles;

/// The most of an image or a PDF that is sent to an agent.
const SENT_MAX: usize = 8 * 1024 * 1024;

/// What is said to the agent, as prompt blocks: images and PDFs where it takes them, everything else
/// as its words. `carry` goes before it: what a session that could not be gone on with was about.
pub(super) fn prompt(
    carry: Option<String>,
    content: &[Block],
    piles: &Piles,
    takes: Skills,
) -> Vec<Value> {
    let words = |text: String| json!({ "type": "text", "text": text });
    let one = |block: &Block| match block {
        Block::Image { pile, alt } => {
            let bytes = piles.read(pile, 0, SENT_MAX).unwrap_or_default();
            if bytes.is_empty() {
                return words(format!("[{alt} could not be read]"));
            }
            sent(&bytes, alt, takes)
                .unwrap_or_else(|| words(format!("[{alt}: you take no such file]")))
        }
        other => words(other.say()),
    };
    let carry = carry.map(words);
    carry.into_iter().chain(content.iter().map(one)).collect()
}

/// An image or a PDF as the protocol has it, for an agent that takes such.
fn sent(bytes: &[u8], name: &str, takes: Skills) -> Option<Value> {
    let (kind, media) = kind_of(bytes)?;
    let data = || base64::engine::general_purpose::STANDARD.encode(bytes);
    if kind == "image" {
        let image = || json!({ "type": "image", "mimeType": media, "data": data() });
        return takes.has(Skills::IMAGES).then(image);
    }
    let name: String = url::form_urlencoded::byte_serialize(name.as_bytes()).collect();
    let file = || {
        json!({ "type": "resource", "resource": {
            "uri": format!("attachment:///{name}"), "mimeType": media, "blob": data(),
        } })
    };
    takes.has(Skills::FILES).then(file)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_agent_gets_the_files_that_it_says_it_takes_and_words_for_the_others() {
        let dir = tempfile::tempdir().unwrap();
        let piles = Piles::of(dir.path());
        let file = |bytes: &[u8], alt: &str| Block::Image {
            pile: piles.keep(bytes).unwrap(),
            alt: alt.to_owned(),
        };
        let said = [
            Block::text("look"),
            file(b"%PDF-1.7", "my plan.pdf"),
            file(b"\xff\xd8\xff", "a.jpg"),
        ];
        let kinds = |takes: Skills| -> Vec<Value> {
            let all = prompt(None, &said, &piles, takes);
            all.into_iter().map(|block| block["type"].clone()).collect()
        };
        assert_eq!(kinds(Skills::default()), ["text", "text", "text"]);
        assert_eq!(kinds(Skills::IMAGES), ["text", "text", "image"]);
        assert_eq!(kinds(Skills::FILES), ["text", "resource", "text"]);
        let pdf = &prompt(None, &said, &piles, Skills::FILES)[1]["resource"];
        assert_eq!(pdf["uri"], "attachment:///my+plan.pdf");
        assert_eq!(pdf["mimeType"], "application/pdf");
    }
}
