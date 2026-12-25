//! The toast after an update, and its Undo.

use crate::store::{Store, StoreEvent};
use gpui_kit::component::button::Button;
use gpui_kit::component::notification::Notification;
use gpui_kit::component::{
    Disableable as _, Sizable as _, WindowExt as _, h_flex,
};
use gpui_kit::*;
use hopper::cf;
use hopper::install::{Added, Need, Update, held_reason};
use hopper::instances::Addon;
use hopper::pack_where::row_key;
use hopper::update_list::in_class;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use super::actions::find_backup;

/// A mod an update replaced: its entry and file before, and where the old
/// file went.
#[derive(Clone)]
struct Replaced {
    old: Addon,
    original: PathBuf,
    backup: PathBuf,
}

/// What a batch of updates replaced, taken before it starts so the toast can
/// name the versions and Undo can put the old files back.
pub(crate) struct UpdateWatch {
    root: PathBuf,
    olds: Vec<(Addon, PathBuf)>,
    labels: HashMap<u64, (String, String, String)>,
    /// The ones asked for; the rest may come along because one needs them.
    asked: HashSet<u64>,
    since: u64,
}

impl UpdateWatch {
    pub(crate) fn capture(store: &Store, root: &Path, updates: &[Update], global: bool) -> Self {
        // What the toast names once it's done.
        let asked: HashSet<u64> = updates.iter().map(|u| u.project_id).collect();
        store.forget_update_extras(root, &asked);
        let listed: Vec<&Update> = store.updates(root).and_then(|u| u.ready()).map(|l| l.iter().filter(|u| !asked.contains(&u.project_id)).collect()).unwrap_or_default();
        let all: Vec<&Update> = updates.iter().chain(listed).collect();
        // Each mod as it is now, where its file is, and what the toast calls
        // its update.
        let (mut olds, mut labels) = (Vec::new(), HashMap::new());
        if let Some(inst) = store.instance(root).filter(|_| !global) {
            for (a, u) in replaced_entries(&inst.addons, &all) {
                let (from, to) = u.versions();
                labels.insert(u.project_id, (u.name.clone(), from, to));
                olds.push((a.clone(), inst.addon_path(a)));
            }
        }
        // Backup folders are named by the second; allow for a tick.
        let since = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs())
            .saturating_sub(1);
        UpdateWatch { root: root.to_path_buf(), olds, labels, asked, since }
    }

    /// Call after the updates were handed to the store: waits for the update
    /// job (and anything else on the instance) to end, then shows the toast.
    pub(crate) fn start(self, store: &Entity<Store>, window: &mut Window, cx: &mut App) {
        let UpdateWatch { root, olds, labels, asked, since } = self;
        if olds.is_empty() || !store.read(cx).queues_updates(&root) {
            return;
        }
        let store = store.clone();
        window
            .spawn(cx, async move |cx| {
                loop {
                    cx.background_executor().timer(std::time::Duration::from_millis(300)).await;
                    let Ok(done) = cx.update(|_, cx| {
                        let s = store.read(cx);
                        !s.queues_updates(&root) && !s.is_busy(&root)
                    }) else {
                        return;
                    };
                    if done {
                        break;
                    }
                }
                // The saved instance says which files changed.
                let r2 = root.clone();
                let Ok((mut added, mut needs)) = cx.update(|_, cx| store.read(cx).update_extras(&root)) else { return };
                added.retain(|a| a.needed_by.iter().any(|p| asked.contains(p)));
                needs.retain(|n| asked.contains(&n.for_project));
                let sum = cx.background_spawn(async move { BulkSum::read(&r2, olds, since, &labels, &asked) }).await;
                let Some(mut sum) = sum else { return };
                sum.brought.extend(added.iter().map(|a| a.name.clone()));
                (sum.added, sum.need) = (added, needs.into_iter().next());
                cx.update(|window, cx| sum.notify(store, root, window, cx)).ok();
            })
            .detach();
    }
}

/// The instance's entry each update replaces, each entry once. A mod's goes
/// by project. A pack's goes by the file: one project can sit in two folders
/// at two versions, and the copy outside the instance (Paxi's) has no entry
/// here, so matching by project counted the instance's twice.
fn replaced_entries<'a, 'u>(addons: &'a [Addon], updates: &[&'u Update]) -> Vec<(&'a Addon, &'u Update)> {
    let mut seen = HashSet::new();
    updates
        .iter()
        .filter_map(|&u| {
            let file = row_key(&u.from);
            let at = addons.iter().position(|a| {
                a.project_id == u.project_id && !a.locked && (in_class(a, cf::CLASS_MODS) || row_key(&a.file_name) == file)
            })?;
            seen.insert(at).then(|| (&addons[at], u))
        })
        .collect()
}

