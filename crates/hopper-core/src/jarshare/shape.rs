//! Is these bytes a mod jar? Pure: bytes in, facts or a refusal out.
//!
//! Nothing is extracted. The zip's entry list is read and the mod's own
//! metadata file is parsed for the name, version and license (the license is
//! what the sender is shown, and what decides whether they must tick "I'm
//! allowed to share this").

use serde::{Deserialize, Serialize};
use std::io::{Cursor, Read};

/// Metadata files a mod jar carries: NeoForge, Forge, Fabric, Quilt, old Forge.
pub const META_FILES: [&str; 5] =
    ["META-INF/neoforge.mods.toml", "META-INF/mods.toml", "fabric.mod.json", "quilt.mod.json", "mcmod.info"];

/// A metadata file bigger than this is not read.
const META_MAX: u64 = 1024 * 1024;
/// More entries than any real mod has.
const MAX_ENTRIES: usize = 100_000;
/// What a jar may unpack to (declared by the zip; nothing is unpacked).
const MAX_UNPACKED: u64 = 2 * 1024 * 1024 * 1024;

/// Why bytes are not shared or not taken.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Refusal {
    /// Not a zip at all.
    NotAJar,
    /// A zip, but no mod metadata in it.
    NoModInfo,
    /// An entry name that climbs out of its folder, or a zip bomb's size.
    Unsafe(String),
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Refusal::NotAJar => write!(f, "this isn't a jar file"),
            Refusal::NoModInfo => write!(f, "this jar has no mod information in it, so it isn't a mod"),
            Refusal::Unsafe(why) => write!(f, "this file isn't safe to take: {why}"),
        }
    }
}

impl std::error::Error for Refusal {}

/// What a jar's license lets the sender do without asking themselves first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum LicenseKind {
    /// A license that allows redistribution (MIT, Apache, GPL, CC0...).
    Open,
    /// "All Rights Reserved", a no-derivatives license: the author keeps it.
    Reserved,
    /// Missing, or one Hopper doesn't recognise.
    Unknown,
}

impl LicenseKind {
    /// The sender must tick "I'm allowed to share this file".
    pub fn needs_ack(self) -> bool {
        self != LicenseKind::Open
    }
}

/// Reads a license text the way a player would.
pub fn classify(text: &str) -> LicenseKind {
    let t = text.trim().to_ascii_lowercase();
    if t.is_empty() || t == "unknown" || t == "none" || t == "n/a" {
        return LicenseKind::Unknown;
    }
    // "No derivatives" licenses and the explicit reserved ones.
    let reserved = t.contains("all rights reserved")
        || t == "arr"
        || t.contains("proprietary")
        || t.contains("copyright")
        || t.contains("-nd")
        || t.contains(" nd ")
        || t.ends_with(" nd");
    if reserved {
        return LicenseKind::Reserved;
    }
    const WORDS: [&str; 11] = ["mit", "apache", "gpl", "lgpl", "agpl", "mpl", "mozilla", "cc0", "bsd", "isc", "unlicense"];
    const PHRASES: [&str; 4] = ["public domain", "general public license", "cc-by", "zlib"];
    // Whole words only: "mit" must not match "permitted".
    let open = t.split(|c: char| !c.is_ascii_alphanumeric()).any(|w| WORDS.contains(&w)) || PHRASES.iter().any(|p| t.contains(p));
    if open { LicenseKind::Open } else { LicenseKind::Unknown }
}

/// What a jar is, from itself.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct JarInfo {
    pub size: u64,
    pub sha256: String,
    /// "neoforge", "forge", "fabric", "quilt", "legacy forge".
    pub kind: String,
    pub mod_id: String,
    pub name: String,
    pub version: String,
    /// The license as the jar states it ("" when it states none).
    pub license: String,
    pub license_kind: LicenseKind,
}

