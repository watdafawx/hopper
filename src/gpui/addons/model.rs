//! What the table shows: the offers, the rows and filters, and the disk reads behind them.

use super::{AddonsView, Show, SortCol, Row, in_class};
use crate::store::Store;
use gpui_kit::*;
use hopper::cf;
use hopper::install::Update;
use hopper::instances::{Addon, Instance};
use hopper::model::DiffEntry;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

/// The updates the table offers. Mods: one per project. Packs and shaders:
/// one per file, because one project can sit in several folders (the
/// instance's resourcepacks and Paxi's), each copy at its own version, and
/// each row must show and update its own copy only.
#[derive(Default, Clone)]
pub(crate) struct Offers {
    pub(super) by_pid: HashMap<u64, Update>,
    by_file: Option<HashMap<String, Update>>,
}

impl Offers {
    pub(crate) fn by_project(m: HashMap<u64, Update>) -> Self {
        Self { by_pid: m, by_file: None }
    }

    /// Keyed by the file each offer replaces (see `pack_where::row_key`).
    pub(crate) fn by_file(m: HashMap<String, Update>) -> Self {
        Self { by_pid: HashMap::new(), by_file: Some(m) }
    }

    pub(crate) fn get(&self, a: &Addon) -> Option<&Update> {
        match &self.by_file {
            Some(m) => m.get(&hopper::pack_where::row_key(&a.file_name)),
            None => self.by_pid.get(&a.project_id),
        }
    }

    pub(crate) fn contains(&self, a: &Addon) -> bool {
        self.get(a).is_some()
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.by_file.as_ref().map_or(self.by_pid.is_empty(), HashMap::is_empty)
    }

    pub(crate) fn len(&self) -> usize {
        self.by_file.as_ref().map_or(self.by_pid.len(), HashMap::len)
    }

    /// Adds one offer: by the file it replaces, or by project for mods.
    pub(crate) fn add(&mut self, u: Update) {
        match &mut self.by_file {
            Some(m) => {
                m.insert(hopper::pack_where::row_key(&u.from), u);
            }
            None => {
                self.by_pid.insert(u.project_id, u);
            }
        }
    }

    pub(crate) fn retain(&mut self, mut keep: impl FnMut(&mut Update) -> bool) {
        match &mut self.by_file {
            Some(m) => m.retain(|_, u| keep(u)),
            None => self.by_pid.retain(|_, u| keep(u)),
        }
    }
}

/// What the table shows, built from the store and the disk when the
/// instance, its updates or the jobs change, and kept between frames: the
/// store redraws every 50 ms while jobs run, and scrolling redraws every
/// frame, so nothing here may read files or clone the instance per frame.
#[derive(Default)]
pub(crate) struct Table {
    /// Fingerprint of the store state it was built from.
    pub(crate) sig: Option<u64>,
    pub(crate) inst: Option<Rc<Instance>>,
    /// Pending updates of this tab's class (see [`Offers`]).
    pub(crate) updates: Rc<Offers>,
    /// On a Hopper Server: newer files of mods the pack ships. Each row's
    /// own Update offers them (after a confirm); they're never in
    /// `updates`, so Update all and the counts leave them out.
    pub(crate) pack_ups: Rc<Offers>,
    /// Projects whose installed file the author archived.
    pub(crate) archived: Rc<HashSet<u64>>,
    /// Lower-case resource pack files switched on in game.
    pub(crate) active_rp: Rc<HashSet<String>>,
    /// The shader pack on in game, as options say it.
    pub(crate) shader: Option<String>,
    pub(crate) has_shader_loader: bool,
    /// Other locations holding the same file, by lower-case file name
    /// (resource and data packs), read when the table is built.
    pub(crate) also: Rc<HashMap<String, String>>,
    /// Resource packs in use: each addon's place in game order (1 = top).
    pub(crate) rank: Rc<HashMap<usize, usize>>,
    /// The filtered, sorted rows, and the filters they are for.
    pub(crate) rows: Rc<Vec<Row>>,
    pub(crate) rows_for: Option<RowsKey>,
    /// Some row has a side (client / server / both): else no Side column.
    pub(crate) has_side: bool,
    /// Mods in twice with only one copy on: the shown copy's file → the
    /// other copies (hidden rows, behind its "Old copy" chip).
    pub(crate) extra: Rc<HashMap<String, Vec<String>>>,
    /// What rows asked the disk, kept till the rows are built again (a row
    /// draws on every frame): a jar's version by file, and whether a pack's
    /// own icon file is there.
    pub(super) versions: RefCell<HashMap<String, String>>,
    pub(super) icon_files: RefCell<HashMap<String, bool>>,
}

