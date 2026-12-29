//! `/add-dir`: another folder for this session to work in.

use std::path::PathBuf;

use super::At;
use crate::native::gate::act::real;
use crate::native::tools::resolve;
use crate::session::block::Block;
use crate::session::event::Body;
use crate::session::options::{Chosen, FOLDERS, folders_in};
use crate::session::reading::read;

/// The folder that is meant by what was typed.
pub fn named(at: &At, name: &str) -> Result<PathBuf, String> {
    if at.cx.journal.opened().image.is_some() {
        let why = "A session in a container sees the folder that it was started in, and no other.";
        return Err(why.to_owned());
    }
    let folder = real(&resolve(&at.cx.cwd, name));
    if folder.is_dir() {
        Ok(folder)
    } else {
        Err(format!("There is no folder {}.", folder.display()))
    }
}

pub fn add(at: &At, name: &str) -> Result<Vec<Block>, String> {
    let mut folders = read::<Chosen>(&at.events()?).folders;
    if name.is_empty() {
        return Ok(vec![Block::text(match folders_in(&folders) {
            Some(lines) => format!("Added so far:\n{}", lines.as_str().unwrap_or_default()),
            None => "Say which: /add-dir <folder>".to_owned(),
        })]);
    }
    let folder = named(at, name)?;
    let said = format!(
        "{} can be read and written here from the next request on, and the skills and roles in it can be used.",
        folder.display()
    );
    if !folders.contains(&folder) {
        folders.push(folder);
        let set = folders_in(&folders).map(|lines| (FOLDERS.to_owned(), lines));
        let values = set.into_iter().collect();
        let set = at.cx.journal.append(Body::Set { values });
        set.map_err(|error| error.to_string())?;
    }
    Ok(vec![Block::text(said)])
}
