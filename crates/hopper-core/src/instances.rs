//! Client instances.
//!
//! Hopper keeps its own `hopper.json` in each instance folder. A CurseForge
//! instance (`minecraftinstance.json` + `manifest.json`) is imported into it
//! on first sight and again whenever CurseForge rewrites its files, so both
//! apps can manage the same folder.

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

pub const HOPPER_FILE: &str = "hopper.json";
/// Current `Instance::format`. 5: CurseForge's locks (`isLocked`) are read,
/// so instances imported before re-import once to pick them up. 6: a
/// re-import no longer takes a stale pack or loader from the CurseForge app
/// over Hopper's; re-importing once finds packs an older Hopper got wrong.
pub const FORMAT: u32 = 6;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Instance {
    /// A random id that stays with the folder (it lives in `hopper.json`),
    /// so friends' shares and follows survive the folder being renamed.
    /// Given on first load; a copy of the folder gets a new one.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub id: String,
    pub name: String,
    #[serde(skip)]
    pub root: PathBuf,
    pub game_version: String,
    /// e.g. "neoforge-21.1.256".
    pub loader: String,
    pub pack: Option<PackRef>,
    pub addons: Vec<Addon>,
    pub settings: LaunchSettings,
    /// mtime of `minecraftinstance.json` when it was last imported.
    pub imported_from_cf: i64,
    /// Bumped when the import gains fields, to re-import CurseForge instances.
    pub format: u32,
    pub icon: Option<String>,
    /// Named sets of disabled mods to switch between.
    pub mod_profiles: Vec<ModProfile>,
    pub last_played: Option<String>,
    /// Total time played through Hopper's watch, in seconds.
    #[serde(default)]
    pub play_seconds: u64,
    /// The Minecraft settings Hopper last wrote into `options.txt`, by key
    /// (see [`crate::mcoptions::apply`]), so a "first start" value is given
    /// only once.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub applied_options: std::collections::BTreeMap<String, String>,
    /// The launcher whose folder this is ("prism"; see
    /// [`crate::launchers::Kind::key`]), or empty for Hopper/CurseForge.
    #[serde(default)]
    pub source: String,
    /// Set when `hopper.json` exists but can't be read or parsed: the
    /// instance is listed under its folder name with this error, and nothing
    /// is saved over the file (see [`set_aside_unreadable`]). Never saved.
    #[serde(default, skip)]
    pub unreadable: Option<String>,
    /// What the CurseForge app wrote over Hopper's pack version, loader or
    /// Minecraft version, while Hopper kept its own (the mod files agree
    /// with Hopper). Shown until the player picks one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cf_change: Option<CfChange>,
    /// Mods kept only on this PC (see [`crate::onlyhere`]), by
    /// [`crate::groupkey::addon_key`]: friends sync leaves them alone and
    /// publishes them as friends last had them. Never put in a code.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub only_here: std::collections::BTreeMap<String, crate::onlyhere::Kept>,
    /// The pack file (`PackRef::file_id`) whose list of shipped jars was
    /// already checked against this instance's records (see
    /// [`crate::modpack::claim_shipped_jars`]). Without it a player's own mod
    /// next to the pack's would make every start read the pack's file list
    /// again. A pack update has another file id, so it is checked once more.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub shipped_checked: u64,
    /// What this copy last read or saved, so [`Instance::save`] writes only
    /// what it changed since.
    #[serde(skip)]
    pub base: Base,
}

/// An [`Instance::base`]: `hopper.json` as a copy was read, or that copy as it
/// last saved. None for one built from nothing, which saves as it is.
#[derive(Default)]
pub struct Base(Mutex<Option<Arc<Instance>>>);

impl Base {
    fn get(&self) -> Option<Arc<Instance>> {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    fn set(&self, state: &Instance) {
        let mut copy = state.clone();
        copy.base = Base::default();
        *self.0.lock().unwrap_or_else(|e| e.into_inner()) = Some(Arc::new(copy));
    }
}

impl Clone for Base {
    fn clone(&self) -> Self {
        Self(Mutex::new(self.get()))
    }
}

impl std::fmt::Debug for Base {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(if self.get().is_some() { "Base(read)" } else { "Base(new)" })
    }
}

/// The CurseForge app's values when they disagree with Hopper's record (see
/// [`Instance::cf_change`]).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct CfChange {
    /// The pack file the CurseForge app lists, when it differs.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pack: Option<PackRef>,
    /// Its loader ("neoforge-21.1.256"), when it differs.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub loader: String,
    /// Its Minecraft version, when it differs.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub game_version: String,
    /// Hopper's own record held the CurseForge app's file id under the right
    /// version (an older Hopper took it over), so keeping Hopper's looks the
    /// file up again by its version.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub lost_file: bool,
}

/// A saved set of mods to keep disabled.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ModProfile {
    pub name: String,
    /// File names disabled in this profile; everything else is enabled.
    pub disabled: Vec<String>,
}

/// The modpack an instance was installed from.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PackRef {
    pub project_id: u64,
    pub file_id: u64,
    pub name: String,
    pub version: String,
    /// The pack's companion server pack, 0 when the author published none.
    pub server_pack_file_id: u64,
    pub file_name: String,
    /// Modrinth's ids for a Modrinth pack (`project_id` and `file_id` are
    /// hashes of them, which can't be turned back after a restart).
    #[serde(skip_serializing_if = "String::is_empty")]
    pub mr_project: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub mr_version: String,
    /// When a Modrinth pack's file was published: its id doesn't say which
    /// of two is newer. Empty for CurseForge's, whose ids do, and for packs
    /// installed before this was kept.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub file_date: String,
}

/// One installed project (mod, resource pack or shader pack).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Addon {
    pub project_id: u64,
    pub file_id: u64,
    /// For showing only: the project whose icon and mod page a row opens when
    /// it has no project of its own (`project_id` 0). A jar the modpack ships
    /// in its overrides is the pack's own copy of a mod the pack also lists,
    /// so it shows as that mod, but never gets updates from it. Nothing that
    /// updates, shares, compares or counts mods reads this; see
    /// [`Addon::shown_project`].
    #[serde(skip_serializing_if = "is_zero")]
    pub shown_as: u64,
    /// The project a fingerprint match gave this jar before Hopper found it
    /// was a stranger's re-upload of another mod (see
    /// [`crate::modpack::fix_stranger_matches`]). A group copy's records
    /// still name the jar by that project, so they keep finding this jar,
    /// and sync never reads the new name as the old one gone. 0 for nearly
    /// every mod; nothing updates or shows from it.
    #[serde(skip_serializing_if = "is_zero")]
    pub was_project: u64,
    /// Name on disk without `.disabled`.
    pub file_name: String,
    pub name: String,
    pub icon: String,
    pub page: String,
    pub author: String,
    pub enabled: bool,
    /// Part of the modpack (not added by the user).
    pub from_pack: bool,
    /// "client" | "server" | "both" | "" from CurseForge's file tags.
    pub env: String,
    pub class_id: u32,
    pub file_date: String,
    /// When it went into the instance (ISO 8601).
    pub date_added: String,
    /// Installed file's type: 1 release, 2 beta, 3 alpha (0 unknown).
    pub release_type: u32,
    /// Never offered as an update.
    pub locked: bool,
    /// One update's file locked out (the user keeps this version): still
    /// shown, but only installed on purpose. A different (newer) update
    /// isn't held by it. Empty when none.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub locked_version: String,
    /// CurseForge's `isLocked` for this file when Hopper last read or wrote
    /// it. A re-import that finds another value takes CurseForge's change.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub cf_locked: bool,
    /// Projects this file requires.
    pub requires: Vec<u64>,
    /// Modrinth project, when the file came from Modrinth.
    pub mr_project: String,
    pub mr_version: String,
    pub mr_sha1: String,
    /// Where the file comes from when that's not CurseForge or Modrinth
    /// (a GitHub release, a Maven repo, a link): its updates come from there.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<crate::sources::ModSource>,
    /// Why the jar may not run here, in plain words; it was added anyway.
    /// Empty for nearly every mod.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub doubt: String,
    /// For showing only: a loose pack file being looked up on CurseForge
    /// and Modrinth right now, so its row doesn't pass for an unknown file.
    #[serde(skip)]
    pub checking: bool,
    /// The jar was there already and Hopper only put this entry to it
    /// (identified, linked by hand, CurseForge's record): History doesn't
    /// call it added, or its Undo would take the player's own file out.
    #[serde(skip)]
    pub found: bool,
}

fn is_zero(n: &u64) -> bool {
    *n == 0
}

fn is_zero_u32(n: &u32) -> bool {
    *n == 0
}

impl Addon {
    /// Whether the player locked the offered `file` out ("Lock 1.2.3"): it
    /// stays listed, and only installs on purpose.
    pub fn locks_out(&self, file: &str) -> bool {
        !self.locked_version.is_empty() && self.locked_version == file
    }

    pub fn folder(&self) -> &'static str {
        folder_for_class(self.class_id)
    }

    /// The project to show for this row (its icon, its mod page): its own, or
    /// the one it shows as ([`Addon::shown_as`]). 0 when neither. Display
    /// only: updates, share codes and duplicate checks read `project_id`.
    pub fn shown_project(&self) -> u64 {
        if self.project_id != 0 { self.project_id } else { self.shown_as }
    }

    /// Identified on CurseForge: a CurseForge project, no Modrinth one, and
    /// not a GitHub / link source. A row like this has no chip of its own
    /// on the pack tabs unless the view asks for one.
    pub fn on_curseforge(&self) -> bool {
        self.project_id != 0 && !crate::modrinth::is_mr(self.project_id) && self.mr_project.is_empty() && self.source.is_none()
    }

    /// Whether the pack tabs (resource packs, data packs, shaders) hold it.
    pub fn is_pack_class(&self) -> bool {
        matches!(self.class_id, crate::cf::CLASS_RESOURCE_PACKS | crate::cf::CLASS_DATAPACKS | crate::cf::CLASS_SHADERS)
    }
}

/// Whether a jar came with a CurseForge pack (`from_pack` in an instance or
/// server whose `pack` is one), whatever site later knew it by its checksum.
pub fn ships_with_cf_pack(pack: Option<&PackRef>, from_pack: bool) -> bool {
    from_pack && pack.is_some_and(|p| p.mr_project.is_empty() && !crate::modrinth::is_mr(p.project_id))
}

/// Whether a mod's row carries the Modrinth tag: it names the site a mod was
/// got from, so never one a CurseForge pack ships.
pub fn modrinth_tag(pack: Option<&PackRef>, mr_project: &str, from_pack: bool) -> bool {
    !mr_project.is_empty() && !ships_with_cf_pack(pack, from_pack)
}

/// Teaches the id registry a mod list's Modrinth projects and versions and
/// followed sources (the numbers standing for them open nothing otherwise).
pub fn teach_ids(addons: &mut [Addon]) {
    for a in addons {
        crate::modrinth::num_id(&a.mr_project);
        crate::modrinth::num_id(&a.mr_version);
        if let Some(s) = &a.source {
            // A friend's link mod an older Hopper installed has the id of its
            // source alone; every other path names it with its file shape too.
            if a.project_id == crate::sources::old_link_id(s) {
                a.project_id = crate::sources::project_id(s);
            }
            crate::sources::remember(a.project_id, s, &a.name);
        }
    }
}

pub fn folder_for_class(class_id: u32) -> &'static str {
    match class_id {
        crate::cf::CLASS_RESOURCE_PACKS => "resourcepacks",
        crate::cf::CLASS_SHADERS => "shaderpacks",
        _ => "mods",
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct LaunchSettings {
    /// Max heap in MB. 0: Hopper's pick when `memory_auto`, else the
    /// global default (see [`crate::memory::effective_mb`]).
    pub memory_mb: u32,
    /// Hopper picks the memory while `memory_mb` is 0 (instances made since
    /// it does; older ones keep the default from Settings they ran with).
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub memory_auto: bool,
    /// The memory the pack's author recommends (CurseForge's
    /// `recommendedRam`), 0 when the pack gives none.
    #[serde(skip_serializing_if = "is_zero_u32")]
    pub pack_memory_mb: u32,
    /// The player was told this PC gives it less than the pack wants.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub memory_told: bool,
    pub java_args: String,
    /// Empty uses the launcher's bundled Java.
    pub java_path: String,
    pub width: u32,
    pub height: u32,
    /// How the game's window opens; `width` × `height` is its size as a
    /// window (and when leaving fullscreen).
    pub window: WindowMode,
    /// Least stable file type updates may offer: 1 release, 2 beta, 3 alpha.
    pub release_channel: u32,
    /// Apply the player's Minecraft settings (Settings > Minecraft) here.
    pub use_my_options: bool,
    /// Whether `window`, `width` and `height` are this instance's own
    /// (`true`) or follow the default from Settings (`false`). Missing in
    /// older files: see [`LaunchSettings::own_window`].
    #[serde(skip_serializing_if = "Option::is_none")]
    pub window_own: Option<bool>,
}

/// How the game's window opens: the mode and, as a window, its size.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WindowSetting {
    pub mode: WindowMode,
    pub width: u32,
    pub height: u32,
}

impl Default for WindowSetting {
    fn default() -> Self {
        Self { mode: WindowMode::Window, width: 1280, height: 720 }
    }
}

impl WindowSetting {
    /// The sizes Minecraft can open, in pixels (width, then height).
    pub const WIDTHS: (u32, u32) = (640, 7680);
    pub const HEIGHTS: (u32, u32) = (480, 4320);