/// Starts `updates` on an instance and toasts how it went, with Undo. For
/// update buttons outside the mod list (mod page, version picker).
pub(crate) fn run_updates_toasted(store: &Entity<Store>, root: &Path, updates: Vec<Update>, window: &mut Window, cx: &mut App) {
    let watch = UpdateWatch::capture(store.read(cx), root, &updates, false);
    store.read(cx).run_updates(root, updates);
    watch.start(store, window, cx);
}

/// How a reviewed Update all went.
struct BulkSum {
    updated: usize,
    failed: usize,
    /// Waiting for Hopper's download window (website-only files).
    web: usize,
    replaced: Vec<Replaced>,
    /// What each updated mod went from and to, in list order: name, old
    /// version, new version.
    changes: Vec<(String, String, String)>,
    /// Updated because one of those needed it, by name.
    brought: Vec<String>,
    /// The names of the ones asked for that didn't update.
    stayed: Vec<String>,
    /// Installed because a new version needs it.
    added: Vec<Added>,
    /// A mod a held update is short of, to go and get.
    need: Option<Need>,
}

/// Marks the "Updated ..." toast so its timer can close it.
struct UpdatedToast;

/// How long the update toast stays: long enough to read the names and reach
/// for Undo (the kit's own autohide is 5 s).
const UPDATED_TOAST_SECS: u64 = 15;

/// The toast's words: the mod and its versions, or the first mod and how
/// many more. `brought` came along; `failed` (with `why` when it's one the
/// job explained) and `web` add what didn't go through.
fn updated_text(changes: &[(String, String, String)], brought: &[String], failed: usize, why: Option<&str>, web: usize) -> String {
    // Nothing went in and there's one reason: that is the whole message.
    if let (true, 1, 0, Some(why)) = (changes.is_empty(), failed, web, why) {
        return format!("{why}.");
    }
    let mut text = match changes {
        [] => "Updated 0 mods".to_string(),
        [first, rest @ ..] => {
            let (name, from, to) = first;
            let one = match (from.as_str(), to.as_str()) {
                ("", "") => format!("Updated {name}"),
                // File names that don't say a version: "yours" isn't one.
                ("" | "yours", to) => format!("Updated {name} to {to}"),
                (from, "") => format!("Updated {name} from {from}"),
                (from, to) => format!("Updated {name} {from} to {to}"),
            };
            match rest.len() {
                0 => one,
                n => format!("{one} and {n} more"),
            }
        }
    };
    if !brought.is_empty() {
        text.push_str(&format!(", plus {}, needed for it", brought.join(" and ")));
    }
    if failed > 0 && why.is_none() {
        text.push_str(&format!(", {failed} not updated (the task list says why)"));
    }
    if web > 0 {
        text.push_str(&format!(", {web} coming from the website"));
    }
    text.push('.');
    if let Some(why) = why.filter(|_| failed > 0) {
        text.push_str(&format!(" {why}."));
        if failed > 1 {
            text.push_str(&format!(" {} more in the task list.", failed - 1));
        }
    }
    text
}

impl BulkSum {
    /// Reads the saved instance and the backups (off the UI thread).
    /// `labels` is each update's name and versions, by project.
    fn read(root: &Path, olds: Vec<(Addon, PathBuf)>, since: u64, labels: &HashMap<u64, (String, String, String)>, asked: &HashSet<u64>) -> Option<Self> {
        let after = hopper::instances::load(root)?;
        let web: HashSet<u64> = hopper::modpack::pending_downloads(&after).iter().map(|p| p.project_id).collect();
        let mut sum = BulkSum { updated: 0, failed: 0, web: 0, replaced: Vec::new(), changes: Vec::new(), brought: Vec::new(), stayed: Vec::new(), added: Vec::new(), need: None };
        for (old, original) in olds {
            let now = after.addons.iter().find(|a| a.project_id == old.project_id);
            match now {
                Some(a) if a.file_id != old.file_id || a.file_name != old.file_name => {
                    sum.updated += 1;
                    if asked.contains(&old.project_id) {
                        sum.changes.push(labels.get(&old.project_id).cloned().unwrap_or_else(|| (old.name.clone(), String::new(), String::new())));
                    } else {
                        sum.brought.push(old.name.clone());
                    }
                    // None when the new file took the old one's name, or the
                    // game still holds the old one.
                    if let Some(backup) = find_backup(root, &original, since) {
                        sum.replaced.push(Replaced { old, original, backup });
                    }
                }
                // Offered, not asked for: nothing to report.
                _ if !asked.contains(&old.project_id) => {}
                _ if web.contains(&old.project_id) => sum.web += 1,
                _ => {
                    sum.failed += 1;
                    sum.stayed.push(old.name.clone());
                }
            }
        }
        Some(sum)
    }