/// `read`'s answer for `key`, asked once while `cache` holds it.
pub(super) fn kept<V: Clone>(cache: &RefCell<HashMap<String, V>>, key: &str, read: impl FnOnce() -> V) -> V {
    if let Some(v) = cache.borrow().get(key) {
        return v.clone();
    }
    let v = read();
    cache.borrow_mut().insert(key.to_string(), v.clone());
    v
}

/// The view's filters and sort, as the rows were built for them.
#[derive(Clone, PartialEq)]
pub(crate) struct RowsKey {
    query: String,
    show: Show,
    added_only: bool,
    /// The "Config changed" filter, with how many mods it keeps (the
    /// config index arriving rebuilds the rows).
    cfg_changed: Option<usize>,
    show_copies: bool,
    /// The "also in" map changed (copies to fold).
    also: usize,
    updates_first: bool,
    yours_first: bool,
    sort: (SortCol, bool),
    /// Files being removed changed (see `removing`).
    removing: u64,
}

/// The instance's part of [`fingerprint`]: hundreds of mods, so it's kept
/// till the store's instances change (`Store::inst_rev`).
fn inst_print(inst: &Instance) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    (&inst.name, &inst.loader, &inst.game_version).hash(&mut h);
    inst.pack.as_ref().map(|p| (p.project_id, p.file_id)).hash(&mut h);
    inst.mod_profiles.len().hash(&mut h);
    // "Only on this PC": the selection bar reads it from the table's copy.
    inst.only_here.keys().for_each(|k| k.hash(&mut h));
    for a in &inst.addons {
        (a.project_id, a.shown_as, a.file_id, &a.file_name, &a.name, &a.author, &a.icon).hash(&mut h);
        (a.enabled, a.from_pack, a.locked, a.class_id, &a.env, &a.date_added).hash(&mut h);
        (&a.mr_project, &a.page, &a.locked_version, &a.doubt).hash(&mut h);
    }
    h.finish()
}

/// Everything the table shows from the store, hashed: a different value
/// means the table must be rebuilt. Cheap (no I/O).
fn fingerprint(store: &Store, root: &Path, class: u32, inst: u64) -> Option<u64> {
    store.instance(root)?;
    let mut h = std::collections::hash_map::DefaultHasher::new();
    (root, class, inst).hash(&mut h);
    // Modrinth's word on untagged mods' sides landed.
    hopper::modsides::generation().hash(&mut h);
    // Switches waiting for the game show on the switch and in the notice.
    let mut waiting: Vec<_> = store.waiting_switches(root).into_iter().flatten().collect();
    waiting.sort();
    waiting.hash(&mut h);
    match store.updates(root) {
        None => 0u8.hash(&mut h),
        Some(u) => {
            (1u8, u.checking, &u.error).hash(&mut h);
            for x in u.ready().into_iter().flatten() {
                (x.project_id, x.file.id).hash(&mut h);
            }
        }
    }
    for u in store.pack_offers(root) {
        (u.project_id, u.file.id).hash(&mut h);
    }
    store.pack_newer(root).hash(&mut h);
    if let Some(s) = store.archived(root) {
        let mut ids: Vec<&u64> = s.iter().collect();
        ids.sort();
        ids.hash(&mut h);
    }
    // The game writes options.txt (resource packs, shaders) as it runs.
    store.running(root).is_some().hash(&mut h);
    // Jobs that ended may have changed the folders (dropped jars, identify).
    for j in store.jobs().snapshot() {
        if j.done {
            j.id.hash(&mut h);
        }
    }
    // The Server column is about the pack's server.
    let server = store.server_of(root).map_or(root, |s| s.root.as_path());
    (store.server_rev(server), store.settings().mods_server_column).hash(&mut h);
    for l in store.remote_loose(root) {
        (&l.file, &l.icon).hash(&mut h);
    }
    Some(h.finish())
}

/// How many rows of `class` the table lists: an old copy left off beside
/// the one that's on is one row (see [`Table::extra`]).
pub(crate) fn shown_count(inst: &Instance, class: u32) -> usize {
    let n = inst.addons.iter().filter(|a| in_class(a, class)).count();
    if class != cf::CLASS_MODS {
        return n;
    }
    n - hopper::install::off_copies(&inst.addons).values().map(Vec::len).sum::<usize>()
}

