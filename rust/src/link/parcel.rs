//! Files that go along with work for a new session: read where they are, each known by its hash, and
//! laid into its folder before it begins.

use std::collections::{BTreeMap, HashMap};
use std::fs::File;
use std::io::{self, Read as _};
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::{Mutex, PoisonError};

use futures_util::stream::{self, Stream};
use ignore::WalkBuilder;
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use tonic::Status;

use super::Links;
use super::share::{PIECE, parts};
use crate::model::paths::hex;
use crate::model::pool;
use crate::model::spelling::real;
use crate::native::fence::LOGIN;
use crate::session::ids::{PileId, SessionId};
use crate::wire::made::Chunk;

mod laying;

pub(super) type Pieces = Pin<Box<dyn Stream<Item = Result<Chunk, Status>> + Send>>;

/// A file on its way.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Packed {
    /// From the folder, with `/` between the names.
    path: String,
    /// Of what is in it: the whole hash, or its first half.
    sha: String,
    pub len: u64,
    /// It is a program.
    runs: bool,
}

impl Packed {
    /// Something of the chat, which is named after what is in it.
    pub fn pile(pile: &PileId) -> Option<Self> {
        Some(Self {
            path: pile.0.clone(),
            sha: pile.sum()?.to_owned(),
            len: 0,
            runs: false,
        })
    }
}

/// What lies ready here for the machines of new sessions, until each has begun.
#[derive(Default)]
pub(super) struct Ready(Mutex<HashMap<SessionId, HashMap<String, PathBuf>>>);

impl Ready {
    fn all(&self) -> std::sync::MutexGuard<'_, HashMap<SessionId, HashMap<String, PathBuf>>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn path(&self, sha: &str) -> Option<PathBuf> {
        let all = self.all();
        all.values().find_map(|files| files.get(sha).cloned())
    }
}

/// The files for one session. They lie ready for as long as this is held.
pub(super) struct Parcel<'a> {
    pub files: Vec<Packed>,
    of: SessionId,
    ready: &'a Ready,
}

impl Drop for Parcel<'_> {
    fn drop(&mut self) {
        self.ready.all().remove(&self.of);
    }
}

/// A hash that is written into.
#[derive(Default)]
struct Sum(Sha256);

impl Sum {
    fn hex(self) -> String {
        hex(&self.0.finalize())
    }
}