    /// "Updated Sodium 0.5.1 to 0.5.2 and 2 more", with Undo when the old
    /// files can go back. Stays 15 s, or until closed.
    fn notify(self, store: Entity<Store>, root: PathBuf, window: &mut Window, cx: &mut App) {
        // Newest job first: the one that just ran.
        let notes: Vec<String> = store.read(cx).jobs().snapshot().into_iter().rev().flat_map(|j| j.notes).collect();
        let why = self.stayed.iter().find_map(|n| held_reason(&notes, n));
        let text = updated_text(&self.changes, &self.brought, self.failed, why.as_deref(), self.web);
        // One key per toast: a second Update all doesn't replace this one,
        // and the timer below closes only its own.
        let key = SharedString::from(format!("{}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis())));
        let note = if self.failed > 0 { Notification::warning(text) } else { Notification::success(text) };
        let note = note.id1::<UpdatedToast>(key.clone()).autohide(false);
        let timer_key = key;
        window
            .spawn(cx, async move |cx| {
                cx.background_executor().timer(std::time::Duration::from_secs(UPDATED_TOAST_SECS)).await;
                cx.update(|window, cx| window.remove_notification1::<UpdatedToast>(timer_key, cx)).ok();
            })
            .detach();
        let (replaced, added, need) = (self.replaced, self.added, self.need);
        if replaced.is_empty() && need.is_none() {
            window.push_notification(note, cx);
            return;
        }
        let undone = Rc::new(std::cell::Cell::new(false));
        let note = note.content(move |_, _, cx| {
            let find = need.clone().map(|n| {
                let (store, root) = (store.clone(), root.clone());
                Button::new("find-needed").small().label(format!("Find {}", crate::widgets::short_label(&n.name, 28))).on_click(cx.listener(move |note, _, window, cx| {
                    let (root, text) = (root.clone(), n.search.clone());
                    store.update(cx, |_, cx| {
                        cx.emit(match n.project {
                            0 => StoreEvent::Find { root, text },
                            project => StoreEvent::Peek { root, project },
                        })
                    });
                    note.dismiss(window, cx);
                }))
            });
            let undo = (!replaced.is_empty()).then(|| {
                let (store, root, replaced, added, undone) = (store.clone(), root.clone(), replaced.clone(), added.clone(), undone.clone());
                Button::new("undo-update")
                    .small()
                    .label("Undo")
                    .disabled(undone.get())
                    .on_click(cx.listener(move |note, _, window, cx| {
                        if !undone.replace(true) {
                            undo_update(&store, root.clone(), replaced.clone(), added.clone(), window, cx);
                        }
                        note.dismiss(window, cx);
                    }))
            });
            h_flex().w_full().flex_wrap().justify_end().gap_2().pt_2().children(find).children(undo).into_any_element()
        });
        window.push_notification(note, cx);
    }
}

/// Puts the old files of an Update all back, and takes out the mods that came
/// only for those. The new files go to backups too, so nothing is lost either
/// way.
fn undo_update(store: &Entity<Store>, root: PathBuf, items: Vec<Replaced>, added: Vec<Added>, window: &mut Window, cx: &mut App) {
    let s = store.read(cx);
    let Some(mut inst) = s.instance(&root).cloned() else {
        window.push_notification(Notification::error("That instance is gone."), cx);
        return;
    };
    s.spawn_instance_job(&root, "Undoing update", move |job| {
        crate::store::fresh(&mut inst);
        let mut back = 0;
        let mut restored = HashSet::new();
        for it in &items {
            if !hopper::backups::exists(&it.backup) {
                job.note(format!("{}: it isn't in History any more", it.old.name));
                continue;
            }
            // Kept as a note of where to get it: download it again first.
            if let Err(e) = hopper::backups::materialize(&it.backup) {
                job.note(format!("{e:#}"));
                continue;
            }
            if let Some(i) = inst.addons.iter().position(|a| a.project_id == it.old.project_id) {
                let path = inst.addon_path(&inst.addons[i]);
                if path == it.original {
                    job.note(format!("{}: the new file has the old one's name; left it", it.old.name));
                    continue;
                }
                if path.exists() {
                    hopper::sync::backup_into(&inst.root, &path)?;
                }
                inst.addons.remove(i);
            }
            if it.original.exists() {
                job.note(format!("{} is back already; left it alone", it.original.display()));
            } else if std::fs::rename(&it.backup, &it.original).is_err() {
                std::fs::copy(&it.backup, &it.original)?;
                std::fs::remove_file(&it.backup)?;
            }
            inst.addons.retain(|a| !a.file_name.eq_ignore_ascii_case(&it.old.file_name));
            inst.addons.push(it.old.clone());
            restored.insert(it.old.project_id);
            back += 1;
        }
        // One whose update stays still needs it.
        for new in added.iter().filter(|a| !a.needed_by.is_empty() && a.needed_by.iter().all(|p| restored.contains(p))) {
            let Some(i) = inst.addons.iter().position(|a| a.project_id == new.project_id) else { continue };
            let path = inst.addon_path(&inst.addons[i]);
            if path.exists() {
                hopper::sync::backup_into(&inst.root, &path)?;
            }
            let keys = [hopper::groupkey::addon_key(&inst.addons[i]), format!("p:{}", new.project_id)];
            hopper::onlyhere::share(&mut inst, &keys);
            inst.addons.remove(i);
        }
        inst.save()?;
        job.detail(format!("Rolled back {back} files"));
        Ok(crate::store::Msg::InstanceChanged(inst.root.clone()))
    });
    // Once it's done, look for updates again so the undone ones are offered.
    let store = store.clone();
    window
        .spawn(cx, async move |cx| {
            loop {
                cx.background_executor().timer(std::time::Duration::from_millis(300)).await;
                let Ok(busy) = cx.update(|_, cx| store.read(cx).is_busy(&root)) else { return };
                if !busy {
                    break;
                }
            }
            cx.update(|_, cx| {
                store.update(cx, |s, cx| {
                    s.check_updates(&root, true);
                    cx.notify();
                })
            })
            .ok();
        })
        .detach();
}

#[cfg(test)]
mod tests {
    use super::{Addon, Update, cf};

    #[test]
    fn a_pack_in_two_folders_is_counted_once() {
        let entry = |project_id, file: &str, class_id| Addon { project_id, file_name: file.into(), class_id, ..Default::default() };
        let up = |project_id, from: &str| Update { project_id, name: String::new(), from: from.into(), file: Default::default() };
        let addons = [entry(1, "Stone-1.1.zip", cf::CLASS_RESOURCE_PACKS), entry(2, "sodium-2.jar", cf::CLASS_MODS)];
        let replaced = |ups: &[Update]| -> Vec<(String, String)> {
            super::replaced_entries(&addons, &ups.iter().collect::<Vec<_>>())
                .into_iter()
                .map(|(a, u)| (a.file_name.clone(), u.from.clone()))
                .collect()
        };
        // Paxi's older copy is no entry of the instance's.
        assert_eq!(replaced(&[up(1, "Stone-1.0.zip"), up(1, "Stone-1.1.zip")]), [("Stone-1.1.zip".to_string(), "Stone-1.1.zip".to_string())]);
        assert!(replaced(&[up(1, "Stone-1.0.zip")]).is_empty());
        // A mod goes by project, once.
        assert_eq!(replaced(&[up(2, "sodium-1.jar"), up(2, "sodium-2.jar")]).len(), 1);
    }

    #[test]
    fn updated_toast_names_the_mod_and_versions() {
        let c = |n: &str, a: &str, b: &str| (n.to_string(), a.to_string(), b.to_string());
        assert_eq!(super::updated_text(&[c("Sodium", "0.5.1", "0.5.2")], &[], 0, None, 0), "Updated Sodium 0.5.1 to 0.5.2.");
        assert_eq!(
            super::updated_text(&[c("Sodium", "0.5.1", "0.5.2"), c("Lithium", "1", "2"), c("Iris", "3", "4")], &[], 0, None, 0),
            "Updated Sodium 0.5.1 to 0.5.2 and 2 more."
        );
        assert_eq!(super::updated_text(&[c("Pack", "yours", "2026-11-02")], &[], 0, None, 0), "Updated Pack to 2026-11-02.");
        assert_eq!(super::updated_text(&[c("Iris", "", "")], &[], 1, None, 2), "Updated Iris, 1 not updated (the task list says why), 2 coming from the website.");
        assert_eq!(super::updated_text(&[], &[], 2, None, 0), "Updated 0 mods, 2 not updated (the task list says why).");
        let notes = vec!["Vista: not updated, because Vista only works with Moonlight Lib 3.9.7 or newer; you have 3.9.6.".to_string()];
        let why = hopper::install::held_reason(&notes, "Vista").unwrap();
        assert_eq!(super::updated_text(&[], &[], 1, Some(&why), 0), "Vista wasn't updated: it only works with Moonlight Lib 3.9.7 or newer; you have 3.9.6.");
        assert_eq!(
            super::updated_text(&[c("Vista", "7.0.0", "7.1.0")], &["Moonlight Lib".to_string()], 0, None, 0),
            "Updated Vista 7.0.0 to 7.1.0, plus Moonlight Lib, needed for it."
        );
    }
}
