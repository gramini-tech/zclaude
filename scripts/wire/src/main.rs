//! `wire <proto> <out.rs>` makes all of it in Rust, `wire <proto> <out.ts> <call>` one call in TypeScript.

use sha2::{Digest as _, Sha256};

mod page;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (proto, out, call) = match args.as_slice() {
        [proto, out] => (proto, out, None),
        [proto, out, call] => (proto, out, Some(call)),
        _ => return Err("wire <proto> <out.rs> | wire <proto> <out.ts> <call>".into()),
    };
    let folder = std::path::Path::new(proto).parent().ok_or("the proto has no folder")?;
    let files = protox::compile([proto], [folder])?;
    let hash: String = Sha256::digest(std::fs::read(proto)?).iter().map(|b| format!("{b:02x}")).collect();
    let head = format!("// Made by scripts/wire.sh from proto/cdeck.proto, sha256 {hash}. Do not edit.\n");
    if let Some(call) = call {
        return Ok(std::fs::write(out, format!("{head}{}", page::made(&files, call)?))?);
    }
    let made = std::env::temp_dir().join(format!("cdeck-wire-{}", std::process::id()));
    std::fs::create_dir_all(&made)?;
    tonic_prost_build::configure()
        .build_transport(false)
        .codec_path("crate::wire::codec::Prost")
        .bytes(".")
        .out_dir(&made)
        .compile_fds(files)?;
    let code = std::fs::read_to_string(made.join("cdeck.rs"))?;
    std::fs::write(out, format!("{head}{code}"))?;
    std::fs::remove_dir_all(&made)?;
    Ok(())
}
