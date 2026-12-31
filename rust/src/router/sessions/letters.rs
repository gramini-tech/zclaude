//! The words of the main agents here to others, each a file until it is where it goes: a machine
//! that is asleep gets it when it is back, and a daemon that stops loses none.

use std::io;
use std::path::{Path, PathBuf};

use crate::model::paths::Home;
use crate::model::store::write_atomic;
use crate::session::fleet::Letter;

/// Only the person reads them.
const MODE: u32 = 0o600;

fn folder(home: &Home) -> PathBuf {
    home.fleet().join("letters")
}

/// One and the same words may go to several.
fn file(home: &Home, letter: &Letter) -> PathBuf {
    let plain = |c: char| if c.is_ascii_alphanumeric() { c } else { '-' };
    let name = format!("{}-{}", letter.id, letter.to.session);
    let name: String = name.chars().map(plain).collect();
    folder(home).join(format!("{name}.json"))
}

pub fn keep(home: &Home, letter: &Letter) -> io::Result<()> {
    write_atomic(&file(home, letter), &serde_json::to_vec(letter)?, MODE)
}

pub fn remove(home: &Home, letter: &Letter) -> io::Result<()> {
    match std::fs::remove_file(file(home, letter)) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

/// All that are still to go, the oldest first.
#[must_use]
pub fn all(home: &Home) -> Vec<Letter> {
    let Ok(files) = std::fs::read_dir(folder(home)) else {
        return Vec::new();
    };
    let written = |path: &Path| path.metadata().and_then(|m| m.modified()).ok();
    let mut files: Vec<PathBuf> = files.flatten().map(|file| file.path()).collect();
    files.retain(|path| path.extension().is_some_and(|kind| kind == "json"));
    files.sort_by_cached_key(|path| written(path));
    let read = |path: PathBuf| serde_json::from_slice(&std::fs::read(path).ok()?).ok();
    files.into_iter().filter_map(read).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::block::Block;
    use crate::session::fleet::{Address, Why};

    #[test]
    fn a_letter_stays_until_it_is_removed_and_the_same_one_is_kept_once() {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::at(dir.path());
        assert_eq!(all(&home), []);
        let letter = |id: &str, to: &str| Letter {
            id: id.into(),
            from: "a".into(),
            to: Address {
                machine: "m".into(),
                session: to.into(),
                name: format!("lab/{to}"),
            },
            why: Why::Word { reply: false },
            content: vec![Block::text("hi")],
        };
        let (one, other) = (letter("a#7", "b"), letter("a#7", "c"));
        for letter in [&one, &one, &other] {
            keep(&home, letter).unwrap();
        }
        assert_eq!(all(&home).len(), 2);
        remove(&home, &one).unwrap();
        remove(&home, &one).unwrap();
        assert_eq!(all(&home), [other]);
    }
}
