//! Client vs server mod diff. Ported from mod-sync's `ComputeDiff`.

use crate::model::{DiffAction, DiffEntry, DiffStatus, ModInfo};
use crate::scan::{compare_versions, strip_all_versions, strip_version_suffix, version_from_file_name};
use std::collections::{HashMap, HashSet};

/// Mods that only make sense on a client. Used only when nothing else says
/// which side a mod runs on; see `known_client_only` for the matching.
const KNOWN_CLIENT_ONLY: &[&str] = &[
    "sodium",
    "iris",
    "oculus",
    "betterf3",
    "betterthirdperson",
    "entityculling",
    "entity-model-features",
    "entity_texture_features",
    "notenoughanimations",
    "smoothmovement",
    "eatinganimation",
    "cullleaves",
    "visuality",
    "subtle_effects",
    "particle",
    "smart_particles",
    "particular",
    "bettergrass",
    "fancymenu",
    "darkmodeeverywhere",
    "colorfulhearts",
    "statuseffectbars",
    "itemborders",
    "betterblockz",
    "continuity",
    "moreculling",
    "reeses-sodium",
    "sodium-extra",
    "sodiumextra",
    "sodiumoptions",
    "sodiumextrainformation",
    "farsight",
    "better_climbing",
    "boatiview",
    "boatview",
    "dragit",
    "gnetum",
    "flerovium",
    "ibp",
    "light-overlay",
    "modelfix",
    "shut_up_gl_error",
    "gpumemleakfix",
    "derenderpatcher",
    "player-animation",
    "freecam",
    "itemzoom",
    "immersivehotbar",
    "inventoryprofiles",
    "libipn",
    "appleskin",
    "chat_heads",
    "controlling",
    "trashslot",
    "distraction_free",
    "advancementplaques",
    "tipthescales",
    "drippyloadingscreen",
    "respackopts",
    "resourcify",
    "screenshot-to-clipboard",
    "modnametooltip",
    "legendarytooltips",
    "durabilitytooltip",
    "shulkerboxtooltip",
    "tagtooltips",
    "missingmodswarning",
    "betteradvancements",
    "searchables",
    "clientcrafting",
    "emojiful",
    "catalogue",
    "equipmentcompare",
    "simplelootviewer",
    "enchdesc",
    "extrasounds",
    "immersiveui",
    "mousetweaks",
    "moremousetweaks",
    "configured",
    "chest_item",
    "configureddefaults",
    "biomemusic",
    "dynamic-fps",
    "extremesoundmuffler",
    "more_sounds",
    "badoptimizations",
    "particle_core",
    "flickerfix",
    "yeetusexperimentus",
    "fast-ip-ping",
    "ixeris",
    "crash_assistant",
    "crashutilities",
    "asynclogger",
];

/// Mods only a server behind a proxy (Velocity, BungeeCord) has: they let
/// the proxy's players in and the pack never has them. Matched like
/// `KNOWN_CLIENT_ONLY`, and ahead of whatever side the jar or the sites
/// report: Proxy Compatible Forge calls itself "both" and comes back as
/// client-only from the sites, yet a server behind a proxy turns everyone
/// away without it.
const KNOWN_SERVER_ONLY: &[&str] = &[
    // Mod ids and jar names from the jars on Modrinth.
    "pcf",
    "proxy_compatible_forge",
    "proxycompatibleforge",
    "fabricproxy",
    "fabricproxy-lite",
    "fabricproxyplus",
    "neovelocity",
    "forgepluginmessage",
];

/// Why a client mod should not go to the server, most trusted signal first.
fn skip_reason(m: &ModInfo) -> Option<String> {
    if let Some(r) = &m.wont_sync {
        return Some(r.clone());
    }
    match m.side.as_str() {
        "client" => Some("Client-only (the mod, CurseForge or Modrinth says so)".into()),
        // The jar or the site says the server needs it: trust that over the list.
        "" => known_client_only(m).then(|| "Known client-only mod".into()),
        _ => None,
    }
}

/// Lowercase words of a name: "Dynamic-FPS_3.9+mc" -> [dynamic, fps, 3, 9, mc].
fn words(s: &str) -> Vec<String> {
    s.split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(str::to_ascii_lowercase)
        .collect()
}

/// A list entry matches whole words of the file name (so "emi" matches
/// "emi-1.1.jar" but not "alchemistry"), or the mod id exactly.
fn known_client_only(m: &ModInfo) -> bool {
    on_list(KNOWN_CLIENT_ONLY, m)
}