/// `file` is an older copy folded into another row (see [`Table::extra`]).
pub(super) fn hidden_copy(extra: &HashMap<String, Vec<String>>, file: &str) -> bool {
    extra.values().any(|v| v.iter().any(|f| f == file))
}

/// What the Server column was compared for: the server's revision and each
/// mod's file, state and version.
fn marks_key(store: &Store, inst: &Instance, server: &std::path::Path) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    store.server_rev(server).hash(&mut h);
    for a in &inst.addons {
        (&a.file_name, a.enabled, a.file_id).hash(&mut h);
    }
    h.finish()
}

/// The "Config changed" count, with the list and config index it's of.
pub(super) type CfgCount = Option<(Rc<Instance>, Arc<crate::config_view::InstIndex>, usize)>;

/// The Server column's comparison: the server's folder, the [`marks_key`]
/// it was made for, and each mod's state by file.
pub(super) type Marks = Option<(PathBuf, u64, HashMap<String, DiffEntry>)>;

/// Puts a finished compare on the Server column, unless a newer one started
/// meanwhile. A failed one forgets its key, so the next rebuild of the table
/// (the tab opened again, a change) tries again. True when the column changed.
fn take_marks(marks: &mut Marks, key: u64, r: Result<Vec<(String, DiffEntry)>, String>) -> bool {
    if !marks.as_ref().is_some_and(|(_, k, _)| *k == key) {
        return false;
    }
    match r {
        Ok(found) => {
            // By the pack's jar, a turned-off one included: its row has no
            // pack side, so keying by that left its card on "Comparing…"
            // for good.
            if let Some((_, _, m)) = marks {
                *m = found.into_iter().collect();
            }
            true
        }
        Err(e) => {
            log::debug!("addons: comparing with the server: {e}");
            *marks = None;
            false
        }
    }
}