/// Reads `bytes` as a mod jar.
pub fn inspect(bytes: &[u8]) -> Result<JarInfo, Refusal> {
    // A jar starts with a zip's local header; an empty zip is "PK\x05\x06".
    if bytes.len() < 22 || !(bytes.starts_with(b"PK\x03\x04") || bytes.starts_with(b"PK\x05\x06")) {
        return Err(Refusal::NotAJar);
    }
    let mut zip = zip::ZipArchive::new(Cursor::new(bytes)).map_err(|_| Refusal::NotAJar)?;
    if zip.len() > MAX_ENTRIES {
        return Err(Refusal::Unsafe(format!("{} entries", zip.len())));
    }
    let mut unpacked: u64 = 0;
    let mut meta: Option<(usize, &'static str)> = None;
    for i in 0..zip.len() {
        let e = zip.by_index_raw(i).map_err(|_| Refusal::NotAJar)?;
        let name = e.name().to_string();
        if climbs_out(&name) {
            return Err(Refusal::Unsafe(format!("an entry named {name:?}")));
        }
        unpacked = unpacked.saturating_add(e.size());
        if unpacked > MAX_UNPACKED {
            return Err(Refusal::Unsafe("it unpacks to far more than any mod".into()));
        }
        if meta.is_none()
            && let Some(m) = META_FILES.iter().find(|m| **m == name)
        {
            meta = Some((i, m));
        }
    }
    let Some((at, which)) = meta else {
        // NeoForge and Forge also start jars that have no such file.
        let loaders = crate::sources::jar::read_from(Cursor::new(bytes)).map(|i| i.loaders).unwrap_or_default();
        let Some(kind) = loaders.first() else { return Err(Refusal::NoModInfo) };
        return Ok(JarInfo {
            size: bytes.len() as u64,
            sha256: crate::javadl::sha256_hex(bytes),
            kind: kind.to_string(),
            mod_id: String::new(),
            name: String::new(),
            version: String::new(),
            license_kind: classify(""),
            license: String::new(),
        });
    };
    let mut text = String::new();
    {
        let e = zip.by_index(at).map_err(|_| Refusal::NotAJar)?;
        if e.size() > META_MAX {
            return Err(Refusal::Unsafe("its mod information is huge".into()));
        }
        let mut raw = Vec::new();
        e.take(META_MAX).read_to_end(&mut raw).map_err(|_| Refusal::NotAJar)?;
        text.push_str(&String::from_utf8_lossy(&raw));
    }
    let facts = read_meta(which, &text);
    Ok(JarInfo {
        size: bytes.len() as u64,
        sha256: crate::javadl::sha256_hex(bytes),
        kind: facts.kind.to_string(),
        mod_id: facts.id,
        name: facts.name,
        version: facts.version,
        license_kind: classify(&facts.license),
        license: facts.license,
    })
}

/// An entry name that would leave its folder if it were ever extracted.
fn climbs_out(name: &str) -> bool {
    let n = name.replace('\\', "/");
    n.starts_with('/') || n.split('/').any(|p| p == "..") || n.as_bytes().get(1) == Some(&b':')
}

#[derive(Default)]
struct Facts {
    kind: &'static str,
    id: String,
    name: String,
    version: String,
    license: String,
}

/// Best effort: a metadata file that doesn't parse still makes a mod jar
/// (the game, not Hopper, is the judge of that), it just has no facts.
fn read_meta(file: &str, text: &str) -> Facts {
    match file {
        "META-INF/neoforge.mods.toml" | "META-INF/mods.toml" => {
            let mut f = Facts { kind: if file.contains("neoforge") { "neoforge" } else { "forge" }, ..Default::default() };
            if let Ok(v) = text.parse::<toml::Value>() {
                f.license = v.get("license").and_then(|l| l.as_str()).unwrap_or("").to_string();
                if let Some(m) = v.get("mods").and_then(|m| m.as_array()).and_then(|a| a.first()) {
                    let s = |k: &str| m.get(k).and_then(|x| x.as_str()).unwrap_or("").to_string();
                    f.id = s("modId");
                    f.name = s("displayName");
                    f.version = s("version");
                }
            }
            f
        }
        "fabric.mod.json" => {
            let mut f = Facts { kind: "fabric", ..Default::default() };
            if let Ok(v) = serde_json::from_str::<serde_json::Value>(text) {
                let s = |k: &str| v.get(k).and_then(|x| x.as_str()).unwrap_or("").to_string();
                f.id = s("id");
                f.name = s("name");
                f.version = s("version");
                f.license = license_text(v.get("license"));
            }
            f
        }
        "quilt.mod.json" => {
            let mut f = Facts { kind: "quilt", ..Default::default() };
            if let Ok(v) = serde_json::from_str::<serde_json::Value>(text)
                && let Some(q) = v.get("quilt_loader")
            {
                let s = |x: &serde_json::Value, k: &str| x.get(k).and_then(|x| x.as_str()).unwrap_or("").to_string();
                f.id = s(q, "id");
                f.version = s(q, "version");
                if let Some(m) = q.get("metadata") {
                    f.name = s(m, "name");
                    f.license = license_text(m.get("license"));
                }
            }
            f
        }
        _ => {
            // mcmod.info: a list, or { "modList": [...] }.
            let mut f = Facts { kind: "legacy forge", ..Default::default() };
            if let Ok(v) = serde_json::from_str::<serde_json::Value>(text) {
                let first = v.as_array().or_else(|| v.get("modList").and_then(|m| m.as_array())).and_then(|a| a.first());
                if let Some(m) = first {
                    let s = |k: &str| m.get(k).and_then(|x| x.as_str()).unwrap_or("").to_string();
                    f.id = s("modid");
                    f.name = s("name");
                    f.version = s("version");
                }
            }
            f
        }
    }
}

/// A license as a JSON value holds it: text, a list, or { id, name }.
fn license_text(v: Option<&serde_json::Value>) -> String {
    match v {
        Some(serde_json::Value::String(s)) => s.clone(),
        Some(serde_json::Value::Array(a)) => a.iter().map(|x| license_text(Some(x))).filter(|s| !s.is_empty()).collect::<Vec<_>>().join(", "),
        Some(o @ serde_json::Value::Object(_)) => {
            ["id", "name"].iter().find_map(|k| o.get(k).and_then(|x| x.as_str())).unwrap_or("").to_string()
        }
        _ => String::new(),
    }
}

/// A test jar: a zip with the given entries.
#[cfg(test)]
pub(crate) fn make_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
    use std::io::Write;
    let mut out = Cursor::new(Vec::new());
    {
        let mut z = zip::ZipWriter::new(&mut out);
        // Stored, so a padded jar is as big as it says.
        let opts = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
        for (name, data) in entries {
            z.start_file(*name, opts).unwrap();
            z.write_all(data).unwrap();
        }
        z.finish().unwrap();
    }
    out.into_inner()
}

