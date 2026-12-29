//! MCP tools for what the Mods and History tabs do by hand: pick a version,
//! lock, remove, and undo. Each goes through the same path as its button.

use crate::mcp_data::{find, json_reply};
use crate::store::Store;
use gpui_kit::*;
use hopper::backups::{self, Change, Set};
use hopper::instances::Instance;
use hopper::mcp::{Reply, text};
use serde_json::{Value, json};
use std::sync::mpsc::Sender;

pub fn answer(store: &Entity<Store>, name: &str, args: Value, reply: Sender<Reply>, cx: &mut App) {
    let inst = match find(store.read(cx), args["instance"].as_str().unwrap_or("")) {
        Ok(i) => i.clone(),
        Err(e) => {
            let _ = reply.send(Err(e));
            return;
        }
    };
    let store = store.clone();
    match name {
        "set_mod_versions" => set_versions(store, inst, args, reply, cx),
        "set_mods_locked" => {
            let _ = reply.send(set_locked(&store, &inst, &args, cx));
        }
        "remove_mods" => remove(store, inst, args, reply, cx),
        "history" => history(inst, args, reply, cx),
        "undo_history" => undo(store, inst, args, reply, cx),
        other => {
            let _ = reply.send(Err(format!("unknown tool {other}")));
        }
    }
}

/// `args[key]` as installed file names, each of them one the instance has.
fn files_arg(inst: &Instance, args: &Value, key: &str) -> Result<Vec<String>, String> {
    let files: Vec<&str> = args[key].as_array().map(|a| a.iter().filter_map(Value::as_str).collect()).unwrap_or_default();
    if files.is_empty() {
        return Err(format!("{key} is needed"));
    }
    files
        .iter()
        .map(|f| inst.addon_by_file(f).map(|a| a.file_name.clone()).ok_or_else(|| format!("{f} isn't in this instance (list_mods)")))
        .collect()
}

/// All of them go in as one update, so mods that need each other's new
/// versions pass the checks together.
fn set_versions(store: Entity<Store>, inst: Instance, args: Value, reply: Sender<Reply>, cx: &mut App) {
    let mut wanted = Vec::new();
    for c in args["changes"].as_array().into_iter().flatten() {
        let (Some(file), Some(version)) = (c["file"].as_str(), c["version_id"].as_u64()) else {
            let _ = reply.send(Err("each change needs file and version_id".into()));
            return;
        };
        let Some(a) = inst.addon_by_file(file) else {
            let _ = reply.send(Err(format!("{file} isn't in this instance (list_mods)")));
            return;
        };
        if a.project_id == 0 {
            let _ = reply.send(Err(format!("{file} isn't known on CurseForge or Modrinth, so it has no versions")));
            return;
        }
        if a.locked {
            let _ = reply.send(Err(format!("{} is locked (set_mods_locked unlocks it)", a.name)));
            return;
        }
        wanted.push((a.project_id, a.name.clone(), a.file_name.clone(), version));
    }
    if wanted.is_empty() {
        let _ = reply.send(Err("changes is needed".into()));
        return;
    }
    let looked = cx.background_spawn(async move {
        wanted
            .into_iter()
            .map(|(project_id, name, from, version)| {
                let file = hopper::source::file(project_id, version).map_err(|e| format!("{name}: {e:#}"))?;
                Ok(hopper::install::Update { project_id, name, from, file })
            })
            .collect::<Result<Vec<_>, String>>()
    });
    cx.spawn(async move |cx| {
        let r = looked.await.map(|updates| {
            let said: Vec<String> = updates.iter().map(|u| format!("{} -> {}", u.from, u.file.file_name)).collect();
            store.update(cx, |s, _| s.run_updates(&inst.root, updates));
            vec![text(format!(
                "Changing in Hopper (a task): {}. A change that would stop the game starting is refused there; list_mods shows the result.",
                said.join(", ")
            ))]
        });
        let _ = reply.send(r);
    })
    .detach();
}

fn set_locked(store: &Entity<Store>, inst: &Instance, args: &Value, cx: &mut App) -> Reply {
    let files = files_arg(inst, args, "files")?;
    let locked = args["locked"].as_bool().ok_or("locked is needed")?;
    store.update(cx, |s, cx| {
        let r = s.set_locked_many(&inst.root, &files, locked);
        cx.notify();
        r
    })?;
    // The CurseForge app keeps its own lock list.
    let root = inst.root.clone();
    store.read(cx).spawn(move || {
        if let Err(e) = Instance::update_on_disk(&root, |i| {
            if let Err(e) = hopper::cf_instance::write_locks(i) {
                log::warn!("writing CurseForge locks for {}: {e:#}", i.name);
            }
        }) {
            log::warn!("saving locks: {e:#}");
        }
        crate::store::Msg::InstanceChanged(root)
    });
    Ok(vec![text(format!("{} {}.", if locked { "Locked" } else { "Unlocked" }, files.join(", ")))])
}