impl AddonsView {
    /// Rebuilds the table when what it shows changed in the store (or
    /// always, with `force`). All the disk reads the table needs happen
    /// here, never while rendering.
    pub(crate) fn sync(&mut self, force: bool, cx: &mut Context<Self>) {
        let _t = crate::frame_log::span("addons.sync");
        // The last crash's mods, for their tag (read once, then cached). A
        // server's crash has its own strip on the Servers page.
        if let Some(root) = self.root.clone().filter(|_| !self.server) {
            let c = self.store.update(cx, |s, _| s.crash(&root).cloned());
            // A mod turned off since the crash isn't marked any more (read
            // only when there was one: this runs on every store change).
            let off: HashSet<String> = match c {
                Some(_) => self
                    .store
                    .read(cx)
                    .instance(&root)
                    .map(|i| i.addons.iter().filter(|a| !a.enabled).map(|a| a.file_name.trim_end_matches(".disabled").to_lowercase()).collect())
                    .unwrap_or_default(),
                None => HashSet::new(),
            };
            let mods_dir = root.join("mods");
            let stop = c.as_ref().and_then(|c| {
                let st = c.stopped.clone()?;
                if off.contains(&st.file_name.trim_end_matches(".disabled").to_lowercase()) {
                    return None;
                }
                // Worked around: its item's switch is off in its config.
                if c.switched_off.iter().any(|s| s.mod_id.eq_ignore_ascii_case(&st.mod_id)) {
                    return None;
                }
                let changed = c.suspects.iter().find(|s| s.file_name == st.file_name).and_then(|s| s.changed.clone());
                // Put back already: the older copy left backups for the mods folder.
                let back = changed.as_ref().is_some_and(|ch| {
                    !hopper::backups::exists(&ch.backup) && ch.backup.file_name().is_some_and(|n| mods_dir.join(n).exists())
                });
                (!back).then_some((st, changed))
            });
            if stop != self.crash_stop {
                self.crash_stop = stop;
                cx.notify();
            }
            let now: HashMap<String, String> = c
                .map(|c| {
                    c.suspects
                        .iter()
                        .filter(|s| !off.contains(&s.file_name.trim_end_matches(".disabled").to_lowercase()))
                        .map(|s| {
                            let file = s.file_name.trim_end_matches(".disabled").to_lowercase();
                            (file, format!("{} in the last crash. {} (Logs & crashes has more.)", s.certainty.label(), s.why))
                        })
                        .collect()
                })
                .unwrap_or_default();
            if now != self.crashed {
                self.crashed = now;
                cx.notify();
            }
        }
        let Some(root) = self.root.clone() else {
            self.table = Table::default();
            return;
        };
        let rev = self.store.read(cx).inst_rev();
        let print = match &self.inst_print {
            Some((r, p, h)) if *r == rev && *p == root => *h,
            _ => {
                let h = self.store.read(cx).instance(&root).map_or(0, inst_print);
                self.inst_print = Some((rev, root.clone(), h));
                h
            }
        };
        let sig = fingerprint(self.store.read(cx), &root, self.class, print);
        // A data pack folder or a world came or went.
        let force = self.folder_moved(&root) || force;
        if !force && sig == self.table.sig {
            return;
        }
        let Some(inst) = self.store.read(cx).instance(&root).cloned() else {
            self.table = Table::default();
            return;
        };
        let started = std::time::Instant::now();
        let class = self.class;
        let updates = self.updates(&inst, cx);
        self.load_globals(&inst, cx);
        self.load_locations(&inst, cx);
        let active_rp = if class == cf::CLASS_RESOURCE_PACKS {
            hopper::instance_ops::active_resourcepacks(&inst)
        } else {
            HashSet::new()
        };
        let (shader, has_shader_loader) = if class == cf::CLASS_SHADERS {
            (
                hopper::instance_ops::active_shader(&inst),
                hopper::instance_ops::has_shader_loader(&inst),
            )
        } else {
            // The notice shows on every tab, once there are packs to use.
            (None, !hopper::instance_ops::has_shader_packs(&inst) || hopper::instance_ops::has_shader_loader(&inst))
        };
        if self.remote {
            let loose = self.store.read(cx).remote_loose(&root).to_vec();
            self.remote_icons = loose.iter().filter(|l| !l.icon.is_empty()).map(|l| (l.file.clone(), l.icon.clone())).collect();
            self.loose = (None, loose.into_iter().map(|l| l.file).collect());
        } else {
            self.refresh_loose(&inst, cx);
        }
        self.waiting = self.store.read(cx).waiting_switches(&root).cloned().unwrap_or_default();
        // The notice slot shows these on every tab of an instance.
        if class == cf::CLASS_MODS || !self.server {
            self.want_missing(&inst, cx);
            self.want_sides(&inst, cx);
        }
        let archived = self.store.read(cx).archived(&root).cloned().unwrap_or_default();
        let extra = if class == cf::CLASS_MODS { hopper::install::off_copies(&inst.addons) } else { HashMap::new() };
        // An offer made for an old copy left off is for the copy shown: kept
        // when that one is older than the offer, else there's nothing to do.
        let mut updates = updates;
        updates.retain(|u| {
            let Some(shown) = extra.iter().find(|(_, v)| v.contains(&u.from)).map(|(k, _)| k) else { return true };
            match inst.addons.iter().find(|a| &a.file_name == shown) {
                Some(a) if u.file.age().newer_than(&hopper::file_age::Age::of_addon(a)) => {
                    u.from = shown.clone();
                    true
                }
                _ => false,
            }
        });
        let pack_ups = if class == cf::CLASS_MODS {
            Offers::by_project(self.store.read(cx).pack_offers(&root).into_iter().map(|u| (u.project_id, u.clone())).collect())
        } else {
            Offers::default()
        };
        self.table = Table {
            extra: Rc::new(extra),
            sig,
            inst: Some(Rc::new(inst)),
            updates: Rc::new(updates),
            pack_ups: Rc::new(pack_ups),
            archived: Rc::new(archived),
            active_rp: Rc::new(active_rp),
            shader,
            has_shader_loader,
            also: Rc::default(),
            rank: Rc::default(),
            rows: Rc::default(),
            rows_for: None,
            has_side: false,
            versions: Default::default(),
            icon_files: Default::default(),
        };
        self.ensure_rows();
        log::debug!(
            "addons: rebuilt the {} table ({} rows) in {:?}",
            root.display(),
            self.table.rows.len(),
            started.elapsed()
        );
        self.want_images(cx);
        self.want_marks(cx);
        self.want_loose(cx);
        self.apply_global(cx);
        self.fill_also();
    }

    /// Reads the folders again and rebuilds the table.
    pub(crate) fn resync(&mut self, cx: &mut Context<Self>) {
        self.sync(true, cx);
        cx.notify();
    }

    /// The shader pack on in game and whether a shader loader is installed,
    /// as read when the table was built.
    pub(crate) fn shader_state(&self) -> (Option<String>, bool) {
        (self.table.shader.clone(), self.table.has_shader_loader)
    }