/// A test mod jar for `id` with a license text and a payload that tells
/// two jars apart.
#[cfg(test)]
pub(crate) fn make_jar(id: &str, license: &str, payload: &str) -> Vec<u8> {
    let toml = format!(
        "modLoader=\"javafml\"\nloaderVersion=\"[1,)\"\nlicense=\"{license}\"\n[[mods]]\nmodId=\"{id}\"\nversion=\"1.2\"\ndisplayName=\"{id} mod\"\n"
    );
    make_zip(&[("META-INF/neoforge.mods.toml", toml.as_bytes()), ("data/payload.txt", payload.as_bytes())])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_neoforge_jar_is_read() {
        let j = inspect(&make_jar("ancient_rings", "MIT", "x")).unwrap();
        assert_eq!((j.kind.as_str(), j.mod_id.as_str(), j.name.as_str(), j.version.as_str()), ("neoforge", "ancient_rings", "ancient_rings mod", "1.2"));
        assert_eq!(j.license, "MIT");
        assert_eq!(j.license_kind, LicenseKind::Open);
        assert!(crate::jarshare::is_sha256(&j.sha256));
    }

    #[test]
    fn fabric_quilt_and_old_forge_jars_are_read() {
        let f = make_zip(&[("fabric.mod.json", br#"{"id":"cool","name":"Cool","version":"3","license":["MIT","Apache-2.0"]}"#)]);
        let j = inspect(&f).unwrap();
        assert_eq!((j.kind.as_str(), j.mod_id.as_str(), j.license.as_str()), ("fabric", "cool", "MIT, Apache-2.0"));
        let q = make_zip(&[("quilt.mod.json", br#"{"quilt_loader":{"id":"q","version":"1","metadata":{"name":"Q","license":"All Rights Reserved"}}}"#)]);
        let j = inspect(&q).unwrap();
        assert_eq!((j.kind.as_str(), j.name.as_str(), j.license_kind), ("quilt", "Q", LicenseKind::Reserved));
        let m = make_zip(&[("mcmod.info", br#"[{"modid":"old","name":"Old","version":"0.1"}]"#)]);
        let j = inspect(&m).unwrap();
        assert_eq!((j.kind.as_str(), j.mod_id.as_str()), ("legacy forge", "old"));
        assert_eq!(j.license_kind, LicenseKind::Unknown);
    }

    #[test]
    fn bytes_that_are_not_a_zip_are_not_a_jar() {
        assert_eq!(inspect(b"hello, this is not a jar at all, just text"), Err(Refusal::NotAJar));
        assert_eq!(inspect(b""), Err(Refusal::NotAJar));
        // Looks like a zip at the front and is cut off after it.
        let mut cut = make_jar("a", "MIT", "x");
        cut.truncate(40);
        assert_eq!(inspect(&cut), Err(Refusal::NotAJar));
        // An exe with a jar's name is still an exe.
        assert_eq!(inspect(b"MZ\x90\x00 pretend this is a windows program, long enough to pass"), Err(Refusal::NotAJar));
    }

    #[test]
    fn a_jar_the_loader_starts_without_metadata_is_a_mod() {
        let z = make_zip(&[("META-INF/services/net.neoforged.neoforgespi.locating.IModFileCandidateLocator", b"a.Locator")]);
        assert_eq!(inspect(&z).map(|j| j.kind), Ok("neoforge".into()));
    }

    #[test]
    fn a_zip_without_mod_information_is_not_a_mod() {
        let z = make_zip(&[("readme.txt", b"hi"), ("a/b.class", b"\xca\xfe")]);
        assert_eq!(inspect(&z), Err(Refusal::NoModInfo));
        // Metadata in the wrong place doesn't count.
        let z = make_zip(&[("sub/fabric.mod.json", b"{}")]);
        assert_eq!(inspect(&z), Err(Refusal::NoModInfo));
    }

    #[test]
    fn entry_names_that_climb_out_are_refused() {
        for bad in ["../evil.txt", "a/../../evil.txt", "/abs.txt", "C:/win.txt", "..\\evil.txt"] {
            let z = make_zip(&[("fabric.mod.json", b"{}"), (bad, b"x")]);
            assert!(matches!(inspect(&z), Err(Refusal::Unsafe(_))), "{bad}");
        }
    }

    #[test]
    fn a_broken_metadata_file_still_makes_a_jar_with_no_facts() {
        let z = make_zip(&[("META-INF/neoforge.mods.toml", b"this = = not toml")]);
        let j = inspect(&z).unwrap();
        assert_eq!((j.mod_id.as_str(), j.license_kind), ("", LicenseKind::Unknown));
    }

    #[test]
    fn licenses_are_read_like_a_player_would() {
        for t in ["MIT", "Apache-2.0", "GPL-3.0-only", "LGPL-2.1", "MPL-2.0", "CC0-1.0", "BSD-3-Clause", "CC-BY-4.0", "The MIT License", "GNU General Public License v3", "Public Domain"] {
            assert_eq!(classify(t), LicenseKind::Open, "{t}");
        }
        for t in ["All Rights Reserved", "all rights reserved.", "ARR", "Proprietary", "CC-BY-ND-4.0", "CC-BY-NC-ND-4.0", "Copyright 2024 Mia"] {
            assert_eq!(classify(t), LicenseKind::Reserved, "{t}");
        }
        for t in ["", "  ", "unknown", "Custom license, see our site", "permitted use only"] {
            assert_eq!(classify(t), LicenseKind::Unknown, "{t}");
        }
        assert!(LicenseKind::Reserved.needs_ack() && LicenseKind::Unknown.needs_ack() && !LicenseKind::Open.needs_ack());
    }
}