impl io::Write for Sum {
    fn write(&mut self, piece: &[u8]) -> io::Result<usize> {
        self.0.update(piece);
        Ok(piece.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// The hash of what is in `file`, and how long it is.
fn sum(file: &Path) -> io::Result<(String, u64)> {
    let mut sum = Sum::default();
    let len = io::copy(&mut File::open(file)?, &mut sum)?;
    Ok((sum.hex(), len))
}

#[cfg(unix)]
fn is_program(file: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt as _;
    std::fs::metadata(file).is_ok_and(|meta| meta.permissions().mode() & 0o111 != 0)
}

#[cfg(not(unix))]
const fn is_program(_: &Path) -> bool {
    false
}

/// The files that `named` stands for in `folder`: a folder's are those that its own `.gitignore`
/// does not leave out. `shut`: cdeck's folder, of which nothing goes anywhere.
fn below(folder: &Path, shut: &Path, named: &str) -> Result<Vec<PathBuf>, String> {
    let at =
        real(folder.join(named)).map_err(|_| format!("There is no {named} in your folder."))?;
    if !at.starts_with(folder) || at.starts_with(shut) {
        return Err(format!(
            "{named} is not in your folder: copy it there first."
        ));
    }
    let mut walk = WalkBuilder::new(&at);
    walk.hidden(false)
        .parents(false)
        .require_git(false)
        .filter_entry(|entry| entry.file_name() != ".git" && entry.file_name() != LOGIN);
    let is_file = |entry: &ignore::DirEntry| entry.file_type().is_some_and(|kind| kind.is_file());
    let found = walk.build().filter_map(Result::ok).filter(is_file);
    let found = found.map(ignore::DirEntry::into_path);
    Ok(found.filter(|file| !file.starts_with(shut)).collect())
}

/// `file` of `folder` as it goes on its way.
pub(super) fn packed(folder: &Path, file: &Path) -> io::Result<Packed> {
    let (sha, len) = sum(file)?;
    let names = file.strip_prefix(folder).unwrap_or(file).components();
    let names: Vec<_> = names
        .map(|name| name.as_os_str().to_string_lossy())
        .collect();
    Ok(Packed {
        path: names.join("/"),
        sha,
        len,
        runs: is_program(file),
    })
}

/// Everything that `named` stands for, each file once, with where it is.
fn pack(folder: &Path, shut: &Path, named: &[String]) -> Result<Vec<(Packed, PathBuf)>, String> {
    let folder = real(folder).map_err(|why| format!("{}: {why}", folder.display()))?;
    let shut = real(shut).unwrap_or_else(|_| shut.to_owned());
    let mut all = BTreeMap::new();
    for name in named {
        for file in below(&folder, &shut, name)? {
            let one = packed(&folder, &file);
            let one = one.map_err(|why| format!("{}: {why}", file.display()))?;
            all.insert(one.path.clone(), (one, file));
        }
    }
    Ok(all.into_values().collect())
}

/// What is in `file`, piece by piece, for as long as somebody takes them.
fn read_out(file: File) -> impl Stream<Item = Result<Chunk, Status>> {
    stream::unfold(Some(file), |file| async {
        let file = file?;
        let (read, file) = pool::blocking(move || {
            let mut piece = Vec::with_capacity(PIECE);
            let read = (&file).take(PIECE as u64).read_to_end(&mut piece);
            (read.map(|_| piece), file)
        })
        .await;
        match read {
            Ok(piece) if piece.is_empty() => None,
            Ok(piece) => {
                let (bytes, head) = (piece.into(), None);
                Some((Ok(Chunk { bytes, head }), Some(file)))
            }
            Err(why) => Some((Err(Status::internal(why.to_string())), None)),
        }
    })
}

impl Links {
    /// Get `named`, files and folders in `folder`, ready for the machine that the session `of` goes to.
    pub(super) async fn makes_ready(
        &self,
        of: &SessionId,
        folder: &Path,
        named: &[String],
    ) -> Result<Parcel<'_>, String> {
        let (folder, named) = (folder.to_owned(), named.to_vec());
        let shut = self.home.root().to_owned();
        let all = pool::blocking(move || pack(&folder, &shut, &named)).await?;
        Ok(self.offers(of, all))
    }

    /// Have the files `all`, each of which lies somewhere here, ready for the session `of`.
    pub(super) fn offers(&self, of: &SessionId, all: Vec<(Packed, PathBuf)>) -> Parcel<'_> {
        let paths = all
            .iter()
            .map(|(one, file)| (one.sha.clone(), file.clone()));
        self.ready.all().insert(of.clone(), paths.collect());
        Parcel {
            files: all.into_iter().map(|(one, _)| one).collect(),
            of: of.clone(),
            ready: &self.ready,
        }
    }

    /// What this machine has with the hash `sha`, for one that asks.
    pub(super) async fn gives(&self, sha: &[u8]) -> Result<Pieces, Status> {
        let sha_hex = hex(sha);
        let path = self.ready.path(&sha_hex).or_else(|| self.file_of(&sha_hex));
        let path = match path {
            Some(path) => Some(path),
            None => self.posted(&sha_hex).await,
        };
        if let Some(path) = path {
            let file = pool::blocking(move || File::open(path)).await;
            let file = file.map_err(|why| Status::not_found(why.to_string()))?;
            return Ok(Box::pin(read_out(file)));
        }
        let content = self.content(sha).await?;
        Ok(Box::pin(stream::iter(parts(&content).into_iter().map(Ok))))
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    fn names(all: &[(Packed, PathBuf)]) -> Vec<&str> {
        all.iter().map(|(one, _)| one.path.as_str()).collect()
    }

    #[test]
    fn what_is_named_goes_along_and_nothing_from_outside_or_left_out_by_the_folder() {
        let dir = tempfile::tempdir().unwrap();
        let base = real(dir.path()).unwrap();
        let (mine, shut) = (base.join("mine"), base.join("mine/deck"));
        for (name, text) in [
            ("mine/count.sh", "a"),
            ("mine/data/a.txt", "bb"),
            ("mine/data/tmp/b.txt", "c"),
            ("mine/data/.gitignore", "tmp/\n"),
            ("mine/data/.credentials.json", "secret"),
            ("mine/deck/token", "secret"),
            ("other", "secret"),
        ] {
            let file = base.join(name);
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(file, text).unwrap();
        }
        let pack = |named: &[&str]| {
            let named: Vec<String> = named.iter().map(ToString::to_string).collect();
            pack(&mine, &shut, &named)
        };
        let some = pack(&["count.sh", "data", "data/a.txt"]).unwrap();
        assert_eq!(names(&some), ["count.sh", "data/.gitignore", "data/a.txt"]);
        assert_eq!(some[2].0.len, 2);
        assert_eq!(names(&pack(&["."]).unwrap()), names(&some), "of all of it");
        for refused in ["../other", "deck/token", "deck", "absent"] {
            assert!(pack(&[refused]).is_err(), "{refused}");
        }
    }
}
