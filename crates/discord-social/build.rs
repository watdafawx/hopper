//! Embeds the Discord SDK DLL when `HOPPER_DISCORD_SDK_DLL` names a file at
//! build time (release builds only; the DLL is never in the repo, see
//! design/discord-social.md). It is compressed into OUT_DIR and `lib.rs`
//! unpacks it at run time. Without the variable nothing is embedded.

use std::io::Write;
use std::path::PathBuf;

fn main() {
    println!("cargo:rustc-check-cfg=cfg(discord_sdk_embed)");
    println!("cargo:rerun-if-env-changed=HOPPER_DISCORD_SDK_DLL");
    println!("cargo:rerun-if-changed=build.rs");

    let Some(path) = std::env::var_os("HOPPER_DISCORD_SDK_DLL").map(PathBuf::from) else {
        return;
    };
    if !path.is_file() {
        println!("cargo:warning=HOPPER_DISCORD_SDK_DLL is set but not a file; building without Discord");
        return;
    }
    println!("cargo:rerun-if-changed={}", path.display());

    let bytes = std::fs::read(&path).expect("read the Discord SDK DLL");
    let mut enc = flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::best());
    enc.write_all(&bytes).unwrap();
    let packed = enc.finish().unwrap();
    let out = PathBuf::from(std::env::var_os("OUT_DIR").unwrap()).join("discord_partner_sdk.dll.deflate");
    std::fs::write(out, packed).unwrap();

    // FNV-1a: names the unpack folder, so a new SDK never reuses an old file.
    let mut h: u64 = 0xcbf29ce484222325;
    for b in &bytes {
        h = (h ^ *b as u64).wrapping_mul(0x100000001b3);
    }
    println!("cargo:rustc-env=DISCORD_SDK_EMBED_KEY={h:016x}");
    println!("cargo:rustc-env=DISCORD_SDK_EMBED_SIZE={}", bytes.len());
    println!("cargo:rustc-cfg=discord_sdk_embed");
}