fn on_list(list: &[&str], m: &ModInfo) -> bool {
    let file = words(&m.file_name);
    let id: String = words(&m.mod_id).concat();
    list.iter().any(|p| {
        let p = words(p);
        (!id.is_empty() && id == p.concat()) || file.windows(p.len()).any(|w| w == p.as_slice())
    })
}

/// A proxy-forwarding mod that belongs on the server alone (see
/// `KNOWN_SERVER_ONLY`), whatever side it reports.
pub fn known_server_only(m: &ModInfo) -> bool {
    on_list(KNOWN_SERVER_ONLY, m)
}

/// Whether a jar named `file_name` is on the built-in client-only list.
pub fn known_client_only_file(file_name: &str) -> bool {
    known_client_only(&ModInfo { file_name: file_name.to_string(), ..Default::default() })
}

/// Two jars that can't be the same file, whatever they're called: their sizes
/// are known and differ. Every Hopper Server sends the size.
pub(crate) fn other_size(a: &ModInfo, b: &ModInfo) -> bool {
    a.file_size > 0 && b.file_size > 0 && a.file_size != b.file_size
}

/// Matches each client jar to a server jar by file name, then by name without
/// the version, then by mod id. The client is the source of truth.
pub fn compute_diff(client: &[ModInfo], server: &[ModInfo]) -> Vec<DiffEntry> {
    let mut by_file = HashMap::new();
    let mut by_base = HashMap::new();
    let mut by_loose = HashMap::new();
    let mut by_id = HashMap::new();
    for (i, m) in server.iter().enumerate() {
        by_file.insert(m.file_name.to_lowercase(), i);
        by_base.insert(strip_version_suffix(&m.file_name).to_lowercase(), i);
        by_loose.insert(strip_all_versions(&m.file_name).to_lowercase(), i);
        if !m.mod_id.is_empty() {
            by_id.insert(m.mod_id.to_lowercase(), i);
        }
    }

    let mut seen = HashSet::new();
    let mut client_ids = HashSet::new();
    let mut out = Vec::new();

    for cm in client {
        let matched = by_file
            .get(&cm.file_name.to_lowercase())
            .or_else(|| by_base.get(&strip_version_suffix(&cm.file_name).to_lowercase()))
            // A word after the version ("-standalone") keeps the two above apart.
            .or_else(|| by_loose.get(&strip_all_versions(&cm.file_name).to_lowercase()))
            .or_else(|| {
                (!cm.mod_id.is_empty())
                    .then(|| by_id.get(&cm.mod_id.to_lowercase()))
                    .flatten()
            })
            .copied();

        let Some(si) = matched else {
            let skip_reason = skip_reason(cm);
            out.push(DiffEntry {
                mod_name: cm.mod_name.clone(),
                client: Some(cm.clone()),
                server: None,
                status: DiffStatus::OnlyClient,
                action: if skip_reason.is_some() {
                    DiffAction::Skip
                } else {
                    DiffAction::CopyToServer
                },
                skip_reason,
            });
            continue;
        };

        let sm = &server[si];
        seen.insert(si);
        if !cm.mod_id.is_empty() {
            client_ids.insert(cm.mod_id.to_lowercase());
        }

        // mods.toml versions often stay "1.36.0" across CI builds while the
        // file name carries the build number, so fall back to that.
        let (mut cv, mut sv) = (cm.version.clone(), sm.version.clone());
        if cv.is_empty() || sv.is_empty() || cv == sv {
            let (fc, fs) = (
                version_from_file_name(&cm.file_name),
                version_from_file_name(&sm.file_name),
            );
            if !fc.is_empty() && !fs.is_empty() {
                (cv, sv) = (fc, fs);
            }
        }
        // Under the same file name the versions don't count: the two sides may
        // just read them differently (the pack's from the mod inside a wrapper
        // jar, a server's older Hopper from the name: "5.13.0" and
        // "5.13.0-all"). The file itself does: some mods upload release after
        // release with one name and one version.
        let same_name = cm.file_name.eq_ignore_ascii_case(&sm.file_name);
        let by_version = !same_name && !cv.is_empty() && !sv.is_empty() && cv != sv;
        let by_size = !by_version && other_size(cm, sm);

        let (status, action) = if by_version || by_size {
            let status = if by_version && compare_versions(&cv, &sv).is_lt() {
                DiffStatus::ServerNewer
            } else {
                DiffStatus::ClientNewer
            };
            (status, DiffAction::CopyToServer)
        } else {
            (DiffStatus::Same, DiffAction::Skip)
        };
        out.push(DiffEntry {
            mod_name: cm.mod_name.clone(),
            client: Some(cm.clone()),
            server: Some(sm.clone()),
            status,
            action,
            // Already on the server, so any "client-only" claim is moot.
            skip_reason: None,
        });
    }

    for (i, sm) in server.iter().enumerate() {
        if seen.contains(&i) {
            continue;
        }
        // An old file of a mod the client has under a newer name.
        let stale = !sm.mod_id.is_empty() && client_ids.contains(&sm.mod_id.to_lowercase());
        out.push(DiffEntry {
            mod_name: sm.mod_name.clone(),
            client: None,
            server: Some(sm.clone()),
            status: if stale {
                DiffStatus::ServerStale
            } else {
                DiffStatus::OnlyServer
            },
            action: if stale {
                DiffAction::DeleteFromServer
            } else {
                DiffAction::Skip
            },
            skip_reason: None,
        });
    }

    let rank = |s: DiffStatus| match s {
        DiffStatus::ClientNewer | DiffStatus::ServerNewer => 0,
        DiffStatus::ServerStale => 1,
        DiffStatus::OnlyClient => 2,
        DiffStatus::OnlyServer => 3,
        DiffStatus::Same => 4,
    };
    out.sort_by(|a, b| {
        rank(a.status)
            .cmp(&rank(b.status))
            .then_with(|| a.mod_name.to_lowercase().cmp(&b.mod_name.to_lowercase()))
    });
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn jar(file: &str, id: &str, version: &str) -> ModInfo {
        ModInfo {
            file_name: file.into(),
            mod_id: id.into(),
            mod_name: id.into(),
            version: version.into(),
            file_size: 100,
            ..Default::default()
        }
    }

    #[test]
    fn newer_client_build_is_pushed_and_old_server_file_matched() {
        let client = [jar("create-1.21.1-6.0.5.jar", "create", "6.0.5")];
        let server = [jar("create-1.21.1-6.0.4.jar", "create", "6.0.4")];
        let d = compute_diff(&client, &server);
        assert_eq!(d.len(), 1);
        assert_eq!(d[0].status, DiffStatus::ClientNewer);
        assert_eq!(d[0].action, DiffAction::CopyToServer);
    }

    /// MezzConfig's "standalone" jars name no mod and end in a word after the
    /// version: 0.7.5 on the server and 0.7.6 in the pack were two mods, one
    /// to add and one to remove.
    #[test]
    fn two_builds_with_a_word_after_the_version_are_one_mod() {
        let jar = |f: &str, size: u64| ModInfo { file_name: f.into(), mod_name: "standaloneJar".into(), file_size: size, ..Default::default() };
        let client = [jar("mezz_config-1.21.1-neoforge-0.7.6-standalone.jar", 120)];
        let server = [jar("mezz_config-1.21.1-neoforge-0.7.5-standalone.jar", 110)];
        let d = compute_diff(&client, &server);
        assert_eq!(d.len(), 1, "{d:?}");
        assert_eq!(d[0].status, DiffStatus::ClientNewer);
        assert_eq!(d[0].action, DiffAction::CopyToServer);
        // Another loader's build of the same mod is another jar.
        let other = [jar("mezz_config-1.21.1-fabric-0.7.5-standalone.jar", 110)];
        assert_eq!(compute_diff(&client, &other).len(), 2);
    }

    /// Kotlin for Forge: the pack reads 5.13.0 from the mod inside, an older
    /// Hopper Server only has 5.13.0-all from the file name. Same file.
    #[test]
    fn a_file_with_the_same_name_is_in_sync_whatever_version_each_side_read() {
        let jar = |v: &str| ModInfo { file_name: "kotlinforforge-5.13.0-all.jar".into(), mod_id: "kotlinforforge".into(), version: v.into(), file_size: 100, ..Default::default() };
        let d = compute_diff(&[jar("5.13.0")], &[jar("5.13.0-all")]);
        assert_eq!(d.len(), 1);
        assert_eq!(d[0].status, DiffStatus::Same, "{d:?}");
        assert_eq!(d[0].action, DiffAction::Skip);
    }

    /// FastValus puts out release after release as
    /// "fastvalus-neoforge-1.21.1-22.0.1.jar", version 22.0.1.
    #[test]
    fn a_new_upload_under_the_same_name_and_version_is_an_update() {
        let jar = |size: u64| ModInfo { file_size: size, ..jar("fastvalus-neoforge-1.21.1-22.0.1.jar", "fastvalus", "22.0.1") };
        let d = compute_diff(&[jar(1_464_414)], &[jar(1_326_961)]);
        assert_eq!(d[0].status, DiffStatus::ClientNewer, "{d:?}");
        assert_eq!(d[0].action, DiffAction::CopyToServer);
        assert_eq!(compute_diff(&[jar(1_464_414)], &[jar(1_464_414)])[0].status, DiffStatus::Same);
        // A size nobody knows says nothing.
        assert_eq!(compute_diff(&[jar(1_464_414)], &[jar(0)])[0].status, DiffStatus::Same);
    }

    #[test]
    fn client_only_mods_default_to_skip() {
        let d = compute_diff(&[jar("sodium-0.6.jar", "sodium", "0.6")], &[]);
        assert_eq!(d[0].action, DiffAction::Skip);
        assert!(d[0].skip_reason.is_some());
    }

    #[test]
    fn list_matches_whole_words_only() {
        let skip = |f: &str, id: &str| compute_diff(&[jar(f, id, "1")], &[])[0].action;
        assert_eq!(skip("sodium-neoforge-0.8.13+mc1.21.1.jar", "sodium"), DiffAction::Skip);
        assert_eq!(skip("emi-1.1.18+1.21.1+neoforge.jar", "emi"), DiffAction::CopyToServer);
        assert_eq!(skip("toomanyrecipeviewers-0.9.2+mc.21.1.jar", "toomanyrecipeviewers"), DiffAction::CopyToServer);
        assert_eq!(skip("dynamic-fps-3.9+minecraft-1.21.0-neoforge.jar", "dynamic_fps"), DiffAction::Skip);
        assert_eq!(skip("Particular-1.21.1-NeoForge-1.2.jar", "particular"), DiffAction::Skip);
        assert_eq!(skip("alchemistry-1.21.1-3.0.jar", "alchemistry"), DiffAction::CopyToServer);
        assert_eq!(skip("premium_wood-1.0.jar", "premium_wood"), DiffAction::CopyToServer);
        assert_eq!(skip("jeiintegration-1.0.jar", "jeiintegration"), DiffAction::CopyToServer);
    }

    #[test]
    fn a_known_side_beats_the_list() {
        let mut a = jar("sodium-0.6.jar", "sodium", "0.6");
        a.side = "both".into();
        let d = compute_diff(&[a], &[]);
        assert_eq!(d[0].action, DiffAction::CopyToServer);
        assert!(d[0].skip_reason.is_none());
    }

    #[test]
    fn pack_author_exclusion_skips_but_not_when_already_on_server() {
        let mut a = jar("subtle-effects-1.0.jar", "subtle_fx", "1.0");
        a.wont_sync = Some("left out of server pack".into());
        let d = compute_diff(std::slice::from_ref(&a), &[]);
        assert_eq!(d[0].action, DiffAction::Skip);
        let d = compute_diff(&[a.clone()], &[a]);
        assert_eq!(d[0].status, DiffStatus::Same);
        assert!(d[0].skip_reason.is_none());
    }

    #[test]
    fn server_only_mods_are_left_alone() {
        let d = compute_diff(&[], &[jar("spark-1.10.jar", "spark", "1.10")]);
        assert_eq!(d[0].status, DiffStatus::OnlyServer);
        assert_eq!(d[0].action, DiffAction::Skip);
    }
}

