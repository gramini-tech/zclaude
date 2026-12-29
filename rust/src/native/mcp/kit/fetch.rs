//! Fetching a program: one file of a release, checked against its sum, unpacked, and put in its place
//! at once.

use std::path::{Path, PathBuf};

use futures_util::future::OptionFuture;
use sha2::{Digest as _, Sha256};

use super::{File, Program};
use crate::model::folder::Whole;
use crate::model::paths::hex;
use crate::model::pool;
use crate::native::fetched::{self, unpacked};

pub(super) const fn whole<'a>(dir: &'a Path, program: &'a Program) -> Whole<'a> {
    Whole {
        dir,
        version: program.version.as_str(),
        keeps: None,
    }
}

/// `bytes` as the file `file`, once they are what they should be, in a folder of its own.
fn written(file: &File, bytes: &[u8], dir: &Path) -> Result<PathBuf, String> {
    if hex(&Sha256::digest(bytes)) != file.sha256 {
        return Err(format!(
            "{} is not the file that it should be. Nothing was installed.",
            file.name
        ));
    }
    let at = dir.join(&file.name);
    let write = || {
        std::fs::create_dir_all(dir)?;
        std::fs::write(&at, bytes)?;
        crate::accounts::fsx::set_mode(&at, 0o755)
    };
    write().map_err(|error| format!("{}: {error}", at.display()))?;
    Ok(at)
}

/// Lay out what came as `bytes` in the folder `dir`.
async fn laid_out(file: &'static File, bytes: Vec<u8>, dir: &Path) -> Result<(), String> {
    let into = dir.to_owned();
    let at = pool::blocking(move || written(file, &bytes, &into)).await?;
    OptionFuture::from(file.run.as_ref().map(|_| unpacked(at)))
        .await
        .unwrap_or(Ok(()))
}

/// Have this version of a program in `dir`.
pub(super) async fn installed(
    program: &'static Program,
    file: &'static File,
    dir: &Path,
) -> Result<(), String> {
    let beside = dir.with_extension(format!("fetched-{}", std::process::id()));
    let bytes = fetched::bytes(&format!("{}/{}", program.from, file.name)).await?;
    let laid_out = laid_out(file, bytes, &beside).await;
    let dir = dir.to_owned();
    let put = move || {
        let done = laid_out.and_then(|()| {
            whole(&dir, program).put(|new| {
                let take = || {
                    std::fs::remove_dir(new)?;
                    std::fs::rename(&beside, new)
                };
                take().map_err(|error| format!("{}: {error}", new.display()))
            })
        });
        let _ = std::fs::remove_dir_all(&beside);
        done
    };
    pool::blocking(put).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_is_put_only_when_it_is_the_right_one() {
        let dir = tempfile::tempdir().unwrap();
        let file = |sum: String| File {
            name: "tool".into(),
            sha256: sum,
            run: None,
        };
        let right = file(hex(&Sha256::digest(b"it")));
        let refused = written(&right, b"other", dir.path()).unwrap_err();
        assert!(refused.contains("Nothing was installed"), "{refused}");
        assert!(!dir.path().join("tool").exists());
        written(&right, b"it", dir.path()).unwrap();
        assert_eq!(std::fs::read(dir.path().join("tool")).unwrap(), b"it");
    }
}
