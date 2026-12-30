//! `wire <proto> <out.rs>`

use sha2::{Digest as _, Sha256};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let (Some(proto), Some(out)) = (args.next(), args.next()) else {
        return Err("wire <proto> <out.rs>".into());
    };
    let folder = std::path::Path::new(&proto).parent().ok_or("the proto has no folder")?;
    let files = protox::compile([&proto], [folder])?;
    let made = std::env::temp_dir().join(format!("cdeck-wire-{}", std::process::id()));
    std::fs::create_dir_all(&made)?;
    tonic_prost_build::configure()
        .build_transport(false)
        .codec_path("crate::wire::codec::Prost")
        .bytes(".")
        .out_dir(&made)
        .compile_fds(files)?;
    let hash: String = Sha256::digest(std::fs::read(&proto)?).iter().map(|b| format!("{b:02x}")).collect();
    let code = std::fs::read_to_string(made.join("cdeck.rs"))?;
    std::fs::write(&out, format!("// Made by scripts/wire.sh from proto/cdeck.proto, sha256 {hash}. Do not edit.\n{code}"))?;
    std::fs::remove_dir_all(&made)?;
    Ok(())
}
