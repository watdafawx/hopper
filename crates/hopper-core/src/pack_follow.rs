//! Keeps a pack switched on when an update gives its file a new name.
//!
//! What is "on" is kept by file name outside the pack: the game lists its
//! resource packs in `options.txt` (`resourcePacks:["vanilla","file/A-1.0.zip"]`,
//! with `incompatibleResourcePacks` for packs the game keeps on although their
//! format is another), Iris, Oculus and OptiFine name the shader pack they use,
//! and Paxi keeps its load order by name. An update puts `A-1.1.zip` where
//! `A-1.0.zip` was, so each of those names has to move to the new file, in the
//! same place, or the pack silently goes off. Data packs are on when their file
//! is in the world's folder (off is ".disabled"), so they only need their
//! suffix kept ([`landing_name`]).
//!
//! While the game runs it rewrites `options.txt` when it exits and would undo
//! the change, so the rename waits in `.hopper-pack-follow.json` and is made
//! when the game has ended ([`flush`], called where the locked-file list is).

use crate::packs;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::Path;

const PENDING: &str = ".hopper-pack-follow.json";

/// A rename waiting for the game to end: in `folder` (relative to the
/// instance), the pack called `from` is now called `to`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Move {
    folder: String,
    from: String,
    to: String,
}

fn canon(name: &str) -> &str {
    name.strip_suffix(".disabled").unwrap_or(name)
}

