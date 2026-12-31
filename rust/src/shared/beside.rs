//! A version of a file that lost against another one lies beside it, for a person to look at:
//! `plan.conflict-laptop-20261231093000.md`. It stays on this machine.

use std::io;
use std::path::Path;

use serde::{Deserialize, Serialize};

use super::place::Place;
use super::which::BESIDE;
use crate::fleet::bring::tag;
use crate::model::store::write_atomic;
use crate::model::time::iso;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Beside {
    /// The shared file.
    pub name: String,
    /// Where the other version is, below the folder of Claude Code.
    pub file: String,
    /// The machine whose version that is.
    pub of: String,
    pub at_ms: i64,
}

fn called(file: &Path, of: &str, at_ms: i64) -> String {
    let stem = file.file_stem().unwrap_or_default().to_string_lossy();
    let ending = file.extension().unwrap_or_else(|| "md".as_ref());
    let ending = ending.to_string_lossy();
    let at = iso(at_ms);
    let at: String = at.chars().filter(char::is_ascii_digit).take(14).collect();
    format!("{stem}{BESIDE}{}-{at}.{ending}", tag(of))
}

/// Lay `content`, the version that the machine called `of` has of `name`, beside the file.
///
/// # Errors
///
/// It could not be written, so nothing may take the place of what is there.
pub fn lay(place: &Place, name: &str, content: &[u8], of: &str, at_ms: i64) -> io::Result<Beside> {
    let file = place.file(name).unwrap_or_default();
    let to = file.with_file_name(called(&file, of, at_ms));
    write_atomic(&to, &place.home.bytes_here(content), 0o644)?;
    let below = to.strip_prefix(&place.root).unwrap_or(&to);
    Ok(Beside {
        name: name.to_owned(),
        file: below.to_string_lossy().into_owned(),
        of: of.to_owned(),
        at_ms,
    })
}
