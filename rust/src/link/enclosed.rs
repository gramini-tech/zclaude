//! Files that go along with a letter from one main agent to another. They lie with the session that
//! wrote it until it has arrived; the one that reads it finds each as a file of its own.

use std::io;
use std::path::{Path, PathBuf};

use super::Links;
use super::inbox::named;
use super::parcel::Packed;
use crate::model::paths::Home;
use crate::model::pool;
use crate::router::sessions::letters;
use crate::session::block::{Block, Ref};
use crate::session::fleet::{GIVEN, Letter};
use crate::session::ids::{OrderId, PileId, SessionId};
use crate::session::log;
use crate::session::pile::Piles;

/// What no file is called on some system.
const NEVER: [char; 9] = ['<', '>', ':', '"', '|', '?', '*', '/', '\\'];

fn lies_in(home: &Home, session: &SessionId, pile: &PileId) -> Option<PathBuf> {
    let dir = log::dir_of(home, session).ok()?;
    let path = Piles::of(&dir).path(pile)?;
    path.is_file().then_some(path)
}

/// Whether all that goes along with `letter` is still here.
fn is_whole(home: &Home, letter: &Letter) -> bool {
    let named = named(&letter.content);
    named
        .iter()
        .all(|pile| lies_in(home, &letter.from, pile).is_some())
}

/// The file that `path` names on whatever system, as the `n`th of those that came.
fn name_of(path: &str, n: usize) -> String {
    let name = path.rsplit(['/', '\\']).next().unwrap_or_default();
    let name = name.replace(NEVER, "-");
    match name.trim_matches(['.', ' ']) {
        "" => format!("file-{n}"),
        _ => name,
    }
}

/// Put each file of `content` beside the session as one that it may change; `content` with where
/// they are now.
fn laid_out(piles: &Piles, folder: &Path, content: Vec<Block>) -> io::Result<Vec<Block>> {
    let one = |(n, block): (usize, Block)| match block {
        Block::File {
            file: Ref::File { path, line },
            pile,
            len,
        } => {
            // Two may have one name.
            let folder = folder.join(n.to_string());
            let to = folder.join(name_of(&path, n));
            // It came before, and may have been worked on.
            if !to.exists() {
                std::fs::create_dir_all(&folder)?;
                let from = piles.path(&pile).ok_or(io::ErrorKind::NotFound)?;
                std::fs::copy(from, &to)?;
            }
            let path = to.to_string_lossy().into_owned();
            Ok(Block::File {
                file: Ref::File { path, line },
                pile,
                len,
            })
        }
        other => Ok(other),
    };
    content.into_iter().enumerate().map(one).collect()
}

impl Links {
    /// Where the file lies whose hash begins with `sum`, if a letter that is still here names it.
    pub(super) async fn posted(&self, sum: &str) -> Option<PathBuf> {
        let (home, sum) = (self.home.clone(), sum.to_owned());
        let find = move || {
            letters::all(&home).iter().find_map(|letter| {
                let named = named(&letter.content);
                let pile = named.iter().find(|pile| pile.sum() == Some(sum.as_str()))?;
                lies_in(&home, &letter.from, pile)
            })
        };
        pool::blocking(find).await
    }

    pub(super) async fn has_all(&self, letter: &Letter) -> bool {
        let (home, letter) = (self.home.clone(), letter.clone());
        pool::blocking(move || is_whole(&home, &letter)).await
    }

    /// Have the files of the letter `id`, which `machine` has, with the session `to`; the content
    /// with where each is here.
    pub(super) async fn takes_files(
        &self,
        machine: &str,
        (to, id): (&SessionId, &OrderId),
        content: Vec<Block>,
    ) -> Result<Vec<Block>, String> {
        let named = named(&content);
        // One that is not there is refused with its letter.
        let dir = log::dir_of(&self.home, to).ok().filter(|dir| dir.is_dir());
        let Some(dir) = dir.filter(|_| !named.is_empty()) else {
            return Ok(content);
        };
        let piles = Piles::of(&dir);
        let is_missing = |pile: &&PileId| lies_in(&self.home, to, pile).is_none();
        let missing: Vec<Packed> = named
            .iter()
            .filter(is_missing)
            .filter_map(Packed::pile)
            .collect();
        self.lays(machine, &missing, piles.folder()).await?;
        let laid = laid_beside(dir, &id.0, content).await;
        laid.map_err(|why| why.to_string())
    }
}

/// The files of `content`, which lie with the session in `dir`, each as one that it may change;
/// `content` with where they are now. `id`: the order that brings them.
pub(super) async fn laid_beside(
    dir: PathBuf,
    id: &str,
    content: Vec<Block>,
) -> io::Result<Vec<Block>> {
    let plain = |c: char| if c.is_ascii_alphanumeric() { c } else { '-' };
    let of: String = id.chars().map(plain).collect();
    let folder = dir.join(GIVEN).join(of);
    pool::blocking(move || laid_out(&Piles::of(&dir), &folder, content)).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_keeps_its_name_whatever_system_it_is_from_and_leads_nowhere_else() {
        for (path, name) in [
            ("/w/report.html", "report.html"),
            (r"C:\w\a b.txt", "a b.txt"),
            ("/w/10:30?.txt", "10-30-.txt"),
            ("/w/..", "file-3"),
            ("", "file-3"),
        ] {
            assert_eq!(name_of(path, 3), name, "{path}");
        }
    }

    #[test]
    fn what_came_is_a_file_of_its_own_and_a_second_delivery_leaves_it_as_it_is() {
        let dir = tempfile::tempdir().unwrap();
        let piles = Piles::of(dir.path());
        let pile = piles.keep(b"one").unwrap();
        let file = || Block::File {
            file: Ref::File {
                path: "/there/a.txt".into(),
                line: None,
            },
            pile: pile.clone(),
            len: 3,
        };
        let folder = dir.path().join(GIVEN);
        let lay = || laid_out(&piles, &folder, vec![Block::text("Two."), file(), file()]).unwrap();
        let laid = lay();
        let paths: Vec<String> = [1, 2]
            .map(|n| folder.join(n.to_string()).join("a.txt"))
            .map(|path| path.to_string_lossy().into_owned())
            .to_vec();
        assert!(laid[1].say().contains(&paths[0]) && laid[2].say().contains(&paths[1]));
        std::fs::write(&paths[0], "changed").unwrap();
        assert_eq!(lay(), laid);
        assert_eq!(std::fs::read(&paths[0]).unwrap(), b"changed");
        assert_eq!(piles.text(&pile).unwrap(), "one");
    }
}