/// Runs against the real TNP pack and its server on rig. Read-only.
/// `cargo test real_tnp -- --ignored --nocapture`
#[cfg(test)]
#[test]
#[ignore]
fn real_tnp() {
    use std::path::Path;
    crate::env::load(std::path::Path::new(".env"));
    let inst = crate::instances::load(Path::new(
        r"G:\Games\Minecraft\Curse\Instances\TNP Limitless 8",
    ))
    .unwrap();
    let mut client = crate::scan::scan_folder(&inst.mods_dir()).unwrap();
    let note = crate::serverpack::annotate(&mut client, &inst, &Default::default());
    println!("annotation: {note:?}");
    let server = crate::scan::scan_folder(Path::new(r"Q:\Minecraft\packs\TNP-LL8\mods")).unwrap();
    let d = compute_diff(&client, &server);
    println!("client {} jars, server {} jars", client.len(), server.len());
    for d in d.iter().filter(|d| d.status != DiffStatus::Same) {
        println!(
            "{:?} {:?} {} {:?} -> {:?}",
            d.status,
            d.action,
            d.mod_name,
            d.client.as_ref().map(|m| &m.version),
            d.server.as_ref().map(|m| &m.version)
        );
    }
    let start = std::time::Instant::now();
    let _ = crate::scan::scan_folder(Path::new(r"Q:\Minecraft\packs\TNP-LL8\mods")).unwrap();
    println!("server rescan took {:?}", start.elapsed());
}
