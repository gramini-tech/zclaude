//! Packs what the program carries as text (the console's files, the provider table), so that it takes
//! a third of the room. `crate::carried` reads it.

use std::path::{Path, PathBuf};
use std::{env, fs, io};

const CARRIED: [&str; 3] = ["app", "favicon.svg", "providers.json"];

fn main() -> io::Result<()> {
    let from = PathBuf::from("assets");
    let into =
        PathBuf::from(env::var_os("OUT_DIR").ok_or(io::ErrorKind::NotFound)?).join("carried");
    for name in CARRIED {
        println!("cargo::rerun-if-changed=assets/{name}");
        pack(&from.join(name), &into.join(name))?;
    }
    Ok(())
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