    /// A size Minecraft can open: a missing one (0, as a hand-edited file
    /// can have) is the stock size, any other is held to the range.
    pub fn held(self) -> Self {
        let stock = Self::default();
        let fit = |v: u32, (lo, hi): (u32, u32), stock: u32| if v == 0 { stock } else { v.clamp(lo, hi) };
        Self { mode: self.mode, width: fit(self.width, Self::WIDTHS, stock.width), height: fit(self.height, Self::HEIGHTS, stock.height) }
    }
}

/// The window an instance starts with: its own if it has one, else the
/// default from Settings, else the stock 1280 × 720 window.
pub fn resolve_window(own: Option<WindowSetting>, global: Option<WindowSetting>) -> WindowSetting {
    own.or(global).unwrap_or_default()
}

impl LaunchSettings {
    /// A new instance's: Hopper picks its memory ([`crate::memory`]), from
    /// `pack_memory_mb` when its pack recommends some (0: none).
    pub fn new_instance(pack_memory_mb: u32) -> Self {
        Self { memory_auto: true, pack_memory_mb, ..Default::default() }
    }

    /// Holds the window size to one Minecraft can open ([`WindowSetting::held`]),
    /// so the game, the Settings form and its "Unsaved changes" all see the
    /// same size.
    pub fn hold_window(&mut self) {
        let w = WindowSetting { mode: self.window, width: self.width, height: self.height }.held();
        (self.width, self.height) = (w.width, w.height);
    }

    /// This instance's own window setting, if it has one. Files from before
    /// the global default carry no flag: those count as their own when they
    /// differ from the stock window (somebody chose it) and follow the
    /// default when they don't, so nothing changes until a default is set.
    pub fn own_window(&self) -> Option<WindowSetting> {
        let w = WindowSetting { mode: self.window, width: self.width, height: self.height };
        match self.window_own {
            Some(true) => Some(w),
            Some(false) => None,
            None => (w != WindowSetting::default()).then_some(w),
        }
    }

    /// The window this instance opens with, given the global default.
    pub fn effective_window(&self, global: Option<WindowSetting>) -> WindowSetting {
        resolve_window(self.own_window(), global)
    }
}

impl Default for LaunchSettings {
    fn default() -> Self {
        Self {
            memory_mb: 0,
            memory_auto: false,
            pack_memory_mb: 0,
            memory_told: false,
            java_args: String::new(),
            java_path: String::new(),
            width: 1280,
            release_channel: 1,
            height: 720,
            window: WindowMode::Window,
            use_my_options: true,
            window_own: None,
        }
    }
}

/// How Minecraft's window opens.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum WindowMode {
    /// A window of the instance's width × height.
    #[default]
    Window,
    /// Maximized once it shows (Windows only; elsewhere a window).
    Maximized,
    Fullscreen,
}

impl Instance {
    /// Names of enabled projects that require `project_id`, skipping `except`.
    pub fn required_by(&self, project_id: u64, except: &[String]) -> Vec<String> {
        self.addons
            .iter()
            .filter(|a| {
                a.enabled && a.requires.contains(&project_id) && !except.contains(&a.file_name)
            })
            .map(|a| a.name.clone())
            .collect()
    }

    pub fn mods_dir(&self) -> PathBuf {
        self.root.join("mods")
    }

    pub fn addon_path(&self, a: &Addon) -> PathBuf {
        let name = if a.enabled {
            a.file_name.clone()
        } else {
            format!("{}.disabled", a.file_name)
        };
        self.root.join(a.folder()).join(name)
    }

    pub fn addon_by_file(&self, file_name: &str) -> Option<&Addon> {
        let f = file_name.trim_end_matches(".disabled");
        self.addons
            .iter()
            .find(|a| a.file_name.eq_ignore_ascii_case(f))
    }

    /// Writes `hopper.json` atomically (a unique temp file, then a rename).
    ///
    /// Only what this copy changed since it was read goes in: what others
    /// saved meanwhile (another install, a switch in the window, a group's
    /// changes) stays. Every writer of the mod list comes through here, so two
    /// of them never drop each other's entries (see [`merge`]).
    ///
    /// Refuses for an [unreadable](Instance::unreadable) instance, which
    /// would otherwise replace the damaged file with an empty one.
    pub fn save(&self) -> anyhow::Result<()> {
        // A server on a Hopper Server is shown here under a stand-in path
        // ("hopperd:\TNP"); its list lives on the panel, which changes it.
        anyhow::ensure!(!crate::hopperd::is_remote_root(&self.root), "{} is on a Hopper Server", self.name);
        if let Some(e) = &self.unreadable {
            anyhow::bail!(
                "{} is unreadable ({e}); not overwriting it",
                self.root.join(HOPPER_FILE).display()
            );
        }
        let _saving = save_lock(&self.root);
        // What's on disk now: others' changes to keep, and what History
        // compares with (records only: nothing is copied).
        let old = read_own(&self.root).ok().flatten();
        let merged = match (self.base.get(), &old) {
            (Some(base), Some(disk)) => Some(merge(self, &base, disk)),
            _ => None,
        };
        let out = merged.as_ref().unwrap_or(self);
        write_atomic(
            &self.root.join(HOPPER_FILE),
            &serde_json::to_vec_pretty(out)?,
        )?;
        if crate::actor::recording() {
            crate::actor::note_save(old.as_ref(), out);
        }
        // Not `out`: this copy doesn't hold what others added, and must not
        // take it for removed by itself next time.
        self.base.set(self);
        Ok(())
    }

    /// Takes in what others saved since this copy was read, keeping its own
    /// unsaved changes. A job calls it before it works on the mod list after
    /// a long download.
    pub fn refresh(&mut self) {
        let Some(base) = self.base.get() else { return };
        let Ok(Some(disk)) = read_own(&self.root) else { return };
        let merged = merge(self, &base, &disk);
        *self = merged;
        self.base.set(&disk);
    }

    /// Says this copy holds nothing to save over a file written meanwhile
    /// (one just made for a folder that had none).
    pub(crate) fn mark_unchanged(&self) {
        self.base.set(self);
    }

    /// Loads `root`'s instance fresh from disk, applies `f`, and saves it,
    /// with every other save of the folder waiting. The safe way for UI
    /// actions (toggle, lock, rename, settings) to change one thing. Returns
    /// the saved instance. `f` must not wait for an [`edit_lock`].
    pub fn update_on_disk(root: &Path, f: impl FnOnce(&mut Instance)) -> anyhow::Result<Instance> {
        let _saving = save_lock(root);
        let mut inst =
            load(root).ok_or_else(|| anyhow::anyhow!("{} is not an instance", root.display()))?;
        if let Some(e) = &inst.unreadable {
            anyhow::bail!("{} is unreadable: {e}", root.join(HOPPER_FILE).display());
        }
        f(&mut inst);
        inst.save()?;
        Ok(inst)
    }

    /// Gives this instance an [`Instance::id`] when it has none (not
    /// saved). Returns whether it was given one.
    pub fn ensure_id(&mut self) -> bool {
        if !self.id.is_empty() {
            return false;
        }
        self.id = new_id();
        true
    }

    /// Folder-safe version of a display name.
    pub fn folder_name(name: &str) -> String {
        name.chars()
            .map(|c| {
                if r#"<>:"/\|?*"#.contains(c) || c.is_control() {
                    '_'
                } else {
                    c
                }
            })
            .collect::<String>()
            .trim()
            .trim_end_matches('.')
            .to_string()
    }
}

/// Every instance folder under `root`.
pub fn discover(root: &Path) -> Vec<Instance> {
    let Ok(entries) = fs::read_dir(root) else {
        return Vec::new();
    };
    let mut out: Vec<Instance> = entries
        .flatten()
        .filter(|e| e.file_name() != crate::instance_ops::HOPPER_TRASH && e.file_name() != crate::recently_deleted::DIR)
        .filter_map(|e| load_managed(&e.path()))
        .collect();
    out.sort_by_key(|i| i.name.to_lowercase());
    out
}

/// `timePlayed` (ms) from a CurseForge minecraftinstance.json, without
/// parsing the whole (often multi-megabyte) file.
fn cf_time_played(path: &Path) -> Option<u64> {
    let text = fs::read_to_string(path).ok()?;
    let i = text.find("\"timePlayed\"")?;
    let rest = text[i + 12..].trim_start_matches([' ', ':', '\t']);
    let end = rest
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(rest.len());
    rest[..end].parse().ok()
}

/// A file's modified time in seconds, as `imported_from_cf` records it.
pub fn file_time(p: &Path) -> i64 {
    mtime(p)
}

fn mtime(p: &Path) -> i64 {
    fs::metadata(p)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_secs() as i64)
}

/// Writes `path` through a temp file unique to this process and call, then
/// renames it into place (retrying briefly: antivirus or an indexer may hold
/// the target for a moment).
pub(crate) fn write_atomic(path: &Path, bytes: &[u8]) -> anyhow::Result<()> {
    use std::sync::atomic::{AtomicU64, Ordering};
    static N: AtomicU64 = AtomicU64::new(0);
    let name = path
        .file_name()
        .map_or_else(|| "file".into(), |n| n.to_string_lossy().into_owned());
    let tmp = path.with_file_name(format!(
        "{name}.{}-{}.tmp",
        std::process::id(),
        N.fetch_add(1, Ordering::Relaxed)
    ));
    fs::write(&tmp, bytes)?;
    let mut tries = 0;
    loop {
        match fs::rename(&tmp, path) {
            Ok(()) => return Ok(()),
            Err(e) if tries < 5 && e.kind() == std::io::ErrorKind::PermissionDenied => {
                tries += 1;
                std::thread::sleep(std::time::Duration::from_millis(20 * tries));
            }
            Err(e) => {
                let _ = fs::remove_file(&tmp);
                return Err(e.into());
            }
        }
    }
}

/// What one instance folder's locks go by. Windows paths are
/// case-insensitive: one lock per folder however spelled.
fn lock_key(root: &Path) -> PathBuf {
    PathBuf::from(
        root.to_string_lossy()
            .trim_end_matches(['\\', '/'])
            .replace('/', "\\")
            .to_lowercase(),
    )
}

/// Locks by instance folder that the thread holding one may take again:
/// which thread holds each, and how many times it took it.
#[derive(Default)]
struct Locks {
    held: Mutex<HashMap<PathBuf, (std::thread::ThreadId, usize)>>,
    freed: std::sync::Condvar,
}

/// Jobs changing a folder's mods ([`edit_lock`]).
static EDITING: LazyLock<Locks> = LazyLock::new(Default::default);
/// Writers of a folder's `hopper.json`, one save long.
static SAVING: LazyLock<Locks> = LazyLock::new(Default::default);

fn lock(locks: &'static Locks, root: &Path) -> EditGuard {
    take_lock(locks, root, true).expect("a waiting lock is always taken")
}

/// Takes the lock of `root`; `None` when another thread holds it and `wait`
/// is off.
fn take_lock(locks: &'static Locks, root: &Path, wait: bool) -> Option<EditGuard> {
    let key = lock_key(root);
    let me = std::thread::current().id();
    let mut map = locks.held.lock().unwrap_or_else(|e| e.into_inner());
    loop {
        match map.get(&key).map(|(who, _)| *who == me) {
            None => {
                map.insert(key.clone(), (me, 1));
                break;
            }
            Some(true) => {
                if let Some((_, n)) = map.get_mut(&key) {
                    *n += 1;
                }
                break;
            }
            Some(false) if !wait => return None,
            Some(false) => map = locks.freed.wait(map).unwrap_or_else(|e| e.into_inner()),
        }
    }
    Some(EditGuard { key, locks })
}

/// Held around one save: against this process's other threads, and against
/// another process (Hopper Server and the desktop app, or two of either)
/// saving the same folder, which would read before this write and drop it.
fn save_lock(root: &Path) -> SaveGuard {
    let threads = lock(&SAVING, root);
    let processes = threads.outermost().then(|| file_lock(root)).flatten();
    SaveGuard { _processes: processes, _threads: threads }
}

/// Fields drop in this order: the file first.
struct SaveGuard {
    _processes: Option<fs::File>,
    _threads: EditGuard,
}

/// A save takes milliseconds: one that holds the lock this long is stuck.
const SAVE_LOCK_WAIT: Duration = Duration::from_secs(5);

/// Windows can't lock a folder, so this file in it is locked: hidden, there
/// only while a save runs, and the system removes it when it closes.
pub(crate) const SAVE_LOCK: &str = ".hopper-save-lock";

/// What [`file_lock`] locks for `root`.
fn open_lock(root: &Path) -> std::io::Result<fs::File> {
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const GENERIC_READ_WRITE: u32 = 0xC000_0000;
        const DELETE: u32 = 0x0001_0000;
        const HIDDEN: u32 = 0x2;
        const DELETE_ON_CLOSE: u32 = 0x0400_0000;
        fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .access_mode(GENERIC_READ_WRITE | DELETE)
            .attributes(HIDDEN)
            .custom_flags(DELETE_ON_CLOSE)
            .open(root.join(SAVE_LOCK))
    }
    #[cfg(not(windows))]
    {
        fs::File::open(root)
    }
}