    /// The view's filters and sort now.
    fn rows_key(&self) -> RowsKey {
        RowsKey {
            query: self.query.clone(),
            show: self.show,
            added_only: self.added_only,
            cfg_changed: self.cfg_changed_only.then(|| self.cfg_changed_count()),
            show_copies: self.show_copies,
            also: self.table.also.len(),
            updates_first: self.updates_first,
            yours_first: self.yours_first,
            sort: self.sort,
            removing: self.removing_rev,
        }
    }

    /// Re-filters and re-sorts the rows when a filter changed (in memory).
    pub(crate) fn ensure_rows(&mut self) {
        let _t = crate::frame_log::span("addons.ensure_rows");
        let key = self.rows_key();
        if self.table.rows_for.as_ref() == Some(&key) {
            return;
        }
        let rows = match &self.table.inst {
            Some(inst) => self.rows(inst, &self.table.updates),
            None => Vec::new(),
        };
        self.table.rank = Rc::new(if self.where_mode() { self.where_ranks() } else { self.order_ranks() });
        self.table.has_side = self.class == cf::CLASS_MODS
            || self.table.inst.as_ref().is_some_and(|inst| {
                rows.iter().any(|r| match r {
                    Row::Addon(i) => inst.addons.get(*i).is_some_and(|a| hopper::modsides::side_of(a).is_some()),
                    _ => false,
                })
            });
        // The key cursor stays on the same file when a re-sort (an update, a
        // roll back) moves it, not on the same row number.
        let cursor_file = self.cursor.and_then(|ix| self.row_file(ix));
        self.table.rows = Rc::new(rows);
        self.table.rows_for = Some(key);
        // The list may be a new one: rows ask the disk again.
        self.table.versions.get_mut().clear();
        self.table.icon_files.get_mut().clear();
        if let Some(file) = cursor_file {
            self.cursor = self.row_ix_of(&file);
        }
    }

