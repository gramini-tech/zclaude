//! Packs what the program carries as text (the console's files, the provider table), so that it takes
//! a third of the room (`crate::carried` reads it), and the editor extension as the package that an
//! editor installs.

#[path = "build/vsix.rs"]
mod vsix;

use std::path::{Path, PathBuf};
use std::{env, fs, io};

const CARRIED: [&str; 3] = ["app", "favicon.svg", "providers.json"];

fn main() -> io::Result<()> {
    let from = PathBuf::from("assets");
    let out = PathBuf::from(env::var_os("OUT_DIR").ok_or(io::ErrorKind::NotFound)?);
    let into = out.join("carried");
    for name in CARRIED {
        println!("cargo::rerun-if-changed=assets/{name}");
        pack(&from.join(name), &into.join(name))?;
    }
    println!("cargo::rerun-if-changed=../extension");
    println!("cargo::rerun-if-changed=build/vsix.rs");
    fs::write(
        out.join("cdeck.vsix"),
        vsix::pack(Path::new("../extension"))?,
    )
}

fn pack(from: &Path, into: &Path) -> io::Result<()> {
    if from.is_dir() {
        fs::create_dir_all(into)?;
        for entry in fs::read_dir(from)? {
            let name = entry?.file_name();
            pack(&from.join(&name), &into.join(&name))?;
        }
        return Ok(());
    }
    if let Some(folder) = into.parent() {
        fs::create_dir_all(folder)?;
    }
    let packed = miniz_oxide::deflate::compress_to_vec_zlib(&fs::read(from)?, 9);
    fs::write(into, packed)
}