fn remove(store: Entity<Store>, inst: Instance, args: Value, reply: Sender<Reply>, cx: &mut App) {
    let queued = files_arg(&inst, &args, "files").and_then(|files| {
        let n = files.len();
        store.read(cx).queue_remove(&inst.root, files).map(|slot| (slot, n)).ok_or_else(|| "That instance is gone.".to_string())
    });
    let (slot, n) = match queued {
        Ok(q) => q,
        Err(e) => {
            let _ = reply.send(Err(e));
            return;
        }
    };
    cx.spawn(async move |cx| {
        let r = match crate::store::work_done(cx.background_executor().clone(), slot).await {
            None => Err("Cancelled in Hopper; nothing was removed.".to_string()),
            Some(done) => {
                store.update(cx, |s, cx| {
                    s.removed(&inst.root, &done, cx);
                    cx.notify();
                });
                match &done.error {
                    Some(e) => Err(e.clone()),
                    None => Ok(vec![text(format!("Removed {n}. history lists them; undo_history puts them back."))]),
                }
            }
        };
        let _ = reply.send(r);
    })
    .detach();
}

/// Records of a whole server moving or a backup being restored have no Undo.
fn undoable(c: &Change) -> bool {
    !matches!(c, Change::Moved | Change::Copied | Change::Restored)
}

fn set_id(s: &Set) -> String {
    s.dir.file_name().unwrap_or_default().to_string_lossy().into_owned()
}

fn history(inst: Instance, args: Value, reply: Sender<Reply>, cx: &mut App) {
    let limit = args["limit"].as_u64().unwrap_or(20).clamp(1, 200) as usize;
    cx.background_spawn(async move {
        let v: Vec<Value> = backups::history(&inst.root)
            .iter()
            .take(limit)
            .map(|s| {
                json!({
                    "id": set_id(s),
                    "date": hopper::time::iso_from_secs(s.when),
                    "modpack_update": s.pack.is_some(),
                    "minecraft_change": s.minecraft.is_some(),
                    "entries": s.files.iter().map(|f| json!({
                        "name": f.name,
                        "path": f.restore_to,
                        "change": format!("{:?}", f.change),
                        "now": f.now,
                        "by": f.who.as_ref().map(|w| w.name.clone()),
                        "can_undo": undoable(&f.change),
                    })).collect::<Vec<_>>(),
                })
            })
            .collect();
        let _ = reply.send(json_reply(json!(v)));
    })
    .detach();
}

fn undo(store: Entity<Store>, inst: Instance, args: Value, reply: Sender<Reply>, cx: &mut App) {
    let Some(id) = args["id"].as_str().map(str::to_string) else {
        let _ = reply.send(Err("id is needed (history)".into()));
        return;
    };
    let names: Option<Vec<String>> = args["names"].as_array().map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect());
    let root = inst.root.clone();
    let found = cx.background_spawn(async move {
        let set = backups::history(&root).into_iter().find(|s| set_id(s) == id).ok_or("No such History entry (history)")?;
        let files: Vec<_> = set
            .files
            .iter()
            .filter(|f| undoable(&f.change) && names.as_ref().is_none_or(|n| n.contains(&f.name)))
            .cloned()
            .collect();
        if files.is_empty() {
            return Err("Nothing there to undo".to_string());
        }
        // Undoing all of a pack update or Minecraft change moves the version
        // back too; part of one doesn't.
        let (pack, mc) = if names.is_none() { (set.pack, set.minecraft) } else { (None, None) };
        Ok((files, pack, mc))
    });
    cx.spawn(async move |cx| {
        let r = match found.await {
            Err(e) => Err(e),
            Ok((files, pack, mc)) => {
                let slot = cx.update(|cx| crate::history_view::queue_undo(store.read(cx), &inst.root, files, pack, mc));
                match slot {
                    None => Err("That instance is gone.".to_string()),
                    Some(slot) => match crate::store::work_done(cx.background_executor().clone(), slot).await {
                        None => Err("Cancelled in Hopper; nothing changed.".to_string()),
                        Some(u) => {
                            cx.update(|cx| crate::history_view::undone(&store, &inst.root, &u.done, cx));
                            json_reply(json!({
                                "undone": u.done.iter().map(|p| p.display().to_string()).collect::<Vec<_>>(),
                                "errors": u.errors,
                                "get_from_website": u.website.iter().map(|(f, w)| json!({ "name": f.name, "page": w.url })).collect::<Vec<_>>(),
                            }))
                        }
                    },
                }
            }
        };
        let _ = reply.send(r);
    })
    .detach();
}
