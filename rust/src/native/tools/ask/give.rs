//! Files for the person: each is kept with the session as it is now, so that it opens on every
//! device that is signed in to the deck, wherever the session works.

use std::path::Path;

use serde_json::{Value, json};

use super::super::{Cx, Done, resolve};
use crate::native::gate::act::Act;
use crate::session::block::{Block, Ref};
use crate::session::event::Body;
use crate::session::pile::keep_file;

fn paths(input: &Value) -> impl Iterator<Item = &str> {
    let all = input.get("give").and_then(Value::as_array);
    all.into_iter().flatten().filter_map(Value::as_str)
}

/// Each file is read, and all of them are sent.
pub(super) fn acts(input: &Value) -> Vec<Act> {
    let files: Vec<&str> = paths(input).collect();
    let sent = json!({ "files": files, "caption": input.get("tell") });
    let reads = files.iter().map(|path| Act::read(path));
    reads.chain([Act::harmless("SendUserFile", sent)]).collect()
}

fn kept(path: &str, cx: &Cx) -> Result<Block, String> {
    let at = resolve(&cx.cwd, path);
    let not_given = |why: String| format!("Nothing was given: {path} {why}.");
    if at.is_dir() {
        return Err(not_given(
            "is a folder. Name its files, or pack them into one".to_owned(),
        ));
    }
    let kept = keep_file(&cx.piles, &at);
    let (pile, len) = kept.map_err(|error| not_given(format!("is not read ({error})")))?;
    let path = at.to_string_lossy().into_owned();
    Ok(Block::File {
        file: Ref::File { path, line: None },
        pile,
        len,
    })
}

/// What is said of files that nobody said anything of.
fn names(input: &Value) -> String {
    let name = |path: &str| {
        let name = Path::new(path).file_name();
        name.map_or_else(|| path.to_owned(), |name| name.to_string_lossy().into())
    };
    paths(input).map(name).collect::<Vec<String>>().join(", ")
}

pub(super) fn given(input: &Value, cx: &Cx) -> Done {
    let files: Result<Vec<Block>, String> = paths(input).map(|path| kept(path, cx)).collect();
    let files = match files {
        Ok(files) if files.is_empty() => return Done::failed("`give` names no file."),
        Ok(files) => files,
        Err(why) => return Done::failed(why),
    };
    let said = input.get("tell").and_then(Value::as_str).map(str::trim);
    let said = said.filter(|said| !said.is_empty());
    let text = said.map_or_else(|| names(input), str::to_owned);
    match cx.journal.append(Body::Rang { text, files }) {
        Ok(_) => Done::ok(vec![Block::text(
            "Given, as it is now: they can open it on every device. Give it again after a change.",
        )]),
        Err(error) => Done::failed(error.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::super::super::{Tool as _, testkit};
    use super::super::Ask;
    use super::*;
    use crate::session::event::RunEnd;

    #[tokio::test]
    async fn a_file_is_given_as_it_is_now_and_a_folder_or_nothing_is_not() {
        let (_dir, cx) = testkit::cx();
        std::fs::write(cx.cwd.join("report.html"), "<h1>one</h1>").unwrap();
        let give = json!({ "give": ["report.html"], "tell": " The comparison. " });
        assert_eq!(Ask.run(&give, &cx).await.how, RunEnd::Ok);
        std::fs::write(cx.cwd.join("report.html"), "<h1>two</h1>").unwrap();
        assert_eq!(
            Ask.run(&json!({ "give": ["report.html"] }), &cx).await.how,
            RunEnd::Ok
        );
        let events = cx.journal.events().unwrap();
        let rang = events.iter().filter_map(|event| match &event.body {
            Body::Rang { text, files } => Some((text.as_str(), files.as_slice())),
            _ => None,
        });
        let rang: Vec<_> = rang.collect();
        let was = |files: &[Block]| match files {
            [
                Block::File {
                    pile,
                    len: 12,
                    file: Ref::File { path, .. },
                },
            ] => {
                assert!(Path::new(path).is_absolute());
                cx.piles.text(pile).unwrap()
            }
            other => panic!("{other:?}"),
        };
        let [(first, one), (second, two)] = rang.as_slice() else {
            panic!("{rang:?}");
        };
        assert_eq!(
            (*first, was(one).as_str()),
            ("The comparison.", "<h1>one</h1>")
        );
        assert_eq!(
            (*second, was(two).as_str()),
            ("report.html", "<h1>two</h1>")
        );
        for wrong in [json!([]), json!(["."]), json!(["report.html", "gone.html"])] {
            let done = Ask.run(&json!({ "give": wrong }), &cx).await;
            assert_ne!(done.how, RunEnd::Ok);
        }
        assert_eq!(cx.journal.events().unwrap().len(), events.len());
        // The gate reads it like any other file: a rule that hides one holds here too.
        let acts = Ask.acts(&give, &cx.cwd);
        assert_eq!(acts[0], Act::read("report.html"));
        assert_eq!((acts.len(), acts[1].tool.as_str()), (2, "SendUserFile"));
    }
}
