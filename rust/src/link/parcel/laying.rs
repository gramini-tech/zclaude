//! The other end: the files of a parcel laid into a folder, each under its name once all of it is there.

use std::fs::{self, File};
use std::io::{self, Write as _};
use std::path::{Component, Path, PathBuf};

use futures_util::stream::{self, StreamExt as _, TryStreamExt as _};
use tonic::Status;

use super::{Packed, Pieces, Sum};
use crate::link::Links;
use crate::link::contents::{READERS, bytes_of};
use crate::model::pool;
use crate::session::ids::ItemId;
use crate::wire::made::Hash;
use crate::wire::made::fleet_client::FleetClient;

#[cfg(unix)]
fn make_program(file: &Path) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt as _;
    fs::set_permissions(file, fs::Permissions::from_mode(0o755))
}

#[cfg(not(unix))]
#[expect(clippy::unnecessary_wraps, reason = "on other systems it can fail")]
const fn make_program(_: &Path) -> io::Result<()> {
    Ok(())
}

/// Where the file `path` of a parcel goes in `folder`; `None`: it leads out of it.
fn place(folder: &Path, path: &str) -> Option<PathBuf> {
    let path = Path::new(path);
    let is_name = |part: Component<'_>| matches!(part, Component::Normal(_));
    let is_below = path.components().count() > 0 && path.components().all(is_name);
    is_below.then(|| folder.join(path))
}

/// A file that is being laid down. It gets its name once all of it is there.
struct Laying {
    file: File,
    sum: Sum,
    beside: PathBuf,
    to: PathBuf,
}

impl Laying {
    fn begin(to: PathBuf) -> io::Result<Self> {
        fs::create_dir_all(to.parent().unwrap_or(&to))?;
        let mut beside = to.clone().into_os_string();
        // Somebody else may be laying the same one.
        beside.push(format!(".{}.part", ItemId::fresh()));
        let beside = PathBuf::from(beside);
        Ok(Self {
            file: File::create(&beside)?,
            sum: Sum::default(),
            beside,
            to,
        })
    }

    fn add(mut self, piece: &[u8]) -> io::Result<Self> {
        self.sum.write_all(piece)?;
        self.file.write_all(piece)?;
        Ok(self)
    }

    fn end(self, one: &Packed) -> io::Result<()> {
        drop(self.file);
        if one.sha.is_empty() || !self.sum.hex().starts_with(&one.sha) {
            fs::remove_file(&self.beside)?;
            return Err(io::Error::other("it changed on the way"));
        }
        if one.runs {
            make_program(&self.beside)?;
        }
        fs::rename(&self.beside, &self.to)
    }
}

impl Links {
    async fn given_by(&self, machine: &str, sha: &str) -> Result<Pieces, Status> {
        let sha256 = bytes_of(sha).ok_or_else(|| Status::invalid_argument("that is no hash"))?;
        if self.me().as_deref() == Some(machine) {
            return self.gives(&sha256).await;
        }
        let over = self.line_to(machine).and_then(|line| line.over());
        let over = over.ok_or_else(|| Status::unavailable("its line broke"))?;
        let sha256 = sha256.into();
        let given = FleetClient::new(over).file(Hash { sha256 }).await?;
        Ok(Box::pin(given.into_inner()))
    }

    async fn lays_one(&self, from: &str, one: Packed, folder: &Path) -> Result<(), String> {
        let said = |why: io::Error| why.to_string();
        let to = place(folder, &one.path).ok_or("it leads out of the folder")?;
        let given = self.given_by(from, &one.sha).await;
        let mut given = given.map_err(|why| why.message().to_owned())?;
        let mut laying = pool::blocking(move || Laying::begin(to))
            .await
            .map_err(said)?;
        while let Some(piece) = given.next().await {
            let piece = piece.map_err(|why| why.message().to_owned())?;
            laying = pool::blocking(move || laying.add(&piece.bytes))
                .await
                .map_err(said)?;
        }
        pool::blocking(move || laying.end(&one)).await.map_err(said)
    }

    /// Lay `files`, which `from` has ready, into `folder`.
    pub(in crate::link) async fn lays(
        &self,
        from: &str,
        files: &[Packed],
        folder: &Path,
    ) -> Result<(), String> {
        let each = stream::iter(files.iter().cloned().map(Ok));
        each.try_for_each_concurrent(READERS, |one| async move {
            let path = one.path.clone();
            let laid = self.lays_one(from, one, folder).await;
            laid.map_err(|why| format!("{path} did not arrive: {why}"))
        })
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::super::packed;
    use super::*;

    #[test]
    fn a_path_that_leads_out_of_the_folder_is_no_place_in_it() {
        let folder = Path::new("in");
        assert_eq!(place(folder, "a/b"), Some(folder.join("a").join("b")));
        for path in ["", "../a", "a/../../b", "/a"] {
            assert_eq!(place(folder, path), None, "{path}");
        }
    }

    #[test]
    fn a_file_has_its_name_once_all_of_it_is_there_and_is_what_was_packed() {
        let dir = tempfile::tempdir().unwrap();
        let from = dir.path().join("a");
        fs::write(&from, "abc").unwrap();
        let one = packed(dir.path(), &from).unwrap();
        let to = dir.path().join("into/a");
        let laid = |text: &[u8]| {
            let laying = Laying::begin(to.clone())?.add(text)?;
            assert!(!to.exists());
            laying.end(&one)
        };
        assert!(laid(b"abd").is_err());
        assert!(!to.exists() && fs::read_dir(to.parent().unwrap()).unwrap().next().is_none());
        laid(b"abc").unwrap();
        assert_eq!(fs::read(&to).unwrap(), b"abc");
    }
}