/// What a pack folder's names are kept in.
enum Kind {
    ResourcePacks,
    Shaders,
    /// Paxi's load order file in `config/paxi/`.
    Paxi(&'static str),
}

fn kind(folder: &str) -> Option<Kind> {
    match folder.replace('\\', "/").trim_matches('/').to_ascii_lowercase().as_str() {
        "resourcepacks" => Some(Kind::ResourcePacks),
        "shaderpacks" => Some(Kind::Shaders),
        "config/paxi/resourcepacks" => Some(Kind::Paxi("resourcepack_load_order.json")),
        "config/paxi/datapacks" => Some(Kind::Paxi("datapack_load_order.json")),
        _ => None,
    }
}

/// The name an updated pack file lands under: a pack that was switched off
/// (`x.zip.disabled`) stays off. `replaces` is the file name it takes the
/// place of.
pub fn landing_name(replaces: Option<&str>, new: &str) -> String {
    if replaces.is_some_and(|r| r.ends_with(".disabled")) && !new.ends_with(".disabled") {
        format!("{new}.disabled")
    } else {
        new.to_string()
    }
}

/// The pack in `folder` (relative to the instance root, such as
/// `resourcepacks`) that was called `from` is now called `to` (file names,
/// switched off or on): everything that names it follows. A failure is
/// logged and doesn't stop the update that called it.
pub fn follow(root: &Path, folder: &str, from: &str, to: &str) {
    if canon(from).eq_ignore_ascii_case(canon(to)) {
        return;
    }
    let Some(k) = kind(folder) else { return };
    let to_on = !to.ends_with(".disabled");
    let game_files = !matches!(k, Kind::Paxi(_));
    // A pack that is off isn't in the game's list, and a shader that is off
    // isn't picked.
    if game_files && !to_on {
        return;
    }
    let m = Move { folder: folder.into(), from: canon(from).into(), to: canon(to).into() };
    let r = if game_files && crate::game::runs_in(root) { queue(root, &m) } else { apply(root, &m) };
    if let Err(e) = r {
        log::warn!("keeping {} in step with {}: {e:#}", m.to, m.from);
    }
}

/// Makes the renames that waited for the game. Called once it has ended.
pub fn flush(root: &Path) {
    let path = root.join(PENDING);
    if !path.is_file() || crate::game::runs_in(root) {
        return;
    }
    let list: Vec<Move> = fs::read(&path).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
    let _ = fs::remove_file(&path);
    for m in list {
        if let Err(e) = apply(root, &m) {
            log::warn!("keeping {} in step with {}: {e:#}", m.to, m.from);
        }
    }
}

fn queue(root: &Path, m: &Move) -> anyhow::Result<()> {
    let path = root.join(PENDING);
    let mut list: Vec<Move> = fs::read(&path).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
    list.push(m.clone());
    fs::write(path, serde_json::to_vec_pretty(&list)?)?;
    log::info!("{} is in use; {} is switched on when the game closes", m.from, m.to);
    Ok(())
}

fn apply(root: &Path, m: &Move) -> anyhow::Result<()> {
    match kind(&m.folder) {
        Some(Kind::ResourcePacks) => {
            let path = root.join("options.txt");
            if let Ok(text) = fs::read_to_string(&path)
                && let Some(out) = rename_in_options(&text, &m.from, &m.to)
            {
                fs::write(path, out)?;
            }
        }
        Some(Kind::Shaders) => {
            for f in ["config/iris.properties", "config/oculus.properties", "optionsshaders.txt"] {
                let path = root.join(f);
                if let Ok(text) = fs::read_to_string(&path)
                    && let Some(out) = rename_shader(&text, &m.from, &m.to)
                {
                    fs::write(path, out)?;
                }
            }
            // Iris keeps the pack's own settings in a file named after it.
            let dir = root.join(m.folder.trim_matches('/'));
            let (old, new) = (dir.join(format!("{}.txt", m.from)), dir.join(format!("{}.txt", m.to)));
            if old.is_file() && !new.exists() {
                fs::rename(old, new)?;
            }
        }
        Some(Kind::Paxi(file)) => {
            let path = root.join("config/paxi").join(file);
            if let Ok(text) = fs::read_to_string(&path)
                && let Some(out) = rename_in_paxi_order(&text, &m.from, &m.to)
            {
                fs::write(path, out)?;
            }
        }
        None => {}
    }
    Ok(())
}

/// Replaces every entry of `list` equal to `from` (any case) by `to`, and
/// keeps only the first of the entries equal to `to` (the player may have
/// had the new file listed already). `None` when `from` isn't there.
fn swap_entry(list: Vec<String>, from: &str, to: &str) -> Option<Vec<String>> {
    let (from, key) = (from.to_lowercase(), to.to_lowercase());
    if !list.iter().any(|e| e.to_lowercase() == from) {
        return None;
    }
    let mut seen = false;
    Some(
        list.into_iter()
            .map(|e| if e.to_lowercase() == from { to.to_string() } else { e })
            .filter(|e| {
                if e.to_lowercase() != key {
                    return true;
                }
                !std::mem::replace(&mut seen, true)
            })
            .collect(),
    )
}

/// `options.txt` with the pack file `from` listed as `to` instead, in the
/// same place, in `resourcePacks` and `incompatibleResourcePacks`. Every
/// other line and entry (vanilla, mod_resources, other packs), and the line
/// endings, stay. `None` when it isn't listed.
pub fn rename_in_options(text: &str, from: &str, to: &str) -> Option<String> {
    let (from, to) = (format!("file/{from}"), format!("file/{to}"));
    let mut out = text.to_string();
    let mut changed = false;
    for key in ["resourcePacks", "incompatibleResourcePacks"] {
        let Some(list) = packs::options_list(&out, key).and_then(|l| swap_entry(l, &from, &to)) else { continue };
        let line = format!("{key}:{}", serde_json::to_string(&list).ok()?);
        let prefix = format!("{key}:");
        out = packs::set_line(&out, |l| l.starts_with(&prefix), &line);
        changed = true;
    }
    changed.then_some(out)
}

/// Paxi's load order file with `from` loaded as `to`, at the same place
/// (an entry keeps its ".disabled" when it had it). `None` when it isn't there.
fn rename_in_paxi_order(text: &str, from: &str, to: &str) -> Option<String> {
    let mut doc: serde_json::Value = serde_json::from_str(text).ok()?;
    let names: Vec<String> = doc.get("loadOrder")?.as_array()?.iter().filter_map(|s| s.as_str().map(str::to_string)).collect();
    let from = from.to_lowercase();
    let swapped = names
        .iter()
        .map(|n| {
            if canon(n).to_lowercase() == from {
                if n.ends_with(".disabled") { format!("{to}.disabled") } else { to.to_string() }
            } else {
                n.clone()
            }
        })
        .collect::<Vec<_>>();
    if swapped == names {
        return None;
    }
    let key = to.to_lowercase();
    let mut seen = false;
    let swapped: Vec<String> = swapped
        .into_iter()
        .filter(|n| canon(n).to_lowercase() != key || !std::mem::replace(&mut seen, true))
        .collect();
    doc["loadOrder"] = serde_json::json!(swapped);
    Some(serde_json::to_string_pretty(&doc).ok()? + "\n")
}

/// A value of a Java `.properties` file as Java reads it: `\:`, `\=`, `\\`
/// and `\uXXXX` (Java writes everything outside ASCII that way).
pub fn props_unescape(v: &str) -> String {
    let mut units: Vec<u16> = Vec::new();
    let mut it = v.chars().peekable();
    while let Some(c) = it.next() {
        if c != '\\' {
            let mut b = [0u16; 2];
            units.extend_from_slice(c.encode_utf16(&mut b));
            continue;
        }
        match it.next() {
            Some('u') => {
                let hex: String = (0..4).filter_map(|_| it.next_if(char::is_ascii_hexdigit)).collect();
                match u16::from_str_radix(&hex, 16) {
                    Ok(u) if hex.len() == 4 => units.push(u),
                    _ => units.extend(format!("\\u{hex}").encode_utf16()),
                }
            }
            Some('t') => units.push(9),
            Some('n') => units.push(10),
            Some('r') => units.push(13),
            Some('f') => units.push(12),
            Some(o) => {
                let mut b = [0u16; 2];
                units.extend_from_slice(o.encode_utf16(&mut b));
            }
            None => units.push('\\' as u16),
        }
    }
    String::from_utf16_lossy(&units)
}

/// A value as Java's `Properties.store` writes it, so Iris and OptiFine read
/// the name back as it is.
fn props_escape(v: &str) -> String {
    let mut out = String::new();
    for (i, c) in v.chars().enumerate() {
        match c {
            '\\' => out.push_str("\\\\"),
            ':' | '=' | '#' | '!' => {
                out.push('\\');
                out.push(c);
            }
            ' ' if i == 0 => out.push_str("\\ "),
            c if (c as u32) < 0x20 || (c as u32) > 0x7e => {
                let mut b = [0u16; 2];
                for u in c.encode_utf16(&mut b) {
                    out.push_str(&format!("\\u{u:04x}"));
                }
            }
            c => out.push(c),
        }
    }
    out
}

/// A shader settings file (`iris.properties`, `optionsshaders.txt`) with
/// `shaderPack=<from>` changed to `<to>`. `None` when another pack is picked.
fn rename_shader(text: &str, from: &str, to: &str) -> Option<String> {
    let mut changed = false;
    let mut out = String::new();
    for l in text.split_inclusive('\n') {
        let body = l.trim_end_matches(['\r', '\n']);
        let hit = body.split_once('=').is_some_and(|(k, v)| {
            k.trim() == "shaderPack" && props_unescape(v.trim_start()).eq_ignore_ascii_case(from)
        });
        if hit {
            changed = true;
            out.push_str(&format!("shaderPack={}{}", props_escape(to), &l[body.len()..]));
        } else {
            out.push_str(l);
        }
    }
    changed.then_some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::instances::Instance;

    fn tmp(tag: &str) -> Instance {
        let root = std::env::temp_dir().join(format!("hopper-follow-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        Instance { root, ..Default::default() }
    }

    fn opts(list: &str) -> String {
        format!("version:3955\nresourcePacks:{list}\nlang:en_us\n")
    }

    #[test]
    fn the_new_file_takes_the_old_ones_place() {
        let t = opts(r#"["vanilla","file/A-1.0.zip","mod_resources","file/B.zip"]"#);
        let out = rename_in_options(&t, "A-1.0.zip", "A-1.1.zip").unwrap();
        assert_eq!(out, opts(r#"["vanilla","file/A-1.1.zip","mod_resources","file/B.zip"]"#));
        // The top of the list (last) and the first after vanilla both keep their place.
        let out = rename_in_options(&t, "B.zip", "B-2.zip").unwrap();
        assert_eq!(out, opts(r#"["vanilla","file/A-1.0.zip","mod_resources","file/B-2.zip"]"#));
    }

    #[test]
    fn a_pack_that_isnt_listed_changes_nothing() {
        let t = opts(r#"["vanilla","file/B.zip"]"#);
        assert_eq!(rename_in_options(&t, "A-1.0.zip", "A-1.1.zip"), None);
        // Another pack whose name only starts the same.
        let t = opts(r#"["vanilla","file/A-1.0.zip.old","file/xA-1.0.zip"]"#);
        assert_eq!(rename_in_options(&t, "A-1.0.zip", "A-1.1.zip"), None);
        assert_eq!(rename_in_options("version:1\n", "A", "B"), None);
        // No list the game could read: left alone.
        assert_eq!(rename_in_options("resourcePacks:[oops\n", "A", "B"), None);
    }

    #[test]
    fn incompatible_packs_are_renamed_too() {
        let t = "resourcePacks:[\"vanilla\",\"file/A-1.0.zip\"]\r\nincompatibleResourcePacks:[\"file/Z.zip\",\"file/A-1.0.zip\"]\r\nz:2\r\n";
        let out = rename_in_options(t, "A-1.0.zip", "A-1.1.zip").unwrap();
        assert_eq!(
            out,
            "resourcePacks:[\"vanilla\",\"file/A-1.1.zip\"]\r\nincompatibleResourcePacks:[\"file/Z.zip\",\"file/A-1.1.zip\"]\r\nz:2\r\n"
        );
        // Listed only as incompatible: that list follows.
        let t = "resourcePacks:[\"vanilla\"]\nincompatibleResourcePacks:[\"file/A-1.0.zip\"]\n";
        assert_eq!(
            rename_in_options(t, "A-1.0.zip", "A-1.1.zip").unwrap(),
            "resourcePacks:[\"vanilla\"]\nincompatibleResourcePacks:[\"file/A-1.1.zip\"]\n"
        );
    }

    #[test]
    fn duplicates_and_a_new_file_that_is_listed_already() {
        // Listed twice: both become the new name, and one stays (the first).
        let t = opts(r#"["file/A-1.0.zip","file/B.zip","file/A-1.0.zip"]"#);
        assert_eq!(rename_in_options(&t, "A-1.0.zip", "A-1.1.zip").unwrap(), opts(r#"["file/A-1.1.zip","file/B.zip"]"#));
        // The player already had the new file on, below: the first place wins.
        let t = opts(r#"["file/A-1.1.zip","file/B.zip","file/A-1.0.zip"]"#);
        assert_eq!(rename_in_options(&t, "A-1.0.zip", "A-1.1.zip").unwrap(), opts(r#"["file/A-1.1.zip","file/B.zip"]"#));
    }

    #[test]
    fn names_with_brackets_commas_quotes_and_unicode() {
        let name = "Ünï [x2, \"Bold\"] — 日本語 v1.zip";
        let new = "Ünï [x2, \"Bold\"] — 日本語 v2.zip";
        let t = opts(&serde_json::to_string(&["vanilla".to_string(), format!("file/{name}"), "file/Other, [1].zip".to_string()]).unwrap());
        let out = rename_in_options(&t, name, new).unwrap();
        assert_eq!(packs::options_list(&out, "resourcePacks").unwrap(), ["vanilla", &format!("file/{new}"), "file/Other, [1].zip"]);
        // A name found with another case on disk still matches.
        assert!(rename_in_options(&t, &name.to_uppercase().replace("V1", "v1"), new).is_some());
    }

    #[test]
    fn line_endings_and_other_lines_stay() {
        let t = "a:1\r\nresourcePacks:[\"file/A.zip\"]\r\nz:2";
        assert_eq!(rename_in_options(t, "A.zip", "B.zip").unwrap(), "a:1\r\nresourcePacks:[\"file/B.zip\"]\r\nz:2");
    }

    #[test]
    fn follow_rewrites_options_for_the_instances_pack_folder() {
        let i = tmp("opts");
        fs::write(i.root.join("options.txt"), opts(r#"["vanilla","file/A-1.0.zip"]"#)).unwrap();
        follow(&i.root, "resourcepacks", "A-1.0.zip", "A-1.1.zip");
        assert_eq!(packs::resourcepack_order(&i), ["A-1.1.zip"]);
        // Undo: the other way round.
        follow(&i.root, "resourcepacks", "A-1.1.zip", "A-1.0.zip");
        assert_eq!(packs::resourcepack_order(&i), ["A-1.0.zip"]);
        // Same file under another case or only on/off: nothing to do.
        let before = fs::read_to_string(i.root.join("options.txt")).unwrap();
        follow(&i.root, "resourcepacks", "A-1.0.zip", "a-1.0.zip.disabled");
        follow(&i.root, "resourcepacks", "A-1.0.zip", "A-1.0.zip");
        assert_eq!(fs::read_to_string(i.root.join("options.txt")).unwrap(), before);
        // No options.txt yet: nothing made.
        let j = tmp("noopts");
        follow(&j.root, "resourcepacks", "A.zip", "B.zip");
        assert!(!j.root.join("options.txt").exists());
        // A pack that lands switched off isn't put in the list.
        follow(&i.root, "resourcepacks", "A-1.0.zip", "A-2.0.zip.disabled");
        assert_eq!(packs::resourcepack_order(&i), ["A-1.0.zip"]);
        // A folder that holds no names (a world's data packs): nothing.
        follow(&i.root, "saves/W/datapacks", "A-1.0.zip", "A-2.0.zip");
        let _ = fs::remove_dir_all(&i.root);
        let _ = fs::remove_dir_all(&j.root);
    }

    #[test]
    fn shader_pack_follows_in_every_settings_file() {
        let t = "#Iris\nenableShaders=true\r\nshaderPack=BSL v8\\:1.zip\r\nother=1\n";
        assert_eq!(
            rename_shader(t, "BSL v8:1.zip", "BSL v8:2.zip").unwrap(),
            "#Iris\nenableShaders=true\r\nshaderPack=BSL v8\\:2.zip\r\nother=1\n"
        );
        // Java writes non-ASCII as \uXXXX, and so does the new name.
        let t = "shaderPack=Caf\\u00e9 1.zip\n";
        assert_eq!(rename_shader(t, "Café 1.zip", "Café 2.zip").unwrap(), "shaderPack=Caf\\u00e9 2.zip\n");
        assert_eq!(rename_shader("shaderPack=Other.zip\n", "A.zip", "B.zip"), None);
        assert_eq!(rename_shader("shaderPack=(internal)\n", "A.zip", "B.zip"), None);
        assert_eq!(props_unescape("a\\=b\\\\c\\ud83d\\ude00"), "a=b\\c😀");
        assert_eq!(props_escape("😀 x=1"), "\\ud83d\\ude00 x\\=1");

        let i = tmp("shader");
        fs::create_dir_all(i.root.join("config")).unwrap();
        fs::create_dir_all(i.root.join("shaderpacks")).unwrap();
        fs::write(i.root.join("config/iris.properties"), "enableShaders=true\nshaderPack=S-1.zip\n").unwrap();
        fs::write(i.root.join("optionsshaders.txt"), "shaderPack=S-1.zip\nx=1\n").unwrap();
        fs::write(i.root.join("shaderpacks/S-1.zip.txt"), "cloud=1\n").unwrap();
        follow(&i.root, "shaderpacks", "S-1.zip", "S-2.zip");
        assert_eq!(fs::read_to_string(i.root.join("config/iris.properties")).unwrap(), "enableShaders=true\nshaderPack=S-2.zip\n");
        assert_eq!(fs::read_to_string(i.root.join("optionsshaders.txt")).unwrap(), "shaderPack=S-2.zip\nx=1\n");
        assert!(!i.root.join("config/oculus.properties").exists(), "no file made");
        assert_eq!(crate::instance_ops::active_shader(&i).as_deref(), Some("S-2.zip"));
        // The pack's own settings go with it.
        assert_eq!(fs::read_to_string(i.root.join("shaderpacks/S-2.zip.txt")).unwrap(), "cloud=1\n");
        assert!(!i.root.join("shaderpacks/S-1.zip.txt").exists());
        // A shader that wasn't the picked one leaves the choice alone.
        follow(&i.root, "shaderpacks", "Other-1.zip", "Other-2.zip");
        assert_eq!(crate::instance_ops::active_shader(&i).as_deref(), Some("S-2.zip"));
        let _ = fs::remove_dir_all(&i.root);
    }

    #[test]
    fn paxi_load_order_follows_on_or_off() {
        let t = "{\n  \"other\": 1,\n  \"loadOrder\": [\n    \"First.zip\",\n    \"P-1.zip\",\n    \"Last.zip.disabled\"\n  ]\n}\n";
        let out = rename_in_paxi_order(t, "P-1.zip", "P-2.zip").unwrap();
        let v: serde_json::Value = serde_json::from_str(&out).unwrap();
        assert_eq!(v["loadOrder"], serde_json::json!(["First.zip", "P-2.zip", "Last.zip.disabled"]));
        assert_eq!(v["other"], 1);
        // An entry written with ".disabled" keeps it.
        let out = rename_in_paxi_order(t, "Last.zip", "Last-2.zip").unwrap();
        assert!(out.contains("Last-2.zip.disabled"), "{out}");
        assert_eq!(rename_in_paxi_order(t, "Nope.zip", "N2.zip"), None);

        let i = tmp("paxi");
        fs::create_dir_all(i.root.join("config/paxi")).unwrap();
        fs::write(i.root.join("config/paxi/resourcepack_load_order.json"), t).unwrap();
        // A switched-off copy is in Paxi's order too.
        follow(&i.root, "config/paxi/resourcepacks", "P-1.zip.disabled", "P-2.zip.disabled");
        let v: serde_json::Value = serde_json::from_slice(&fs::read(i.root.join("config/paxi/resourcepack_load_order.json")).unwrap()).unwrap();
        assert_eq!(v["loadOrder"][1], "P-2.zip");
        // Data packs have their own order file.
        assert!(!i.root.join("config/paxi/datapack_load_order.json").exists());
        let _ = fs::remove_dir_all(&i.root);
    }

    #[test]
    fn a_switched_off_pack_stays_off() {
        assert_eq!(landing_name(Some("A-1.0.zip.disabled"), "A-1.1.zip"), "A-1.1.zip.disabled");
        assert_eq!(landing_name(Some("A-1.0.zip"), "A-1.1.zip"), "A-1.1.zip");
        assert_eq!(landing_name(None, "A-1.1.zip"), "A-1.1.zip");
        assert_eq!(landing_name(Some("A.zip.disabled"), "A.zip.disabled"), "A.zip.disabled");
    }

    /// While the game runs, its own options.txt would win: the rename waits.
    #[test]
    fn a_rename_waiting_for_the_game_is_made_when_it_ends() {
        let i = tmp("queue");
        fs::write(i.root.join("options.txt"), opts(r#"["vanilla","file/A-1.0.zip"]"#)).unwrap();
        queue(&i.root, &Move { folder: "resourcepacks".into(), from: "A-1.0.zip".into(), to: "A-1.1.zip".into() }).unwrap();
        queue(&i.root, &Move { folder: "resourcepacks".into(), from: "A-1.1.zip".into(), to: "A-1.2.zip".into() }).unwrap();
        assert_eq!(packs::resourcepack_order(&i), ["A-1.0.zip"], "not touched yet");
        flush(&i.root);
        assert_eq!(packs::resourcepack_order(&i), ["A-1.2.zip"]);
        assert!(!i.root.join(PENDING).exists());
        let _ = fs::remove_dir_all(&i.root);
    }
}