/// The system's lock on `root`, let go when the file closes, so none is left
/// behind by a crash. None when it can't be had (a folder that can't be
/// written, a drive without locks, a stuck holder): the save then goes ahead
/// without it.
fn file_lock(root: &Path) -> Option<fs::File> {
    let until = Instant::now() + SAVE_LOCK_WAIT;
    let mut file = None;
    loop {
        let why = match &file {
            None => match open_lock(root) {
                Ok(f) => {
                    file = Some(f);
                    continue;
                }
                // Windows: the last holder's file is still on its way out, or
                // a scanner has it open for a moment (sharing violation, 32).
                Err(e) if cfg!(windows) && (e.kind() == std::io::ErrorKind::PermissionDenied || e.raw_os_error() == Some(32)) => e.to_string(),
                // No folder yet, or nothing that can be locked.
                Err(_) => return None,
            },
            Some(f) => match f.try_lock() {
                Ok(()) => return file,
                Err(fs::TryLockError::WouldBlock) => "another save holds it".into(),
                Err(e) => {
                    log::warn!("{}: saving without the lock: {e}", root.display());
                    return None;
                }
            },
        };
        if Instant::now() >= until {
            log::warn!("{}: saving without the lock: {why}", root.display());
            return None;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// Held by a job while it changes an instance's mods (an update, a group's
/// changes, a followed pack's): another such job waits, then reads the
/// instance again and starts from what the first one left. Two at once each
/// replaced files from its own list: the jar one put in stayed in the folder
/// beside the other's, and the file one replaced was already gone, so History
/// had no row for it.
///
/// The thread holding it may take it again (a job's steps do). It's not
/// the lock a save takes: a quick change from the window never waits for a
/// long job.
pub fn edit_lock(root: &Path) -> EditGuard {
    lock(&EDITING, root)
}

/// [`edit_lock`] if no other thread holds it: never waits, so the window's
/// own quick changes (and a save under way) can take it.
pub(crate) fn try_edit_lock(root: &Path) -> Option<EditGuard> {
    take_lock(&EDITING, root, false)
}

/// See [`edit_lock`]; let go when dropped.
pub struct EditGuard {
    key: PathBuf,
    locks: &'static Locks,
}

impl EditGuard {
    /// Whether this thread didn't hold the folder already.
    fn outermost(&self) -> bool {
        self.locks.held.lock().unwrap_or_else(|e| e.into_inner()).get(&self.key).is_some_and(|(_, n)| *n == 1)
    }
}

impl Drop for EditGuard {
    fn drop(&mut self) {
        let mut map = self.locks.held.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((_, n)) = map.get_mut(&self.key) {
            *n -= 1;
            if *n == 0 {
                map.remove(&self.key);
            }
        }
        self.locks.freed.notify_all();
    }
}

/// `inst` read again from disk, when it reads: a job's copy (taken when the
/// job started, or the window's) may be older than what another job saved
/// since. Call it holding [`edit_lock`].
pub fn reload(inst: &mut Instance) {
    if let Some(fresh) = load(&inst.root).filter(|i| i.unreadable.is_none()) {
        *inst = fresh;
    }
}

/// `hopper.json` as saved, without what [`load`] tidies on the way: it
/// drops entries whose jars are gone and saves that quietly (not the
/// player's change). For a change that just moved jars out and saves the
/// file itself, as the player's.
pub fn read_saved(root: &Path) -> Option<Instance> {
    let mut inst = tracked(read_own(root)).ok().flatten()?;
    // The path isn't in the file.
    inst.root = root.to_path_buf();
    Some(inst)
}

/// [`read_saved`], or [`load`] for a folder that has no `hopper.json` yet.
/// For work that has jars moved but not saved: `load` would forget each mod
/// whose new file isn't listed yet, and save that.
pub(crate) fn load_as_saved(root: &Path) -> Option<Instance> {
    let Some(mut inst) = read_saved(root) else { return load(root) };
    teach_ids(&mut inst.addons);
    Some(inst)
}

/// Whether `name` is one file name, and nothing that leads elsewhere: no
/// folders, no drive or stream (`:`), not `.` or `..`. A file name sent by a
/// client is joined to a server's folder, so it must pass this first.
pub fn is_plain_name(name: &str) -> bool {
    !matches!(name, "" | "." | "..") && !name.contains(['/', '\\', ':', '\0'])
}

/// `hopper.json` as saved: `Ok(None)` when there is none, `Err` when it
/// exists but can't be read or parsed.
fn read_own(root: &Path) -> Result<Option<Instance>, String> {
    let p = root.join(HOPPER_FILE);
    match fs::read(&p) {
        Ok(b) => serde_json::from_slice(&b)
            .map(|mut inst: Instance| {
                // A file name that leads out of its folder (a hand-edited or
                // uploaded hopper.json) is never a mod's: drop the entry.
                inst.addons.retain(|a| a.file_name.is_empty() || is_plain_name(&a.file_name));
                Some(inst)
            })
            .map_err(|e| format!("{HOPPER_FILE} is damaged: {e}")),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("{HOPPER_FILE} {CANT_READ}: {e}")),
    }
}

/// [`read_own`] for a copy that will be changed and saved: remembers what it
/// read ([`Instance::base`]).
fn tracked(read: Result<Option<Instance>, String>) -> Result<Option<Instance>, String> {
    read.inspect(|i| {
        if let Some(i) = i {
            i.mark_unchanged();
        }
    })
}

const CANT_READ: &str = "can't be read";

/// Whether an [unreadable](Instance::unreadable) instance's file only
/// couldn't be opened (another program, such as a backup or a virus scan,
/// held it), not that it's damaged: reading it again later should work.
pub fn may_read_later(inst: &Instance) -> bool {
    inst.unreadable.as_deref().is_some_and(|e| e.contains(CANT_READ))
}

/// When each mod went into the instance (seconds since the epoch), by file
/// name without `.disabled`, from `hopper.json` as saved. Only reads.
pub fn added_dates(root: &Path) -> std::collections::HashMap<String, i64> {
    let Ok(Some(inst)) = read_own(root) else { return Default::default() };
    inst.addons
        .iter()
        .filter_map(|a| Some((a.file_name.clone(), crate::time::parse_iso(&a.date_added)?)))
        .collect()
}

/// Renames an unreadable `hopper.json` to `hopper.json.bad-<unix time>`, so
/// the next [`load`] starts over (re-importing from CurseForge when it can).
/// Only for when the user chooses to; Hopper never does it on its own.
/// Returns the new name.
pub fn set_aside_unreadable(root: &Path) -> anyhow::Result<PathBuf> {
    let p = root.join(HOPPER_FILE);
    let ts = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let bad = root.join(format!("{HOPPER_FILE}.bad-{ts}"));
    fs::rename(&p, &bad).map_err(|e| anyhow::anyhow!("renaming {}: {e}", p.display()))?;
    Ok(bad)
}

/// Whether an addon's file (or its `.disabled` twin) is on disk, and which.
fn file_state(root: &Path, a: &Addon) -> Option<bool> {
    let dir = root.join(a.folder());
    if dir.join(&a.file_name).exists() {
        Some(true)
    } else if dir.join(format!("{}.disabled", a.file_name)).exists() {
        Some(false)
    } else {
        None
    }
}

/// Drops the mod entries whose jar is gone, both as `x.jar` and as
/// `x.jar.disabled` (an old jar swapped for a new one outside the entry: a
/// sync, a server pack update, a file deleted by hand). Left in, each shows
/// as a mod that isn't there and as a second copy of the one that is. A jar
/// that comes back is identified again. Returns the dropped file names.
///
/// Does nothing when the mods folder can't be read or none of the entries'
/// jars are in it: a drive that's offline or a moved folder isn't a reason
/// to forget every mod.
///
/// A jar waiting for the game to let go of it ([`crate::locked`]) counts as
/// gone: it was removed, and only sits in the folder until the game closes.
/// Counted as there, a list that still names it (CurseForge's own file
/// written back, or a copy of the instance from before the change saved
/// over it) would list the mod again, and a group pack would send that out
/// as this player's own, newest change: the mod came back for everyone.
pub fn drop_gone_mods(inst: &mut Instance) -> Vec<String> {
    let Ok(rd) = fs::read_dir(inst.mods_dir()) else {
        return Vec::new();
    };
    let leaving = crate::locked::queued_mods(&inst.root);
    let on_disk: std::collections::HashSet<String> = rd
        .flatten()
        .map(|e| {
            let n = e.file_name().to_string_lossy().to_lowercase();
            n.strip_suffix(".disabled").map(str::to_string).unwrap_or(n)
        })
        .filter(|n| !leaving.contains(n))
        .collect();
    let is_mod = |a: &Addon| a.class_id == crate::cf::CLASS_MODS || a.class_id == 0;
    let there = |a: &Addon| {
        let f = a.file_name.to_lowercase();
        on_disk.contains(f.strip_suffix(".disabled").unwrap_or(&f))
    };
    if !inst.addons.iter().any(|a| is_mod(a) && there(a)) {
        return Vec::new();
    }
    // A jar nothing tracks yet with the same name apart from its version
    // (mod-1.2.jar for a gone mod-1.1.jar) is likely the new copy: its old
    // entry waits for identify, which hands it over (when added, locks,
    // whether it's the pack's) instead of starting fresh.
    let tracked: std::collections::HashSet<String> = inst
        .addons
        .iter()
        .map(|a| a.file_name.to_lowercase().trim_end_matches(".disabled").to_string())
        .collect();
    let new_stems: std::collections::HashSet<String> = on_disk
        .iter()
        .filter(|n| n.ends_with(".jar") && !tracked.contains(*n))
        .map(|n| name_stem(n))
        .collect();
    let mut gone = Vec::new();
    inst.addons.retain(|a| {
        let keep = !is_mod(a) || there(a) || new_stems.contains(&name_stem(&a.file_name));
        if !keep {
            gone.push(a.file_name.clone());
        }
        keep
    });
    gone
}

/// A jar's name without its versions: its letters only, lowercased, with
/// ".jar" and ".disabled" off ("amendments-1.21-2.2.4-neoforge.jar" →
/// "amendmentsneoforge").
fn name_stem(file: &str) -> String {
    let l = file.to_lowercase();
    let l = l.trim_end_matches(".disabled").trim_end_matches(".jar");
    l.chars().filter(|c| c.is_alphabetic()).collect()
}

fn same_file(a: &Addon, b: &Addon) -> bool {
    a.file_name.eq_ignore_ascii_case(&b.file_name)
}

/// A CurseForge re-import replaced `imported`'s addons; bring back what
/// only Hopper knew from its previous `own` copy.
fn merge_reimport(imported: &mut Instance, own: Instance, root: &Path) {
    imported.id = own.id.clone();
    imported.settings = own.settings;
    imported.mod_profiles = own.mod_profiles;
    // An icon the user picked (anything not a web URL) outlives a re-import.
    if let Some(icon) = &own.icon
        && !icon.is_empty()
        && !icon.starts_with("http://")
        && !icon.starts_with("https://")
    {
        imported.icon = own.icon.clone();
    }
    imported.last_played = imported.last_played.take().max(own.last_played);
    // Hopper's own count, or CurseForge's if that is higher.
    imported.play_seconds = imported.play_seconds.max(own.play_seconds);

    for a in &mut imported.addons {
        if let Some(o) = own.addons.iter().find(|o| same_file(o, a)) {
            a.locked = merged_lock(a, o);
            if a.mr_project.is_empty() {
                a.mr_project = o.mr_project.clone();
                a.mr_version = o.mr_version.clone();
                a.mr_sha1 = o.mr_sha1.clone();
            }
            if !o.date_added.is_empty() {
                a.date_added = o.date_added.clone();
            }
            // CurseForge doesn't know the jar follows a source.
            if o.source.is_some() {
                a.source = o.source.clone();
                a.project_id = o.project_id;
                a.file_id = o.file_id;
                a.page = o.page.clone();
                a.mr_project.clear();
                a.mr_version.clear();
                a.mr_sha1.clear();
            }
        } else if a.project_id != 0
            && let Some(o) = own
                .addons
                .iter()
                .find(|o| o.project_id == a.project_id && o.class_id == a.class_id)
        {
            // Same project, new file (CurseForge updated it): keep the lock.
            a.locked = merged_lock(a, o);
        }
        // The files are the truth about enabled; CurseForge's record may lag.
        if let Some(on) = file_state(root, a) {
            a.enabled = on;
        }
    }
    // Mods Hopper added that CurseForge doesn't know, still on disk.
    for o in own.addons {
        if imported.addons.iter().any(|a| same_file(a, &o)) {
            continue;
        }
        if let Some(on) = file_state(root, &o) {
            imported.addons.push(Addon { enabled: on, ..o });
        }
    }
}

/// After a re-import, decides whose pack version, loader and Minecraft
/// version stand: `imported` holds the CurseForge app's, `own` Hopper's.
///
/// The CurseForge app can write back an old copy of its file (it keeps one
/// while it runs), which would undo a pack update or loader change Hopper
/// made. So Hopper's values stay unless the mods on disk fit the CurseForge
/// app's pack better than the one Hopper installed (`manifest.json`): that
/// is a real update done in the CurseForge app. When Hopper's stay, the
/// CurseForge app's go in [`Instance::cf_change`] for the player to pick.
fn settle_cf_change(
    imported: &mut Instance,
    own: &Instance,
    cf_manifest: Option<&PackManifest>,
    disk_manifest: Option<&PackManifest>,
    root: &Path,
) {
    imported.cf_change = None;
    let cf_version = cf_manifest.map(|m| m.version.as_str()).unwrap_or_default();
    let (cf_pack, own_pack) = match (&imported.pack, &own.pack) {
        (Some(c), Some(o)) if c.project_id == o.project_id => (Some(c), Some(o)),
        _ => (None, None),
    };
    let pack_moved = matches!((cf_pack, own_pack), (Some(c), Some(o)) if c.file_id != o.file_id);
    // An older Hopper took the CurseForge app's file id on a re-import but
    // kept the version from manifest.json: the two no longer belong together.
    let lost_file = matches!((cf_pack, own_pack), (Some(c), Some(o))
        if c.file_id == o.file_id && !cf_version.is_empty() && !o.version.is_empty() && o.version != cf_version);
    let loader_moved = !own.loader.is_empty() && !imported.loader.eq_ignore_ascii_case(&own.loader);
    let mc_moved = !own.game_version.is_empty() && imported.game_version != own.game_version;
    if !pack_moved && !lost_file && !loader_moved && !mc_moved {
        return;
    }
    if pack_moved || lost_file {
        let disk = disk_mods(imported, own, root);
        let fit = |m: &PackManifest| m.files.iter().filter(|f| disk.contains(&(f.project_id, f.file_id))).count();
        let cf_updated = match (cf_manifest, disk_manifest) {
            // The CurseForge app updated the pack and wrote its manifest too.
            (Some(c), Some(d)) if !c.version.is_empty() && c.version == d.version => true,
            (Some(c), Some(d)) => fit(c) > fit(d),
            _ => false,
        };
        if cf_updated {
            return;
        }
    }
    let mut change = CfChange { lost_file, ..Default::default() };
    if pack_moved || lost_file {
        change.pack = imported.pack.clone();
        imported.pack = own.pack.clone();
    }
    if loader_moved {
        change.loader = std::mem::replace(&mut imported.loader, own.loader.clone());
    }
    if mc_moved {
        change.game_version = std::mem::replace(&mut imported.game_version, own.game_version.clone());
    }
    log::warn!(
        "{}: the CurseForge app changed this instance's info (pack {:?}, loader {:?}, Minecraft {:?}); kept Hopper's",
        root.display(),
        change.pack.as_ref().map(|p| &p.version),
        change.loader,
        change.game_version
    );
    imported.cf_change = Some(change);
}

/// `(project, file)` of every mod either app lists whose file is on disk.
fn disk_mods(imported: &Instance, own: &Instance, root: &Path) -> std::collections::HashSet<(u64, u64)> {
    imported
        .addons
        .iter()
        .chain(&own.addons)
        .filter(|a| a.project_id != 0 && file_state(root, a).is_some())
        .map(|a| (a.project_id, a.file_id))
        .collect()
}

/// The lock after a re-import: CurseForge's when it changed since Hopper
/// last saw it, else Hopper's own.
fn merged_lock(imported: &Addon, own: &Addon) -> bool {
    if imported.cf_locked != own.cf_locked {
        imported.cf_locked
    } else {
        own.locked
    }
}

/// What [`Instance::save`] writes: `ours` (the copy saving) with what
/// `theirs` (on disk now) changed since `base` (what `ours` last read or
/// saved). Where both changed the same thing, `ours` wins.
///
/// A mod entry goes by its folder and file name. One added by either side is
/// kept; one removed by either side stays removed, unless the other changed
/// it and its file is still there. Entries, settings and the rest are merged
/// field by field. Equal to `ours` when nothing else was saved meanwhile.
fn merge(ours: &Instance, base: &Instance, theirs: &Instance) -> Instance {
    let mut out = merge_header(ours, base, theirs);
    fn key(a: &Addon) -> (&'static str, String) {
        (a.folder(), a.file_name.to_lowercase().trim_end_matches(".disabled").to_string())
    }
    fn by_key(list: &[Addon]) -> HashMap<(&'static str, String), &Addon> {
        let mut map = HashMap::new();
        for a in list {
            map.entry(key(a)).or_insert(a);
        }
        map
    }
    let (was, now) = (by_key(&base.addons), by_key(&theirs.addons));
    let mut have = std::collections::HashSet::new();
    out.addons = Vec::with_capacity(ours.addons.len());
    for a in &ours.addons {
        let k = key(a);
        let kept = match (was.get(&k), now.get(&k)) {
            (Some(&b), Some(&t)) if t != b => merge_addon(a, b, t),
            // Removed by another writer.
            (Some(&b), None) if a == b || file_state(&ours.root, a).is_none() => continue,
            _ => a.clone(),
        };
        have.insert(k);
        out.addons.push(kept);
    }
    for t in &theirs.addons {
        let k = key(t);
        if !was.contains_key(&k) && have.insert(k) {
            out.addons.push(t.clone());
        }
    }
    out
}

/// [`merge`] for everything but the mod list.
fn merge_header(ours: &Instance, base: &Instance, theirs: &Instance) -> Instance {
    let value = |i: &Instance| {
        let mut v = serde_json::to_value(Instance { addons: Vec::new(), ..i.clone() }).unwrap_or_default();
        if let Some(o) = v.as_object_mut() {
            o.remove("addons");
        }
        v
    };
    let mut v = value(ours);
    merge_fields(&mut v, &value(base), &value(theirs), &["settings", "applied_options", "only_here"]);
    let mut out: Instance = match serde_json::from_value(v) {
        Ok(out) => out,
        Err(e) => {
            log::warn!("{}: keeping this copy's details: {e}", ours.root.display());
            Instance { addons: Vec::new(), ..ours.clone() }
        }
    };
    out.root = ours.root.clone();
    out.unreadable = ours.unreadable.clone();
    out.base = ours.base.clone();
    // Both counted play time: the larger.
    if ours.play_seconds != base.play_seconds && theirs.play_seconds != base.play_seconds {
        out.play_seconds = ours.play_seconds.max(theirs.play_seconds);
    }
    if ours.last_played != base.last_played && theirs.last_played != base.last_played {
        out.last_played = ours.last_played.clone().max(theirs.last_played.clone());
    }
    // An id is given once: a copy read before that must not give another.
    if base.id.is_empty() && !theirs.id.is_empty() {
        out.id = theirs.id.clone();
    }
    out
}

/// Takes `theirs`' value into `ours` for each field `ours` left as it was in
/// `base`. The fields in `maps` are merged key by key the same way.
fn merge_fields(ours: &mut serde_json::Value, base: &serde_json::Value, theirs: &serde_json::Value, maps: &[&str]) {
    use serde_json::{Map, Value};
    let (Some(o), Some(b), Some(t)) = (ours.as_object_mut(), base.as_object(), theirs.as_object()) else { return };
    let keys: std::collections::BTreeSet<String> = o.keys().chain(b.keys()).chain(t.keys()).cloned().collect();
    let empty = || Value::Object(Map::new());
    for k in keys {
        if maps.contains(&k.as_str()) {
            let mut inner = o.get(&k).cloned().unwrap_or_else(empty);
            merge_fields(&mut inner, &b.get(&k).cloned().unwrap_or_else(empty), &t.get(&k).cloned().unwrap_or_else(empty), &[]);
            if inner.as_object().is_some_and(Map::is_empty) {
                o.remove(&k);
            } else {
                o.insert(k, inner);
            }
        } else if o.get(&k) == b.get(&k) {
            match t.get(&k) {
                Some(v) => o.insert(k, v.clone()),
                None => o.remove(&k),
            };
        }
    }
}

/// [`merge_fields`] for one mod entry.
fn merge_addon(ours: &Addon, base: &Addon, theirs: &Addon) -> Addon {
    let value = |a: &Addon| serde_json::to_value(a).unwrap_or_default();
    let mut v = value(ours);
    merge_fields(&mut v, &value(base), &value(theirs), &[]);
    let mut out: Addon = serde_json::from_value(v).unwrap_or_else(|_| ours.clone());
    out.checking = ours.checking;
    out
}

/// The instance in `root`, importing (or re-importing) CurseForge's files
/// when they're newer than Hopper's. `None` when the folder isn't an
/// instance. A damaged `hopper.json` gives an instance with
/// [`Instance::unreadable`] set, named after the folder.
pub fn load(root: &Path) -> Option<Instance> {
    let cf_file = root.join("minecraftinstance.json");
    let cf_time = mtime(&cf_file);
    let own = match tracked(read_own(root)) {
        Ok(own) => own,
        Err(e) => {
            log::warn!("{}: {e}", root.display());
            return Some(Instance {
                name: root.file_name()?.to_string_lossy().into_owned(),
                root: root.to_path_buf(),
                unreadable: Some(e),
                ..Default::default()
            });
        }
    };

    let mut inst = match own {
        Some(mut own)
            if cf_time == 0 || (own.imported_from_cf >= cf_time && own.format >= FORMAT) =>
        {
            // Seed play time once from CurseForge's counter.
            if own.play_seconds == 0
                && cf_time > 0
                && let Some(ms) = cf_time_played(&cf_file)
                && ms >= 60_000
            {
                own.play_seconds = ms / 1000;
                // The path isn't in the file; set it before saving.
                own.root = root.to_path_buf();
                let _ = own.save();
            }
            own
        }
        own => {
            // CurseForge changed the instance (or we never saw it): re-import,
            // keeping Hopper-only settings.
            let Imported { inst: mut imported, cf_manifest, disk_manifest } = import_curseforge(root)?;
            imported.imported_from_cf = cf_time;
            // Saved as its difference from Hopper's file as read, so what
            // another writer saves meanwhile stays.
            match own.as_ref().and_then(|o| o.base.get()) {
                Some(base) => imported.base.set(&base),
                None => imported.base.set(&Instance::default()),
            }
            if let Some(own) = own {
                settle_cf_change(&mut imported, &own, cf_manifest.as_ref(), disk_manifest.as_ref(), root);
                merge_reimport(&mut imported, own, root);
            }
            imported.root = root.to_path_buf();
            if let Err(e) = imported.save() {
                log::warn!(
                    "could not write {}: {e:#}",
                    root.join(HOPPER_FILE).display()
                );
            }
            imported
        }
    };
    inst.root = root.to_path_buf();
    inst.settings.hold_window();
    // Two entries for one file (the same pack installed from CurseForge and
    // from Modrinth): the newer one stays.
    let mut seen = std::collections::HashSet::new();
    let before = inst.addons.len();
    for i in (0..inst.addons.len()).rev() {
        let key = (inst.addons[i].folder(), inst.addons[i].file_name.to_lowercase());
        if !seen.insert(key) {
            inst.addons.remove(i);
        }
    }
    let at = std::time::Instant::now();
    // Not while a job on another thread changes the mods: a jar it moved out
    // has its new one in the folder but not in the list yet, and forgetting
    // the mod here made History say "Removed" for an update. Never waits for
    // the job (a save may be held here); the next read after it tidies up.
    let edit = try_edit_lock(root);
    let gone = if edit.is_some() { drop_gone_mods(&mut inst) } else { Vec::new() };
    log::debug!("{}: dropping gone mods took {} ms", root.display(), at.elapsed().as_millis());
    if !gone.is_empty() {
        log::info!("{}: forgot {} mods whose jars are gone: {}", root.display(), gone.len(), gone.join(", "));
    }
    // Jars the pack ships in its overrides are the pack's (an older Hopper
    // recorded them as the player's, or as a stranger's re-upload).
    let claimed = crate::time::timed(&format!("{}: checking the pack's own jars", root.display()), || crate::modpack::claim_shipped_jars(&mut inst));
    // Rows a friend's sync put back as plain mods, at the very file the
    // pack's manifest lists, are the pack's again.
    let remarked = crate::modpack::remark_manifest_rows(&mut inst);
    if inst.addons.len() != before || claimed || remarked {
        // Jars that vanished outside Hopper are not this player's removal:
        // quiet, so a friend group never hears of it as a change to send. The
        // folder differing from the group shows as "This PC differs" instead.
        // Marking the pack's own rows is no change of the player's either.
        let _quiet = (!gone.is_empty() || claimed || remarked).then(|| crate::actor::quiet(root));
        let _ = inst.save();
    }
    drop(edit);
    teach_ids(&mut inst.addons);
    // Logos, authors and sides for mods no site describes, from their jars.
    crate::time::timed(&format!("{}: reading logos and authors", root.display()), || crate::sources::looks::fill(&mut inst));
    if let Some(p) = &inst.pack {
        crate::modrinth::num_id(&p.mr_project);
        crate::modrinth::num_id(&p.mr_version);
    }
    if inst.name.is_empty() {
        inst.name = root.file_name()?.to_string_lossy().into_owned();
    }
    Some(inst)
}

/// [`load`] for an instance Hopper lists as its own (in its instances
/// folder): gives it an [`Instance::id`] the first time. Plain `load` reads
/// server folders and instances Hopper only looks at too, and must never
/// write an id into those.
pub fn load_managed(root: &Path) -> Option<Instance> {
    let mut inst = load(root)?;
    give_id(&mut inst);
    Some(inst)
}

/// Gives an instance that has none its [`Instance::id`] and saves it, so
/// every copy loaded from now on carries the same one. A folder holding a
/// server is left alone: shares and follows are for players' instances, and
/// a server's files change only through its own page.
pub fn give_id(inst: &mut Instance) {
    if inst.root.join("server.properties").is_file() {
        return;
    }
    if inst.ensure_id() && inst.unreadable.is_none() && !crate::hopperd::is_remote_root(&inst.root) {
        if let Err(e) = inst.save() {
            log::warn!("could not write {}: {e:#}", inst.root.join(HOPPER_FILE).display());
        }
    }
}

/// A new random [`Instance::id`].
pub fn new_id() -> String {
    crate::peer::random_hex(16)
}

/// Whether the instance `id` may still be in the folder `root`: its
/// `hopper.json` carries that id, or can't be read or understood right now
/// (another program has it open, or it's half written), so there's no
/// telling. An instance that failed to load once isn't gone; a friend's
/// share of it is only taken back as deleted once this says no.
pub fn may_hold_id(root: &Path, id: &str) -> bool {
    #[derive(Deserialize)]
    struct OnlyId {
        #[serde(default)]
        id: String,
    }
    match fs::read(root.join(HOPPER_FILE)) {
        Ok(b) => serde_json::from_slice::<OnlyId>(&b).map_or(true, |x| x.id == id),
        Err(e) => e.kind() != std::io::ErrorKind::NotFound,
    }
}

/// [`may_hold_id`] for every instance folder in `dir` (an instances
/// folder), for when where the instance was isn't known.
pub fn folder_may_hold_id(dir: &Path, id: &str) -> bool {
    match fs::read_dir(dir) {
        Ok(rd) => rd.flatten().any(|e| e.path().is_dir() && may_hold_id(&e.path(), id)),
        Err(e) => e.kind() != std::io::ErrorKind::NotFound,
    }
}

/// An instance another launcher keeps, managed where it is: Hopper's own
/// file goes in its game folder, and the launcher's name, versions and
/// play time are taken again whenever its files change.
pub fn load_foreign(f: &crate::launchers::Foreign) -> Option<Instance> {
    let root = &f.game_dir;
    let meta_time = mtime(&f.meta_file);
    let own = match tracked(read_own(root)) {
        Ok(own) => own,
        Err(e) => {
            return Some(Instance {
                name: f.name.clone(),
                root: root.clone(),
                unreadable: Some(e),
                ..Default::default()
            });
        }
    };
    let fresh = own.as_ref().is_some_and(|o| o.imported_from_cf >= meta_time && meta_time > 0);
    let mut inst = own.unwrap_or_default();
    if !fresh {
        inst.name = f.name.clone();
        if !f.game_version.is_empty() {
            inst.game_version = f.game_version.clone();
        }
        if !f.loader.is_empty() || !f.game_version.is_empty() {
            inst.loader = f.loader.clone();
        }
        // An icon the user picked in Hopper stays.
        if inst.icon.as_deref().is_none_or(|i| i.is_empty() || i.starts_with("http"))
            && let Some(i) = &f.icon
        {
            inst.icon = Some(i.to_string_lossy().into_owned());
        }
        if let Some(t) = f.last_played {
            inst.last_played = inst.last_played.take().max(Some(crate::time::iso_from_secs(t)));
        }
        inst.play_seconds = inst.play_seconds.max(f.play_seconds);
        if inst.pack.is_none()
            && let Some((project_id, file_id)) = f.cf_pack
        {
            inst.pack = Some(PackRef {
                project_id,
                file_id,
                name: f.name.clone(),
                ..Default::default()
            });
        }
        inst.imported_from_cf = meta_time;
        inst.format = FORMAT;
        inst.source = f.kind.map(|k| k.key().to_string()).unwrap_or_default();
        inst.root = root.clone();
        if let Err(e) = inst.save() {
            log::warn!("could not write {}: {e:#}", root.join(HOPPER_FILE).display());
        }
    }
    inst.root = root.clone();
    if inst.name.is_empty() {
        inst.name = f.name.clone();
    }
    give_id(&mut inst);
    Some(inst)
}

// ── CurseForge import ───────────────────────────────────────────────

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
struct CfInstance {
    name: String,
    game_version: String,
    base_mod_loader: Option<CfName>,
    installed_modpack: Option<CfAddon>,
    installed_addons: Vec<CfAddon>,
    /// The pack's manifest as the CurseForge app last installed it. Read
    /// loosely: a field it spells oddly mustn't stop the whole import.
    manifest: Option<serde_json::Value>,
    allocated_memory: u32,
    is_memory_override: bool,
    java_args_override: Option<String>,
    last_played: Option<String>,
    /// Milliseconds the CurseForge app has seen it played.
    time_played: u64,
    profile_image_path: Option<String>,
    preference_release_type: Option<u32>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct CfName {
    name: String,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
struct CfAddon {
    #[serde(rename = "addonID")]
    addon_id: u64,
    name: String,
    file_name_on_disk: String,
    #[serde(rename = "webSiteURL")]
    website_url: String,
    thumbnail_url: String,
    primary_author: Option<String>,
    is_enabled: Option<bool>,
    #[serde(rename = "categoryClassID")]
    category_class_id: u32,
    date_installed: String,
    is_locked: bool,
    installed_file: Option<CfFile>,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
struct CfFile {
    id: u64,
    release_type: u32,
    file_name: String,
    file_date: String,
    server_pack_file_id: u64,
    sortable_game_version: Vec<CfGameVersion>,
    dependencies: Vec<CfDependency>,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
struct CfDependency {
    addon_id: u64,
    /// 3 = required.
    #[serde(rename = "type")]
    kind: u32,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
struct CfGameVersion {
    game_version_name: String,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct PackManifest {
    pub name: String,
    pub version: String,
    pub author: String,
    #[serde(rename = "projectID")]
    pub project_id: u64,
    pub minecraft: ManifestMinecraft,
    pub files: Vec<ManifestFile>,
    pub overrides: String,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct ManifestMinecraft {
    pub version: String,
    pub mod_loaders: Vec<ManifestLoader>,
    pub recommended_ram: u32,
}

#[derive(Deserialize, Default)]
#[serde(default)]
pub struct ManifestLoader {
    pub id: String,
    pub primary: bool,
}

#[derive(Deserialize, Default, Clone)]
#[serde(default)]
pub struct ManifestFile {
    #[serde(rename = "projectID")]
    pub project_id: u64,
    #[serde(rename = "fileID")]
    pub file_id: u64,
    pub required: bool,
}

impl PackManifest {
    pub fn loader(&self) -> String {
        self.minecraft
            .mod_loaders
            .iter()
            .find(|l| l.primary)
            .or(self.minecraft.mod_loaders.first())
            .map(|l| l.id.clone())
            .unwrap_or_default()
    }
}

/// "Client"/"Server" tags on a CurseForge file.
pub fn env_from_tags<'a>(tags: impl IntoIterator<Item = &'a str>) -> String {
    let (mut c, mut s) = (false, false);
    for t in tags {
        c |= t == "Client";
        s |= t == "Server";
    }
    match (c, s) {
        (true, true) => "both",
        (true, false) => "client",
        (false, true) => "server",
        _ => "",
    }
    .into()
}

/// What [`import_curseforge`] read.
struct Imported {
    inst: Instance,
    /// The manifest inside `minecraftinstance.json`: the pack as the
    /// CurseForge app last installed it.
    cf_manifest: Option<PackManifest>,
    /// `manifest.json`: the pack as last installed into the folder (by
    /// Hopper or the CurseForge app).
    disk_manifest: Option<PackManifest>,
}

fn import_curseforge(root: &Path) -> Option<Imported> {
    let mut raw: CfInstance =
        serde_json::from_slice(&fs::read(root.join("minecraftinstance.json")).ok()?).ok()?;
    let manifest: Option<PackManifest> = fs::read(root.join("manifest.json"))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok());
    let cf_manifest = raw
        .manifest
        .take()
        .and_then(|v| serde_json::from_value::<PackManifest>(v).ok())
        .filter(|m| !m.version.is_empty());
    let pack_ids: std::collections::HashSet<u64> = manifest
        .iter()
        .flat_map(|m| m.files.iter().map(|f| f.project_id))
        .collect();

    let pack = raw.installed_modpack.as_ref().map(|p| {
        let f = p.installed_file.as_ref();
        PackRef {
            project_id: manifest
                .as_ref()
                .map_or(0, |m| m.project_id)
                .max(p.addon_id),
            file_id: f.map_or(0, |f| f.id),
            name: p.name.clone(),
            // The version of the file the CurseForge app names, so the two
            // always belong together; manifest.json only when it names none.
            version: cf_manifest
                .as_ref()
                .or(manifest.as_ref())
                .map(|m| m.version.clone())
                .unwrap_or_default(),
            server_pack_file_id: f.map_or(0, |f| f.server_pack_file_id),
            file_name: f
                .map(|f| f.file_name.clone())
                .unwrap_or_else(|| p.file_name_on_disk.clone()),
            ..Default::default()
        }
    });

    let addons = raw
        .installed_addons
        .iter()
        .filter(|a| !a.file_name_on_disk.is_empty())
        .map(|a| {
            let f = a.installed_file.as_ref();
            Addon {
                project_id: a.addon_id,
                doubt: String::new(),
                shown_as: 0,
                was_project: 0,
                file_id: f.map_or(0, |f| f.id),
                file_name: a
                    .file_name_on_disk
                    .trim_end_matches(".disabled")
                    .to_string(),
                name: a.name.clone(),
                icon: a.thumbnail_url.clone(),
                page: a.website_url.clone(),
                author: a.primary_author.clone().unwrap_or_default(),
                enabled: a.is_enabled.unwrap_or(true)
                    && !a.file_name_on_disk.ends_with(".disabled"),
                from_pack: pack_ids.is_empty() || pack_ids.contains(&a.addon_id),
                env: env_from_tags(f.iter().flat_map(|f| {
                    f.sortable_game_version
                        .iter()
                        .map(|v| v.game_version_name.as_str())
                })),
                class_id: a.category_class_id,
                file_date: f.map(|f| f.file_date.clone()).unwrap_or_default(),
                date_added: a.date_installed.clone(),
                release_type: f.map_or(0, |f| f.release_type),
                locked: a.is_locked,
                cf_locked: a.is_locked,
                locked_version: String::new(),
                mr_project: String::new(),
                mr_version: String::new(),
                mr_sha1: String::new(),
                source: None,
                checking: false,
                // CurseForge's record of files that are there.
                found: true,
                requires: f
                    .map(|f| {
                        f.dependencies
                            .iter()
                            .filter(|d| d.kind == 3)
                            .map(|d| d.addon_id)
                            .collect()
                    })
                    .unwrap_or_default(),
            }
        })
        .collect();

    let loader = raw
        .base_mod_loader
        .map(|l| l.name)
        .filter(|l| !l.is_empty())
        .or_else(|| manifest.as_ref().map(PackManifest::loader))
        .unwrap_or_default();

    let inst = Instance {
        // Kept from Hopper's own file by `merge_reimport`, else given on load.
        id: String::new(),
        mod_profiles: Vec::new(),
        name: raw.name,
        root: root.to_path_buf(),
        game_version: raw.game_version,
        loader,
        pack,
        addons,
        settings: LaunchSettings {
            memory_mb: if raw.is_memory_override {
                raw.allocated_memory
            } else {
                0
            },
            java_args: raw.java_args_override.unwrap_or_default(),
            release_channel: raw.preference_release_type.unwrap_or(1).clamp(1, 3),
            ..Default::default()
        },
        imported_from_cf: 0,
        source: String::new(),
        format: FORMAT,
        icon: raw
            .installed_modpack
            .as_ref()
            .map(|p| p.thumbnail_url.clone())
            .filter(|u| !u.is_empty())
            .or(raw.profile_image_path),
        last_played: raw.last_played,
        play_seconds: raw.time_played / 1000,
        applied_options: Default::default(),
        unreadable: None,
        cf_change: None,
        only_here: Default::default(),
        shipped_checked: 0,
        base: Base::default(),
    };
    Some(Imported { inst, cf_manifest, disk_manifest: manifest })
}

impl Instance {
    /// The header fields only, so drawing the header doesn't clone every addon.
    pub fn clone_header(&self) -> Instance {
        Instance {
            name: self.name.clone(),
            root: self.root.clone(),
            game_version: self.game_version.clone(),
            loader: self.loader.clone(),
            pack: self.pack.clone(),
            icon: self.icon.clone(),
            play_seconds: self.play_seconds,
            unreadable: self.unreadable.clone(),
            cf_change: self.cf_change.clone(),
            ..Default::default()
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_jar_a_curseforge_pack_ships_has_no_modrinth_tag() {
        let cf = PackRef { project_id: 925200, file_id: 1, ..Default::default() };
        let mr = PackRef { project_id: crate::modrinth::num_id("abcdEFGH"), mr_project: "abcdEFGH".into(), ..Default::default() };
        // Matched on Modrinth by checksum, or not known at all.
        assert!(!modrinth_tag(Some(&cf), "gu7yAYhd", true));
        assert!(!modrinth_tag(Some(&cf), "", true));
        // Added by the player, shipped by a Modrinth pack, or no pack.
        assert!(modrinth_tag(Some(&cf), "gu7yAYhd", false));
        assert!(modrinth_tag(Some(&mr), "gu7yAYhd", true));
        assert!(modrinth_tag(None, "gu7yAYhd", true));
    }

    #[test]
    fn plain_names_only() {
        for ok in ["a.jar", "Some Mod [x].jar", "..a.jar", "pack"] {
            assert!(super::is_plain_name(ok), "{ok}");
        }
        for bad in ["", ".", "..", "../a.jar", "a/b.jar", "a\\b.jar", "C:a.jar", "/etc/x", "a\0.jar"] {
            assert!(!super::is_plain_name(bad), "{bad:?}");
        }
    }

    /// The pack tabs name CurseForge only for CurseForge-identified packs:
    /// not for Modrinth ones (stored either way), unidentified or
    /// link-sourced files.
    #[test]
    fn curseforge_chip_only_for_curseforge_packs() {
        use super::Addon;
        let cf = Addon { project_id: 12345, class_id: crate::cf::CLASS_SHADERS, ..Default::default() };
        assert!(cf.on_curseforge() && cf.is_pack_class());
        let mr_id = Addon { project_id: crate::modrinth::num_id("AABBCCDD"), ..cf.clone() };
        assert!(!mr_id.on_curseforge());
        let mr_field = Addon { mr_project: "AABBCCDD".into(), ..cf.clone() };
        assert!(!mr_field.on_curseforge());
        assert!(!Addon { project_id: 0, ..cf.clone() }.on_curseforge());
        let jar = Addon { class_id: crate::cf::CLASS_MODS, ..cf };
        assert!(jar.on_curseforge() && !jar.is_pack_class());
    }

    /// A job's own steps take the lock again freely; another job on the same
    /// folder (however the path is spelled) waits until it's let go.
    #[test]
    fn edit_lock_waits_for_other_threads_only() {
        use std::time::Duration;
        let outer = super::edit_lock(Path::new("/hopper-edit-lock-test"));
        drop(super::edit_lock(Path::new("/hopper-edit-lock-test")));
        let (tx, rx) = std::sync::mpsc::channel();
        let other = std::thread::spawn(move || {
            let _held = super::edit_lock(Path::new("/HOPPER-edit-lock-test/"));
            tx.send(()).unwrap();
        });
        assert!(rx.recv_timeout(Duration::from_millis(300)).is_err(), "took the lock while another thread held it");
        drop(outer);
        rx.recv_timeout(Duration::from_secs(10)).expect("never got the lock after it was let go");
        other.join().unwrap();
    }

    /// While a job has a mod's old jar out and its new one not saved yet,
    /// another thread reading the instance keeps the entry (and never waits
    /// for the job, also not inside a save). Once the job lets go, a jar
    /// that's gone is forgotten as before.
    #[test]
    fn a_read_during_another_jobs_edit_forgets_no_mod() {
        let root = temp("read-during-edit");
        fs::write(root.join("mods/other.jar"), b"x").unwrap();
        fs::write(root.join("mods/a-3.0.0.jar"), b"new").unwrap();
        let mk = |file: &str, id: u64| Addon { file_name: file.into(), project_id: id, enabled: true, class_id: crate::cf::CLASS_MODS, ..Default::default() };
        let inst = Instance { root: root.clone(), addons: vec![mk("a-3.0.0-beta.5.jar", 1), mk("other.jar", 2)], ..Default::default() };
        inst.save().unwrap();
        let listed = || super::read_saved(&root).unwrap().addon_by_file("a-3.0.0-beta.5.jar").is_some();
        let job = super::edit_lock(&root);
        let (tx, rx) = std::sync::mpsc::channel();
        let r = root.clone();
        let other = std::thread::spawn(move || {
            let read = super::load(&r).unwrap().addons.len();
            let saved = Instance::update_on_disk(&r, |i| i.play_seconds = 5).unwrap().addons.len();
            tx.send((read, saved)).unwrap();
        });
        assert_eq!(rx.recv_timeout(std::time::Duration::from_secs(20)).expect("waited for the job"), (2, 2));
        other.join().unwrap();
        assert!(listed(), "the entry was dropped in the middle of the job");
        drop(job);
        super::load(&root).unwrap();
        assert!(!listed());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn window_instance_wins_then_global_then_stock() {
        let own = WindowSetting { mode: WindowMode::Fullscreen, width: 1920, height: 1080 };
        let global = WindowSetting { mode: WindowMode::Maximized, width: 1600, height: 900 };
        assert_eq!(resolve_window(Some(own), Some(global)), own);
        assert_eq!(resolve_window(None, Some(global)), global);
        assert_eq!(resolve_window(None, None), WindowSetting::default());
        assert_eq!(WindowSetting::default(), WindowSetting { mode: WindowMode::Window, width: 1280, height: 720 });
    }

    #[test]
    fn window_old_files_follow_default_only_when_untouched() {
        let global = WindowSetting { mode: WindowMode::Maximized, width: 1600, height: 900 };
        // An old file at the stock values follows the default.
        let stock = LaunchSettings::default();
        assert_eq!(stock.effective_window(Some(global)), global);
        assert_eq!(stock.effective_window(None), WindowSetting::default());
        // An old file somebody changed keeps its value.
        let changed = LaunchSettings { width: 1920, height: 1080, ..Default::default() };
        assert_eq!(changed.effective_window(Some(global)).width, 1920);
        // The explicit flag wins over the values.
        let own_stock = LaunchSettings { window_own: Some(true), ..Default::default() };
        assert_eq!(own_stock.effective_window(Some(global)), WindowSetting::default());
        let follow = LaunchSettings { window_own: Some(false), width: 1920, ..Default::default() };
        assert_eq!(follow.effective_window(Some(global)), global);
        // Nothing in an old file's JSON about it: no flag, nothing breaks.
        let s: LaunchSettings = serde_json::from_str(r#"{"width":800,"height":600}"#).unwrap();
        assert_eq!(s.window_own, None);
        assert_eq!(s.effective_window(Some(global)).width, 800);
    }

    #[test]
    fn a_missing_window_size_is_the_stock_one_and_others_are_held() {
        // A hand-edited file with 0 × 0 follows the default like a stock one,
        // so its Settings don't open as "Unsaved changes".
        let mut zero = LaunchSettings { width: 0, height: 0, ..Default::default() };
        zero.hold_window();
        assert_eq!((zero.width, zero.height), (1280, 720));
        assert_eq!(zero.own_window(), None);
        let mut tiny = LaunchSettings { width: 100, height: 99_999, ..Default::default() };
        tiny.hold_window();
        assert_eq!((tiny.width, tiny.height), (640, 4320));
        let mut fine = LaunchSettings { width: 1920, height: 1080, ..Default::default() };
        fine.hold_window();
        assert_eq!((fine.width, fine.height), (1920, 1080));
    }

    #[test]
    fn one_entry_per_file() {
        let root = std::env::temp_dir().join(format!("hopper-dupe-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("resourcepacks")).unwrap();
        fs::write(root.join("resourcepacks/Bare Bones 1.21.11.zip"), "x").unwrap();
        let pack = |id: u64| Addon {
            project_id: id,
            file_name: "Bare Bones 1.21.11.zip".into(),
            name: "Bare Bones".into(),
            enabled: true,
            class_id: crate::cf::CLASS_RESOURCE_PACKS,
            ..Default::default()
        };
        let inst = Instance { name: "t".into(), root: root.clone(), format: FORMAT, addons: vec![pack(1), pack(2)], ..Default::default() };
        inst.save().unwrap();
        let back = load(&root).unwrap();
        assert_eq!(back.addons.len(), 1);
        assert_eq!(back.addons[0].project_id, 2, "the newer entry stays");
        fs::remove_dir_all(&root).unwrap();
    }

    use super::*;

    #[test]
    fn env_tags() {
        assert_eq!(env_from_tags(["1.21.1", "NeoForge", "Client"]), "client");
        assert_eq!(env_from_tags(["Client", "Server"]), "both");
        assert_eq!(env_from_tags(["1.21.1"]), "");
    }

    fn temp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("hopper-inst-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(d.join("mods")).unwrap();
        d
    }

    #[test]
    fn only_listed_instances_get_an_id_written() {
        let base = temp("ids");
        let write = |dir: &Path, extra: &[(&str, &str)]| {
            fs::create_dir_all(dir.join("mods")).unwrap();
            let inst = Instance {
                name: dir.file_name().unwrap().to_string_lossy().into_owned(),
                root: dir.to_path_buf(),
                format: FORMAT,
                ..Default::default()
            };
            inst.save().unwrap();
            for (f, body) in extra {
                fs::write(dir.join(f), body).unwrap();
            }
        };
        let on_disk = |dir: &Path| read_own(dir).unwrap().unwrap().id;
        let (pack, server) = (base.join("Pack"), base.join("Server"));
        write(&pack, &[]);
        write(&server, &[("server.properties", "motd=x\n")]);

        // Reading a folder (a server page, a crash check) writes nothing.
        assert!(load(&pack).unwrap().id.is_empty());
        assert!(on_disk(&pack).is_empty());

        // Listed as one of Hopper's instances: given an id once, kept after.
        let found = discover(&base);
        let id = found.iter().find(|i| i.root == pack).unwrap().id.clone();
        assert!(!id.is_empty());
        assert_eq!(on_disk(&pack), id);
        assert_eq!(load_managed(&pack).unwrap().id, id);

        // A server folder among them is never written.
        assert!(found.iter().find(|i| i.root == server).unwrap().id.is_empty());
        assert!(on_disk(&server).is_empty());
        assert!(load_managed(&server).unwrap().id.is_empty());
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn an_instance_that_cant_be_read_may_still_be_there() {
        let base = temp("may-hold");
        let (pack, other) = (base.join("Pack"), base.join("Other"));
        for (dir, id) in [(&pack, "aaaa"), (&other, "bbbb")] {
            fs::create_dir_all(dir).unwrap();
            Instance { root: dir.to_path_buf(), id: id.into(), format: FORMAT, ..Default::default() }.save().unwrap();
        }
        assert!(may_hold_id(&pack, "aaaa"));
        assert!(!may_hold_id(&pack, "bbbb"));
        assert!(folder_may_hold_id(&base, "bbbb"));
        assert!(!folder_may_hold_id(&base, "cccc"));
        // Half written: no telling, so it counts as there.
        fs::write(other.join(HOPPER_FILE), b"{\"id\": \"bb").unwrap();
        assert!(may_hold_id(&other, "cccc"));
        assert!(folder_may_hold_id(&base, "cccc"));
        // A damaged file stays damaged: no point reading it again.
        assert!(!may_read_later(&load(&other).unwrap()));
        // Another program holding it open: the same.
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            let held = fs::OpenOptions::new().read(true).share_mode(0).open(pack.join(HOPPER_FILE)).unwrap();
            assert!(may_hold_id(&pack, "zzzz"));
            // ...and it reads fine once that program lets go.
            assert!(may_read_later(&load(&pack).unwrap()));
            drop(held);
            assert!(load(&pack).unwrap().unreadable.is_none());
        }
        // Deleted (to the Recycle Bin): gone.
        fs::remove_dir_all(&pack).unwrap();
        assert!(!may_hold_id(&pack, "aaaa"));
        assert!(!folder_may_hold_id(&base.join("missing"), "aaaa"));
        let _ = fs::remove_dir_all(&base);
    }

    const CF_JSON: &str = r#"{
        "name": "Test Pack",
        "gameVersion": "1.21.1",
        "baseModLoader": { "name": "neoforge-21.1.1" },
        "installedModpack": { "addonID": 900, "name": "Test Pack",
            "thumbnailUrl": "https://media.forgecdn.net/pack.png" },
        "installedAddons": [
            { "addonID": 10, "name": "A", "fileNameOnDisk": "a.jar", "isEnabled": true,
              "categoryClassID": 6, "dateInstalled": "2024-05-05T00:00:00Z",
              "installedFile": { "id": 100, "fileName": "a.jar" } },
            { "addonID": 11, "name": "B", "fileNameOnDisk": "b.jar.disabled", "isEnabled": false,
              "categoryClassID": 6, "installedFile": { "id": 110, "fileName": "b.jar" } },
            { "addonID": 12, "name": "C", "fileNameOnDisk": "c-2.jar", "isEnabled": true,
              "categoryClassID": 6, "installedFile": { "id": 122, "fileName": "c-2.jar" } },
            { "addonID": 13, "name": "D", "fileNameOnDisk": "d.jar", "isEnabled": true,
              "categoryClassID": 6, "installedFile": { "id": 130, "fileName": "d.jar" } }
        ],
        "timePlayed": 0
    }"#;

    fn addon(file: &str, f: impl FnOnce(&mut Addon)) -> Addon {
        let mut a = Addon {
            file_name: file.into(),
            name: file.into(),
            enabled: true,
            class_id: 6,
            ..Default::default()
        };
        f(&mut a);
        a
    }

    #[test]
    fn reimport_keeps_hopper_data() {
        let root = temp("reimport");
        fs::write(root.join("minecraftinstance.json"), CF_JSON).unwrap();
        for f in [
            "a.jar",
            "b.jar.disabled",
            "c-2.jar",
            "d.jar.disabled",
            "hopper.jar.disabled",
        ] {
            fs::write(root.join("mods").join(f), "x").unwrap();
        }
        let own = Instance {
            name: "Test Pack".into(),
            format: FORMAT,
            // Older than minecraftinstance.json: CurseForge rewrote it.
            imported_from_cf: 0,
            icon: Some(r"C:\Icons\mine.png".into()),
            play_seconds: 3600,
            settings: LaunchSettings {
                memory_mb: 6144,
                ..Default::default()
            },
            addons: vec![
                addon("A.jar", |a| {
                    a.project_id = 10;
                    a.locked = true;
                    a.mr_project = "AAAA".into();
                    a.mr_version = "av1".into();
                    a.mr_sha1 = "abc".into();
                    a.date_added = "2020-01-01T00:00:00Z".into();
                }),
                addon("c-1.jar", |a| {
                    a.project_id = 12;
                    a.locked = true;
                }),
                addon("hopper.jar", |a| a.mr_project = "HHHH".into()),
                addon("gone.jar", |a| a.mr_project = "GONE".into()),
            ],
            ..Default::default()
        };
        fs::write(root.join(HOPPER_FILE), serde_json::to_vec(&own).unwrap()).unwrap();

        let inst = load(&root).unwrap();
        assert!(inst.unreadable.is_none());
        assert_eq!(inst.loader, "neoforge-21.1.1");
        let get = |f: &str| {
            inst.addon_by_file(f)
                .unwrap_or_else(|| panic!("{f} missing"))
        };
        let a = get("a.jar");
        assert!(a.locked);
        assert_eq!(
            (
                a.mr_project.as_str(),
                a.mr_version.as_str(),
                a.mr_sha1.as_str()
            ),
            ("AAAA", "av1", "abc")
        );
        assert_eq!(a.date_added, "2020-01-01T00:00:00Z");
        assert_eq!(a.file_id, 100);
        assert!(!get("b.jar").enabled);
        // Updated by CurseForge: the lock follows the project.
        assert!(get("c-2.jar").locked);
        assert!(inst.addon_by_file("c-1.jar").is_none());
        // CurseForge says enabled, the file says disabled: the file wins.
        assert!(!get("d.jar").enabled);
        // Hopper's own mod stays tracked, with its state from disk.
        let h = get("hopper.jar");
        assert_eq!(h.mr_project, "HHHH");
        assert!(!h.enabled);
        // Its file is gone, so it goes.
        assert!(inst.addon_by_file("gone.jar").is_none());
        assert_eq!(inst.icon.as_deref(), Some(r"C:\Icons\mine.png"));
        assert_eq!(inst.settings.memory_mb, 6144);
        assert_eq!(inst.play_seconds, 3600);

        // It was saved: loading again takes the fast path with the same data.
        let again = load(&root).unwrap();
        assert!(again.addon_by_file("hopper.jar").is_some());
        assert!(again.addon_by_file("a.jar").unwrap().locked);
        let _ = fs::remove_dir_all(&root);
    }

    // Trimmed, anonymised copies of a real pack's files after the CurseForge
    // app wrote back an old copy of its file over a pack update Hopper made.
    const FIX_CF_STALE: &str = include_str!("instances_fixtures/cf-app-stale.json");
    const FIX_CF_HOPPER: &str = include_str!("instances_fixtures/cf-hopper-wrote.json");
    const FIX_MANIFEST: &str = include_str!("instances_fixtures/manifest-1.78.1.json");
    const FIX_HOPPER: &str = include_str!("instances_fixtures/hopper.json");

    /// A pack folder from the fixtures: `cf` as CurseForge's file, the mods
    /// Hopper's record lists on disk, then `edit` on Hopper's record.
    fn pack_folder(tag: &str, cf: &str, manifest: &str, edit: impl FnOnce(&mut serde_json::Value)) -> PathBuf {
        let root = temp(tag);
        let mut own: serde_json::Value = serde_json::from_str(FIX_HOPPER).unwrap();
        for a in own["addons"].as_array().unwrap() {
            fs::write(root.join("mods").join(a["file_name"].as_str().unwrap()), "x").unwrap();
        }
        edit(&mut own);
        fs::write(root.join(HOPPER_FILE), own.to_string()).unwrap();
        fs::write(root.join("manifest.json"), manifest).unwrap();
        fs::write(root.join("minecraftinstance.json"), cf).unwrap();
        root
    }

    fn cf_with(base: &str, edit: impl FnOnce(&mut serde_json::Value)) -> String {
        let mut v: serde_json::Value = serde_json::from_str(base).unwrap();
        edit(&mut v);
        v.to_string()
    }

    #[test]
    fn stale_curseforge_copy_keeps_hoppers_pack_and_loader() {
        let root = pack_folder("cf-stale", FIX_CF_STALE, FIX_MANIFEST, |_| {});
        let inst = load(&root).unwrap();
        let pack = inst.pack.as_ref().unwrap();
        assert_eq!((pack.file_id, pack.version.as_str()), (9341561, "1.78.1"));
        assert_eq!(pack.file_name, "Limitless-8-1.78.1.zip");
        assert_eq!(inst.loader, "neoforge-21.1.259");
        let change = inst.cf_change.as_ref().expect("the change is shown");
        let cf_pack = change.pack.as_ref().unwrap();
        assert_eq!((cf_pack.file_id, cf_pack.version.as_str()), (8816233, "1.71.1"));
        assert_eq!(change.loader, "neoforge-21.1.256");
        assert!(!change.lost_file);
        // Saved: the next start still knows both.
        let again = load(&root).unwrap();
        assert_eq!(again.pack.as_ref().unwrap().file_id, 9341561);
        assert_eq!(again.cf_change, inst.cf_change);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn record_an_older_hopper_mixed_up_is_flagged() {
        // What 0.30.2 saved: the CurseForge app's file id under the version
        // from manifest.json, and the loader the player set again.
        let cf = cf_with(FIX_CF_STALE, |v| v["baseModLoader"]["name"] = "neoforge-21.1.265".into());
        let root = pack_folder("cf-lost", &cf, FIX_MANIFEST, |own| {
            own["pack"]["file_id"] = 8816233.into();
            own["pack"]["file_name"] = "Limitless-8-1.71.1.zip".into();
            own["loader"] = "neoforge-21.1.265".into();
            own["format"] = 5.into();
        });
        let inst = load(&root).unwrap();
        assert_eq!(inst.pack.as_ref().unwrap().version, "1.78.1");
        assert_eq!(inst.loader, "neoforge-21.1.265");
        let change = inst.cf_change.as_ref().unwrap();
        assert!(change.lost_file);
        assert_eq!(change.pack.as_ref().unwrap().version, "1.71.1");
        assert!(change.loader.is_empty());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn pack_updated_in_the_curseforge_app_is_taken() {
        // Hopper last saw 1.71.1; the CurseForge app updated to 1.78.1 and
        // the mods on disk are 1.78.1's.
        let old: serde_json::Value = serde_json::from_str(FIX_CF_STALE).unwrap();
        let old_manifest = old["manifest"].to_string();
        let downgrade = |own: &mut serde_json::Value| {
            own["pack"]["file_id"] = 8816233.into();
            own["pack"]["version"] = "1.71.1".into();
            own["loader"] = "neoforge-21.1.248".into();
        };
        for (tag, manifest) in [("cf-upd-wrote", FIX_MANIFEST), ("cf-upd-mods", old_manifest.as_str())] {
            let root = pack_folder(tag, FIX_CF_HOPPER, manifest, downgrade);
            let inst = load(&root).unwrap();
            let pack = inst.pack.as_ref().unwrap();
            assert_eq!((pack.file_id, pack.version.as_str()), (9341561, "1.78.1"), "{tag}");
            assert_eq!(inst.loader, "neoforge-21.1.259", "{tag}");
            assert!(inst.cf_change.is_none(), "{tag}");
            let _ = fs::remove_dir_all(&root);
        }
    }

    #[test]
    fn loader_changed_by_the_curseforge_app_is_never_taken_silently() {
        let cf = cf_with(FIX_CF_HOPPER, |v| v["baseModLoader"]["name"] = "neoforge-21.1.248".into());
        let root = pack_folder("cf-loader", &cf, FIX_MANIFEST, |_| {});
        let inst = load(&root).unwrap();
        assert_eq!(inst.loader, "neoforge-21.1.259");
        assert_eq!(inst.pack.as_ref().unwrap().file_id, 9341561);
        let change = inst.cf_change.as_ref().unwrap();
        assert_eq!(change.loader, "neoforge-21.1.248");
        assert!(change.pack.is_none());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn matching_curseforge_file_shows_no_change() {
        let root = pack_folder("cf-same", FIX_CF_HOPPER, FIX_MANIFEST, |_| {});
        let inst = load(&root).unwrap();
        assert!(inst.cf_change.is_none());
        assert_eq!(inst.pack.as_ref().unwrap().version, "1.78.1");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn reimport_takes_curseforge_icon_over_a_web_icon() {
        let root = temp("reimport-icon");
        fs::write(root.join("minecraftinstance.json"), CF_JSON).unwrap();
        let own = Instance {
            icon: Some("https://old.example/icon.png".into()),
            format: FORMAT,
            ..Default::default()
        };
        fs::write(root.join(HOPPER_FILE), serde_json::to_vec(&own).unwrap()).unwrap();
        let inst = load(&root).unwrap();
        assert_eq!(
            inst.icon.as_deref(),
            Some("https://media.forgecdn.net/pack.png")
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn damaged_hopper_json_is_listed_and_never_overwritten() {
        let parent = temp("broken");
        let root = parent.join("Broken Pack");
        fs::create_dir_all(&root).unwrap();
        fs::write(root.join("minecraftinstance.json"), CF_JSON).unwrap();
        fs::write(root.join(HOPPER_FILE), b"{\"name\": \"Broken").unwrap();
        let inst = load(&root).unwrap();
        assert!(inst.unreadable.as_deref().unwrap().contains("damaged"));
        assert_eq!(inst.name, root.file_name().unwrap().to_string_lossy());
        assert!(inst.save().is_err());
        assert!(Instance::update_on_disk(&root, |i| i.play_seconds = 1).is_err());
        assert_eq!(
            fs::read(root.join(HOPPER_FILE)).unwrap(),
            b"{\"name\": \"Broken"
        );
        // Shows up in discovery too.
        assert!(
            discover(&parent)
                .iter()
                .any(|i| i.root == root && i.unreadable.is_some())
        );

        // The user chooses to start over: the file is kept aside, CurseForge re-imported.
        let bad = set_aside_unreadable(&root).unwrap();
        assert_eq!(fs::read(&bad).unwrap(), b"{\"name\": \"Broken");
        let inst = load(&root).unwrap();
        assert!(inst.unreadable.is_none());
        assert_eq!(inst.name, "Test Pack");
        let _ = fs::remove_dir_all(&parent);
    }

    #[test]
    fn concurrent_saves_dont_collide_or_lose_updates() {
        let root = temp("concurrent");
        let inst = Instance {
            name: "C".into(),
            root: root.clone(),
            format: FORMAT,
            ..Default::default()
        };
        inst.save().unwrap();
        // Plain saves from many threads: each one lands whole.
        std::thread::scope(|s| {
            for n in 0..8 {
                let mut i = inst.clone();
                s.spawn(move || {
                    for k in 0..10 {
                        i.play_seconds = n * 100 + k;
                        i.save().unwrap();
                    }
                });
            }
        });
        assert!(load(&root).is_some());
        // Read-modify-write through update_on_disk: no increment is lost.
        Instance::update_on_disk(&root, |i| i.play_seconds = 0).unwrap();
        std::thread::scope(|s| {
            for _ in 0..8 {
                let r = root.clone();
                s.spawn(move || {
                    for _ in 0..10 {
                        Instance::update_on_disk(&r, |i| i.play_seconds += 1).unwrap();
                    }
                });
            }
        });
        assert_eq!(load(&root).unwrap().play_seconds, 80);
        // No temp files left behind.
        let leftovers: Vec<_> = fs::read_dir(&root)
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
            .collect();
        assert!(leftovers.is_empty());
        let _ = fs::remove_dir_all(&root);
    }

    /// The data loss this guards: installs running at once each saved the
    /// list it had loaded, so the last save dropped the others' mods.
    #[test]
    fn saves_at_once_keep_every_mod() {
        let root = temp("saves-at-once");
        Instance { name: "M".into(), root: root.clone(), format: FORMAT, ..Default::default() }.save().unwrap();
        // All read before any saves, as jobs do while their files download.
        let loaded = std::sync::Barrier::new(8);
        std::thread::scope(|s| {
            for n in 0..8 {
                let (root, loaded) = (&root, &loaded);
                s.spawn(move || {
                    let mut inst = load(root).unwrap();
                    loaded.wait();
                    for file in [format!("{n}-a.jar"), format!("{n}-b.jar")] {
                        fs::write(root.join("mods").join(&file), "x").unwrap();
                        inst.addons.push(addon(&file, |_| {}));
                        inst.save().unwrap();
                    }
                });
            }
        });
        assert_eq!(load(&root).unwrap().addons.len(), 16);
        let _ = fs::remove_dir_all(&root);
    }

    /// Hopper Server and the desktop app saving one folder at the same
    /// instant: neither's read and write may fall between the other's. This
    /// test starts itself twice as the two processes.
    #[test]
    fn two_processes_saving_keep_every_mod() {
        const ENV: &str = "HOPPER_TEST_SAVER";
        const SAVES: usize = 60;
        if let Ok(spec) = std::env::var(ENV) {
            let (root, who) = spec.split_once('|').unwrap();
            let root = Path::new(root);
            let mut inst = load(root).unwrap();
            fs::write(root.join(format!("ready-{who}")), "").unwrap();
            let until = Instant::now() + Duration::from_secs(60);
            while !root.join("go").exists() {
                assert!(Instant::now() < until, "never told to go");
                std::thread::sleep(Duration::from_millis(1));
            }
            for n in 0..SAVES {
                let file = format!("{who}-{n}.jar");
                fs::write(root.join("mods").join(&file), "x").unwrap();
                inst.addons.push(addon(&file, |_| {}));
                inst.save().unwrap();
            }
            return;
        }
        let root = temp("two-processes");
        Instance { name: "M".into(), root: root.clone(), format: FORMAT, ..Default::default() }.save().unwrap();
        let savers: Vec<_> = ["a", "b"]
            .iter()
            .map(|who| {
                std::process::Command::new(std::env::current_exe().unwrap())
                    .args(["--exact", "instances::tests::two_processes_saving_keep_every_mod"])
                    .env(ENV, format!("{}|{who}", root.display()))
                    .stdout(std::process::Stdio::null())
                    .spawn()
                    .unwrap()
            })
            .collect();
        let until = Instant::now() + Duration::from_secs(60);
        while !["a", "b"].iter().all(|w| root.join(format!("ready-{w}")).exists()) {
            assert!(Instant::now() < until, "the savers never started");
            std::thread::sleep(Duration::from_millis(1));
        }
        fs::write(root.join("go"), "").unwrap();
        for mut s in savers {
            assert!(s.wait().unwrap().success());
        }
        assert_eq!(load(&root).unwrap().addons.len(), 2 * SAVES);
        // Nothing of the lock stays in the folder.
        assert!(!root.join(SAVE_LOCK).exists());
        let _ = fs::remove_dir_all(&root);
    }

    /// A process stuck with the lock delays a save, never stops it.
    #[test]
    fn a_held_lock_never_hangs_a_save() {
        let root = temp("held-lock");
        let mut inst = Instance { name: "M".into(), root: root.clone(), format: FORMAT, ..Default::default() };
        inst.save().unwrap();
        let held = open_lock(&root).unwrap();
        held.lock().unwrap();
        inst.name = "N".into();
        let at = Instant::now();
        inst.save().unwrap();
        assert!(at.elapsed() >= SAVE_LOCK_WAIT && at.elapsed() < SAVE_LOCK_WAIT * 4);
        assert_eq!(load(&root).unwrap().name, "N");
        drop(held);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn a_stale_copy_saves_only_what_it_changed() {
        let root = temp("stale");
        for f in ["a.jar", "b.jar", "c.jar", "gone.jar", "old.jar", "ui-added.jar"] {
            fs::write(root.join("mods").join(f), "x").unwrap();
        }
        Instance {
            name: "M".into(),
            root: root.clone(),
            format: FORMAT,
            play_seconds: 10,
            addons: vec![addon("a.jar", |_| {}), addon("b.jar", |_| {}), addon("gone.jar", |_| {}), addon("old.jar", |_| {})],
            ..Default::default()
        }
        .save()
        .unwrap();

        // A job loads the instance: it will replace old.jar with c.jar.
        let mut job = load(&root).unwrap();

        // Meanwhile the user disables b, locks a, removes gone, adds a mod,
        // gives it more memory and plays.
        Instance::update_on_disk(&root, |i| {
            i.addons[1].enabled = false;
            i.addons[0].locked = true;
            i.addons.retain(|a| a.file_name != "gone.jar");
            i.addons.push(addon("ui-added.jar", |_| {}));
            i.settings.memory_mb = 6144;
            i.play_seconds = 500;
        })
        .unwrap();
        fs::rename(root.join("mods/b.jar"), root.join("mods/b.jar.disabled")).unwrap();
        fs::remove_file(root.join("mods/gone.jar")).unwrap();

        let check = |expect_old: bool| {
            let i = load(&root).unwrap();
            assert!(i.addon_by_file("a.jar").unwrap().locked);
            assert!(!i.addon_by_file("b.jar").unwrap().enabled);
            assert!(i.addon_by_file("gone.jar").is_none());
            assert_eq!(i.addon_by_file("old.jar").is_some(), expect_old);
            assert!(i.addon_by_file("ui-added.jar").is_some());
            assert_eq!(i.settings.memory_mb, 6144);
            assert_eq!(i.settings.java_args, "-Dx");
            assert_eq!(i.play_seconds, 500);
            i
        };
        job.addons.retain(|a| a.file_name != "old.jar");
        job.addons.push(addon("c.jar", |_| {}));
        job.settings.java_args = "-Dx".into();
        job.save().unwrap();
        assert!(check(false).addon_by_file("c.jar").is_some());
        // The job saving again (it never saw what the user did) still keeps it.
        job.addons.retain(|a| a.file_name != "c.jar");
        job.save().unwrap();
        assert!(check(false).addon_by_file("c.jar").is_none());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn refresh_takes_others_changes_and_keeps_its_own() {
        let root = temp("refresh");
        for f in ["mine.jar", "theirs.jar"] {
            fs::write(root.join("mods").join(f), "x").unwrap();
        }
        Instance { name: "M".into(), root: root.clone(), format: FORMAT, ..Default::default() }.save().unwrap();
        let mut job = load(&root).unwrap();
        job.addons.push(addon("mine.jar", |_| {}));
        Instance::update_on_disk(&root, |i| i.addons.push(addon("theirs.jar", |_| {}))).unwrap();
        job.refresh();
        assert_eq!(job.addons.len(), 2);
        job.save().unwrap();
        assert_eq!(load(&root).unwrap().addons.len(), 2);
        // What it took in and then removed is removed.
        job.addons.retain(|a| a.file_name != "theirs.jar");
        job.save().unwrap();
        assert!(load(&root).unwrap().addon_by_file("theirs.jar").is_none());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn folder_names_are_safe() {
        assert_eq!(
            Instance::folder_name("All the Mods: 10?"),
            "All the Mods_ 10_"
        );
    }

    #[test]
    fn curseforge_lock_is_read() {
        let root = temp("cflock");
        let json = CF_JSON.replace(r#""fileNameOnDisk": "d.jar","#, r#""fileNameOnDisk": "d.jar", "isLocked": true,"#);
        fs::write(root.join("minecraftinstance.json"), json).unwrap();
        for f in ["a.jar", "b.jar.disabled", "c-2.jar", "d.jar"] {
            fs::write(root.join("mods").join(f), "x").unwrap();
        }
        let inst = load(&root).unwrap();
        let d = inst.addon_by_file("d.jar").unwrap();
        assert!(d.locked && d.cf_locked);
        assert!(!inst.addon_by_file("a.jar").unwrap().locked);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn reimport_takes_curseforge_lock_only_when_it_changed() {
        let a = |locked, cf_locked| Addon { locked, cf_locked, ..Default::default() };
        // CurseForge locked it since Hopper last looked.
        assert!(merged_lock(&a(true, true), &a(false, false)));
        // CurseForge unlocked it.
        assert!(!merged_lock(&a(false, false), &a(true, true)));
        // CurseForge didn't change it: Hopper's lock (written while
        // CurseForge was open) stays.
        assert!(merged_lock(&a(false, false), &a(true, false)));
        assert!(!merged_lock(&a(true, true), &a(false, true)));
    }

    #[test]
    fn older_format_reimports_to_read_curseforge_locks() {
        let root = temp("cflock-old");
        let json = CF_JSON.replace(r#""fileNameOnDisk": "d.jar","#, r#""fileNameOnDisk": "d.jar", "isLocked": true,"#);
        fs::write(root.join("minecraftinstance.json"), json).unwrap();
        for f in ["a.jar", "b.jar.disabled", "c-2.jar", "d.jar"] {
            fs::write(root.join("mods").join(f), "x").unwrap();
        }
        // Saved by a Hopper that imported this file but didn't read locks.
        let own = Instance {
            name: "Test Pack".into(),
            format: 4,
            imported_from_cf: file_time(&root.join("minecraftinstance.json")),
            addons: vec![addon("d.jar", |a| a.project_id = 13)],
            ..Default::default()
        };
        fs::write(root.join(HOPPER_FILE), serde_json::to_vec(&own).unwrap()).unwrap();
        let inst = load(&root).unwrap();
        assert!(inst.addon_by_file("d.jar").unwrap().locked);
        assert_eq!(inst.format, FORMAT);
        let _ = fs::remove_dir_all(&root);
    }

    /// A server's mod list after jars were swapped outside its entries
    /// (as on TNP-LL8: a mod sync and identify runs left old entries).
    #[test]
    fn forgets_mods_whose_jars_are_gone() {
        let root = std::env::temp_dir().join(format!("hopper-ghosts-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let mods = root.join("mods");
        fs::create_dir_all(&mods).unwrap();
        for f in ["amendments-1.21-2.2.4-neoforge.jar", "jei.jar.disabled", "rftoolsbuilder-1.21-7.0.8.jar"] {
            fs::write(mods.join(f), b"x").unwrap();
        }
        let mk = |file: &str, id: u64, f: fn(&mut Addon)| {
            let mut a = Addon { file_name: file.into(), name: file.into(), project_id: id, enabled: true, class_id: crate::cf::CLASS_MODS, ..Default::default() };
            f(&mut a);
            a
        };
        let mut inst = Instance {
            root: root.clone(),
            addons: vec![
                // Two old copies (from Modrinth, then CurseForge) of the one on disk.
                mk("amendments-1.21-2.2.0-neoforge.jar", 1 << 63, |_| {}),
                mk("amendments-1.21-2.2.2-neoforge.jar", 896746, |_| {}),
                mk("amendments-1.21-2.2.4-neoforge.jar", 1 << 63, |_| {}),
                // Off: its jar is "jei.jar.disabled".
                mk("jei.jar", 3, |a| a.enabled = false),
                // Gone, but an untracked jar of the same name is there: kept for identify.
                mk("rftoolsbuilder-1.21-7.0.7.jar", 4, |a| a.locked = true),
                // Gone for good.
                mk("MultiBuilderTool-1.21.1-1.1.29.jar", 5, |_| {}),
                // Not a mod: left alone.
                mk("pack.zip", 6, |a| a.class_id = crate::cf::CLASS_RESOURCE_PACKS),
            ],
            ..Default::default()
        };
        let gone = super::drop_gone_mods(&mut inst);
        assert_eq!(gone, vec!["amendments-1.21-2.2.0-neoforge.jar", "amendments-1.21-2.2.2-neoforge.jar", "MultiBuilderTool-1.21.1-1.1.29.jar"]);
        let left: Vec<&str> = inst.addons.iter().map(|a| a.file_name.as_str()).collect();
        assert_eq!(left, vec!["amendments-1.21-2.2.4-neoforge.jar", "jei.jar", "rftoolsbuilder-1.21-7.0.7.jar", "pack.zip"]);
        assert!(super::drop_gone_mods(&mut inst).is_empty());

        // Saved and loaded: load forgets them too.
        inst.addons.push(mk("old-1.0.jar", 7, |_| {}));
        inst.save().unwrap();
        let loaded = super::load(&root).unwrap();
        assert!(loaded.addon_by_file("old-1.0.jar").is_none());
        assert!(loaded.addon_by_file("jei.jar").is_some());

        // The mods folder unreadable (a drive offline): nothing is forgotten.
        fs::remove_dir_all(&mods).unwrap();
        let mut offline = loaded.clone();
        assert!(super::drop_gone_mods(&mut offline).is_empty());
        assert_eq!(offline.addons.len(), loaded.addons.len());
        // There but holding none of the jars (a moved folder): the same.
        fs::create_dir_all(&mods).unwrap();
        fs::write(mods.join("other.jar"), b"x").unwrap();
        assert!(super::drop_gone_mods(&mut offline).is_empty());
        let _ = fs::remove_dir_all(&root);
    }

    /// A mod removed while the game held its jar: the jar waits in the
    /// folder for the game to close. A copy of the instance from before
    /// the removal saved over it (the play time written as the game
    /// closes) must not list the mod again.
    #[test]
    fn a_jar_waiting_for_the_game_to_let_go_is_not_listed_again() {
        let root = temp("leaving");
        for f in ["a.jar", "b.jar"] {
            fs::write(root.join("mods").join(f), b"x").unwrap();
        }
        let older = Instance {
            root: root.clone(),
            format: FORMAT,
            addons: vec![addon("a.jar", |a| a.project_id = 1), addon("b.jar", |a| a.project_id = 2)],
            ..Default::default()
        };
        crate::locked::queue(&root, &root.join("mods").join("b.jar"), false).unwrap();
        older.save().unwrap();
        let inst = load(&root).unwrap();
        assert!(inst.addon_by_file("a.jar").is_some());
        assert!(inst.addon_by_file("b.jar").is_none(), "b.jar is on its way out");
        assert!(read_own(&root).unwrap().unwrap().addon_by_file("b.jar").is_none(), "and its file says so");
        // Only switched while the game has it (a queued rename): still there.
        crate::locked::unqueue(&root, &root.join("mods").join("b.jar"));
        crate::locked::queue_rename(&root, &root.join("mods").join("a.jar"), &root.join("mods").join("a.jar.disabled")).unwrap();
        assert!(load(&root).unwrap().addon_by_file("a.jar").is_some());
        let _ = fs::remove_dir_all(&root);
    }

    /// The same jar, with the CurseForge app writing back its own file,
    /// which still lists the mod (it found the jar in the folder).
    #[test]
    fn curseforge_listing_a_jar_waiting_to_leave_does_not_bring_it_back() {
        let root = temp("leaving-cf");
        fs::write(root.join("minecraftinstance.json"), CF_JSON).unwrap();
        for f in ["a.jar", "b.jar.disabled", "c-2.jar", "d.jar"] {
            fs::write(root.join("mods").join(f), b"x").unwrap();
        }
        crate::locked::queue(&root, &root.join("mods").join("d.jar"), false).unwrap();
        // Hopper's own list, from before CurseForge rewrote its file.
        let own = Instance {
            format: FORMAT,
            imported_from_cf: 0,
            addons: vec![addon("a.jar", |a| a.project_id = 10), addon("c-2.jar", |a| a.project_id = 12)],
            ..Default::default()
        };
        fs::write(root.join(HOPPER_FILE), serde_json::to_vec(&own).unwrap()).unwrap();
        let inst = load(&root).unwrap();
        assert!(inst.addon_by_file("c-2.jar").is_some());
        assert!(inst.addon_by_file("d.jar").is_none(), "{:?}", inst.addons.iter().map(|a| &a.file_name).collect::<Vec<_>>());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn name_stems_ignore_versions() {
        assert_eq!(super::name_stem("amendments-1.21-2.2.4-neoforge.jar"), "amendmentsneoforge");
        assert_eq!(super::name_stem("rftoolsbuilder-1.21-7.0.7.jar.disabled"), super::name_stem("rftoolsbuilder-1.21-7.0.8.jar"));
        assert_ne!(super::name_stem("rftoolsbuilder-1.21-7.0.7.jar"), super::name_stem("rftoolsbase-1.21-7.0.7.jar"));
    }
}

/// Loads a copy of a real server's folder (its hopper.json and mods/, the
/// jars may be empty files) and prints what load forgets. Point
/// HOPPER_GHOST_SAMPLE at the copy; never at a real server.
#[cfg(test)]
#[test]
#[ignore]
fn ghost_sample() {
    let Ok(dir) = std::env::var("HOPPER_GHOST_SAMPLE") else { return };
    let root = Path::new(&dir);
    let before: Instance = serde_json::from_slice(&fs::read(root.join(HOPPER_FILE)).unwrap()).unwrap();
    let inst = load(root).unwrap();
    let mods = |i: &Instance| i.addons.iter().filter(|a| a.folder() == "mods").count();
    println!("mod entries: {} -> {}", mods(&before), mods(&inst));
    println!("jars: {}", crate::install::loose_jars(&inst).len());
}