    /// Compares the mods with the paired server, for the Server column.
    pub(crate) fn want_marks(&mut self, cx: &mut Context<Self>) {
        if self.class != cf::CLASS_MODS || self.server {
            return;
        }
        let store = self.store.read(cx);
        if !store.settings().mods_server_column {
            return;
        }
        let Some(root) = self.root.clone() else { return };
        let Some(server) = store.server_of(&root) else {
            return;
        };
        let Some(inst) = store.instance(&root) else { return };
        // Toggling or updating a mod changes the key, not just adding one.
        let key = marks_key(store, inst, &server.root);
        if self
            .marks
            .as_ref()
            .is_some_and(|(s, r, _)| *s == server.root && *r == key)
        {
            return;
        }
        let (server, inst) = (server.clone(), inst.clone());
        self.marks = Some((server.root.clone(), key, HashMap::new()));
        let anyway = store.settings().sync_anyway.clone();
        cx.spawn(async move |this, cx| {
            let r = cx
                .background_spawn(async move { hopper::rigsync::compare_marks(&inst, &server, &anyway) })
                .await;
            this.update(cx, |this, cx| {
                if take_marks(&mut this.marks, key, r) {
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    /// Like CurseForge: look for updates as soon as the instance opens,
    /// and again once the last look is half an hour old.
    pub(super) fn want_updates(&mut self, cx: &mut Context<Self>) {
        let Some(root) = self.root.clone() else {
            return;
        };
        if self.store.read(cx).updates_stale(&root) {
            self.store.update(cx, |s, _| s.check_updates(&root, false));
        }
    }

    pub(crate) fn want_images(&mut self, cx: &mut Context<Self>) {
        let _t = crate::frame_log::span("addons.want_images");
        let (Some(inst), class) = (self.table.inst.clone(), self.class) else {
            return;
        };
        let loose: Vec<String> = self.loose.1.iter().filter_map(|f| self.loose_icon(f)).collect();
        // The rows shown first: those are the icons wanted now.
        let mut urls: Vec<String> = Vec::new();
        let mut seen = HashSet::new();
        for r in self.table.rows.iter() {
            if let Row::Addon(i) = r
                && let Some(a) = inst.addons.get(*i)
                && in_class(a, class)
                && seen.insert(*i)
            {
                urls.push(a.icon.clone());
            }
        }
        for (i, a) in inst.addons.iter().enumerate() {
            if in_class(a, class) && !seen.contains(&i) {
                urls.push(a.icon.clone());
            }
        }
        urls.extend(loose);
        self.store.update(cx, |s, _| {
            s.want_images_spread(&urls);
            s.want_categories(inst.addons.iter().filter(|a| in_class(a, class)));
        });
    }

    /// Pending updates of this tab's class, with the ones just done (shown
    /// as Updated for a moment).
    pub(crate) fn updates(&self, inst: &Instance, cx: &App) -> Offers {
        let pending = self.pending_updates(inst, cx);
        let recent = self
            .recent
            .values()
            .filter(|u| inst.addons.iter().any(|a| a.project_id == u.project_id && in_class(a, self.class)));
        if self.class == cf::CLASS_MODS {
            let mut out = pending.into_iter().map(|u| (u.project_id, u)).collect::<HashMap<_, _>>();
            for u in recent {
                out.insert(u.project_id, u.clone());
            }
            return Offers::by_project(out);
        }
        // One just done sits under its new file, where its row is now; a
        // second copy of it elsewhere keeps its own offer.
        let mut out = hopper::pack_where::offers_by_file(pending.iter());
        for u in recent {
            out.insert(hopper::pack_where::row_key(&u.file.file_name), u.clone());
        }
        Offers::by_file(out)
    }

    /// Whether row `a` is one an update just changed: its own file, not
    /// another copy of the same project. `own` is a row of the instance's
    /// tracked file, which still has its old name until the list reloads.
    pub(crate) fn just_updated(&self, a: &Addon, own: bool) -> bool {
        if self.class == cf::CLASS_MODS {
            return self.recent.contains_key(&a.project_id);
        }
        hopper::pack_where::just_updated(self.recent.get(&a.project_id), a.project_id, &a.file_name, own)
    }

    fn pending_updates(&self, inst: &Instance, cx: &App) -> Vec<Update> {
        match self.store.read(cx).updates(&inst.root).and_then(|u| u.ready()) {
            // Same rows as the instance header's count: mods one per
            // project, packs and shaders one per file (see Offers).
            Some(u) => hopper::update_list::pending_rows(&inst.addons, u, self.class).cloned().collect(),
            None => Vec::new(),
        }
    }

    /// The table's projects, top to bottom.
    pub(super) fn row_projects(&self) -> Vec<u64> {
        let Some(inst) = &self.table.inst else { return Vec::new() };
        self.table
            .rows
            .iter()
            .filter_map(|r| match r {
                Row::Addon(i) => inst.addons.get(*i).map(|a| a.project_id),
                _ => None,
            })
            .collect()
    }

    /// Re-lists untracked jars when the mods folder changed.
    fn refresh_loose(&mut self, inst: &Instance, cx: &mut Context<Self>) {
        // On every tab: the Mods count includes these jars, whichever list
        // the table shows.
        let _t = crate::frame_log::span("addons.loose");
        let mtime = std::fs::metadata(inst.mods_dir())
            .and_then(|m| m.modified())
            .ok();
        let tracked = {
            use std::hash::{Hash, Hasher};
            let mut h = std::collections::hash_map::DefaultHasher::new();
            for a in &inst.addons {
                a.file_name.hash(&mut h);
            }
            h.finish()
        };
        let key = mtime.map(|t| (inst.root.clone(), t, tracked));
        if key.is_none() || self.loose.0 != key {
            self.loose = (key, hopper::install::loose_jars(inst));
            // Read each jar's looks once (kept per file version), off the UI
            // thread: opening every jar froze the tab (about 1 ms a jar, so a
            // pack with hundreds of loose jars stalled for a moment). Their
            // icons fill in when it's done.
            let mods = inst.mods_dir();
            let jars: Vec<std::path::PathBuf> = self.loose.1.iter().map(|f| mods.join(f)).collect();
            if !jars.is_empty() {
                cx.spawn(async move |this, cx| {
                    cx.background_spawn(async move {
                        for jar in &jars {
                            hopper::sources::looks::loose(jar);
                        }
                        hopper::sources::looks::save();
                    })
                    .await;
                    this.update(cx, |this, cx| {
                        let icons: Vec<String> = this.loose.1.iter().filter_map(|f| this.loose_icon(f)).collect();
                        this.store.update(cx, |s, _| s.want_images_spread(&icons));
                        cx.notify();
                    })
                    .ok();
                })
                .detach();
            }
        }
    }

    /// A loose jar's icon, as [`Self::refresh_loose`] read it.
    pub(super) fn loose_icon(&self, file: &str) -> Option<String> {
        if self.remote {
            return self.remote_icons.get(file).cloned();
        }
        let inst = self.table.inst.as_ref()?;
        let icon = hopper::sources::looks::known(&inst.mods_dir().join(file))?.icon;
        (!icon.is_empty()).then_some(icon)
    }

    fn rows(&self, inst: &Instance, updates: &Offers) -> Vec<Row> {
        let q = &self.query;
        let mut rows: Vec<(usize, String)> = inst
            .addons
            .iter()
            .enumerate()
            .filter(|(_, a)| in_class(a, self.class))
            // On its way to History.
            .filter(|(_, a)| !self.leaving(&a.file_name))
            // An old copy left off shows as a chip on the copy that's on.
            .filter(|(_, a)| !hidden_copy(&self.table.extra, &a.file_name))
            .filter(|(_, a)| !self.added_only || inst.pack.is_none() || !a.from_pack)
            .filter(|(_, a)| !self.cfg_changed_only || self.cfg_index.as_ref().is_some_and(|i| i.mod_changed(a.file_name.trim_end_matches(".disabled")) > 0))
            .filter(|(_, a)| match self.show {
                Show::Updates => updates.contains(a),
                Show::PackNewer => self.table.pack_ups.contains(a),
                Show::Disabled => !self.row_on(a),
                Show::InGame => matches!(
                    self.where_group(&a.file_name),
                    hopper::pack_where::Group::InGame | hopper::pack_where::Group::InWorlds
                ),
                Show::AlwaysOn => matches!(self.where_group(&a.file_name), hopper::pack_where::Group::Global(_)),
                Show::Archived => self.table.archived.contains(&a.project_id),
                Show::ClientOnly => hopper::modsides::side_of(a).is_some_and(|s| s.is("client")),
                Show::Unknown => hopper::packjar::is_unknown(inst.pack.as_ref(), a),
                Show::All => true,
            })
            .filter(|(_, a)| {
                hopper::fuzzy::words_match(q, &[&a.name, &a.file_name, &a.author])
            })
            .map(|(i, a)| (i, a.name.to_lowercase()))
            .collect();
        let ((col, asc), lead) = (
            self.sort,
            hopper::listorder::Lead { updates_first: self.updates_first, yours_first: self.yours_first },
        );
        let has_pack = inst.pack.is_some();
        rows.sort_by(|(ia, na), (ib, nb)| {
            let (a, b) = (&inst.addons[*ia], &inst.addons[*ib]);
            let facts = |x: &Addon| hopper::listorder::Facts {
                update: updates.contains(x),
                yours: has_pack && !x.from_pack,
            };
            let lead = lead.cmp(facts(a), facts(b));
            let ord = match col {
                SortCol::Name => na.cmp(nb),
                SortCol::Author => a.author.to_lowercase().cmp(&b.author.to_lowercase()),
                SortCol::Env => hopper::modsides::env_of(a).cmp(&hopper::modsides::env_of(b)),
                SortCol::Active => a.enabled.cmp(&b.enabled),
                SortCol::Added => a.date_added.cmp(&b.date_added),
            };
            lead.then(if asc { ord } else { ord.reverse() })
                .then_with(|| na.cmp(nb))
        });
        // The instance's resource packs that Paxi (or another global
        // folder) also has: packs ship them so CurseForge updates them,
        // and Paxi loads its own copy. Folded away unless asked for or in
        // use here.
        let mut copies = 0usize;
        let mut where_: Vec<String> = Vec::new();
        if self.order_mode() && !self.where_mode() && q.is_empty() && self.show == Show::All {
            rows.retain(|(i, _)| {
                let a = &inst.addons[*i];
                let key = a.file_name.trim_end_matches(".disabled").to_lowercase();
                match self.table.also.get(&key) {
                    Some(at) if !self.row_on(a) => {
                        copies += 1;
                        for w in at.split(", ") {
                            if !where_.iter().any(|x| x == w) {
                                where_.push(w.to_string());
                            }
                        }
                        self.show_copies
                    }
                    _ => true,
                }
            });
        }
        let mut out: Vec<Row> = if self.where_mode() {
            let all = q.is_empty() && self.show == Show::All && !self.added_only;
            self.where_rows(inst, rows.into_iter().map(|(i, _)| i).collect(), all)
        } else if self.order_mode() {
            self.order_rows(inst, rows.into_iter().map(|(i, _)| i).collect())
        } else {
            rows.into_iter().map(|(i, _)| Row::Addon(i)).collect()
        };
        if copies > 0 {
            out.push(Row::Copies(copies, self.show_copies, where_.join(", ")));
        }
        // Shaders: one choice, "Off" first.
        if self.class == cf::CLASS_SHADERS && self.show == Show::All && q.is_empty() && !out.is_empty() {
            out.insert(0, Row::ShaderOff);
        }
        let loose = &self.loose.1;
        if self.class == cf::CLASS_MODS
            && !loose.is_empty()
            && self.show == Show::All
            && !self.added_only
        {
            out.push(Row::LooseHeader(loose.len()));
            out.extend(
                loose
                    .iter()
                    .filter(|f| !self.leaving(f))
                    .filter(|f| hopper::fuzzy::words_match(q, &[f.as_str()]))
                    .cloned()
                    .map(Row::Loose),
            );
        }
        out
    }

    // ---- rendering -----------------------------------------------------

    /// Jars in the mods folder that no entry tracks: the list the table shows,
    /// kept by `sync` (here or from a Hopper Server's panel). Not read from
    /// the folder here: this runs on every draw, and listing a big mods
    /// folder each frame made scrolling stutter.
    pub(crate) fn loose_count(&self) -> usize {
        self.loose.1.iter().filter(|f| !self.leaving(f)).count()
    }

    /// `file` is on its way to History: its row has gone already.
    pub(super) fn leaving(&self, file: &str) -> bool {
        !self.removing.is_empty() && self.removing.contains(file.trim_end_matches(".disabled"))
    }

    /// What a tab's count says for `class`: what the table's "All" shows,
    /// less files still on their way to History.
    pub(crate) fn shown_total(&self, inst: &Instance, class: u32) -> usize {
        let going = inst.addons.iter().filter(|a| in_class(a, class) && self.leaving(&a.file_name)).count();
        shown_count(inst, class).saturating_sub(going) + if class == cf::CLASS_MODS { self.loose_count() } else { 0 }
    }

    /// How many mods have config settings not at their default. Counted once
    /// per list and index: the toolbar asks on every draw.
    pub(super) fn cfg_changed_count(&self) -> usize {
        let (Some(index), Some(inst)) = (&self.cfg_index, &self.table.inst) else { return 0 };
        let mut kept = self.cfg_count.borrow_mut();
        if let Some((i, x, n)) = kept.as_ref()
            && Rc::ptr_eq(i, inst)
            && Arc::ptr_eq(x, index)
        {
            return *n;
        }
        let n = inst.addons.iter().filter(|a| index.mod_changed(a.file_name.trim_end_matches(".disabled")) > 0).count();
        *kept = Some((inst.clone(), index.clone(), n));
        n
    }
}

#[cfg(test)]
mod tests {
    // Not `super::*`: gpui's `test` would shadow Rust's.
    use super::{Instance, Marks, inst_print, kept, take_marks};
    use std::cell::RefCell;
    use std::collections::HashMap;
    use std::path::PathBuf;

    #[test]
    fn only_on_this_pc_rebuilds_the_table() {
        let mut inst = Instance::default();
        let before = inst_print(&inst);
        inst.only_here.insert("p:1".into(), Default::default());
        assert_ne!(inst_print(&inst), before);
        inst.only_here.clear();
        assert_eq!(inst_print(&inst), before);
    }

    #[test]
    fn a_failed_compare_is_asked_again() {
        let asked = |key| Some((PathBuf::from("server"), key, HashMap::new()));
        let mut marks: Marks = asked(1);
        assert!(!take_marks(&mut marks, 1, Err("out of reach".into())));
        assert!(marks.is_none());
        // An older compare's answer leaves the newer one alone.
        let mut marks = asked(2);
        assert!(!take_marks(&mut marks, 1, Err("out of reach".into())));
        assert!(!take_marks(&mut marks, 1, Ok(Vec::new())));
        assert!(marks.is_some());
        assert!(take_marks(&mut marks, 2, Ok(Vec::new())));
        assert!(marks.is_some());
    }

    #[test]
    fn a_row_asks_the_disk_once() {
        let cache = RefCell::new(HashMap::new());
        let mut reads = 0;
        for _ in 0..3 {
            let v = kept(&cache, "a.jar", || {
                reads += 1;
                7
            });
            assert_eq!(v, 7);
        }
        assert_eq!(reads, 1);
    }
}
