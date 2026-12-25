//! Previewing and merging a modpack update.
//!
//! Mods: which pack mods are added, updated and removed (mods you added
//! stay). Override files (configs and the like) get a three-way merge of the
//! old pack version, the new one and the instance:
//!
//! - the pack didn't change a file: left alone, edited or not;
//! - the pack changed it and you didn't: updated;
//! - both changed it: merged ([`settle`]); where both changed the same
//!   thing, yours stays and is listed ([`Stayed`]);
//! - the pack dropped a file you never changed: moved to backups.

use crate::cf;
use crate::instances::Instance;
use crate::jobs::Job;
use crate::modpack::{self, Overrides};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

/// Folders that hold the pack's content rather than your preferences
/// (quests, scripts, data): on a conflict the pack's copy is the default.
pub const PACK_CONTENT: [&str; 9] = [
    "config/ftbquests/quests/",
    "config/heracles/",
    "kubejs/",
    "defaultconfigs/",
    "config/paxi/",
    "config/openloader/",
    "global_packs/",
    "scripts/",
    "config/fancymenu/",
];

/// The pack's copy is the default for this conflicting file.
pub fn pack_content(rel: &str) -> bool {
    PACK_CONTENT.iter().any(|p| rel.starts_with(p))
}

/// Your own settings a pack sometimes ships: yours stays unless you pick
/// the pack's, even in a quick update.
pub const KEEP_LOCAL: [&str; 5] = [
    "options.txt",
    "optionsof.txt",
    "optionsshaders.txt",
    "servers.dat",
    "server.properties",
];

/// Yours is the default for this file in a quick update.
pub fn keep_local(rel: &str) -> bool {
    KEEP_LOCAL.iter().any(|k| rel.eq_ignore_ascii_case(k))
}

/// Folders never listed as your files: worlds, logs, backups and the like.
const NOT_LISTED: [&str; 12] = [
    "mods",
    "saves",
    "logs",
    "crash-reports",
    "screenshots",
    "backups",
    "local",
    ".hopper-backups",
    ".hopper",
    "world",
    "journeymap",
    "xaero",
];

/// A mod the pack drops that one of your mods needs.
#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Needed {
    /// The dropped mod's file (in mods/) and name.
    pub file: String,
    pub name: String,
    pub project: u64,
    pub icon: String,
    /// Your mod that needs it.
    pub by: String,
    pub by_project: u64,
    pub by_icon: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum FileAction {
    /// New in the pack; you don't have it.
    Add,
    /// The pack changed it and you didn't: replaced.
    Update,
    /// You changed it and the pack didn't: kept.
    KeepYours,
    /// Both changed it, in different places: merged line by line.
    Merge,
    /// Both changed the same lines: yours is kept unless you take the
    /// pack's.
    Conflict,
    /// The pack dropped it and you never changed it: moved to backups.
    Remove,
    /// The pack dropped it but you changed it: kept.
    KeepDropped,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct FileChange {
    /// Relative to the instance, with `/`.
    pub rel: String,
    pub action: FileAction,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum ModAction {
    #[default]
    Add,
    Update,
    Remove,
}

#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct ModChange {
    pub name: String,
    /// The file you have (empty for an addition).
    pub from: String,
    /// The pack's file (empty for a removal).
    pub to: String,
    pub action: ModAction,
    /// Its project (0 when unknown), for its page.
    pub project: u64,
    /// Its icon's URL, when known.
    pub icon: String,
    /// Where it lives, for the ones you added: "resourcepacks" or
    /// "shaderpacks" for a pack, empty (or "mods") for a mod.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub folder: String,
}

/// A mod you turned off that the update touches: it stays off unless you
/// choose to turn it on.
#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct OffMod {
    pub name: String,
    /// Your (turned off) file.
    pub from: String,
    /// The pack's new file.
    pub to: String,
    /// "p:<project>" for a mod the pack lists, "f:<path>" for a jar the
    /// pack ships in its files.
    pub key: String,
    /// Its project (0 when unknown), for its page.
    pub project: u64,
    /// Its icon's URL, when known.
    pub icon: String,
    /// For a mod you updated: the pack's file is newer than yours.
    pub pack_newer: bool,
}

/// Everything an update would do, before it does it.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct UpdatePlan {
    pub file: cf::File,
    pub mods: Vec<ModChange>,
    pub files: Vec<FileChange>,
    /// Mods you added on top of the pack; they stay.
    pub kept_mods: usize,
    /// Mods you turned off that the update changes.
    pub off: Vec<OffMod>,
    /// Pack mods you removed that the update would put back (keys "r:",
    /// "rp:", "rf:"): they stay out unless you add them back.
    pub removed: Vec<OffMod>,
    /// Pack mods you updated yourself that the pack has another file for
    /// (key "u:<project>", or "uf:<path>" for a jar in the pack's own
    /// files): yours stays unless you take the pack's.
    pub updated: Vec<OffMod>,
    /// Pack mods you turned off that the update leaves as they are (key
    /// "p:<project>"): they stay off, but a clean update turns them on.
    #[serde(default)]
    pub still_off: Vec<OffMod>,
    /// For a pack-shipped jar in `off`: your turned-off file it replaces.
    pub(crate) off_old: HashMap<String, String>,
    /// The installed pack version could be read, so your own changes can
    /// be told apart from the pack's. Without it every differing file is a
    /// conflict.
    pub base_known: bool,
    /// Compared with your changes (the installed version was fetched).
    /// Without it (a quick update) every pack file that differs takes the
    /// pack's copy by default, like the CurseForge app.
    #[serde(default)]
    pub compared: bool,
    /// Mods the pack drops that one of your mods needs.
    #[serde(default)]
    pub needed: Vec<Needed>,
    /// Mods you added, which stay (`from` is the file).
    #[serde(default)]
    pub your_mods: Vec<ModChange>,
    /// Files in folders the pack writes to that the pack doesn't ship:
    /// they stay.
    #[serde(default)]
    pub your_files: Vec<String>,
    /// Settings files the pack's mods wrote (in config/ and the like, not
    /// shipped by the pack): they stay too, but aren't listed.
    #[serde(default)]
    pub mod_made: usize,
    pub(crate) new_zip: PathBuf,
    /// Override folders in the zip, later ones on top.
    pub(crate) prefixes: Vec<String>,
    /// Files already identical to the pack's.
    pub(crate) same: Vec<String>,
    /// Merged contents of the `Merge` files.
    pub(crate) merged: HashMap<String, Vec<u8>>,
    /// Conflicting settings files: the settings where yours and the pack's
    /// differ, so you can see what taking the pack's copy would change.
    #[serde(default)]
    pub settings: HashMap<String, Vec<SettingDiff>>,
    /// The pack's new file with the settings you changed put back in (when
    /// the installed version is known): "Both" on a conflicting file.
    #[serde(default)]
    pub(crate) settings_merged: HashMap<String, Vec<u8>>,
    /// Files that differ from the pack's but that you never really edited
    /// (the installed version's copy, or only spacing and comments): they
    /// take the pack's copy without asking, backed up first so History can
    /// undo the update exactly.
    #[serde(default)]
    pub(crate) quiet: Vec<String>,
    /// `KeepYours` files someone really edited (see [`really_edited`]), not
    /// ones a mod only wrote out again. Yours go to a paired server too; on
    /// a server's plan they are the ones a player's copy never replaces.
    #[serde(default)]
    pub(crate) your_edits: Vec<String>,
    /// The mod each listed file belongs to (by path), for its icon and page
    /// next to the file.
    #[serde(default)]
    pub owners: HashMap<String, crate::configowner::FileOwner>,
    /// What stays yours, to list after the update.
    #[serde(default)]
    pub stayed: Vec<Stayed>,
    /// Pack files that stay out: scripts you deleted, and quest texts FTB
    /// Quests already merged into its own file.
    #[serde(default)]
    pub(crate) leave: Vec<String>,
    /// The files as they were when this was worked out ([`Self::stale`]).
    #[serde(skip)]
    pub(crate) seen: Seen,
}

/// How an instance looked when a plan was made: size and time of every pack
/// file, and its mods.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Seen {
    pack: u64,
    mods: Vec<(String, u64, bool)>,
    files: HashMap<String, Option<(u64, std::time::SystemTime)>>,
}

impl Seen {
    fn of<'a>(inst: &Instance, rels: impl Iterator<Item = &'a String>) -> Seen {
        Seen {
            pack: inst.pack.as_ref().map_or(0, |p| p.file_id),
            mods: inst.addons.iter().map(|a| (a.file_name.clone(), a.file_id, a.enabled)).collect(),
            files: rels.map(|r| (r.clone(), stat(&inst.root.join(r)))).collect(),
        }
    }
}

fn stat(p: &Path) -> Option<(u64, std::time::SystemTime)> {
    let m = fs::metadata(p).ok()?;
    Some((m.len(), m.modified().ok()?))
}

/// Why a file is on the list of what the update left yours.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum Why {
    /// Settings you changed stayed; the new pack wants other values.
    Settings,
    /// Settings of yours the new version doesn't accept: the pack's values.
    Refused,
    /// You and the pack changed the same lines: yours stays.
    File,
    /// Your lines and the pack's are both in it.
    Merged,
    /// A script only you changed, or added.
    Script,
    /// The pack dropped it; you had changed it, so it stays.
    Dropped,
    /// A pack script you deleted: still gone.
    Deleted,
    /// Quests you added, now in the pack's new chapter.
    Quests,
    /// Pack quests you removed or reworded: the pack's again, your file is
    /// in History.
    PackQuests,
}

/// A file the update left yours, or partly yours, for the list shown after
/// it: nothing is asked before.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Stayed {
    pub rel: String,
    pub why: Why,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub settings: Vec<SettingDiff>,
}

/// How much of yours an update leaves alone, for the lines shown before it.
#[derive(Clone, Copy, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Yours {
    /// Settings files with values you changed.
    pub configs: usize,
    /// Scripts you added or changed, and pack scripts you deleted.
    pub scripts: usize,
    pub deleted: usize,
    /// Quest files with quests you added.
    pub quests: usize,
    /// Pack mods you turned off, removed, or moved to another version.
    pub off: usize,
    pub removed: usize,
    pub versions: usize,
}

/// One setting of a conflicting settings file.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct SettingDiff {
    pub path: Vec<String>,
    pub key: String,
    pub label: String,
    pub yours: String,
    pub pack: String,
    /// You changed it from the installed pack's value (false when the
    /// installed version isn't known: then it may be the pack's change).
    pub changed_by_you: bool,
}

/// A line of your file beside the pack's ([`UpdatePlan::compare`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DiffLine {
    Same(String),
    Yours(String),
    Pack(String),
    /// Lines both have, left out between two changes.
    Gap(usize),
}

/// `yours` beside `theirs`, line by line, with 3 unchanged lines around each
/// change and the rest left out as gaps.
pub fn diff_lines(yours: &str, theirs: &str) -> Vec<DiffLine> {
    use similar::ChangeTag;
    let d = similar::TextDiff::from_lines(yours, theirs);
    let mut out = Vec::new();
    let mut at = 0;
    let total = yours.lines().count();
    for group in d.grouped_ops(3) {
        let Some(start) = group.first().map(|o| o.old_range().start) else { continue };
        if start > at {
            out.push(DiffLine::Gap(start - at));
        }
        for op in &group {
            for c in d.iter_changes(op) {
                let t = c.value().trim_end_matches(['\n', '\r']).to_string();
                out.push(match c.tag() {
                    ChangeTag::Equal => DiffLine::Same(t),
                    ChangeTag::Delete => DiffLine::Yours(t),
                    ChangeTag::Insert => DiffLine::Pack(t),
                });
            }
        }
        at = group.last().map_or(at, |o| o.old_range().end);
    }
    if !out.is_empty() && total > at {
        out.push(DiffLine::Gap(total - at));
    }
    out
}

/// A list setting's items on one side, each with whether only that side
/// has it: what the pack added or you have that it doesn't.
pub type ListSide = Vec<(String, bool)>;

/// `yours` and `pack` as their list items, when both are plain lists
/// (`["a", "b"]`), with the items only one side has marked.
pub fn list_sides(yours: &str, pack: &str) -> Option<(ListSide, ListSide)> {
    let (a, b) = (crate::configedit::list_items(yours)?, crate::configedit::list_items(pack)?);
    let mark = |v: &[String], other: &[String]| v.iter().map(|i| (i.clone(), !other.contains(i))).collect();
    Some((mark(&a, &b), mark(&b, &a)))
}

/// The settings where `yours` and `theirs` differ, and `theirs` with the
/// settings you changed (from `base`) put back in, when `base` is known
/// and that works. In a file whose settings the group shares (`shared`,
/// `configsync`), no setting is "changed by you": its values are the
/// group's, which go back in after the update anyway, so they never stop a
/// friend's update or ask the updater as if they were their own.
pub fn setting_diffs(rel: &str, base: Option<&str>, yours: &str, theirs: &str, shared: bool) -> Option<(Vec<SettingDiff>, Option<String>)> {
    use crate::configedit::{self, Edit};
    let f = configedit::Format::of(rel)?;
    let pairs = crate::configcompare::pairs(f, yours, theirs).ok()?;
    let base_vals: Option<HashMap<(Vec<String>, String), configedit::Value>> = base.and_then(|b| configedit::parse_as(f, b).ok()).map(|s| {
        s.into_iter().flat_map(|s| s.entries).map(|e| ((e.path, e.key), e.value)).collect()
    });
    let mine = |path: &[String], key: &str, v: &configedit::Value| {
        base_vals.as_ref().is_some_and(|b| b.get(&(path.to_vec(), key.to_string())).is_some_and(|bv| !configedit::same(bv, v)))
    };
    let diffs: Vec<SettingDiff> = pairs
        .iter()
        .filter(|p| p.differs())
        .map(|p| SettingDiff {
            path: p.entry.path.clone(),
            key: p.entry.key.clone(),
            label: p.entry.label(),
            yours: p.client.text(),
            pack: p.server.text(),
            changed_by_you: !shared && mine(&p.entry.path, &p.entry.key, &p.client),
        })
        .collect();
    if diffs.is_empty() {
        return None;
    }
    let merged = base_vals.as_ref().and_then(|_| {
        let edits: Vec<Edit> = pairs
            .iter()
            .filter(|p| p.differs() && mine(&p.entry.path, &p.entry.key, &p.client))
            .map(|p| Edit { path: p.entry.path.clone(), key: p.entry.key.clone(), value: p.client.clone() })
            .collect();
        if edits.is_empty() {
            return None;
        }
        configedit::apply(f, theirs, &edits).ok()
    });
    Some((diffs, merged))
}

/// What a file that differs from the pack's new copy really is, so only
/// real edits are asked about.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Edited {
    /// Only spacing, line endings or comments differ from the pack's new
    /// copy: nothing of yours to keep.
    NoDiff,
    /// The same as the installed pack version's copy (spacing and comments
    /// aside): you never edited it, the pack did.
    Untouched,
    /// Your own edit (or one that can't be told apart): asked about.
    Yours,
}

/// Every line without the spacing at its end, blank lines and a leading
/// byte order mark left out: two texts that only differ in those read the
/// same to every mod.
fn spacing_free(text: &str) -> Vec<&str> {
    text.trim_start_matches('\u{feff}').lines().map(str::trim_end).filter(|l| !l.is_empty()).collect()
}

/// Whether `a` and `b` (two copies of `rel`) say the same thing: the same
/// bytes, the same text but for spacing at line ends and blank lines, or,
/// for a settings file, exactly the same settings with the same values
/// (comments, order and layout aside). A file whose settings can't be read
/// counts as different unless its text matches.
pub fn same_content(rel: &str, a: &[u8], b: &[u8]) -> bool {
    if a == b {
        return true;
    }
    let (Ok(a), Ok(b)) = (std::str::from_utf8(a), std::str::from_utf8(b)) else { return false };
    if spacing_free(a) == spacing_free(b) {
        return true;
    }
    use crate::configedit;
    let Some(f) = configedit::Format::of(rel) else { return false };
    let read = |t: &str| -> Option<HashMap<(Vec<String>, String), configedit::Value>> {
        let s = configedit::parse_as(f, t).ok()?;
        let m: HashMap<_, _> = s.into_iter().flat_map(|s| s.entries).map(|e| ((e.path, e.key), e.value)).collect();
        // A parse that found nothing proves nothing about the text.
        (!m.is_empty()).then_some(m)
    };
    let (Some(x), Some(y)) = (read(a), read(b)) else { return false };
    // A setting only one side has counts: the pack may have added it on
    // purpose, or you may have.
    x.len() == y.len() && x.iter().all(|(k, v)| y.get(k).is_some_and(|w| configedit::same(v, w)))
}

/// What `yours` (your copy of `rel`) is next to the pack's new copy
/// (`theirs`) and the installed version's (`base`, when known).
pub fn edited(rel: &str, base: Option<&[u8]>, yours: &[u8], theirs: &[u8]) -> Edited {
    if same_content(rel, yours, theirs) {
        Edited::NoDiff
    } else if base.is_some_and(|b| same_content(rel, yours, b)) {
        Edited::Untouched
    } else {
        Edited::Yours
    }
}

/// Whether `yours` is an edit someone made, next to the pack's copy: for a
/// settings file a value differs (mods write their settings out again with
/// new comments, order and keys), for anything else the content does.
pub fn really_edited(rel: &str, yours: &[u8], pack: &[u8]) -> bool {
    if same_content(rel, yours, pack) {
        return false;
    }
    if crate::configedit::Format::of(rel).is_none() {
        return true;
    }
    let (Ok(y), Ok(p)) = (std::str::from_utf8(yours), std::str::from_utf8(pack)) else { return false };
    setting_diffs(rel, None, y, p, false).is_some()
}

/// Whether `rel` is a quest file. FTB Quests saves them all again with new
/// ids and fields (115 of them in an untouched ATM10), so one that differs
/// from the pack's doesn't tell whether anyone edited it.
pub fn quest_file(rel: &str) -> bool {
    rel.starts_with("config/ftbquests/")
}

/// A file the update decides between yours and the pack's: both changed
/// it, or the two changes were merged.
fn decided(action: FileAction) -> bool {
    matches!(action, FileAction::Conflict | FileAction::Merge)
}

/// A file whose end result a group's picks settle: one the update decides,
/// or a settings or pack content file kept because only this PC changed it.
fn picked(f: &FileChange) -> bool {
    decided(f.action) || matches!(f.action, FileAction::KeepYours | FileAction::KeepDropped) && !in_mods(&f.rel)
}

fn in_mods(rel: &str) -> bool {
    rel.starts_with("mods/")
}

/// Conflicts in `files` that aren't edits of yours (by `kind`) become plain
/// updates that take the pack's copy without asking. Returns them, so the
/// update still backs them up for History's undo.
pub fn settle_unedited(files: &mut [FileChange], mut kind: impl FnMut(&str) -> Edited) -> Vec<String> {
    let mut quiet = Vec::new();
    for f in files.iter_mut().filter(|f| f.action == FileAction::Conflict) {
        if kind(&f.rel) != Edited::Yours {
            f.action = FileAction::Update;
            quiet.push(f.rel.clone());
        }
    }
    quiet
}

impl UpdatePlan {
    /// A made-up plan of a big quick update, for the desktop's dialog
    /// preview (`--dialog update-sample`): `files` pack files written (a
    /// fifth replaced, the rest new, most of them in config/), `conflicts`
    /// files that differ and 39 mods updated. Nothing points at a real zip,
    /// so a file's "Changes" shows no text.
    pub fn sample(files: usize, conflicts: usize) -> UpdatePlan {
        let folder = |i: usize| match i % 50 {
            0 => "defaultconfigs",
            1 => "kubejs/data",
            2 => "local",
            _ => "config",
        };
        let mut list: Vec<FileChange> = (0..files)
            .map(|i| FileChange {
                rel: format!("{}/sample-mod-{:04}/settings-{i:04}.toml", folder(i), i / 7),
                action: if i % 5 == 0 { FileAction::Update } else { FileAction::Add },
            })
            .collect();
        list.extend((0..conflicts).map(|i| FileChange { rel: format!("config/edited-{i:04}.toml"), action: FileAction::Conflict }));
        UpdatePlan {
            file: cf::File { display_name: "Sample Pack 2.0".into(), file_name: "Sample-Pack-2.0.zip".into(), ..Default::default() },
            mods: (0..39)
                .map(|i| ModChange {
                    name: format!("Sample mod {i:02}"),
                    from: format!("samplemod{i:02}-1.0.jar"),
                    to: format!("samplemod{i:02}-1.1.jar"),
                    action: ModAction::Update,
                    ..Default::default()
                })
                .collect(),
            files: list,
            kept_mods: 0,
            off: Vec::new(),
            removed: Vec::new(),
            updated: Vec::new(),
            still_off: Vec::new(),
            off_old: HashMap::new(),
            base_known: false,
            compared: false,
            needed: Vec::new(),
            your_mods: Vec::new(),
            your_files: Vec::new(),
            mod_made: 0,
            new_zip: PathBuf::new(),
            prefixes: Vec::new(),
            same: Vec::new(),
            merged: HashMap::new(),
            settings: HashMap::new(),
            settings_merged: HashMap::new(),
            quiet: Vec::new(),
            your_edits: Vec::new(),
            owners: HashMap::new(),
            stayed: Vec::new(),
            leave: Vec::new(),
            seen: Seen::default(),
        }
    }

    /// Something this plan looked at changed since (the game wrote a config,
    /// you edited a script, a mod was switched): it must be worked out again.
    pub fn stale(&self, inst: &Instance) -> bool {
        self.seen != Seen::of(inst, self.seen.files.keys())
    }

    pub fn count(&self, action: FileAction) -> usize {
        self.files.iter().filter(|f| f.action == action).count()
    }

    pub fn mod_count(&self, action: ModAction) -> usize {
        self.mods.iter().filter(|m| m.action == action).count()
    }

    pub fn conflicts(&self) -> impl Iterator<Item = &FileChange> {
        self.files.iter().filter(|f| f.action == FileAction::Conflict)
    }

    /// Something the defaults can't settle: settings you changed that the
    /// pack changes too, or mods of yours that the pack drops. An update
    /// without a preview stops and shows the plan instead.
    pub fn needs_say(&self) -> bool {
        self.settings.values().any(|d| d.iter().any(|x| x.changed_by_you))
            || (!self.base_known && !self.settings.is_empty())
            || !self.needed.is_empty()
    }

    /// Conflicts that default to the pack's copy. Compared with the installed
    /// version none do: what's left after [`settle`] is yours. Without it (a
    /// reinstall, or it couldn't be read) all but your own settings
    /// ([`keep_local`]), like the CurseForge app.
    pub fn default_take(&self) -> HashSet<String> {
        if self.base_known {
            return HashSet::new();
        }
        self.conflicts()
            // Settings you changed are asked about, not taken by default.
            // In a quick update nobody knows who changed pack content
            // (quests, scripts), and keeping the old copy beside the new
            // mods breaks more than it saves: it takes the pack's.
            .filter(|f| pack_content(&f.rel) || !self.settings.get(&f.rel).is_some_and(|d| !d.is_empty()))
            .filter(|f| !keep_local(&f.rel))
            .map(|f| f.rel.clone())
            .collect()
    }

    /// [`decisions`](Self::decisions), with the turned-off and removed mods
    /// in `turn_on` (their [`OffMod::key`]) turned on or added back; the
    /// rest stay off or out.
    pub fn decisions_with(&self, take_theirs: &HashSet<String>, turn_on: &HashSet<String>) -> Overrides {
        let mut o = self.decisions(take_theirs);
        for m in self.updated.iter().filter(|m| !turn_on.contains(&m.key)) {
            o.keep_mine.insert(m.project);
            // The pack's copy comes from its own files: it isn't written.
            if let Some(rel) = m.key.strip_prefix("uf:") {
                o.skip.insert(rel.to_string());
            }
        }
        for m in self.removed.iter().filter(|m| !turn_on.contains(&m.key)) {
            match m.key.strip_prefix("rf:") {
                Some(rel) => {
                    o.skip.insert(rel.to_string());
                }
                None => {
                    o.leave_out.insert(m.key.clone());
                }
            }
        }
        for m in &self.off {
            let on = turn_on.contains(&m.key);
            if let Some(rel) = m.key.strip_prefix("f:") {
                let old = self.off_old.get(rel).cloned();
                let disabled_name = format!("{rel}.disabled");
                match (on, old) {
                    // On: the new file goes in as usual; your old copy to backups.
                    (true, Some(old)) => o.remove.push(old),
                    (true, None) => {}
                    // Off: the new file arrives as .disabled; a different
                    // old one goes to backups, the same name is backed up
                    // before it's replaced.
                    (false, old) => {
                        o.disable.insert(rel.to_string());
                        match old {
                            Some(old) if old == disabled_name => o.backup.push(old),
                            Some(old) => o.remove.push(old),
                            None => {}
                        }
                    }
                }
            } else if on && let Some(p) = m.key.strip_prefix("p:").and_then(|p| p.parse().ok()) {
                o.enable.insert(p);
            }
        }
        o
    }

    /// Conflicting settings files that can take the pack's file with your
    /// changed settings put back in ("Both", the default for them).
    pub fn default_both(&self) -> HashSet<String> {
        self.settings_merged.keys().cloned().collect()
    }

    /// Whether `rel` can take "Both".
    pub fn can_both(&self, rel: &str) -> bool {
        self.settings_merged.contains_key(rel)
    }

    /// Adds "Both" to `o`: for each file in `both`, the pack's new file with
    /// the settings you changed put back in, your copy backed up first.
    pub fn apply_both(&self, o: &mut Overrides, both: &HashSet<String>) {
        for rel in both {
            let Some(b) = self.settings_merged.get(rel) else { continue };
            o.skip.insert(rel.clone());
            o.backup.retain(|r| r != rel);
            o.backup.push(rel.clone());
            o.write.retain(|(r, _)| r != rel);
            o.write.push((rel.clone(), b.clone()));
            if !o.carry.contains(rel) {
                o.carry.push(rel.clone());
            }
        }
    }

    /// The choices made before you pick: turned-off mods stay off, removed
    /// ones out, and of the mods you updated, those where the pack's file
    /// is newer take the pack's.
    pub fn default_choices(&self) -> HashSet<String> {
        self.updated.iter().filter(|m| m.pack_newer).map(|m| m.key.clone()).collect()
    }

    /// What to write, given the conflicts where you take the pack's file.
    pub fn decisions(&self, take_theirs: &HashSet<String>) -> Overrides {
        let mut o = Overrides::default();
        o.skip.extend(self.same.iter().chain(&self.leave).cloned());
        o.backup.extend(self.quiet.iter().cloned());
        for f in &self.files {
            match f.action {
                FileAction::KeepYours | FileAction::KeepDropped => {
                    o.skip.insert(f.rel.clone());
                    if self.your_edits.contains(&f.rel) {
                        o.carry.push(f.rel.clone());
                    }
                }
                FileAction::Conflict if take_theirs.contains(&f.rel) => {
                    o.backup.push(f.rel.clone())
                }
                FileAction::Conflict => {
                    o.skip.insert(f.rel.clone());
                    o.carry.push(f.rel.clone());
                }
                FileAction::Remove => o.remove.push(f.rel.clone()),
                FileAction::Merge => {
                    if let Some(b) = self.merged.get(&f.rel) {
                        o.skip.insert(f.rel.clone());
                        o.backup.push(f.rel.clone());
                        o.write.push((f.rel.clone(), b.clone()));
                        o.carry.push(f.rel.clone());
                    }
                }
                FileAction::Add | FileAction::Update => {}
            }
        }
        o
    }

    /// What a quick update that keeps this PC's settings writes: the
    /// defaults, and with `keep_off` false the mods turned off here come
    /// back on.
    pub fn keep_decisions(&self, keep_off: bool) -> Overrides {
        let mut turn_on = self.default_choices();
        if !keep_off {
            turn_on.extend(self.off.iter().chain(&self.still_off).map(|m| m.key.clone()));
        }
        let mut o = self.decisions_with(&self.default_take(), &turn_on);
        if !keep_off {
            o.enable.extend(self.still_off.iter().map(|m| m.project));
        }
        o
    }

    /// A clean update's files: every pack file that differs from yours
    /// takes the pack's copy, except your own settings ([`keep_local`]).
    pub fn clean_take(&self) -> HashSet<String> {
        self.files
            .iter()
            .filter(|f| {
                matches!(f.action, FileAction::Conflict | FileAction::KeepYours | FileAction::Merge | FileAction::KeepDropped)
                    && !keep_local(&f.rel)
            })
            .map(|f| f.rel.clone())
            .collect()
    }

    /// A clean update's mod choices: mods you turned off come back on, pack
    /// mods you removed come back, and mods you updated take the pack's
    /// file.
    pub fn clean_choices(&self) -> HashSet<String> {
        self.off.iter().chain(&self.removed).chain(&self.updated).chain(&self.still_off).map(|m| m.key.clone()).collect()
    }

    /// A clean update, like the CurseForge app: the instance ends up with
    /// exactly the pack's mods and files. Mods you added, their settings,
    /// files the pack doesn't ship and your own settings ([`keep_local`])
    /// stay; everything replaced goes to History first.
    pub fn clean_decisions(&self) -> Overrides {
        self.clean_decisions_with(false)
    }

    /// [`clean_decisions`](Self::clean_decisions), but with `keep_off` the
    /// mods turned off on this PC stay off (a friend's clean update).
    pub fn clean_decisions_with(&self, keep_off: bool) -> Overrides {
        let take = self.clean_take();
        let mut choices = self.clean_choices();
        if keep_off {
            for m in self.off.iter().chain(&self.still_off) {
                choices.remove(&m.key);
            }
        }
        let mut o = self.decisions_with(&take, &choices);
        for rel in &self.leave {
            o.skip.remove(rel);
        }
        o.clean = true;
        if !keep_off {
            o.enable.extend(self.still_off.iter().map(|m| m.project));
        }
        self.take_packs(&take, &mut o);
        o
    }

    /// "Wipe my changes": the instance ends as a fresh install of the pack.
    /// Mods, packs, scripts and settings you added go too; worlds,
    /// screenshots, keybinds, video settings, the server list and map data
    /// stay ([`crate::packpicks::survives_wipe`]). All of it goes to History.
    pub fn wipe_decisions(&self, inst: &Instance) -> Overrides {
        let mut o = self.clean_decisions();
        o.wipe = true;
        for f in self.files.iter().filter(|f| crate::packpicks::survives_wipe(&f.rel)) {
            // A new file of these still arrives; one of yours isn't replaced.
            if f.action != FileAction::Add {
                o.backup.retain(|r| *r != f.rel);
                o.write.retain(|(r, _)| *r != f.rel);
                o.remove.retain(|r| *r != f.rel);
                o.skip.insert(f.rel.clone());
            }
        }
        let ships: HashSet<String> = self.same.iter().chain(&self.leave).cloned().chain(self.files.iter().filter(|f| !matches!(f.action, FileAction::Remove | FileAction::KeepDropped)).map(|f| f.rel.clone())).collect();
        o.remove.extend(wiped_files(inst, &ships));
        let mut once = HashSet::new();
        o.remove.retain(|r| once.insert(r.to_lowercase()));
        o
    }

    /// Files in `take` that `o` would leave yours, or merged, take the
    /// pack's copy instead (a conflict in `take` already does).
    pub(crate) fn take_packs(&self, take: &HashSet<String>, o: &mut Overrides) {
        for f in self.files.iter().filter(|f| take.contains(&f.rel)) {
            match f.action {
                // Your edit (or the merge of it) gives way to the pack's copy.
                FileAction::KeepYours | FileAction::Merge => {
                    o.skip.remove(&f.rel);
                    o.write.retain(|(r, _)| *r != f.rel);
                    o.carry.retain(|r| *r != f.rel);
                    if !o.backup.contains(&f.rel) {
                        o.backup.push(f.rel.clone());
                    }
                }
                // The pack dropped it: it goes, edited or not.
                FileAction::KeepDropped => {
                    o.skip.remove(&f.rel);
                    o.remove.push(f.rel.clone());
                }
                _ => {}
            }
        }
    }

    /// The edited files a `take` replaces or removes. Not those a mod only
    /// wrote out again. Without a base nobody knows who changed a file, so
    /// every differing one counts: say "differ", not "edited", then.
    pub fn replaced_edits(&self, take: &HashSet<String>) -> Vec<String> {
        self.files
            .iter()
            .filter(|f| take.contains(&f.rel))
            .filter(|f| match f.action {
                FileAction::Conflict | FileAction::Merge | FileAction::KeepDropped => true,
                FileAction::KeepYours => self.your_edits.contains(&f.rel),
                FileAction::Add | FileAction::Update | FileAction::Remove => false,
            })
            .map(|f| f.rel.clone())
            .collect()
    }

    /// What this update leaves on this PC, for the group's record: every
    /// pack file that doesn't end as the pack's copy (yours kept, "Both", a
    /// merge), from the player's decisions `o`. Read before the update runs,
    /// while a kept file is still the player's copy. A quick update and a
    /// compared one sort the same files differently, so the results are sent
    /// and not the choices. The player's own preference files never travel
    /// ([`crate::packpicks::player_own`]).
    pub fn picks(&self, root: &Path, o: &Overrides) -> crate::packpicks::PackPicks {
        let mut p = crate::packpicks::PackPicks { sent: true, dropped_stay: !self.base_known, ..Default::default() };
        let mut results = Vec::new();
        for f in self.files.iter().filter(|f| picked(f) && !crate::packpicks::player_own(&f.rel)) {
            if let Some((_, b)) = o.write.iter().find(|(r, _)| *r == f.rel) {
                results.push((f.rel.clone(), Some(b.clone())));
            } else if o.skip.contains(&f.rel) {
                results.push((f.rel.clone(), fs::read(root.join(&f.rel)).ok()));
            }
        }
        let mut pack = self.pack_copies(results.iter().map(|(r, _)| r.as_str()));
        p.add_all(
            results
                .into_iter()
                .map(|(rel, bytes)| crate::packpicks::Picked { pack: pack.remove(&rel).unwrap_or_default(), rel, bytes })
                .collect(),
        );
        p
    }

    /// The pack's new copies of `rels`, those it has.
    fn pack_copies<'a>(&self, rels: impl Iterator<Item = &'a str>) -> HashMap<String, Vec<u8>> {
        let zip = fs::File::open(&self.new_zip).ok().and_then(|f| zip::ZipArchive::new(std::io::BufReader::new(f)).ok());
        let Some(mut z) = zip else { return HashMap::new() };
        let mut out = HashMap::new();
        for rel in rels {
            for p in self.prefixes.iter().rev() {
                let Ok(mut e) = z.by_name(&entry_name(p, rel)) else { continue };
                let mut b = Vec::new();
                if e.read_to_end(&mut b).is_ok() {
                    out.insert(rel.to_string(), b);
                }
                break;
            }
        }
        out
    }

    /// A friend's update that follows the updater's `picks`: every pack file
    /// that differs here ends as it did for the updater (their text, or the
    /// pack's copy), and a file they kept is written here even when this PC
    /// never changed it. This player's own preference files, and files whose
    /// result didn't travel and reads differently here, keep `o`'s defaults.
    /// Everything replaced is backed up first, so History can undo it.
    /// `root`: this PC's instance, before the update.
    pub fn follow_picks(&self, root: &Path, o: &mut Overrides, picks: &crate::packpicks::PackPicks) {
        use crate::packpicks::Follow;
        if !picks.sent {
            return;
        }
        for f in &self.files {
            if picks.dropped_stay && f.action == FileAction::Remove && !in_mods(&f.rel) {
                o.remove.retain(|r| *r != f.rel);
            }
            if !picked(f) {
                continue;
            }
            let mine = picks.left.contains_key(&f.rel).then(|| fs::read(root.join(&f.rel)).ok()).flatten();
            match picks.follow(&f.rel, mine.as_deref()) {
                Follow::Pack if f.action == FileAction::KeepDropped => {
                    if !picks.dropped_stay {
                        o.skip.remove(&f.rel);
                        o.remove.push(f.rel.clone());
                    }
                }
                Follow::Pack => {
                    o.skip.remove(&f.rel);
                    o.write.retain(|(r, _)| *r != f.rel);
                    o.carry.retain(|r| *r != f.rel);
                    if !o.backup.contains(&f.rel) {
                        o.backup.push(f.rel.clone());
                    }
                }
                Follow::Keep => {
                    o.skip.insert(f.rel.clone());
                    o.write.retain(|(r, _)| *r != f.rel);
                    o.remove.retain(|r| *r != f.rel);
                }
                Follow::Write | Follow::Own => {}
            }
        }
        let pack = self.pack_copies(picks.files.keys().map(String::as_str));
        for (rel, patch) in &picks.files {
            if picks.follow(rel, None) != Follow::Write {
                continue;
            }
            let Some(bytes) = patch.apply(pack.get(rel).map_or(&[], Vec::as_slice)) else {
                log::warn!("{rel}: the updater's changes don't fit the pack's copy here");
                continue;
            };
            o.skip.insert(rel.clone());
            o.remove.retain(|r| r != rel);
            o.write.retain(|(r, _)| r != rel);
            o.backup.retain(|r| r != rel);
            // A server paired with this copy gets the updater's file too.
            if !o.carry.contains(rel) && !quest_file(rel) {
                o.carry.push(rel.clone());
            }
            // Already the same here: nothing to write or back up.
            if fs::read(root.join(rel)).is_ok_and(|b| b == bytes) {
                continue;
            }
            o.write.push((rel.clone(), bytes));
            o.backup.push(rel.clone());
        }
    }

    /// What a friend's update kept as this player's own and what of theirs it
    /// replaced (`o`: what it does, after [`Self::follow_picks`]), in plain
    /// words, for the task's notes (nothing is asked).
    pub fn follow_notes(&self, root: &Path, o: &Overrides, picks: &crate::packpicks::PackPicks) -> Vec<String> {
        use crate::packpicks::Follow;
        let mut notes = Vec::new();
        // Only files they really edited: mods write many of the pack's
        // files out again by themselves.
        let replaced = self
            .files
            .iter()
            .filter(|f| decided(f.action) || f.action == FileAction::KeepYours && self.your_edits.contains(&f.rel))
            .filter(|f| o.backup.contains(&f.rel) && matches!(picks.follow(&f.rel, None), Follow::Pack | Follow::Write))
            .count();
        if replaced > 0 {
            notes.push(if replaced == 1 {
                "1 settings file you had changed is the group's now. Yours is in History.".to_string()
            } else {
                format!("{replaced} settings files you had changed are the group's now. Yours are in History.")
            });
        }
        let own = self
            .files
            .iter()
            .filter(|f| decided(f.action) || picked(f) && !crate::packpicks::player_own(&f.rel))
            .filter(|f| {
                let mine = picks.left.contains_key(&f.rel).then(|| fs::read(root.join(&f.rel)).ok()).flatten();
                picks.follow(&f.rel, mine.as_deref()) == Follow::Own
            })
            .count();
        if own > 0 {
            notes.push(if own == 1 {
                "1 of your own settings files stayed as you had it.".to_string()
            } else {
                format!("{own} of your own settings files stayed as you had them.")
            });
        }
        for n in &self.needed {
            notes.push(format!("Kept {}: {} needs it.", n.name, n.by));
        }
        notes
    }

    /// What the update leaves yours, counted.
    pub fn yours(&self) -> Yours {
        let n = |w: &[Why]| self.stayed.iter().filter(|s| w.contains(&s.why)).count();
        let config = |r: &str| !script(r) && !quest_file(r);
        let mut configs: HashSet<&str> = HashSet::new();
        if self.base_known {
            configs.extend(self.your_edits.iter().map(String::as_str).filter(|r| config(r)));
            configs.extend(self.files.iter().filter(|f| f.action == FileAction::Merge && config(&f.rel)).map(|f| f.rel.as_str()));
            configs.extend(self.stayed.iter().filter(|s| matches!(s.why, Why::Settings | Why::File | Why::Merged | Why::Dropped) && config(&s.rel)).map(|s| s.rel.as_str()));
        }
        Yours {
            configs: configs.len(),
            scripts: self.stayed.iter().filter(|s| s.why != Why::Deleted && script(&s.rel)).count(),
            deleted: n(&[Why::Deleted]),
            quests: n(&[Why::Quests]),
            off: self.off.len() + self.still_off.len(),
            removed: self.removed.len(),
            versions: self.updated.iter().filter(|m| !m.pack_newer).count(),
        }
    }

    /// The mods the update changes: the pack's own, and the ones you moved to
    /// another version where the pack's is newer still (all of them when
    /// `wipe`).
    pub fn mods_changing(&self, wipe: bool) -> Vec<ModChange> {
        let mut v = self.mods.clone();
        let at = v.iter().position(|m| m.action == ModAction::Remove).unwrap_or(v.len());
        let yours = self.updated.iter().filter(|m| wipe || m.pack_newer);
        v.splice(at..at, yours.map(|m| ModChange { name: m.name.clone(), from: m.from.clone(), to: m.to.clone(), action: ModAction::Update, project: m.project, icon: m.icon.clone(), folder: String::new() }));
        v
    }

    /// Pack files (configs, quests, scripts) the update writes or takes out.
    pub fn pack_files(&self) -> usize {
        self.files.iter().filter(|f| !matches!(f.action, FileAction::KeepYours | FileAction::KeepDropped) && !(self.base_known && f.action == FileAction::Conflict)).count()
    }

    /// An everyday update: the pack moves, everything of yours stays, and so
    /// do mods the pack drops that one of yours needs.
    pub fn keep(&self) -> Overrides {
        let mut o = self.keep_decisions(true);
        o.keep_dropped = self.needed.iter().map(|n| n.file.to_lowercase()).collect();
        o
    }

    /// After the update: the pack's side of one thing that stayed yours. Only
    /// the listed settings change in a settings file. Yours goes to History,
    /// and undoing the update (started at `since`) reverses this too.
    pub fn use_packs(&self, root: &Path, since: u64, s: &Stayed) -> anyhow::Result<()> {
        use crate::configedit::{self, Edit, Format};
        let pack = self.pack_file(&s.rel)?;
        crate::backups::join_update(root, since, &s.rel)?;
        if s.why == Why::Settings
            && let Some(f) = Format::of(&s.rel)
            && configedit::editable(&s.rel)
        {
            let theirs = configedit::parse_as(f, std::str::from_utf8(&pack)?).map_err(anyhow::Error::msg)?;
            let edits: Vec<Edit> = theirs
                .into_iter()
                .flat_map(|x| x.entries)
                .filter(|e| s.settings.iter().any(|d| d.path == e.path && d.key == e.key))
                .map(|e| Edit { path: e.path, key: e.key, value: e.value })
                .collect();
            let now = fs::read_to_string(root.join(&s.rel))?;
            configedit::save_edits(root, &s.rel, &now, &edits)?;
            return Ok(());
        }
        let path = root.join(&s.rel);
        if let Some(d) = path.parent() {
            fs::create_dir_all(d)?;
        }
        let tmp = path.with_extension("hopper-tmp");
        fs::write(&tmp, pack)?;
        if path.is_file() {
            crate::sync::backup_into(root, &path)?;
        }
        fs::rename(&tmp, &path)?;
        Ok(())
    }

    /// After the update: yours again for one thing that took the pack's side
    /// ([`Self::use_packs`]). A settings file gets your values of the listed
    /// settings back; any other file your copy from the update's History
    /// entry. What's there now goes to History, and undoing the update still
    /// puts back exactly what you had.
    pub fn use_yours(&self, root: &Path, since: u64, s: &Stayed) -> anyhow::Result<()> {
        use crate::configedit::{self, Edit, Format};
        if s.why == Why::Settings
            && let Some(f) = Format::of(&s.rel)
            && configedit::editable(&s.rel)
        {
            let now = fs::read_to_string(root.join(&s.rel))?;
            let entries: Vec<configedit::Entry> = configedit::parse_as(f, &now).map_err(anyhow::Error::msg)?.into_iter().flat_map(|x| x.entries).collect();
            let mut edits = Vec::new();
            for d in &s.settings {
                let Some(e) = entries.iter().find(|e| e.path == d.path && e.key == d.key) else { anyhow::bail!("{} isn't in the file any more.", d.label) };
                edits.push(Edit { path: d.path.clone(), key: d.key.clone(), value: e.value.parse_like(&d.yours).map_err(anyhow::Error::msg)? });
            }
            configedit::save_edits(root, &s.rel, &now, &edits)?;
            return Ok(());
        }
        let name = s.rel.rsplit('/').next().unwrap_or(&s.rel);
        let copy = crate::backups::update_copy(root, since, &s.rel).ok_or_else(|| anyhow::anyhow!("History doesn't have your copy of {name} any more."))?;
        crate::backups::materialize(&copy)?;
        let path = root.join(&s.rel);
        let tmp = path.with_extension("hopper-tmp");
        // Copied, not moved: the update's Undo puts the same copy back.
        fs::copy(&copy, &tmp)?;
        if path.is_file() {
            crate::sync::backup_into(root, &path)?;
        }
        fs::rename(&tmp, &path)?;
        Ok(())
    }

    /// Your copy of `s` beside the pack's, line by line with 3 lines around
    /// each change (`None` when either isn't text). Yours is the copy from
    /// before the update when its History entry has one, since the pack's
    /// may have taken its place; for a merged file it's the file as merged,
    /// so only your own lines in it show as yours.
    pub fn compare(&self, root: &Path, since: u64, s: &Stayed) -> anyhow::Result<Option<Vec<DiffLine>>> {
        let rel = s.rel.as_str();
        let theirs = self.pack_file(rel)?;
        let copy = if s.why == Why::Merged { None } else { crate::backups::update_copy(root, since, rel) };
        let path = copy.unwrap_or_else(|| root.join(rel));
        let yours = fs::read(path).unwrap_or_default();
        let (Ok(a), Ok(b)) = (String::from_utf8(yours), String::from_utf8(theirs)) else {
            return Ok(None);
        };
        Ok(Some(diff_lines(&a, &b)))
    }

    /// The pack's copy of an override file.
    pub fn pack_file(&self, rel: &str) -> anyhow::Result<Vec<u8>> {
        let mut z = zip::ZipArchive::new(fs::File::open(&self.new_zip)?)?;
        for p in self.prefixes.iter().rev() {
            let name = entry_name(p, rel);
            if let Ok(mut e) = z.by_name(&name) {
                let mut b = Vec::new();
                e.read_to_end(&mut b)?;
                return Ok(b);
            }
        }
        anyhow::bail!("{rel} is not in the pack")
    }

    /// A unified diff from your file to the pack's (`None` when either is
    /// not text).
    pub fn diff(&self, root: &Path, rel: &str) -> anyhow::Result<Option<String>> {
        let theirs = self.pack_file(rel)?;
        let yours = fs::read(root.join(rel)).unwrap_or_default();
        let (Ok(a), Ok(b)) = (String::from_utf8(yours), String::from_utf8(theirs)) else {
            return Ok(None);
        };
        Ok(Some(
            similar::TextDiff::from_lines(&a, &b)
                .unified_diff()
                .context_radius(3)
                .header("yours", "pack")
                .to_string(),
        ))
    }
}

#[cfg(test)]
mod setting_tests {
    #[test]
    fn both_keeps_your_settings_on_the_packs_file() {
        let base = "#Range: 1 ~ 64
reach = 8
mode = \"SAFE\"
fast = false
";
        let yours = "#Range: 1 ~ 64
reach = 20
mode = \"SAFE\"
fast = false
";
        let theirs = "#Range: 1 ~ 64
#New comment
reach = 8
mode = \"FAST\"
fast = true
newKey = 1
";
        let (d, m) = super::setting_diffs("config/x.toml", Some(base), yours, theirs, false).unwrap();
        assert_eq!(d.len(), 3);
        assert!(d.iter().find(|x| x.key == "reach").unwrap().changed_by_you);
        assert!(!d.iter().find(|x| x.key == "mode").unwrap().changed_by_you);
        let m = m.unwrap();
        assert!(m.contains("reach = 20") && m.contains("mode = \"FAST\"") && m.contains("newKey = 1") && m.contains("#New comment"));
        // Without the installed version: only the list, no merge.
        let (d, m) = super::setting_diffs("config/x.toml", None, yours, theirs, false).unwrap();
        assert!(m.is_none() && d.iter().all(|x| !x.changed_by_you));
        // A file the group shares: its values are the group's, never "yours".
        let (d, m) = super::setting_diffs("config/x.toml", Some(base), yours, theirs, true).unwrap();
        assert_eq!(d.len(), 3);
        assert!(d.iter().all(|x| !x.changed_by_you));
        assert!(m.is_some_and(|m| m.contains("reach = 20")), "Both still keeps the group's value");
    }
}

/// Folders "Wipe my changes" empties of what the pack doesn't ship.
const WIPED: [&str; 8] = ["config/", "defaultconfigs/", "kubejs/", "scripts/", "global_packs/", "datapacks/", "resourcepacks/", "shaderpacks/"];

/// The player's own files a wipe removes: everything in [`WIPED`] the pack
/// doesn't ship (`ships`), and jars in mods/ Hopper has no record of (the
/// ones it knows leave with their entries). Never what [`survives_wipe`]
/// holds, nor a shader's settings next to it.
///
/// [`survives_wipe`]: crate::packpicks::survives_wipe
fn wiped_files(inst: &Instance, ships: &HashSet<String>) -> Vec<String> {
    let mut out = your_files(&inst.root, WIPED.into_iter(), ships);
    out.retain(|r| {
        let low = r.to_ascii_lowercase();
        !crate::packpicks::survives_wipe(r) && !(low.starts_with("shaderpacks/") && low.ends_with(".txt"))
    });
    out.extend(
        hand_added(&inst.root, &inst.addons, &[], ships.iter().map(String::as_str))
            .into_iter()
            .filter(|s| s.folder == "mods")
            .map(|s| format!("mods/{}", s.name)),
    );
    out
}

/// What [`settle`] decided for the files both sides changed.
#[derive(Default)]
pub(crate) struct Settled {
    pub merged: HashMap<String, Vec<u8>>,
    /// Files that take the pack's copy although yours differs: backed up.
    pub quiet: Vec<String>,
    pub stayed: Vec<Stayed>,
}

/// One copy of a pack file, for [`settle`].
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Copy {
    Base,
    Yours,
    Theirs,
}

/// Settles the files you and the pack both changed, with the installed
/// version known, so none has to be asked about:
///
/// - settings: setting by setting, yours stay ([`crate::packmerge`]);
/// - quests: the pack's, with the ones you added put in
///   ([`crate::questmerge`]);
/// - anything else: line by line; where both changed the same lines yours
///   stays whole.
///
/// `read` gives a file's copies; `shared`: the group shares its settings.
/// Used for an instance's update and a server's alike.
pub(crate) fn settle(files: &mut [FileChange], mut read: impl FnMut(Copy, &str) -> Option<Vec<u8>>, shared: impl Fn(&str) -> bool) -> Settled {
    let mut out = Settled::default();
    for f in files.iter_mut().filter(|f| f.action == FileAction::Conflict && !keep_local(&f.rel)) {
        let rel = f.rel.clone();
        let mut text = |c| read(c, &rel).and_then(|b| String::from_utf8(b).ok());
        let (base, yours, theirs) = (text(Copy::Base), text(Copy::Yours), text(Copy::Theirs));
        let mut say = |why, settings: Vec<SettingDiff>| out.stayed.push(Stayed { rel: rel.clone(), why, settings });
        let (Some(yours), Some(theirs)) = (yours, theirs) else {
            say(Why::File, Vec::new());
            continue;
        };
        if quest_file(&rel)
            && let Some(base) = &base
        {
            let m = if crate::questmerge::mergeable(&rel) { crate::questmerge::merge(&rel, base, &yours, &theirs) } else { Some(Default::default()) };
            match m {
                Some(m) if m.added > 0 => {
                    say(Why::Quests, Vec::new());
                    f.action = FileAction::Merge;
                    out.merged.insert(rel, m.text.into_bytes());
                }
                m => {
                    if m.is_none_or(|m| m.replaced > 0) {
                        say(Why::PackQuests, Vec::new());
                    }
                    f.action = FileAction::Update;
                    out.quiet.push(rel);
                }
            }
            continue;
        }
        if let Some(m) = crate::packmerge::settings(&rel, base.as_deref(), &yours, &theirs, shared(&rel)) {
            if !m.kept.is_empty() {
                say(Why::Settings, m.kept);
            }
            if !m.refused.is_empty() {
                say(Why::Refused, m.refused);
            }
            if m.text == theirs {
                f.action = FileAction::Update;
                out.quiet.push(rel);
            } else {
                f.action = FileAction::Merge;
                out.merged.insert(rel, m.text.into_bytes());
            }
            continue;
        }
        match base.and_then(|b| merge3(&b, &yours, &theirs)) {
            Some(m) => {
                say(Why::Merged, Vec::new());
                f.action = FileAction::Merge;
                out.merged.insert(rel, m.into_bytes());
            }
            None => say(Why::File, Vec::new()),
        }
    }
    out
}

/// A script of the pack (KubeJS, CraftTweaker) or its data: what breaks a
/// recipe when it is out of step with the mods, so the list after an update
/// names each one that isn't the pack's.
pub fn script(rel: &str) -> bool {
    (rel.starts_with("kubejs/") || rel.starts_with("scripts/")) && [".js", ".ts", ".zs", ".json"].iter().any(|x| rel.ends_with(x))
}

/// Pack files that were in the installed version, aren't here and stay out:
/// scripts you deleted (returned, to list), and quest texts FTB Quests (the
/// language splitter) took into its own file, when the pack didn't change
/// them. They leave `files` for `leave`.
pub(crate) fn left_out(files: &mut Vec<FileChange>, old: &HashMap<String, String>, new: &HashMap<String, String>, root: &Path, leave: &mut Vec<String>) -> Vec<Stayed> {
    let mut out = Vec::new();
    files.retain(|f| {
        if f.action != FileAction::Add || !old.contains_key(&f.rel) {
            return true;
        }
        let deleted = script(&f.rel);
        let taken_in = quest_file(&f.rel) && old.get(&f.rel) == new.get(&f.rel) && root.join(format!("{}_merged", f.rel)).is_file();
        if !deleted && !taken_in {
            return true;
        }
        leave.push(f.rel.clone());
        if deleted {
            out.push(Stayed { rel: f.rel.clone(), why: Why::Deleted, settings: Vec::new() });
        }
        false
    });
    out
}

/// A three-way merge of text by lines: your changes and the pack's, both
/// measured from the installed version, applied together. `None` when they
/// touch the same lines (or not text).
pub fn merge3(base: &str, yours: &str, theirs: &str) -> Option<String> {
    let b: Vec<&str> = base.split_inclusive('\n').collect();
    let y: Vec<&str> = yours.split_inclusive('\n').collect();
    let t: Vec<&str> = theirs.split_inclusive('\n').collect();
    // Each change: the base lines it replaces, and what with.
    let changes = |other: &[&str]| -> Vec<(usize, usize, Vec<String>)> {
        similar::capture_diff_slices(similar::Algorithm::Myers, &b, other)
            .into_iter()
            .filter(|op| op.tag() != similar::DiffTag::Equal)
            .map(|op| {
                let (o, n) = (op.old_range(), op.new_range());
                (o.start, o.end, other[n].iter().map(|s| s.to_string()).collect())
            })
            .collect()
    };
    let mut all: Vec<(usize, usize, Vec<String>)> = changes(&y);
    for c in changes(&t) {
        // Touching or overlapping changes conflict, unless they agree.
        if let Some(same) = all.iter().find(|a| a.0 <= c.1 && c.0 <= a.1) {
            if *same == c {
                continue;
            }
            return None;
        }
        all.push(c);
    }
    all.sort_by_key(|c| (c.0, c.1));
    let mut out = String::with_capacity(theirs.len().max(yours.len()));
    let mut at = 0;
    for (start, end, lines) in all {
        for l in &b[at..start] {
            out.push_str(l);
        }
        for l in &lines {
            out.push_str(l);
        }
        at = end;
    }
    for l in &b[at..] {
        out.push_str(l);
    }
    Some(out)
}

/// A pack zip opened once: reading its file list again for every file took
/// 17 of a big pack's 18 seconds of comparing.
struct PackZip {
    z: zip::ZipArchive<std::io::BufReader<fs::File>>,
    prefixes: Vec<String>,
}

impl PackZip {
    fn open(path: &Path, prefixes: Vec<String>) -> anyhow::Result<PackZip> {
        Ok(PackZip { z: zip::ZipArchive::new(std::io::BufReader::new(fs::File::open(path)?))?, prefixes })
    }

    /// The pack's copy of `rel`: the last override folder that has it.
    fn read(&mut self, rel: &str) -> Option<Vec<u8>> {
        for p in self.prefixes.iter().rev() {
            if let Ok(mut e) = self.z.by_name(&entry_name(p, rel)) {
                let mut b = Vec::with_capacity(e.size().min(64 << 20) as usize);
                e.read_to_end(&mut b).ok()?;
                return Some(b);
            }
        }
        None
    }
}

/// `rel` under override folder `prefix` ("" for the zip's root).
pub(crate) fn entry_name(prefix: &str, rel: &str) -> String {
    match prefix.trim_end_matches('/') {
        "" => rel.to_string(),
        p => format!("{p}/{rel}"),
    }
}

fn sha1_of(bytes: &[u8]) -> String {
    sha1_smol::Sha1::from(bytes).digest().to_string()
}

/// Hashes of the override files in a pack zip, by path relative to the
/// instance. Later prefixes win, like they do when the pack is applied.
pub(crate) fn zip_overrides(zip: &Path, prefixes: &[String]) -> anyhow::Result<HashMap<String, String>> {
    let mut z = zip::ZipArchive::new(fs::File::open(zip)?)?;
    let mut by_prefix: Vec<HashMap<String, String>> = vec![HashMap::new(); prefixes.len()];
    for i in 0..z.len() {
        let mut e = z.by_index(i)?;
        if e.is_dir() {
            continue;
        }
        let Some(name) = e.enclosed_name() else { continue };
        let name = name.to_string_lossy().replace('\\', "/");
        for (pi, p) in prefixes.iter().enumerate() {
            let p = format!("{}/", p.trim_end_matches('/'));
            if let Some(rel) = name.strip_prefix(&p).filter(|r| !r.is_empty()) {
                let mut b = Vec::new();
                e.read_to_end(&mut b)?;
                by_prefix[pi].insert(rel.to_string(), sha1_of(&b));
                break;
            }
        }
    }
    let mut out = HashMap::new();
    for m in by_prefix {
        out.extend(m);
    }
    Ok(out)
}

/// A pack mod that left the manifest's file list but still ships as a jar in
/// the new version's overrides (one taken off CurseForge, so the pack
/// carries it in its zip) is still the pack's: it isn't dropped. `new` is
/// the new version's override files ([`zip_overrides`]).
pub(crate) fn keep_shipped_jars(mods: &mut Vec<ModChange>, new: &HashMap<String, String>) {
    let shipped: HashSet<String> = new.keys().map(|k| k.replace('\\', "/").to_lowercase()).collect();
    mods.retain(|m| !(m.action == ModAction::Remove && crate::packjar::ships(&shipped, &m.from)));
}

/// The pack's own jars you updated yourself (Modrinth knew the jar, so it
/// was offered an update), for the same list as the mods its manifest names:
/// yours stays unless you take the pack's. They leave `mods`, where the file
/// the pack doesn't know read as one it dropped, and `files`. `old` is the
/// installed version's own files; without it (`no_downgrade`) a file newer
/// than the pack's counts as yours.
pub(crate) fn updated_jars(
    inst: &Instance,
    mods: &mut Vec<ModChange>,
    files: &mut Vec<FileChange>,
    old: Option<&HashMap<String, String>>,
    no_downgrade: bool,
) -> Vec<OffMod> {
    let had: Option<HashSet<String>> = old.map(|o| o.keys().map(|k| k.to_lowercase()).collect());
    let mut out = Vec::new();
    for a in inst.addons.iter().filter(|a| a.from_pack && a.enabled && a.project_id != 0 && a.folder() == "mods") {
        let stem = crate::serverpack::jar_stem(&a.file_name);
        let Some(gone) = mods.iter().position(|m| m.action == ModAction::Remove && m.from == a.file_name) else { continue };
        // The pack's copy of the same mod: its name without the version, and
        // only when one jar has it.
        let mut same = files.iter().enumerate().filter(|(_, f)| {
            f.rel.strip_prefix("mods/").is_some_and(|n| !n.contains('/') && !stem.is_empty() && crate::serverpack::jar_stem(n) == stem)
        });
        let (Some((at, _)), None) = (same.next(), same.next()) else { continue };
        let to = files[at].rel["mods/".len()..].to_string();
        let version = |file: &str| crate::deps::versions_in(file).pop().unwrap_or_default();
        let pack_newer = crate::scan::compare_versions(&version(&to), &version(&a.file_name)).is_gt();
        let yours = match &had {
            Some(had) => !crate::packjar::ships_row(had, a),
            None => no_downgrade && !pack_newer,
        };
        if !yours {
            continue;
        }
        out.push(OffMod {
            name: if a.name.is_empty() { a.file_name.clone() } else { a.name.clone() },
            from: a.file_name.clone(),
            to,
            key: format!("uf:{}", files[at].rel),
            project: a.project_id,
            icon: a.icon.clone(),
            pack_newer,
        });
        mods.remove(gone);
        files.remove(at);
    }
    out
}

fn file_hash(path: &Path) -> Option<String> {
    fs::read(path).ok().map(|b| sha1_of(&b))
}

/// The three-way decision for every override file. `old` is the installed
/// pack version's overrides, when known. Returns the changes and the files
/// already identical to the pack's.
pub fn plan_files(
    old: Option<&HashMap<String, String>>,
    new: &HashMap<String, String>,
    root: &Path,
) -> (Vec<FileChange>, Vec<String>) {
    // Read side by side: thousands of small files, one after another, took
    // seconds the first time.
    let rels: Vec<&String> = new.keys().chain(old.into_iter().flat_map(|o| o.keys()).filter(|r| !new.contains_key(*r))).collect();
    let hashes: HashMap<PathBuf, Option<String>> = crate::configindex::par_map(&rels, |rel| {
        let p = root.join(rel);
        let h = file_hash(&p);
        (p, h)
    })
    .into_iter()
    .collect();
    plan_files_by(old, new, root, |p| hashes.get(p).cloned().flatten())
}

/// A backup a mod made of its own config when it moved to a new format
/// (`client-1.toml.bak`). Nobody edits it and nothing reads it, so an update
/// neither lists it nor touches it.
fn mod_backup(rel: &str) -> bool {
    rel.ends_with(".bak")
}

/// [`plan_files`] with hashes of the instance's files from `file_hash`,
/// in the same form as `old` and `new`.
pub fn plan_files_by(
    old: Option<&HashMap<String, String>>,
    new: &HashMap<String, String>,
    root: &Path,
    file_hash: impl Fn(&Path) -> Option<String>,
) -> (Vec<FileChange>, Vec<String>) {
    let mut changes = Vec::new();
    let mut same = Vec::new();
    for (rel, nh) in new {
        if mod_backup(rel) {
            continue;
        }
        let cur = file_hash(&root.join(rel));
        let action = match (&cur, old) {
            (Some(c), _) if c == nh => {
                same.push(rel.clone());
                continue;
            }
            // There but not readable (open in another program): whose it is
            // can't be told, so it asks instead of being written over.
            (None, _) if root.join(rel).is_file() => FileAction::Conflict,
            (None, _) => FileAction::Add,
            (Some(c), Some(old)) => match old.get(rel) {
                Some(oh) if c == oh => FileAction::Update,
                Some(oh) if nh == oh => FileAction::KeepYours,
                _ => FileAction::Conflict,
            },
            (Some(_), None) => FileAction::Conflict,
        };
        changes.push(FileChange {
            rel: rel.clone(),
            action,
        });
    }
    if let Some(old) = old {
        for (rel, oh) in old {
            if new.contains_key(rel) || mod_backup(rel) {
                continue;
            }
            let action = match file_hash(&root.join(rel)) {
                Some(c) if &c == oh => FileAction::Remove,
                Some(_) => FileAction::KeepDropped,
                None if root.join(rel).is_file() => FileAction::KeepDropped,
                None => continue,
            };
            changes.push(FileChange {
                rel: rel.clone(),
                action,
            });
        }
    }
    changes.sort_by(|a, b| a.rel.cmp(&b.rel));
    same.sort();
    (changes, same)
}

/// (Minecraft now, Minecraft after) when moving `inst` to `file` changes
/// it. Minecraft versions look like 1.21.1 or 26.3; the file's list also
/// names loaders.
pub fn mc_change(inst: &Instance, file: &cf::File) -> Option<(String, String)> {
    file.game_versions
        .iter()
        .find(|v| v.chars().next().is_some_and(|c| c.is_ascii_digit()))
        .filter(|to| !inst.game_version.is_empty() && **to != inst.game_version)
        .map(|to| (inst.game_version.clone(), to.clone()))
}

/// Whether "updating" to `file` is reinstalling the version the instance has.
pub fn is_reinstall(pack: &crate::instances::PackRef, file: &cf::File) -> bool {
    pack.file_id != 0 && pack.file_id == file.id
}

/// Downloads the new pack version and works out what updating to `file`
/// would do, an older version included. It compares with the installed
/// version (from the pack cache, else downloaded) to tell your edits from
/// the pack's, so nothing has to be asked: what stays yours is listed
/// ([`UpdatePlan::stayed`]).
pub fn plan(inst: &Instance, file: &cf::File, job: &Job) -> anyhow::Result<UpdatePlan> {
    let pack = inst
        .pack
        .clone()
        .ok_or_else(|| anyhow::anyhow!("{} isn't from a modpack", inst.name))?;
    let mr = crate::modrinth::is_mr(pack.project_id);
    let fetch = |f: &cf::File| {
        if mr {
            modpack::fetch_mrpack(f, job)
        } else {
            modpack::fetch_pack_zip(f, job)
        }
    };
    job.detail(format!("Getting {}", file.display_name));
    let new_zip = fetch(file)?;
    job.check_cancelled()?;
    // The installed version, to tell your edits from the pack's. Not for a
    // reinstall of that same version: with it as the base every file you
    // changed would count as yours and stay, and a reinstall is for getting
    // the pack's back. Without a base, each one is a conflict to settle.
    let reinstall = is_reinstall(&pack, file);
    let old_zip = if reinstall {
        None
    } else {
        // Looked up even when it's in the cache: the site says which
        // checksum the cached file must have.
        job.detail("Getting the installed version to compare");
        crate::source::file(pack.project_id, pack.file_id)
            .and_then(|f| fetch(&f))
            .inspect_err(|e| log::warn!("installed pack version: {e:#}"))
            .ok()
    };
    job.check_cancelled()?;
    // A finished download's 100% isn't the comparing's.
    job.progress(0, 0);

    let mut updated;
    let (prefixes, mut mods, mut removed) = if mr {
        let index = modpack::read_mr_index(&new_zip)?;
        let old_index = old_zip.as_ref().and_then(|z| modpack::read_mr_index(z).ok());
        job.detail("Comparing mods");
        let (mods, removed, mine) = mr_changes(inst, &index, old_index.as_ref(), !reinstall, &modpack::lookup_on_modrinth);
        updated = mine;
        (modpack::MR_OVERRIDES.iter().map(|s| s.to_string()).collect(), mods, removed)
    } else {
        let manifest = modpack::read_manifest(&new_zip)?;
        let prefix = if manifest.overrides.is_empty() {
            "overrides".to_string()
        } else {
            manifest.overrides.clone()
        };
        job.detail("Comparing mods");
        // The installed version's mods tell the ones you updated or removed
        // from the pack's own changes.
        let had: Option<HashMap<u64, u64>> = old_zip
            .as_ref()
            .and_then(|z| modpack::read_manifest(z).ok())
            .map(|m| m.files.iter().map(|f| (f.project_id, f.file_id)).collect());
        let (mods, removed, mine) = cf_mod_changes(inst, &manifest, had.as_ref(), !reinstall)?;
        updated = mine;
        (vec![prefix], mods, removed)
    };
    // What you removed isn't "added by the pack": it has its own list.
    let removed_names: HashSet<String> = removed.iter().map(|m| m.to.clone()).collect();
    mods.retain(|m| !(m.action == ModAction::Add && removed_names.contains(&m.to)));
    job.detail("Comparing config files");
    let new = zip_overrides(&new_zip, &prefixes)?;
    keep_shipped_jars(&mut mods, &new);
    let old_prefixes = old_zip.as_ref().map(|z| {
        if mr {
            return prefixes.clone();
        }
        match modpack::read_manifest(z) {
            Ok(m) if m.overrides.is_empty() => vec!["overrides".to_string()],
            Ok(m) => vec![m.overrides],
            Err(_) => prefixes.clone(),
        }
    });
    let old = old_zip.as_ref().zip(old_prefixes.as_ref()).and_then(|(z, p)| zip_overrides(z, p).ok());
    let mut new_z = PackZip::open(&new_zip, prefixes.clone())?;
    let mut old_z = old_zip.as_ref().zip(old_prefixes).and_then(|(z, p)| PackZip::open(z, p).ok());
    let (mut files, same) = plan_files(old.as_ref(), &new, &inst.root);
    updated.extend(updated_jars(inst, &mut mods, &mut files, old.as_ref(), !reinstall));
    updated.sort_by_key(|m| m.name.to_lowercase());
    let (mut leave, mut stayed) = (Vec::new(), Vec::new());
    if let Some(old) = &old {
        stayed = left_out(&mut files, old, &new, &inst.root, &mut leave);
    }
    // Files that differ from the pack's new copy but aren't your edits:
    // only spacing or comments differ, or yours is the installed version's
    // copy.
    let mut quiet = settle_unedited(&mut files, |rel| {
        let (Ok(yours), Some(theirs)) = (fs::read(inst.root.join(rel)), new_z.read(rel)) else {
            return Edited::Yours;
        };
        let base = old_z.as_mut().and_then(|z| z.read(rel));
        edited(rel, base.as_deref(), &yours, &theirs)
    });
    let your_edits: Vec<String> = files
        .iter()
        .filter(|f| f.action == FileAction::KeepYours && !quest_file(&f.rel))
        .filter(|f| match (fs::read(inst.root.join(&f.rel)), new_z.read(&f.rel)) {
            (Ok(yours), Some(pack)) => really_edited(&f.rel, &yours, &pack),
            _ => false,
        })
        .map(|f| f.rel.clone())
        .collect();
    // Files whose settings the group shares: their values aren't yours.
    let shared = crate::configsync::shared_files(&inst.root);
    let mut merged = HashMap::new();
    let (mut settings, settings_merged) = (HashMap::new(), HashMap::new());
    if let Some(old_z) = &mut old_z {
        job.detail("Merging what you and the pack both changed");
        let s = settle(
            &mut files,
            |c, rel| match c {
                Copy::Base => old_z.read(rel),
                Copy::Theirs => new_z.read(rel),
                Copy::Yours => fs::read(inst.root.join(rel)).ok(),
            },
            |rel| shared.contains(rel),
        );
        merged = s.merged;
        quiet.extend(s.quiet);
        stayed.extend(s.stayed);
        // Edited files the pack dropped.
        for f in files.iter().filter(|f| f.action == FileAction::KeepDropped && !quest_file(&f.rel)) {
            if let (Ok(yours), Some(base)) = (fs::read(inst.root.join(&f.rel)), old_z.read(&f.rel))
                && really_edited(&f.rel, &yours, &base)
            {
                stayed.push(Stayed { rel: f.rel.clone(), why: Why::Dropped, settings: Vec::new() });
            }
        }
    } else {
        // No installed version to compare with (a reinstall): which settings
        // differ, for the list to choose from.
        for f in files.iter().filter(|f| f.action == FileAction::Conflict && crate::configedit::Format::of(&f.rel).is_some()) {
            let Some(theirs) = new_z.read(&f.rel).and_then(|b| String::from_utf8(b).ok()) else { continue };
            let Ok(yours) = fs::read_to_string(inst.root.join(&f.rel)) else { continue };
            if let Some((d, _)) = setting_diffs(&f.rel, None, &yours, &theirs, shared.contains(&f.rel)) {
                settings.insert(f.rel.clone(), d);
            }
        }
    }
    stayed.extend(your_edits.iter().filter(|r| script(r)).map(|r| Stayed { rel: r.clone(), why: Why::Script, settings: Vec::new() }));
    let (off, off_old) = off_mods(inst, &mods, &mut files);
    removed.extend(removed_files(inst, &mut files, old.as_ref()));
    removed.sort_by_key(|m| m.name.to_lowercase());
    let still_off = still_off(inst, &mods, &off);
    job.detail("Checking what your mods need");
    let yours: Vec<&crate::instances::Addon> = inst.addons.iter().filter(|a| !a.from_pack).collect();
    let dropped: Vec<(String, String, u64, String)> = mods
        .iter()
        .filter(|m| m.action == ModAction::Remove)
        .map(|m| (m.from.clone(), m.name.clone(), m.project, m.icon.clone()))
        .collect();
    let needed = needed_by_yours(&inst.root.join("mods"), &dropped, |jar| {
        yours
            .iter()
            .find(|a| a.file_name.eq_ignore_ascii_case(jar))
            .map(|a| (a.name.clone(), a.project_id, a.icon.clone()))
            // A jar Hopper has no record of is yours too.
            .or_else(|| (!inst.addons.iter().any(|a| a.file_name.eq_ignore_ascii_case(jar))).then(|| (String::new(), 0, String::new())))
    });
    let mut your_mods: Vec<ModChange> = yours
        .iter()
        .map(|a| ModChange {
            name: if a.name.is_empty() { a.file_name.clone() } else { a.name.clone() },
            from: a.file_name.clone(),
            project: a.project_id,
            icon: a.icon.clone(),
            folder: a.folder().to_string(),
            ..Default::default()
        })
        .collect();
    // Mods and packs the player dropped in by hand: Hopper has no record of
    // them, but they're theirs and the update leaves them.
    let strays = hand_added(
        &inst.root,
        &inst.addons,
        &mods,
        new.keys().chain(old.iter().flat_map(|o| o.keys())).map(String::as_str),
    );
    your_mods.extend(strays.iter().map(|s| ModChange {
        name: s.name.clone(),
        from: s.name.clone(),
        folder: s.folder.to_string(),
        ..Default::default()
    }));
    let mut skip_rels: HashSet<String> = new.keys().cloned().collect();
    if let Some(o) = &old {
        skip_rels.extend(o.keys().cloned());
    }
    skip_rels.extend(inst.addons.iter().map(|a| format!("{}/{}", a.folder(), a.file_name)));
    let stray_jars: Vec<&str> = strays.iter().filter(|s| s.folder == "mods").map(|s| s.name.as_str()).collect();
    let your_ids = mod_ids(
        &inst.root.join("mods"),
        yours.iter().filter(|a| a.folder() == "mods").map(|a| a.file_name.as_str()).chain(stray_jars.iter().copied()),
    );
    // A pack listed in "Your mods" isn't listed again (file by file) in
    // "Your files".
    let mut listed = your_files(&inst.root, new.keys().map(String::as_str), &skip_rels);
    listed.retain(|rel| !strays.iter().any(|s| s.holds(rel)));
    let (your_files, mod_made) = split_made(listed, &your_ids);
    if old.is_some() {
        stayed.extend(your_files.iter().filter(|r| script(r)).map(|r| Stayed { rel: r.clone(), why: Why::Script, settings: Vec::new() }));
    }
    stayed.sort_by(|a, b| a.rel.cmp(&b.rel));
    let listed = files.iter().filter(|f| f.action == FileAction::Conflict).map(|f| f.rel.as_str()).chain(stayed.iter().map(|s| s.rel.as_str()));
    let owners = crate::configowner::file_owners(inst, listed.collect::<std::collections::BTreeSet<_>>().into_iter());
    let seen = Seen::of(inst, new.keys().chain(old.iter().flat_map(|o| o.keys())));
    Ok(UpdatePlan {
        file: file.clone(),
        mods,
        files,
        off,
        off_old,
        removed,
        updated,
        still_off,
        kept_mods: inst.addons.iter().filter(|a| !a.from_pack).count() + strays.len(),
        base_known: old.is_some(),
        compared: old.is_some(),
        needed,
        your_mods,
        your_files,
        mod_made,
        new_zip,
        prefixes,
        same,
        merged,
        settings,
        settings_merged,
        quiet,
        your_edits,
        owners,
        stayed,
        leave,
        seen,
    })
}

/// Mods in `dropped` (file, name, project, icon) that one of your mods
/// needs: with them gone, a mod `yours` claims (giving its name, project
/// and icon) would miss a required mod it doesn't miss now.
pub fn needed_by_yours(
    mods_dir: &Path,
    dropped: &[(String, String, u64, String)],
    yours: impl Fn(&str) -> Option<(String, u64, String)>,
) -> Vec<Needed> {
    let present: Vec<&(String, String, u64, String)> =
        dropped.iter().filter(|d| mods_dir.join(&d.0).is_file()).collect();
    if present.is_empty() {
        return Vec::new();
    }
    let without: Vec<String> = present.iter().map(|d| d.0.clone()).collect();
    let ids: Vec<Vec<String>> = present
        .iter()
        .map(|d| {
            let p = mods_dir.join(&d.0);
            let mut v = crate::deps::own_ids(&p).0;
            v.extend(crate::deps::provides(&p));
            v
        })
        .collect();
    // Almost always none of yours asks for one: told from your jars alone.
    // Opening every jar of a big pack for the first time takes most of a
    // minute.
    if !crate::deps::any_asks_for(mods_dir, |jar| yours(jar).is_some(), &ids.concat()) {
        return Vec::new();
    }
    let before: HashSet<(String, String)> = crate::deps::missing(mods_dir)
        .into_iter()
        .map(|m| (m.file_name, m.needs))
        .collect();
    let mut out: Vec<Needed> = Vec::new();
    for m in crate::deps::missing_without(mods_dir, &without) {
        if before.contains(&(m.file_name.clone(), m.needs.clone())) {
            continue;
        }
        let Some((by, by_project, by_icon)) = yours(&m.file_name) else { continue };
        let Some(i) = ids.iter().position(|v| v.iter().any(|id| *id == m.needs)) else { continue };
        let d = present[i];
        let by = if by.is_empty() { m.mod_name.clone() } else { by };
        if out.iter().any(|n| n.file == d.0 && n.by == by) {
            continue;
        }
        out.push(Needed {
            file: d.0.clone(),
            name: d.1.clone(),
            project: d.2,
            icon: d.3.clone(),
            by,
            by_project,
            by_icon,
        });
    }
    out
}

/// Files under `root` in the top folders the pack writes to (from
/// `pack_rels`) that aren't in `skip`: your own, which an update leaves.
/// Worlds, logs, backups and mods/ aren't listed.
pub fn your_files<'a>(root: &Path, pack_rels: impl Iterator<Item = &'a str>, skip: &HashSet<String>) -> Vec<String> {
    let tops: HashSet<String> = pack_rels
        .filter_map(|r| r.split_once('/').map(|(t, _)| t.to_string()))
        .filter(|t| {
            let l = t.to_ascii_lowercase();
            !NOT_LISTED.contains(&l.as_str()) && !l.starts_with("world")
        })
        .collect();
    let skip_low: HashSet<String> = skip.iter().map(|s| s.to_ascii_lowercase()).collect();
    let mut out = Vec::new();
    let mut stack: Vec<PathBuf> = tops.iter().map(|t| root.join(t)).collect();
    while let Some(dir) = stack.pop() {
        let Ok(rd) = fs::read_dir(&dir) else { continue };
        for e in rd.flatten() {
            let p = e.path();
            let Ok(ft) = e.file_type() else { continue };
            if ft.is_dir() {
                stack.push(p);
                continue;
            }
            if !ft.is_file() {
                continue;
            }
            let Ok(rel) = p.strip_prefix(root) else { continue };
            let rel = rel.to_string_lossy().replace('\\', "/");
            let low = rel.to_ascii_lowercase();
            let base = low.strip_suffix(".disabled").unwrap_or(&low);
            if skip_low.contains(&low) || skip_low.contains(base) {
                continue;
            }
            out.push(rel);
            if out.len() >= 20_000 {
                stack.clear();
                break;
            }
        }
    }
    out.sort();
    out
}

/// A jar's file name the way mods are matched: lower case, without
/// ".disabled".
fn jar_key(name: &str) -> String {
    let low = name.to_ascii_lowercase();
    low.strip_suffix(".disabled").unwrap_or(&low).to_string()
}

/// The folders a player drops mods and packs into by hand.
const ADDON_FOLDERS: [&str; 3] = ["mods", "resourcepacks", "shaderpacks"];

/// A mod or pack the player put in by hand (Hopper has no record of it
/// and the pack doesn't ship it).
#[derive(Clone, Debug, PartialEq)]
pub struct Stray {
    /// "mods", "resourcepacks" or "shaderpacks".
    pub folder: &'static str,
    /// Its file (or folder) name.
    pub name: String,
    /// An unzipped pack: a folder, not a file.
    pub dir: bool,
}

impl Stray {
    /// `rel` is this one, or a file inside it when it's a folder.
    fn holds(&self, rel: &str) -> bool {
        let low = rel.to_ascii_lowercase();
        let me = format!("{}/{}", self.folder, self.name.to_ascii_lowercase());
        if self.dir {
            low.starts_with(&format!("{me}/"))
        } else {
            low == me || low.strip_suffix(".disabled") == Some(me.as_str())
        }
    }
}

/// The mods (jars in mods/) and packs (zips or folders in resourcepacks/
/// and shaderpacks/) under `root` that the player put there by hand: not
/// in `addons`, not one of the update's `mods`, and not a file the pack
/// ships in its folders (`pack_rels`). Turned-off ones count too. Sorted
/// by folder, then name.
pub fn hand_added<'a>(
    root: &Path,
    addons: &[crate::instances::Addon],
    mods: &[ModChange],
    pack_rels: impl Iterator<Item = &'a str>,
) -> Vec<Stray> {
    // "folder/name" keys ([`jar_key`] names). The update's mod list has
    // file names only, so those are known in every folder.
    let mut known: HashSet<String> = addons.iter().map(|a| format!("{}/{}", a.folder(), jar_key(&a.file_name))).collect();
    for m in mods {
        for n in [&m.from, &m.to].into_iter().filter(|n| !n.is_empty()) {
            known.extend(ADDON_FOLDERS.iter().map(|f| format!("{f}/{}", jar_key(n))));
        }
    }
    for rel in pack_rels {
        let Some((top, rest)) = rel.split_once('/') else { continue };
        let top = top.to_ascii_lowercase();
        if ADDON_FOLDERS.contains(&top.as_str()) {
            // A pack the pack ships unzipped: its folder.
            let first = rest.split('/').next().unwrap_or(rest);
            known.insert(format!("{top}/{}", jar_key(first)));
        }
    }
    let mut out = Vec::new();
    for folder in ADDON_FOLDERS {
        let mut found: Vec<Stray> = fs::read_dir(root.join(folder))
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| {
                let t = e.file_type().ok()?;
                let name = e.file_name().into_string().ok()?;
                let key = jar_key(&name);
                let dir = t.is_dir();
                let kind_ok = match folder {
                    "mods" => t.is_file() && key.ends_with(".jar"),
                    // Iris keeps a shader's settings next to it
                    // ("x.zip.txt"): only the packs themselves count.
                    _ => (t.is_file() && key.ends_with(".zip")) || (dir && !name.starts_with('.')),
                };
                (kind_ok && !known.contains(&format!("{folder}/{key}"))).then_some(Stray { folder, name, dir })
            })
            .collect();
        found.sort_by_key(|s| s.name.to_lowercase());
        out.extend(found);
    }
    out
}

/// "2 mods, 1 resource pack and 1 shader": what `list` (from
/// [`UpdatePlan::your_mods`]) holds, by kind.
pub fn added_kinds(list: &[ModChange]) -> String {
    let n = |f: &str| list.iter().filter(|m| m.folder == f || (f == "mods" && m.folder.is_empty())).count();
    let parts: Vec<String> = [("mods", "mod"), ("resourcepacks", "resource pack"), ("shaderpacks", "shader")]
        .into_iter()
        .filter_map(|(f, one)| Some(n(f)).filter(|c| *c > 0).map(|c| crate::words::count(c, one)))
        .collect();
    match parts.as_slice() {
        [] => String::new(),
        [one] => one.clone(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    }
}

/// "the mod", "the shader", "the 3 mods", "2 mods and 1 shader": what you
/// added, for "Stays: … you added".
pub fn added_phrase(list: &[ModChange]) -> String {
    match list {
        [] => String::new(),
        [one] => format!(
            "the {}",
            match one.folder.as_str() {
                "resourcepacks" => "resource pack",
                "shaderpacks" => "shader",
                _ => "mod",
            }
        ),
        // "the 1 mod, 1 shader" reads oddly: "the" only for one kind.
        _ if list.iter().map(|m| if m.folder.is_empty() { "mods" } else { m.folder.as_str() }).collect::<HashSet<_>>().len() > 1 => added_kinds(list),
        _ => format!("the {}", added_kinds(list)),
    }
}

/// `list` holds a resource pack or shader, not only mods.
pub fn added_packs(list: &[ModChange]) -> bool {
    list.iter().any(|m| !m.folder.is_empty() && m.folder != "mods")
}

/// Folders where mods write their own settings files.
const SETTINGS_DIRS: [&str; 2] = ["config", "defaultconfigs"];

/// Folders in config/ that hold data and resource packs every world loads
/// (Paxi, Open Loader), not settings.
const CONFIG_PACK_DIRS: [&str; 3] = ["config/paxi/datapacks/", "config/paxi/resourcepacks/", "config/openloader/"];

/// The mod ids of the jars `files` in `mods_dir` (lower case, with their
/// display names), for telling their settings files apart.
pub fn mod_ids<'a>(mods_dir: &Path, files: impl Iterator<Item = &'a str>) -> Vec<String> {
    let mut out = Vec::new();
    for f in files {
        let (ids, name) = crate::deps::own_ids(&mods_dir.join(f));
        out.extend(ids);
        if !name.is_empty() {
            out.push(name);
        }
    }
    out.iter()
        .map(|s| norm_id(s))
        .filter(|s| s.len() >= 3)
        .collect::<HashSet<_>>()
        .into_iter()
        .collect()
}

/// Lower case, letters and digits only ("Ars_Conflux" and "ars-conflux"
/// match).
fn norm_id(s: &str) -> String {
    s.chars().filter(|c| c.is_ascii_alphanumeric()).map(|c| c.to_ascii_lowercase()).collect()
}

/// Splits [`your_files`] into the ones that are yours (scripts, packs, and
/// settings of your own mods, by `your_ids` from [`mod_ids`]) and a count
/// of settings files the pack's mods wrote.
pub fn split_made(files: Vec<String>, your_ids: &[String]) -> (Vec<String>, usize) {
    let mut made = 0;
    let yours = files
        .into_iter()
        .filter(|rel| {
            // Data and resource packs a loader mod reads from config/ are
            // ones you put there, not settings a mod wrote.
            let low = rel.to_ascii_lowercase();
            if CONFIG_PACK_DIRS.iter().any(|d| low.starts_with(d)) {
                return true;
            }
            let Some((top, rest)) = rel.split_once('/') else { return true };
            if !SETTINGS_DIRS.iter().any(|d| top.eq_ignore_ascii_case(d)) {
                return true;
            }
            // Its first folder, or its file name: "goety/x.toml",
            // "ars_conflux-common.toml".
            let head = norm_id(rest.split('/').next().unwrap_or(rest));
            let mine = your_ids.iter().any(|id| head.starts_with(id.as_str()));
            if !mine {
                made += 1;
            }
            mine
        })
        .collect();
    (yours, made)
}

/// A pack file Hopper treats as a mod or pack you can turn off: directly in
/// mods/ (a jar), resourcepacks/ or shaderpacks/ (a zip).
fn switchable(rel: &str) -> bool {
    let l = rel.to_ascii_lowercase();
    match l.split_once('/') {
        Some(("mods", n)) => !n.contains('/') && n.ends_with(".jar"),
        Some(("resourcepacks" | "shaderpacks", n)) => !n.contains('/') && n.ends_with(".zip"),
        _ => false,
    }
}

/// Your turned-off copy of pack file `rel`: `rel.disabled`, or another
/// version of the same mod (same name without the version) that is off
/// while no copy of it is on.
fn disabled_twin(root: &Path, rel: &str) -> Option<String> {
    if root.join(format!("{rel}.disabled")).is_file() {
        return Some(format!("{rel}.disabled"));
    }
    let (dir, name) = rel.rsplit_once('/')?;
    let stem = crate::serverpack::jar_stem(name);
    if stem.is_empty() {
        return None;
    }
    let mut off = None;
    for e in fs::read_dir(root.join(dir)).ok()?.flatten() {
        let n = e.file_name().to_string_lossy().into_owned();
        match n.strip_suffix(".disabled") {
            Some(base) if crate::serverpack::jar_stem(base) == stem => off = Some(format!("{dir}/{n}")),
            None if crate::serverpack::jar_stem(&n) == stem => return None,
            _ => {}
        }
    }
    off
}

/// The mods you turned off that this update changes: pack-listed mods it
/// updates, and pack-shipped jars that would otherwise arrive turned on.
/// Those jars leave `files`: the off list handles them.
/// Pack mods you turned off that the update leaves alone (neither in
/// `off`, which it changes, nor dropped).
fn still_off(inst: &Instance, mods: &[ModChange], off: &[OffMod]) -> Vec<OffMod> {
    let mut out: Vec<OffMod> = inst
        .addons
        .iter()
        .filter(|a| a.from_pack && !a.enabled && a.project_id != 0)
        .filter(|a| !off.iter().any(|m| m.project == a.project_id))
        .filter(|a| !mods.iter().any(|m| m.action == ModAction::Remove && (m.project == a.project_id || m.from.eq_ignore_ascii_case(&a.file_name))))
        .map(|a| OffMod {
            name: if a.name.is_empty() { a.file_name.clone() } else { a.name.clone() },
            from: a.file_name.clone(),
            to: a.file_name.clone(),
            key: format!("p:{}", a.project_id),
            project: a.project_id,
            icon: a.icon.clone(),
            ..Default::default()
        })
        .collect();
    out.sort_by_key(|m| m.name.to_lowercase());
    out
}

fn off_mods(
    inst: &Instance,
    mods: &[ModChange],
    files: &mut Vec<FileChange>,
) -> (Vec<OffMod>, HashMap<String, String>) {
    let mut off = Vec::new();
    let mut old = HashMap::new();
    for m in mods.iter().filter(|m| m.action == ModAction::Update) {
        if let Some(a) = inst
            .addons
            .iter()
            .find(|a| a.file_name == m.from && !a.enabled && a.project_id != 0)
        {
            off.push(OffMod {
                name: m.name.clone(),
                from: m.from.clone(),
                to: m.to.clone(),
                key: format!("p:{}", a.project_id),
                project: a.project_id,
                icon: a.icon.clone(),
                ..Default::default()
            });
        }
    }
    files.retain(|f| {
        if f.action != FileAction::Add || !switchable(&f.rel) {
            return true;
        }
        let Some(twin) = disabled_twin(&inst.root, &f.rel) else {
            return true;
        };
        let name = f.rel.rsplit('/').next().unwrap_or(&f.rel).to_string();
        off.push(OffMod {
            name: crate::serverpack::jar_stem(&name),
            from: twin.rsplit('/').next().unwrap_or(&twin).to_string(),
            to: name,
            key: format!("f:{}", f.rel),
            ..Default::default()
        });
        old.insert(f.rel.clone(), twin);
        false
    });
    off.sort_by_key(|m| m.name.to_lowercase());
    (off, old)
}

/// Pack-shipped jars you deleted (the installed version had them, you
/// don't): they'd come back, so they get their own list. Matched by path,
/// or by name without version in the same folder. They leave `files`.
fn removed_files(
    inst: &Instance,
    files: &mut Vec<FileChange>,
    old: Option<&HashMap<String, String>>,
) -> Vec<OffMod> {
    let Some(old) = old else { return Vec::new() };
    let mut out = Vec::new();
    files.retain(|f| {
        if f.action != FileAction::Add || !switchable(&f.rel) {
            return true;
        }
        let (dir, name) = f.rel.rsplit_once('/').unwrap_or(("", &f.rel));
        let stem = crate::serverpack::jar_stem(name);
        let had = old.keys().find(|o| {
            **o == f.rel
                || (switchable(o)
                    && o.rsplit_once('/').is_some_and(|(d, n)| d == dir && !stem.is_empty() && crate::serverpack::jar_stem(n) == stem))
        });
        // Gone from your folder (no copy on, none off).
        let gone = had.is_some_and(|h| {
            !inst.root.join(h).exists() && !inst.root.join(format!("{h}.disabled")).exists()
        });
        if !gone {
            return true;
        }
        out.push(OffMod {
            name: if stem.is_empty() { name.to_string() } else { stem },
            from: had.and_then(|h| h.rsplit('/').next()).unwrap_or(name).to_string(),
            to: name.to_string(),
            key: format!("rf:{}", f.rel),
            ..Default::default()
        });
        false
    });
    out
}

/// A Modrinth pack's mod changes against the instance, the pack mods you
/// removed (given the installed version's index) and those you updated
/// yourself, as [`sort_pack_files`] tells them. `lookup` names the files;
/// without its answer they go by file name.
pub(crate) fn mr_changes(
    inst: &Instance,
    new: &modpack::MrIndex,
    old: Option<&modpack::MrIndex>,
    no_downgrade: bool,
    lookup: &dyn Fn(&[String]) -> modpack::MrLookup,
) -> (Vec<ModChange>, Vec<OffMod>, Vec<OffMod>) {
    let (mods, mine) = mr_mod_changes(inst, new, old, no_downgrade, lookup);
    let removed = old.map(|o| mr_removed(inst, new, o, &mods)).unwrap_or_default();
    (mods, removed, mine)
}

/// Modrinth pack mods you removed: the new version lists them, the
/// installed version had the same project, and no copy of that project is
/// left in your folder, on or off. A new version of a mod comes with a new
/// file name, so a new name alone doesn't mean you removed it: the old
/// file still there means the pack just moved it on.
fn mr_removed(inst: &Instance, new: &modpack::MrIndex, old: &modpack::MrIndex, mods: &[ModChange]) -> Vec<OffMod> {
    let had: HashSet<&str> = old.files.iter().filter_map(|f| f.project()).collect();
    let adds: HashMap<&str, &ModChange> = mods.iter().filter(|m| m.action == ModAction::Add).map(|m| (m.to.as_str(), m)).collect();
    // Only files really on disk count: a list entry whose jar you deleted
    // outside Hopper is still removed.
    let on_disk: Vec<&crate::instances::Addon> =
        inst.addons.iter().filter(|a| inst.addon_path(a).exists()).collect();
    let still_have = |project: &str| {
        on_disk.iter().any(|a| a.mr_project == project)
            || old.files.iter().filter(|f| f.project() == Some(project)).any(|f| {
                let sha1 = f.hashes.get("sha1").map(|h| h.to_ascii_lowercase()).unwrap_or_default();
                inst.root.join(&f.path).exists()
                    || inst.root.join(format!("{}.disabled", f.path)).exists()
                    || (!sha1.is_empty() && on_disk.iter().any(|a| a.mr_sha1.eq_ignore_ascii_case(&sha1)))
            })
    };
    new.files
        .iter()
        .filter(|f| f.project().is_some_and(|p| had.contains(p) && !still_have(p)))
        .filter_map(|f| Some((f, adds.get(f.file_name())?)))
        .map(|(f, m)| OffMod {
            name: m.name.clone(),
            from: String::new(),
            to: f.file_name().to_string(),
            key: format!("rp:{}", f.path),
            project: m.project,
            icon: m.icon.clone(),
            ..Default::default()
        })
        .collect()
}

/// The pack's mod changes, and (with the installed version's files in
/// `had`, project → file) the pack mods you removed that it would add back
/// and those you updated yourself that it would replace.
fn cf_mod_changes(
    inst: &Instance,
    manifest: &crate::instances::PackManifest,
    had: Option<&HashMap<u64, u64>>,
    no_downgrade: bool,
) -> anyhow::Result<(Vec<ModChange>, Vec<OffMod>, Vec<OffMod>)> {
    let wanted: HashMap<u64, u64> = manifest
        .files
        .iter()
        .map(|f| (f.project_id, f.file_id))
        .collect();
    let mut out = Vec::new();
    for a in inst.addons.iter().filter(|a| a.from_pack) {
        if !wanted.contains_key(&a.project_id) {
            out.push(ModChange {
                name: a.name.clone(),
                from: a.file_name.clone(),
                to: String::new(),
                action: ModAction::Remove,
                project: a.project_id,
                icon: a.icon.clone(),
                ..Default::default()
            });
        }
    }
    let todo: Vec<u64> = wanted
        .iter()
        .filter(|(p, f)| {
            !inst
                .addons
                .iter()
                .any(|a| a.project_id == **p && a.file_id == **f)
        })
        .map(|(_, f)| *f)
        .collect();
    if todo.is_empty() {
        return Ok((out, Vec::new(), Vec::new()));
    }
    let files = cf::get_files(&todo)?;
    let projects: HashMap<u64, cf::Mod> =
        cf::get_mods(&files.iter().map(|f| f.mod_id).collect::<Vec<_>>())
            .unwrap_or_default()
            .into_iter()
            .map(|m| (m.id, m))
            .collect();
    let (more, removed, mine) = sort_pack_files(inst, files, &projects, had, no_downgrade);
    out.extend(more);
    out.sort_by_key(|m| (m.action as u8, m.name.to_lowercase()));
    Ok((out, removed, mine))
}

/// What each pack file that differs from yours is: a pack mod you removed
/// (it would come back), one you updated yourself (yours stays unless you
/// take the pack's), or a plain add or update. With no installed version
/// to compare (`had` is `None`, or it doesn't list the project) and
/// `no_downgrade`, a mod whose file is newer than the pack's counts as
/// yours: an update never silently puts an older file in its place.
fn sort_pack_files(
    inst: &Instance,
    files: Vec<cf::File>,
    projects: &HashMap<u64, cf::Mod>,
    had: Option<&HashMap<u64, u64>>,
    no_downgrade: bool,
) -> (Vec<ModChange>, Vec<OffMod>, Vec<OffMod>) {
    let (mut out, mut removed, mut mine) = (Vec::new(), Vec::new(), Vec::new());
    let names: HashMap<u64, String> = projects.iter().map(|(k, m)| (*k, m.name.clone())).collect();
    let logo = |id: u64| {
        projects
            .get(&id)
            .and_then(|m| m.icon())
            .map(str::to_string)
            .unwrap_or_default()
    };
    for f in files {
        let have = inst.addons.iter().find(|a| a.project_id == f.mod_id);
        if have.is_none() && had.is_some_and(|h| h.contains_key(&f.mod_id)) {
            removed.push(OffMod {
                name: names.get(&f.mod_id).cloned().unwrap_or_else(|| f.display_name.clone()),
                from: String::new(),
                to: f.file_name.clone(),
                key: format!("r:{}", f.mod_id),
                project: f.mod_id,
                icon: logo(f.mod_id),
                ..Default::default()
            });
            continue;
        }
        // You updated it yourself (it isn't the installed version's file),
        // and it's on: keep yours or take the pack's. Turned-off ones are
        // in the turned-off list.
        let yours = |a: &crate::instances::Addon| match had.and_then(|h| h.get(&f.mod_id)) {
            Some(old) => *old != a.file_id,
            None => no_downgrade && crate::file_age::Age::of_addon(a).newer_than(&f.age()),
        };
        if let Some(a) = have
            && a.enabled
            && yours(a)
        {
            mine.push(OffMod {
                name: names.get(&f.mod_id).cloned().unwrap_or_else(|| a.name.clone()),
                from: a.file_name.clone(),
                to: f.file_name.clone(),
                key: format!("u:{}", f.mod_id),
                project: f.mod_id,
                icon: if a.icon.is_empty() { logo(f.mod_id) } else { a.icon.clone() },
                pack_newer: f.age().newer_than(&crate::file_age::Age::of_addon(a)),
            });
            continue;
        }
        out.push(ModChange {
            project: f.mod_id,
            icon: have.map(|a| a.icon.clone()).filter(|i| !i.is_empty()).unwrap_or_else(|| logo(f.mod_id)),
            name: names
                .get(&f.mod_id)
                .cloned()
                .or_else(|| have.map(|a| a.name.clone()))
                .unwrap_or_else(|| f.display_name.clone()),
            from: have.map(|a| a.file_name.clone()).unwrap_or_default(),
            to: f.file_name.clone(),
            action: if have.is_some() {
                ModAction::Update
            } else {
                ModAction::Add
            },
            ..Default::default()
        });
    }
    mine.sort_by_key(|m| m.name.to_lowercase());
    (out, removed, mine)
}

fn mr_mod_changes(
    inst: &Instance,
    index: &modpack::MrIndex,
    old: Option<&modpack::MrIndex>,
    no_downgrade: bool,
    lookup: &dyn Fn(&[String]) -> modpack::MrLookup,
) -> (Vec<ModChange>, Vec<OffMod>) {
    use crate::instances::Addon;
    use crate::modrinth::num_id;
    let files: Vec<&modpack::MrIndexFile> = index
        .files
        .iter()
        .filter(|f| {
            f.env
                .as_ref()
                .and_then(|e| e.get("client"))
                .is_none_or(|c| c != "unsupported")
        })
        .collect();
    let keep: HashSet<String> = files.iter().map(|f| f.file_name().to_lowercase()).collect();
    let leaving = |a: &Addon| a.from_pack && !keep.contains(&a.file_name.to_lowercase());
    let here: HashSet<String> = inst.addons.iter().map(|a| a.mr_sha1.to_ascii_lowercase()).filter(|h| !h.is_empty()).collect();
    // A file can keep its name from version to version: its contents tell.
    let on_disk = |f: &modpack::MrIndexFile| match (fs::read(inst.root.join(&f.path)), f.sha1()) {
        (Ok(b), h) => h.is_empty() || crate::modrinth::sha1(&b) == h,
        (Err(_), _) => false,
    };
    let changed: Vec<&modpack::MrIndexFile> = files.into_iter().filter(|f| !here.contains(&f.sha1()) && !on_disk(f)).collect();
    if changed.is_empty() && !inst.addons.iter().any(leaving) {
        return (Vec::new(), Vec::new());
    }
    let hashes: Vec<String> = changed.iter().map(|f| f.sha1()).filter(|h| !h.is_empty()).collect();
    let (versions, projects) = if hashes.is_empty() { Default::default() } else { lookup(&hashes) };
    let had: HashMap<&str, String> = old.iter().flat_map(|o| &o.files).filter_map(|f| Some((f.project()?, f.sha1()))).collect();

    let (mut out, mut mine) = (Vec::new(), Vec::new());
    let mut moved: HashSet<&str> = HashSet::new();
    for f in changed {
        let version = versions.get(&f.sha1());
        let project = f.project().or_else(|| version.map(|v| v.project_id.as_str()));
        let id = project.map(num_id).unwrap_or_default();
        // Its other version: the same project, else (a file Modrinth didn't
        // know) the same name without the version, as the install pairs them.
        let stem = crate::serverpack::jar_stem(f.file_name());
        let folder = f.path.split('/').next().unwrap_or_default();
        let have = inst.addons.iter().find(|a| id != 0 && a.project_id == id).or_else(|| {
            inst.addons.iter().find(|a| {
                (a.project_id == 0 || id == 0)
                    && a.folder() == folder
                    && (a.file_name.eq_ignore_ascii_case(f.file_name())
                        || (leaving(a) && !stem.is_empty() && crate::serverpack::jar_stem(&a.file_name) == stem))
            })
        });
        let known = project.and_then(|p| projects.iter().find(|k| k.id == p)).map(|p| crate::modrinth::project_to_mod(p, ""));
        let name = known
            .as_ref()
            .map(|m| m.name.clone())
            .or_else(|| have.map(|a| a.name.clone()))
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| f.file_name().to_string());
        let icon = have
            .map(|a| a.icon.clone())
            .filter(|i| !i.is_empty())
            .or_else(|| known.as_ref().and_then(|m| m.icon()).map(str::to_string))
            .unwrap_or_default();
        let from = have.map(|a| a.file_name.clone()).unwrap_or_default();
        let to = f.file_name().to_string();
        if let Some(a) = have {
            moved.insert(a.file_name.as_str());
            let age = version.map(|v| crate::modrinth::version_to_file(v).age()).unwrap_or_default();
            let own = crate::file_age::Age::of_addon(a);
            // Not the installed version's file: you updated it yourself.
            let yours = match project.and_then(|p| had.get(p)).filter(|h| !h.is_empty()) {
                Some(h) => !a.mr_sha1.is_empty() && !a.mr_sha1.eq_ignore_ascii_case(h),
                None => no_downgrade && version.is_some() && own.newer_than(&age),
            };
            if yours && a.enabled && a.project_id == id && id != 0 {
                mine.push(OffMod { name, from, to, key: format!("u:{id}"), project: id, icon, pack_newer: version.is_some() && age.newer_than(&own) });
                continue;
            }
        }
        let action = if have.is_some() { ModAction::Update } else { ModAction::Add };
        out.push(ModChange { name, from, to, action, project: id, icon, ..Default::default() });
    }
    out.extend(inst.addons.iter().filter(|a| leaving(a) && !moved.contains(a.file_name.as_str())).map(|a| ModChange {
        name: a.name.clone(),
        from: a.file_name.clone(),
        to: String::new(),
        action: ModAction::Remove,
        project: a.project_id,
        icon: a.icon.clone(),
        ..Default::default()
    }));
    out.sort_by_key(|m| (m.action as u8, m.name.to_lowercase()));
    mine.sort_by_key(|m| m.name.to_lowercase());
    (out, mine)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn h(s: &str) -> String {
        sha1_of(s.as_bytes())
    }

    fn plan_of(files: &[(&str, FileAction)]) -> UpdatePlan {
        let mut p = UpdatePlan::sample(0, 0);
        p.mods.clear();
        p.base_known = true;
        p.compared = true;
        p.files = files.iter().map(|(rel, action)| FileChange { rel: rel.to_string(), action: *action }).collect();
        p
    }

    const TAGS: &str = "kubejs/server_scripts/mods/Oritech/tags.js";
    const RELIQ: &str = "config/reliquary-common.toml";
    const JEI: &str = "config/jei/jei-client.ini";

    fn result(rel: &str, bytes: &[u8]) -> crate::packpicks::Picked {
        crate::packpicks::Picked { rel: rel.into(), bytes: Some(bytes.to_vec()), pack: Vec::new() }
    }

    #[test]
    fn list_values_mark_what_only_one_side_has() {
        let (y, p) = list_sides(r#"["a", "b"]"#, r#"["b", "c", "d"]"#).unwrap();
        assert_eq!(y, [("a".to_string(), true), ("b".to_string(), false)]);
        assert_eq!(p, [("b".to_string(), false), ("c".to_string(), true), ("d".to_string(), true)]);
        assert!(list_sides("6", "4").is_none() && list_sides("[]", "x").is_none());
    }

    #[test]
    fn line_diff_keeps_three_lines_around_each_change() {
        let yours = (1..=20).map(|n| if n == 10 { "mine\n".to_string() } else { format!("{n}\n") }).collect::<String>();
        let pack = yours.replace("mine", "pack");
        let d = diff_lines(&yours, &pack);
        let s = |n: &str| DiffLine::Same(n.into());
        assert_eq!(
            d,
            [DiffLine::Gap(6), s("7"), s("8"), s("9"), DiffLine::Yours("mine".into()), DiffLine::Pack("pack".into()), s("11"), s("12"), s("13"), DiffLine::Gap(7)]
        );
        assert!(diff_lines("same\n", "same\n").is_empty());
    }

    /// After an update: settings flip one by one or all at once, both ways,
    /// and so does a whole file; Undo update still puts back exactly what
    /// was there before it.
    #[test]
    fn choices_after_an_update_go_both_ways_and_undo_stays_exact() {
        use std::io::Write;
        let root = std::env::temp_dir().join(format!("hopper-packdiff-both-ways-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        const CFG: &str = "config/x.toml";
        const JS: &str = "kubejs/server_scripts/clash.js";
        let before = "reach = 20\nmode = \"SAFE\"\nlist = [\"a\", \"b\"]\n";
        let merged = "reach = 20\nmode = \"SAFE\"\nlist = [\"a\", \"b\"]\nnewKey = 1\n";
        let pack = "reach = 8\nmode = \"FAST\"\nlist = [\"b\", \"c\"]\nnewKey = 1\n";
        let w = |rel: &str, t: &str| {
            fs::create_dir_all(root.join(rel).parent().unwrap()).unwrap();
            fs::write(root.join(rel), t).unwrap();
        };
        // The update set your settings file aside and wrote the pack's with
        // your values in; the script both changed stayed yours. It took a
        // few seconds: a later folder holds a mod it updated.
        w(&format!("{}/1000/pack-update/{CFG}", crate::sync::BACKUP_DIR), before);
        w(&format!("{}/1003/pack-update/config/other.toml", crate::sync::BACKUP_DIR), "old");
        // Packs keep defaults under the same names elsewhere: History must
        // not mix those up with the files you pick for (live check: Undo
        // put the old default over your file and left the new default).
        const DEF: &str = "config/modpack_defaults/config/x.toml";
        w(&format!("{}/1003/pack-update/{DEF}", crate::sync::BACKUP_DIR), "default before\n");
        w(DEF, "default now\n");
        w(CFG, merged);
        w(JS, "mine\n");
        crate::backups::mark_pack(&root, 1000, &crate::backups::PackMark::new("Pack".into(), "2".into()));
        let zip = root.join("pack.zip");
        let mut z = zip::ZipWriter::new(fs::File::create(&zip).unwrap());
        for (rel, t) in [(CFG, pack), (JS, "pack\n")] {
            z.start_file::<_, ()>(format!("overrides/{rel}"), Default::default()).unwrap();
            z.write_all(t.as_bytes()).unwrap();
        }
        z.finish().unwrap();
        let mut p = plan_of(&[]);
        (p.new_zip, p.prefixes) = (zip, vec!["overrides".into()]);
        let (settings, _) = setting_diffs(CFG, None, merged, pack, false).unwrap();
        assert_eq!(settings.len(), 3);
        let all = Stayed { rel: CFG.into(), why: Why::Settings, settings: settings.clone() };
        let one = |key: &str| Stayed { settings: settings.iter().filter(|d| d.key == key).cloned().collect(), ..all.clone() };
        let read = || fs::read_to_string(root.join(CFG)).unwrap();

        p.use_packs(&root, 1000, &one("reach")).unwrap();
        assert_eq!(read(), merged.replace("reach = 20", "reach = 8"));
        p.use_packs(&root, 1000, &one("list")).unwrap();
        p.use_yours(&root, 1000, &one("reach")).unwrap();
        assert_eq!(read(), merged.replace(r#"["a", "b"]"#, r#"["b", "c"]"#));
        p.use_yours(&root, 1000, &one("list")).unwrap();
        assert_eq!(read(), merged);
        p.use_packs(&root, 1000, &all).unwrap();
        assert_eq!(read(), pack);
        p.use_yours(&root, 1000, &all).unwrap();
        assert_eq!(read(), merged);

        let file = Stayed { rel: JS.into(), why: Why::File, settings: Vec::new() };
        p.use_packs(&root, 1000, &file).unwrap();
        assert_eq!(fs::read_to_string(root.join(JS)).unwrap(), "pack\n");
        let lines = p.compare(&root, 1000, &file).unwrap().unwrap();
        assert_eq!(lines, [DiffLine::Yours("mine".into()), DiffLine::Pack("pack".into())], "yours from History");
        let merged_now = p.compare(&root, 1000, &Stayed { why: Why::Merged, ..file.clone() }).unwrap().unwrap();
        assert!(!merged_now.iter().any(|l| matches!(l, DiffLine::Yours(_) | DiffLine::Pack(_))), "a merged file is shown as it is now: {merged_now:?}");
        p.use_yours(&root, 1000, &file).unwrap();
        assert_eq!(fs::read_to_string(root.join(JS)).unwrap(), "mine\n");
        p.use_packs(&root, 1000, &file).unwrap();
        p.use_packs(&root, 1000, &one("mode")).unwrap();

        // Undo update, as the app does it.
        let mut inst = crate::instances::Instance { root: root.clone(), ..Default::default() };
        let sets = crate::backups::history(&root);
        let files: Vec<_> = sets.iter().filter(|s| s.when >= 1000 && s.pack.is_some()).flat_map(|s| s.files.clone()).filter(|f| f.change.undoable()).collect();
        assert_eq!(files.iter().filter(|f| f.restore_to == CFG).count(), 1, "one copy of the settings file: the one from before the update");
        for f in &files {
            crate::undo::undo(&mut inst, f).unwrap();
        }
        assert_eq!(read(), before);
        assert_eq!(fs::read_to_string(root.join(DEF)).unwrap(), "default before\n");
        assert_eq!(fs::read_to_string(root.join(JS)).unwrap(), "mine\n");
        let _ = fs::remove_dir_all(&root);
    }

    /// ATM10 8.5 to 8.8: 8 of the 10 mods on a version of the player's own
    /// were updated (the pack's was newer still), yet counted as staying.
    #[test]
    fn a_mod_you_moved_changes_when_the_packs_is_newer_still() {
        let mut p = plan_of(&[]);
        let m = |name: &str, action| ModChange { name: name.into(), action, ..Default::default() };
        p.mods = vec![m("New", ModAction::Add), m("Pack", ModAction::Update), m("Dropped", ModAction::Remove)];
        let own = |name: &str, pack_newer| OffMod { name: name.into(), pack_newer, ..Default::default() };
        p.updated = vec![own("Older", true), own("Ahead", false)];
        assert_eq!(p.yours().versions, 1);
        let names = |wipe| p.mods_changing(wipe).into_iter().map(|m| m.name).collect::<Vec<_>>();
        assert_eq!(names(false), ["New", "Pack", "Older", "Dropped"]);
        assert_eq!(names(true), ["New", "Pack", "Older", "Ahead", "Dropped"]);
    }

    /// Live check 2026-12-18: A's quick update took the pack's copy of files
    /// only a mod had rewritten, while B's compared one kept them as B's own
    /// ("the pack didn't change it"), and A's edit of a file the pack didn't
    /// change never reached B. The results settle both.
    #[test]
    fn files_only_one_pc_changed_end_the_same_too() {
        let root = std::env::temp_dir().join(format!("hopper-packdiff-kept-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("config")).unwrap();
        fs::write(root.join("config/edited.toml"), b"x = 5\n").unwrap();
        let mut a = plan_of(&[("config/edited.toml", FileAction::KeepYours)]);
        a.base_known = false;
        let picks = a.picks(&root, &a.keep_decisions(true));
        assert!(picks.files.contains_key("config/edited.toml"));
        let b = plan_of(&[("config/rewritten.toml", FileAction::KeepYours), (JEI, FileAction::KeepYours), ("kubejs/old.js", FileAction::Remove)]);
        let mut o = b.keep_decisions(true);
        b.follow_picks(&std::env::temp_dir().join("hopper-packdiff-follow-none"), &mut o, &picks);
        assert!(!o.skip.contains("config/rewritten.toml") && o.backup.iter().any(|r| r == "config/rewritten.toml"));
        assert!(o.skip.contains(JEI), "their own layout");
        assert!(o.write.iter().any(|(r, t)| r == "config/edited.toml" && t == b"x = 5\n"));
        assert!(picks.dropped_stay && o.remove.is_empty(), "A's quick update left it, so B does too");
        let _ = fs::remove_dir_all(&root);
    }

    /// A file open in another program can't be read, which isn't the same as
    /// missing: taken for new, the pack's copy went over the edit in it.
    #[test]
    fn a_file_that_cant_be_read_asks_and_is_never_new() {
        let dir = std::env::temp_dir().join(format!("hopper-unreadable-{}", std::process::id()));
        fs::create_dir_all(dir.join("config")).unwrap();
        for f in ["config/locked.toml", "config/dropped.toml"] {
            fs::write(dir.join(f), "mine").unwrap();
        }
        let side = |rels: &[&str]| rels.iter().map(|r| (r.to_string(), "h".to_string())).collect::<HashMap<_, _>>();
        let old = side(&["config/locked.toml", "config/dropped.toml", "config/gone.toml"]);
        let new = side(&["config/locked.toml", "config/new.toml"]);
        for old in [Some(&old), None] {
            let (files, _) = plan_files_by(old, &new, &dir, |_| None);
            let get = |rel: &str| files.iter().find(|f| f.rel == rel).map(|f| f.action);
            assert_eq!(get("config/locked.toml"), Some(FileAction::Conflict));
            assert_eq!(get("config/new.toml"), Some(FileAction::Add));
            assert_eq!(get("config/dropped.toml"), old.map(|_| FileAction::KeepDropped));
            assert_eq!(get("config/gone.toml"), None);
        }
        fs::remove_dir_all(&dir).unwrap();
    }

    /// A mod's own `.toml.bak` is no one's edit: the pack shipping, dropping
    /// or differing from one adds nothing to the update's lists.
    #[test]
    fn a_mods_own_backup_files_are_left_out() {
        let dir = std::env::temp_dir().join(format!("hopper-bak-{}", std::process::id()));
        fs::create_dir_all(dir.join("config")).unwrap();
        for f in ["config/a-1.toml.bak", "config/b-1.toml.bak", "config/c-1.toml.bak", "config/real.toml"] {
            fs::write(dir.join(f), "mine").unwrap();
        }
        let side = |rels: &[&str]| rels.iter().map(|r| (r.to_string(), "h".to_string())).collect::<HashMap<_, _>>();
        let old = side(&["config/a-1.toml.bak", "config/b-1.toml.bak", "config/real.toml"]);
        let new = side(&["config/b-1.toml.bak", "config/c-1.toml.bak", "config/real.toml"]);
        let (files, _) = plan_files_by(Some(&old), &new, &dir, |p| p.is_file().then(|| "x".to_string()));
        assert!(files.iter().all(|f| !f.rel.ends_with(".bak")), "{files:?}");
        assert!(files.iter().any(|f| f.rel == "config/real.toml"), "real files still count");
        fs::remove_dir_all(&dir).unwrap();
    }

    /// The updater kept their tags.js (Mine), took "Both" on a common config,
    /// took the pack's copy of another, and kept their own JEI layout: the
    /// record carries the two texts that aren't the pack's, never the JEI
    /// file.
    #[test]
    fn the_updaters_picks_carry_what_isnt_the_packs() {
        let root = std::env::temp_dir().join(format!("hopper-packdiff-picks-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        for (rel, text) in [(TAGS, "// mine\n"), (RELIQ, "entityBlockList = []\n"), ("config/taken.toml", "x = 1\n"), (JEI, "[layout]\n")] {
            fs::create_dir_all(root.join(rel).parent().unwrap()).unwrap();
            fs::write(root.join(rel), text).unwrap();
        }
        let mut p = plan_of(&[
            (TAGS, FileAction::Conflict),
            (RELIQ, FileAction::Conflict),
            ("config/taken.toml", FileAction::Conflict),
            (JEI, FileAction::Conflict),
            ("config/new.toml", FileAction::Add),
        ]);
        p.settings_merged.insert(RELIQ.into(), b"entityBlockList = [] # both\n".to_vec());
        let take: HashSet<String> = ["config/taken.toml".to_string()].into();
        let mut o = p.decisions_with(&take, &HashSet::new());
        p.apply_both(&mut o, &[RELIQ.to_string()].into());
        let picks = p.picks(&root, &o);
        assert!(picks.sent);
        assert_eq!(picks.files[TAGS].apply(b"").as_deref(), Some(&b"// mine\n"[..]));
        assert_eq!(picks.files[RELIQ].apply(b"").as_deref(), Some(&b"entityBlockList = [] # both\n"[..]));
        assert!(!picks.files.contains_key("config/taken.toml"), "the pack's copy is known on every PC");
        assert!(!picks.files.contains_key(JEI), "the player's JEI layout stays theirs");
        let _ = fs::remove_dir_all(&root);
    }

    /// The friend's own defaults would keep their tags.js (they edited it too),
    /// keep a common config they edited, and take the pack's copy of
    /// reliquary's file they never touched. Following the picks, every
    /// decided file ends as the updater's, except their own JEI layout.
    #[test]
    fn a_friend_follows_the_picks_and_keeps_only_their_own_preferences() {
        use crate::packpicks::PackPicks;
        let mut picks = PackPicks { sent: true, ..Default::default() };
        picks.add_all(vec![result(TAGS, b"// mine\n"), result(RELIQ, b"entityBlockList = []\n")]);
        let p = plan_of(&[
            (TAGS, FileAction::Conflict),
            ("config/edited-by-friend.toml", FileAction::Conflict),
            ("config/merged.toml", FileAction::Merge),
            (JEI, FileAction::Conflict),
            (RELIQ, FileAction::Update),
        ]);
        let mut o = p.keep_decisions(true);
        assert!(o.skip.contains(TAGS) || o.backup.iter().any(|r| r == TAGS));
        let root = std::env::temp_dir().join("hopper-packdiff-follow-none");
        p.follow_picks(&root, &mut o, &picks);
        let wrote = |rel: &str| o.write.iter().find(|(r, _)| r == rel).map(|(_, b)| String::from_utf8(b.clone()).unwrap());
        assert_eq!(wrote(TAGS).as_deref(), Some("// mine\n"));
        assert_eq!(wrote(RELIQ).as_deref(), Some("entityBlockList = []\n"), "written though this PC never changed it");
        assert!(o.skip.contains(TAGS) && o.skip.contains(RELIQ));
        for rel in [TAGS, RELIQ, "config/edited-by-friend.toml", "config/merged.toml"] {
            assert!(o.backup.iter().any(|r| r == rel), "{rel} is backed up first");
        }
        // The updater ended with the pack's copy of these: so does the friend.
        for rel in ["config/edited-by-friend.toml", "config/merged.toml"] {
            assert!(!o.skip.contains(rel) && wrote(rel).is_none(), "{rel} takes the pack's copy");
        }
        // Their paired server gets what the updater's edits left here.
        for (rel, goes) in [(TAGS, true), (RELIQ, true), ("config/edited-by-friend.toml", false), ("config/merged.toml", false)] {
            assert_eq!(o.carry.iter().any(|r| r == rel), goes, "{rel}");
        }
        // Their JEI layout stays as their defaults have it.
        assert!(o.skip.contains(JEI) && !o.backup.iter().any(|r| r == JEI));
        // Said once: not the file this player never changed (RELIQ).
        assert_eq!(p.follow_notes(&root, &o, &picks), ["3 settings files you had changed are the group's now. Yours are in History.", "1 of your own settings files stayed as you had it."]);
    }

    /// Big files travel as a hash: the friend whose copy already reads like
    /// the updater's keeps it (the usual case, as members start from the same
    /// files), and one whose copy differs keeps their own default.
    #[test]
    fn a_big_kept_file_stays_where_it_already_matches() {
        use crate::packpicks::{MAX_FILE, PackPicks};
        let big = vec![b'#'; MAX_FILE + 10];
        let mut picks = PackPicks { sent: true, ..Default::default() };
        picks.add_all(vec![result("config/quests.snbt", &big), result("config/other.snbt", &big)]);
        assert!(picks.files.is_empty() && picks.left.len() == 2);
        let root = std::env::temp_dir().join(format!("hopper-packdiff-keep-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("config")).unwrap();
        fs::write(root.join("config/quests.snbt"), &big).unwrap();
        fs::write(root.join("config/other.snbt"), b"the friend's own").unwrap();
        let p = plan_of(&[("config/quests.snbt", FileAction::Conflict), ("config/other.snbt", FileAction::Conflict)]);
        // Their defaults would take the pack's copy of both.
        let take: HashSet<String> = ["config/quests.snbt".to_string(), "config/other.snbt".to_string()].into();
        let mut o = p.decisions_with(&take, &HashSet::new());
        assert!(!o.skip.contains("config/quests.snbt"));
        p.follow_picks(&root, &mut o, &picks);
        assert!(o.skip.contains("config/quests.snbt"), "the same as the updater's: kept as it is");
        assert!(!o.skip.contains("config/other.snbt"), "different here: their own default");
        assert_eq!(p.follow_notes(&root, &o, &picks), ["1 of your own settings files stayed as you had it."]);
        let _ = fs::remove_dir_all(&root);
    }

    /// A record from an older Hopper carries no picks: the friend keeps its
    /// own defaults, as before.
    #[test]
    fn no_picks_keeps_the_friends_defaults() {
        let p = plan_of(&[(TAGS, FileAction::Conflict), ("config/x.toml", FileAction::Conflict)]);
        let before = p.keep_decisions(true);
        let mut o = before.clone();
        p.follow_picks(&std::env::temp_dir(), &mut o, &Default::default());
        assert_eq!(o.skip, before.skip);
        assert_eq!(o.backup, before.backup);
        assert!(o.write.is_empty());
    }

    #[test]
    fn sample_plan_has_the_asked_for_files() {
        let p = UpdatePlan::sample(1035, 12);
        assert_eq!(p.files.len(), 1047);
        assert_eq!(p.count(FileAction::Update), 207);
        assert_eq!(p.count(FileAction::Add), 828);
        assert_eq!(p.count(FileAction::Conflict), 12);
        assert_eq!(p.mods.len(), 39);
        // Most land in config/, like a real pack's.
        assert!(p.files.iter().filter(|f| f.rel.starts_with("config/")).count() > 900);
        // No two files share a path.
        let paths: std::collections::HashSet<_> = p.files.iter().map(|f| &f.rel).collect();
        assert_eq!(paths.len(), p.files.len());
    }

    #[test]
    fn three_way_merge_of_override_files() {
        let root = std::env::temp_dir().join(format!("hopper-packdiff-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("config")).unwrap();
        let write = |rel: &str, text: &str| fs::write(root.join(rel), text).unwrap();
        write("config/untouched.toml", "a=1");
        write("config/pack-changed.toml", "b=1");
        write("config/you-changed.toml", "c=mine");
        write("config/both.toml", "d=mine");
        write("config/dropped.toml", "e=1");
        write("config/dropped-edited.toml", "f=mine");
        write("config/same.toml", "g=2");

        let old: HashMap<String, String> = [
            ("config/untouched.toml", h("a=1")),
            ("config/pack-changed.toml", h("b=1")),
            ("config/you-changed.toml", h("c=1")),
            ("config/both.toml", h("d=1")),
            ("config/dropped.toml", h("e=1")),
            ("config/dropped-edited.toml", h("f=1")),
            ("config/same.toml", h("g=1")),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_string(), v))
        .collect();
        let new: HashMap<String, String> = [
            ("config/untouched.toml", h("a=1")),
            ("config/pack-changed.toml", h("b=2")),
            ("config/you-changed.toml", h("c=1")),
            ("config/both.toml", h("d=2")),
            ("config/brand-new.toml", h("n=1")),
            ("config/same.toml", h("g=2")),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_string(), v))
        .collect();

        let (changes, same) = plan_files(Some(&old), &new, &root);
        let get = |rel: &str| {
            changes
                .iter()
                .find(|c| c.rel == format!("config/{rel}"))
                .map(|c| c.action)
        };
        assert_eq!(get("untouched.toml"), None);
        assert_eq!(get("pack-changed.toml"), Some(FileAction::Update));
        assert_eq!(get("you-changed.toml"), Some(FileAction::KeepYours));
        assert_eq!(get("both.toml"), Some(FileAction::Conflict));
        assert_eq!(get("brand-new.toml"), Some(FileAction::Add));
        assert_eq!(get("dropped.toml"), Some(FileAction::Remove));
        assert_eq!(get("dropped-edited.toml"), Some(FileAction::KeepDropped));
        assert!(same.contains(&"config/same.toml".to_string()));
        assert!(same.contains(&"config/untouched.toml".to_string()));

        // Without the installed version, any difference is a conflict.
        let (blind, _) = plan_files(None, &new, &root);
        assert!(blind
            .iter()
            .filter(|c| c.rel != "config/brand-new.toml")
            .all(|c| c.action == FileAction::Conflict));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn quick_update_takes_the_packs_files_and_lists_yours() {
        let root = std::env::temp_dir().join(format!("hopper-packdiff-quick-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        for d in ["config", "kubejs/server_scripts", "saves/w", "mods"] {
            fs::create_dir_all(root.join(d)).unwrap();
        }
        let write = |rel: &str, text: &str| fs::write(root.join(rel), text).unwrap();
        write("config/a.toml", "a=mine");
        write("config/mine.toml", "x=1");
        write("kubejs/server_scripts/pack.js", "old");
        write("kubejs/server_scripts/my_recipes.js", "mine");
        write("options.txt", "fov:90");
        write("saves/w/level.dat", "w");
        write("mods/mine.jar", "j");
        let new: HashMap<String, String> = [
            ("config/a.toml", h("a=2")),
            ("kubejs/server_scripts/pack.js", h("new")),
            ("options.txt", h("fov:70")),
            ("config/new.toml", h("n")),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_string(), v))
        .collect();
        let (files, same) = plan_files(None, &new, &root);
        let plan = UpdatePlan {
            file: cf::File::default(),
            mods: Vec::new(),
            files,
            kept_mods: 0,
            off: Vec::new(),
            removed: Vec::new(),
            updated: Vec::new(),
            still_off: Vec::new(),
            off_old: HashMap::new(),
            base_known: false,
            compared: false,
            needed: Vec::new(),
            your_mods: Vec::new(),
            your_files: Vec::new(),
            mod_made: 0,
            new_zip: PathBuf::new(),
            prefixes: Vec::new(),
            same,
            merged: HashMap::new(),
            settings: HashMap::new(),
            settings_merged: HashMap::new(),
            quiet: Vec::new(),
            your_edits: Vec::new(),
            owners: HashMap::new(),
            stayed: Vec::new(),
            leave: Vec::new(),
            seen: Default::default(),
        };
        // Like CurseForge: the pack's copy, except your own settings.
        let take = plan.default_take();
        assert!(take.contains("config/a.toml"));
        assert!(take.contains("kubejs/server_scripts/pack.js"));
        assert!(!take.contains("options.txt"));

        // Settings that differ keep yours; pack content (quests, scripts)
        // with settings that differ still takes the pack's: nobody knows
        // who changed it in a quick update.
        let mut plan = plan;
        let diff = vec![SettingDiff { path: Vec::new(), key: "a".into(), label: "a".into(), yours: "1".into(), pack: "2".into(), changed_by_you: false }];
        plan.settings.insert("config/a.toml".into(), diff.clone());
        plan.settings.insert("kubejs/server_scripts/pack.js".into(), diff);
        let take = plan.default_take();
        assert!(!take.contains("config/a.toml"));
        assert!(take.contains("kubejs/server_scripts/pack.js"));

        let skip: HashSet<String> = new.keys().cloned().collect();
        let yours = your_files(&root, new.keys().map(String::as_str), &skip);
        assert_eq!(yours, vec!["config/mine.toml".to_string(), "kubejs/server_scripts/my_recipes.js".to_string()]);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn warns_when_a_dropped_mod_is_needed_by_yours() {
        use std::io::Write;
        let dir = std::env::temp_dir().join(format!("hopper-packdiff-need-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let jar = |name: &str, toml: String| {
            let mut z = zip::ZipWriter::new(fs::File::create(dir.join(name)).unwrap());
            z.start_file::<_, ()>("META-INF/neoforge.mods.toml", Default::default()).unwrap();
            z.write_all(toml.as_bytes()).unwrap();
            z.finish().unwrap();
        };
        let toml = |id: &str, deps: &str| format!("modLoader=\"javafml\"\n[[mods]]\nmodId=\"{id}\"\nversion=\"1.0\"\n{deps}");
        let req = |owner: &str, id: &str| {
            format!("[[dependencies.{owner}]]\nmodId=\"{id}\"\ntype=\"required\"\nversionRange=\"[1,)\"\nside=\"BOTH\"\n")
        };
        jar("core.jar", toml("core", ""));
        jar("other.jar", toml("other", ""));
        jar("mine.jar", toml("mine", &req("mine", "core")));
        jar("packmod.jar", toml("packmod", &req("packmod", "other")));
        let dropped = vec![
            ("core.jar".to_string(), "Core".to_string(), 1, String::new()),
            ("other.jar".to_string(), "Other".to_string(), 2, String::new()),
        ];
        // Only mine.jar is yours: the pack's own mod needing "other" isn't
        // your problem.
        let n = needed_by_yours(&dir, &dropped, |j| (j == "mine.jar").then(|| ("Mine".to_string(), 9, String::new())));
        assert_eq!(n.len(), 1);
        assert_eq!((n[0].file.as_str(), n[0].by.as_str(), n[0].project), ("core.jar", "Mine", 1));
        let _ = fs::remove_dir_all(&dir);
    }

    /// A scratch instance folder with `files` (folders end in "/").
    fn stray_root(tag: &str, files: &[&str]) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("hopper-packdiff-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        for f in files {
            let p = dir.join(f);
            if let Some(d) = f.strip_suffix('/') {
                fs::create_dir_all(dir.join(d)).unwrap();
            } else {
                fs::create_dir_all(p.parent().unwrap()).unwrap();
                fs::write(p, b"x").unwrap();
            }
        }
        dir
    }

    fn names(s: &[Stray]) -> Vec<String> {
        s.iter().map(|s| format!("{}/{}", s.folder, s.name)).collect()
    }

    #[test]
    fn a_jar_dropped_in_the_mods_folder_by_hand_is_yours() {
        let dir = stray_root(
            "stray",
            &["mods/pack-mod.jar", "mods/Pack-Off.jar.disabled", "mods/AppleSkin-1.0.jar", "mods/mine-off.jar.disabled", "mods/readme.txt", "mods/sub.jar/"],
        );
        let pack = |f: &str| crate::instances::Addon { file_name: f.into(), from_pack: true, ..Default::default() };
        let addons = vec![pack("pack-mod.jar"), pack("Pack-Off.jar")];
        // A turned-off one counts too; folders and other files don't.
        assert_eq!(names(&hand_added(&dir, &addons, &[], std::iter::empty())), ["mods/AppleSkin-1.0.jar", "mods/mine-off.jar.disabled"]);
        assert_eq!(jar_key("Pack-Off.jar.DISABLED"), "pack-off.jar");
        // Known some other way (the update's mods, the pack's files): not yours.
        let mods = vec![ModChange { from: "appleskin-1.0.jar".into(), ..Default::default() }];
        assert_eq!(names(&hand_added(&dir, &addons, &mods, ["mods/mine-off.jar"].into_iter())), Vec::<String>::new());
        assert!(hand_added(&dir.join("missing"), &addons, &[], std::iter::empty()).is_empty());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn resource_packs_and_shaders_dropped_in_by_hand_are_yours() {
        let dir = stray_root(
            "stray-packs",
            &[
                "resourcepacks/Mine 16x.zip",
                "resourcepacks/Old Mine.zip.disabled",
                "resourcepacks/Unzipped Pack/pack.mcmeta",
                "resourcepacks/PackShipped.zip",
                "resourcepacks/PackListed.zip",
                "resourcepacks/Tracked.zip",
                "resourcepacks/notes.txt",
                "resourcepacks/.hidden/",
                "resourcepacks/PackFolder/pack.mcmeta",
                "shaderpacks/ComplementaryReimagined_r5.zip",
                "shaderpacks/ComplementaryReimagined_r5.zip.txt",
                "shaderpacks/MyShader/shaders/final.fsh",
                "shaderpacks/BSL.zip",
            ],
        );
        let addons = vec![
            // Hopper's record of a pack-shipped resource pack and of a shader.
            crate::instances::Addon { file_name: "Tracked.zip".into(), class_id: cf::CLASS_RESOURCE_PACKS, from_pack: true, ..Default::default() },
            crate::instances::Addon { file_name: "BSL.zip".into(), class_id: cf::CLASS_SHADERS, from_pack: true, ..Default::default() },
        ];
        // One the update's mod list brings (a resource pack in the manifest).
        let mods = vec![ModChange { from: "PackListed.zip".into(), to: "PackListed-2.zip".into(), action: ModAction::Update, ..Default::default() }];
        // Ones the pack ships in its folders, zipped and unzipped.
        let rels = ["resourcepacks/PackShipped.zip", "resourcepacks/PackFolder/pack.mcmeta", "config/x.toml"];
        let found = hand_added(&dir, &addons, &mods, rels.into_iter());
        assert_eq!(
            names(&found),
            [
                "resourcepacks/Mine 16x.zip",
                "resourcepacks/Old Mine.zip.disabled",
                "resourcepacks/Unzipped Pack",
                "shaderpacks/ComplementaryReimagined_r5.zip",
                "shaderpacks/MyShader",
            ]
        );
        assert!(found.iter().find(|s| s.name == "MyShader").unwrap().dir);
        // A folder pack holds its files; a zip only itself.
        let folder = found.iter().find(|s| s.name == "Unzipped Pack").unwrap();
        assert!(folder.holds("resourcepacks/Unzipped Pack/pack.mcmeta"));
        assert!(!folder.holds("resourcepacks/Unzipped Pack.zip"));
        let zip = &found[0];
        assert!(zip.holds("resourcepacks/mine 16x.zip"));
        assert!(!zip.holds("resourcepacks/Mine 16x.zip.txt"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn what_you_added_is_named_by_kind() {
        let m = |folder: &str| ModChange { folder: folder.into(), ..Default::default() };
        assert_eq!(added_kinds(&[m(""), m("mods")]), "2 mods");
        assert_eq!(added_kinds(&[m("mods"), m("resourcepacks"), m("shaderpacks"), m("shaderpacks")]), "1 mod, 1 resource pack and 2 shaders");
        assert_eq!(added_kinds(&[m("resourcepacks"), m("resourcepacks")]), "2 resource packs");
        assert_eq!(added_kinds(&[]), "");
        assert_eq!(added_phrase(&[m("")]), "the mod");
        assert_eq!(added_phrase(&[m("shaderpacks")]), "the shader");
        assert_eq!(added_phrase(&[m("mods"), m("mods")]), "the 2 mods");
        assert_eq!(added_phrase(&[m("mods"), m("mods"), m("resourcepacks")]), "2 mods and 1 resource pack");
        assert_eq!(added_phrase(&[m("resourcepacks"), m("shaderpacks")]), "1 resource pack and 1 shader");
        assert!(!added_packs(&[m(""), m("mods")]));
        assert!(added_packs(&[m(""), m("resourcepacks")]));
    }

    #[test]
    fn data_packs_you_added_in_config_are_yours() {
        let files = vec![
            "config/paxi/datapacks/my_tweaks.zip".to_string(),
            "config/paxi/resourcepacks/MyRP.zip".to_string(),
            "config/openloader/data/extra/pack.mcmeta".to_string(),
            "config/paxi/paxi-common.toml".to_string(),
        ];
        let (yours, made) = split_made(files, &[]);
        assert_eq!(
            yours,
            vec!["config/paxi/datapacks/my_tweaks.zip", "config/paxi/resourcepacks/MyRP.zip", "config/openloader/data/extra/pack.mcmeta"]
        );
        // Paxi's own settings are still the mod's.
        assert_eq!(made, 1);
    }

    #[test]
    fn settings_files_of_your_mods_are_yours() {
        let files = vec![
            "config/ars_conflux-common.toml".to_string(),
            "config/goety/goety.toml".to_string(),
            "config/mekanism/general.toml".to_string(),
            "defaultconfigs/create-server.toml".to_string(),
            "kubejs/server_scripts/mine.js".to_string(),
        ];
        let ids = vec!["arsconflux".to_string(), "goety".to_string()];
        let (yours, made) = split_made(files, &ids);
        assert_eq!(
            yours,
            vec!["config/ars_conflux-common.toml", "config/goety/goety.toml", "kubejs/server_scripts/mine.js"]
        );
        assert_eq!(made, 2);
    }

    #[test]
    fn merges_changes_to_different_lines() {
        let base = "a=1\nb=1\nc=1\nd=1\n";
        let yours = "a=mine\nb=1\nc=1\nd=1\n";
        let theirs = "a=1\nb=1\nc=1\nd=2\ne=new\n";
        assert_eq!(
            merge3(base, yours, theirs).as_deref(),
            Some("a=mine\nb=1\nc=1\nd=2\ne=new\n")
        );
        // Same line changed both ways: no merge.
        assert_eq!(merge3(base, "a=mine\nb=1\nc=1\nd=1\n", "a=2\nb=1\nc=1\nd=1\n"), None);
        // The same change on both sides is fine.
        assert_eq!(
            merge3(base, "a=2\nb=1\nc=1\nd=1\n", "a=2\nb=1\nc=1\nd=1\n").as_deref(),
            Some("a=2\nb=1\nc=1\nd=1\n")
        );
    }

    #[test]
    fn turned_off_mods_stay_off_unless_turned_on() {
        let root = std::env::temp_dir().join(format!("hopper-packdiff-off-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("mods")).unwrap();
        // Pack-shipped jars you turned off: same name, an older version, and
        // one you left on.
        fs::write(root.join("mods/same.jar.disabled"), "old").unwrap();
        fs::write(root.join("mods/foo-1.0.jar.disabled"), "old").unwrap();
        fs::write(root.join("mods/on-1.0.jar"), "old").unwrap();
        let inst = Instance {
            root: root.clone(),
            addons: vec![
                crate::instances::Addon {
                    project_id: 5,
                    file_name: "bar-1.jar".into(),
                    enabled: false,
                    from_pack: true,
                    ..Default::default()
                },
                crate::instances::Addon {
                    project_id: 6,
                    file_name: "baz-1.jar".into(),
                    enabled: true,
                    from_pack: true,
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        let change = |from: &str, to: &str| ModChange {
            name: from.into(),
            from: from.into(),
            to: to.into(),
            action: ModAction::Update,
            ..Default::default()
        };
        let mods = vec![change("bar-1.jar", "bar-2.jar"), change("baz-1.jar", "baz-2.jar")];
        let add = |rel: &str| FileChange { rel: rel.into(), action: FileAction::Add };
        let mut files = vec![
            add("mods/same.jar"),
            add("mods/foo-2.0.jar"),
            add("mods/on-2.0.jar"),
            add("config/new.toml"),
        ];
        let (off, off_old) = off_mods(&inst, &mods, &mut files);
        let keys: Vec<&str> = off.iter().map(|m| m.key.as_str()).collect();
        assert_eq!(keys, ["p:5", "f:mods/foo-2.0.jar", "f:mods/same.jar"]);
        let rest: Vec<&str> = files.iter().map(|f| f.rel.as_str()).collect();
        assert_eq!(rest, ["mods/on-2.0.jar", "config/new.toml"], "jars you left on update as usual");

        let plan = UpdatePlan {
            file: cf::File::default(),
            mods,
            files,
            kept_mods: 0,
            off,
            off_old,
            removed: Vec::new(),
            updated: Vec::new(),
            still_off: Vec::new(),
            base_known: true,
            compared: true,
            needed: Vec::new(),
            your_mods: Vec::new(),
            your_files: Vec::new(),
            mod_made: 0,
            new_zip: PathBuf::new(),
            prefixes: Vec::new(),
            same: Vec::new(),
            merged: HashMap::new(),
            settings: HashMap::new(),
            settings_merged: HashMap::new(),
            quiet: Vec::new(),
            your_edits: Vec::new(),
            owners: HashMap::new(),
            stayed: Vec::new(),
            leave: Vec::new(),
            seen: Default::default(),
        };
        // Keep all off.
        let o = plan.decisions_with(&HashSet::new(), &HashSet::new());
        assert!(o.disable.contains("mods/foo-2.0.jar") && o.disable.contains("mods/same.jar"));
        assert!(o.remove.contains(&"mods/foo-1.0.jar.disabled".to_string()));
        assert!(o.backup.contains(&"mods/same.jar.disabled".to_string()));
        assert!(o.enable.is_empty());
        // Turn them on.
        let on: HashSet<String> = ["p:5", "f:mods/foo-2.0.jar"].map(String::from).into();
        let o = plan.decisions_with(&HashSet::new(), &on);
        assert!(!o.disable.contains("mods/foo-2.0.jar") && o.disable.contains("mods/same.jar"));
        assert!(o.remove.contains(&"mods/foo-1.0.jar.disabled".to_string()));
        assert_eq!(o.enable, [5u64].into());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn mods_you_removed_stay_out_unless_added_back() {
        let root = std::env::temp_dir().join(format!("hopper-packdiff-rm-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("mods")).unwrap();
        fs::write(root.join("mods/kept-1.jar"), "x").unwrap();
        let inst = Instance { root: root.clone(), ..Default::default() };
        // The installed version shipped gone-1 (you deleted it), kept-1 and
        // a config; the new one ships gone-2, kept-2, brand-new and configs.
        let old: HashMap<String, String> = ["mods/gone-1.jar", "mods/kept-1.jar", "config/a.toml"]
            .into_iter()
            .map(|r| (r.to_string(), h(r)))
            .collect();
        let add = |rel: &str| FileChange { rel: rel.into(), action: FileAction::Add };
        let mut files = vec![add("mods/gone-2.jar"), add("mods/kept-2.jar"), add("mods/new-1.jar"), add("config/b.toml")];
        let removed = removed_files(&inst, &mut files, Some(&old));
        let keys: Vec<&str> = removed.iter().map(|m| m.key.as_str()).collect();
        assert_eq!(keys, ["rf:mods/gone-2.jar"]);
        let rest: Vec<&str> = files.iter().map(|f| f.rel.as_str()).collect();
        assert_eq!(rest, ["mods/kept-2.jar", "mods/new-1.jar", "config/b.toml"]);

        let plan = UpdatePlan {
            file: cf::File::default(),
            mods: Vec::new(),
            files,
            kept_mods: 0,
            off: Vec::new(),
            off_old: HashMap::new(),
            removed: [
                removed.clone(),
                vec![OffMod { name: "x".into(), to: "x.jar".into(), key: "r:9".into(), ..Default::default() }],
            ]
            .concat(),
            updated: Vec::new(),
            still_off: Vec::new(),
            base_known: true,
            compared: true,
            needed: Vec::new(),
            your_mods: Vec::new(),
            your_files: Vec::new(),
            mod_made: 0,
            new_zip: PathBuf::new(),
            prefixes: Vec::new(),
            same: Vec::new(),
            merged: HashMap::new(),
            settings: HashMap::new(),
            settings_merged: HashMap::new(),
            quiet: Vec::new(),
            your_edits: Vec::new(),
            owners: HashMap::new(),
            stayed: Vec::new(),
            leave: Vec::new(),
            seen: Default::default(),
        };
        let o = plan.decisions_with(&HashSet::new(), &HashSet::new());
        assert!(o.skip.contains("mods/gone-2.jar"));
        assert!(o.leave_out.contains("r:9"));
        let back: HashSet<String> = ["rf:mods/gone-2.jar", "r:9"].map(String::from).into();
        let o = plan.decisions_with(&HashSet::new(), &back);
        assert!(!o.skip.contains("mods/gone-2.jar") && o.leave_out.is_empty());
        let _ = fs::remove_dir_all(&root);
    }

    /// A Mekanism-like client config: the installed pack's copy, the new
    /// pack's (one setting changed), and the variants a player ends up with.
    const OLD_TOML: &str = "# Client settings\n[client]\n\tenablePlayerSounds = true\n\tbaseSoundVolume = 1.0\n";
    const NEW_TOML: &str = "# Client settings\n[client]\n\tenablePlayerSounds = true\n\tbaseSoundVolume = 0.5\n";

    #[test]
    fn files_you_never_edited_are_the_packs() {
        let rel = "config/Mekanism/client.toml";
        // Yours is the installed version's copy: the pack changed it, you didn't.
        assert_eq!(edited(rel, Some(OLD_TOML.as_bytes()), OLD_TOML.as_bytes(), NEW_TOML.as_bytes()), Edited::Untouched);
        // The same with Windows line endings and trailing spaces.
        let crlf = OLD_TOML.replace('\n', "  \r\n");
        assert_eq!(edited(rel, Some(OLD_TOML.as_bytes()), crlf.as_bytes(), NEW_TOML.as_bytes()), Edited::Untouched);
        // Without the installed copy it can't be told from an edit.
        assert_eq!(edited(rel, None, OLD_TOML.as_bytes(), NEW_TOML.as_bytes()), Edited::Yours);
    }

    #[test]
    fn spacing_and_comments_are_no_difference() {
        let rel = "config/Mekanism/client.toml";
        // Only spacing and blank lines apart from the pack's new copy.
        let spaced = format!("\u{feff}{}\n\n", NEW_TOML.replace('\n', "   \r\n"));
        assert_eq!(edited(rel, None, spaced.as_bytes(), NEW_TOML.as_bytes()), Edited::NoDiff);
        // Comments and indentation changed, settings the same.
        let commented = "# My notes\n[client]\nenablePlayerSounds = true # yes\nbaseSoundVolume = 0.50\n";
        assert_eq!(edited(rel, None, commented.as_bytes(), NEW_TOML.as_bytes()), Edited::NoDiff);
        // A plain text file: spacing only.
        assert!(same_content("kubejs/server_scripts/a.js", b"let a = 1;  \r\n\r\n", b"let a = 1;\n"));
        assert!(!same_content("kubejs/server_scripts/a.js", b"let a = 2;\n", b"let a = 1;\n"));
    }

    #[test]
    fn real_edits_stay_a_choice() {
        let rel = "config/Mekanism/client.toml";
        // You changed a setting the pack didn't.
        let mine = OLD_TOML.replace("enablePlayerSounds = true", "enablePlayerSounds = false");
        assert_eq!(edited(rel, Some(OLD_TOML.as_bytes()), mine.as_bytes(), NEW_TOML.as_bytes()), Edited::Yours);
        // A setting only yours has is a difference too.
        let extra = format!("{OLD_TOML}\tmySetting = 3\n");
        assert!(!same_content(rel, extra.as_bytes(), OLD_TOML.as_bytes()));
        // A file whose settings can't be read, changed from the installed copy.
        let rel = "config/broken.toml";
        let (base, yours, theirs) = ("a = [1, 2\n", "a = [1, 3\n", "a = [1, 4\n");
        assert_eq!(edited(rel, Some(base.as_bytes()), yours.as_bytes(), theirs.as_bytes()), Edited::Yours);
        // Not text at all.
        assert_eq!(edited("config/x.dat", Some(&[0xff, 1]), &[0xff, 2], &[0xff, 3]), Edited::Yours);
    }

    #[test]
    fn unedited_conflicts_update_and_are_backed_up() {
        let mut files = vec![
            FileChange { rel: "config/untouched.toml".into(), action: FileAction::Conflict },
            FileChange { rel: "config/spacing.toml".into(), action: FileAction::Conflict },
            FileChange { rel: "config/mine.toml".into(), action: FileAction::Conflict },
            FileChange { rel: "config/broken.toml".into(), action: FileAction::Conflict },
            FileChange { rel: "config/added.toml".into(), action: FileAction::Add },
        ];
        let (base, theirs) = (OLD_TOML.as_bytes(), NEW_TOML.as_bytes());
        let spaced = NEW_TOML.replace('\n', " \r\n");
        let mine = OLD_TOML.replace("true", "false");
        let quiet = settle_unedited(&mut files, |rel| match rel {
            "config/untouched.toml" => edited(rel, Some(base), base, theirs),
            "config/spacing.toml" => edited(rel, Some(base), spaced.as_bytes(), theirs),
            "config/mine.toml" => edited(rel, Some(base), mine.as_bytes(), theirs),
            _ => edited(rel, Some(b"a = [1"), b"a = [2", b"a = [3"),
        });
        assert_eq!(quiet, ["config/untouched.toml", "config/spacing.toml"]);
        let acts: Vec<FileAction> = files.iter().map(|f| f.action).collect();
        assert_eq!(
            acts,
            [FileAction::Update, FileAction::Update, FileAction::Conflict, FileAction::Conflict, FileAction::Add]
        );
        let plan = UpdatePlan {
            file: cf::File::default(),
            mods: Vec::new(),
            files,
            kept_mods: 0,
            off: Vec::new(),
            off_old: HashMap::new(),
            removed: Vec::new(),
            updated: Vec::new(),
            still_off: Vec::new(),
            base_known: false,
            compared: false,
            needed: Vec::new(),
            your_mods: Vec::new(),
            your_files: Vec::new(),
            mod_made: 0,
            new_zip: PathBuf::new(),
            prefixes: Vec::new(),
            same: Vec::new(),
            merged: HashMap::new(),
            settings: HashMap::new(),
            settings_merged: HashMap::new(),
            quiet,
            your_edits: Vec::new(),
            owners: HashMap::new(),
            stayed: Vec::new(),
            leave: Vec::new(),
            seen: Default::default(),
        };
        // Only the real edits are asked about; the pack's copy replaces the
        // rest, each backed up first so History's undo puts it back.
        let asked: Vec<&str> = plan.conflicts().map(|f| f.rel.as_str()).collect();
        assert_eq!(asked, ["config/mine.toml", "config/broken.toml"]);
        let o = plan.decisions(&HashSet::new());
        assert!(o.backup.contains(&"config/untouched.toml".to_string()) && o.backup.contains(&"config/spacing.toml".to_string()));
        assert!(!o.skip.contains("config/untouched.toml") && o.skip.contains("config/mine.toml"));
    }

    #[test]
    fn decisions_follow_the_plan() {
        let plan = UpdatePlan {
            file: cf::File::default(),
            mods: Vec::new(),
            files: vec![
                FileChange { rel: "a".into(), action: FileAction::Update },
                FileChange { rel: "b".into(), action: FileAction::KeepYours },
                FileChange { rel: "c".into(), action: FileAction::Conflict },
                FileChange { rel: "d".into(), action: FileAction::Conflict },
                FileChange { rel: "e".into(), action: FileAction::Remove },
            ],
            kept_mods: 0,
            off: Vec::new(),
            off_old: HashMap::new(),
            removed: Vec::new(),
            updated: Vec::new(),
            still_off: Vec::new(),
            base_known: true,
            compared: true,
            needed: Vec::new(),
            your_mods: Vec::new(),
            your_files: Vec::new(),
            mod_made: 0,
            new_zip: PathBuf::new(),
            prefixes: Vec::new(),
            same: vec!["s".into()],
            merged: HashMap::new(),
            settings: HashMap::new(),
            settings_merged: HashMap::new(),
            quiet: Vec::new(),
            your_edits: Vec::new(),
            owners: HashMap::new(),
            stayed: Vec::new(),
            leave: Vec::new(),
            seen: Default::default(),
        };
        let o = plan.decisions(&["d".to_string()].into());
        assert!(o.skip.contains("b") && o.skip.contains("c") && o.skip.contains("s"));
        assert!(!o.skip.contains("a") && !o.skip.contains("d"));
        assert_eq!(o.backup, vec!["d".to_string()]);
        assert_eq!(o.remove, vec!["e".to_string()]);
    }

    #[test]
    fn a_minecraft_change_is_seen_from_the_files_versions() {
        let inst = Instance { game_version: "26.1.2".into(), ..Default::default() };
        let file = |v: &[&str]| cf::File { game_versions: v.iter().map(|s| s.to_string()).collect(), ..Default::default() };
        assert_eq!(mc_change(&inst, &file(&["Fabric", "26.2"])), Some(("26.1.2".into(), "26.2".into())));
        assert_eq!(mc_change(&inst, &file(&["Fabric", "26.1.2"])), None);
        assert_eq!(mc_change(&inst, &file(&["Fabric"])), None);
        assert_eq!(mc_change(&Instance::default(), &file(&["26.2"])), None);
    }

    #[test]
    fn clean_update_takes_everything_but_your_settings() {
        let fc = |rel: &str, action| FileChange { rel: rel.into(), action };
        let off = |key: &str| OffMod { key: key.into(), project: 7, ..Default::default() };
        let plan = UpdatePlan {
            file: cf::File::default(),
            mods: Vec::new(),
            files: vec![
                fc("config/a.toml", FileAction::Update),
                fc("config/b.toml", FileAction::KeepYours),
                fc("config/c.toml", FileAction::Conflict),
                fc("config/m.toml", FileAction::Merge),
                fc("config/gone.toml", FileAction::KeepDropped),
                fc("options.txt", FileAction::Conflict),
            ],
            kept_mods: 0,
            off: vec![off("p:7")],
            off_old: HashMap::new(),
            removed: vec![off("r:9"), off("rf:mods/x.jar")],
            updated: vec![OffMod { key: "u:5".into(), project: 5, ..Default::default() }],
            still_off: vec![OffMod { key: "p:11".into(), project: 11, ..Default::default() }],
            base_known: true,
            compared: true,
            needed: Vec::new(),
            your_mods: Vec::new(),
            your_files: Vec::new(),
            mod_made: 0,
            new_zip: PathBuf::new(),
            prefixes: Vec::new(),
            same: Vec::new(),
            merged: [("config/m.toml".to_string(), b"merged".to_vec())].into(),
            settings: HashMap::new(),
            settings_merged: HashMap::new(),
            quiet: Vec::new(),
            your_edits: Vec::new(),
            owners: HashMap::new(),
            stayed: Vec::new(),
            leave: Vec::new(),
            seen: Default::default(),
        };
        let o = plan.clean_decisions();
        // Your edits give way to the pack's copy, backed up first.
        for rel in ["config/b.toml", "config/c.toml", "config/m.toml"] {
            assert!(!o.skip.contains(rel), "{rel} skipped");
            assert!(o.backup.iter().any(|b| b == rel), "{rel} not backed up");
        }
        assert!(o.write.is_empty());
        assert!(o.remove.iter().any(|r| r == "config/gone.toml"));
        // Your own game settings stay.
        assert!(o.skip.contains("options.txt"));
        // Turned-off mods come on, removed ones come back, yours updated take the pack's.
        assert!(o.enable.contains(&7) && o.enable.contains(&11));
        assert!(o.leave_out.is_empty() && !o.skip.contains("mods/x.jar"));
        assert!(o.keep_mine.is_empty());
    }

    /// TNP Limitless 8, 1.79.0 -> 1.80.0 as a quick update (no installed
    /// version to compare): Kobolds, Block Prints and Async Particles, which
    /// the player had updated, went back to the pack's older files with no
    /// word. A file newer than the pack's is yours; a pack file newer than
    /// yours is still the pack's update.
    /// TNP Limitless 8, 1.79.0 -> 1.80.0: CC Tweaked Compat is no longer on
    /// CurseForge, so both versions ship its jar in overrides/mods. The plan
    /// listed it as dropped and the update removed it.
    #[test]
    fn a_jar_the_new_version_ships_in_overrides_is_not_dropped() {
        let change = |from: &str, project: u64| ModChange {
            name: from.into(),
            from: from.into(),
            to: String::new(),
            action: ModAction::Remove,
            project,
            icon: String::new(),
            ..Default::default()
        };
        let mut mods = vec![change("cc-tweaked-1.120.2.jar", 1676502), change("gone-1.0.jar", 7)];
        let new: HashMap<String, String> = [
            ("mods/cc-tweaked-1.120.2.jar".to_string(), "aa".to_string()),
            ("config/gone.toml".to_string(), "bb".to_string()),
        ]
        .into();
        keep_shipped_jars(&mut mods, &new);
        let left: Vec<&str> = mods.iter().map(|m| m.from.as_str()).collect();
        assert_eq!(left, ["gone-1.0.jar"], "only the mod the pack really dropped goes");
    }

    #[test]
    fn a_quick_update_never_puts_back_an_older_file() {
        let mine = |p: u64, f: u64, name: &str| crate::instances::Addon {
            project_id: p,
            file_id: f,
            file_name: name.into(),
            name: name.into(),
            enabled: true,
            from_pack: true,
            ..Default::default()
        };
        let inst = Instance {
            addons: vec![
                mine(484967, 9257299, "Kobolds-4.0.2.jar"),
                mine(1025374, 7591219, "blockprints-merged-1.21.1-2.4.0.jar"),
                mine(1215753, 9600000, "AsyncParticles-21.1.4.12-1.21.1.jar"),
                mine(698309, 8082824, "Explorify v1.6.5.mod.jar"),
            ],
            ..Default::default()
        };
        let pack = |p: u64, f: u64, name: &str| cf::File { id: f, mod_id: p, file_name: name.into(), ..Default::default() };
        let files = || {
            vec![
                pack(484967, 8125214, "Kobolds-3.0.42.jar"),
                pack(1025374, 6997789, "blockprints-merged-1.21.1-2.3.0.jar"),
                pack(1215753, 9570320, "AsyncParticles-21.1.4.11-1.21.1.jar"),
                pack(698309, 9509145, "Explorify-v1.6.6.mod.jar"),
            ]
        };
        let keys = |v: &[OffMod]| v.iter().map(|m| m.key.clone()).collect::<Vec<_>>();
        let updates = |v: &[ModChange]| v.iter().filter(|m| m.action == ModAction::Update).map(|m| m.from.clone()).collect::<Vec<_>>();

        let (out, removed, yours) = sort_pack_files(&inst, files(), &HashMap::new(), None, true);
        assert!(removed.is_empty());
        let mut k = keys(&yours);
        k.sort();
        assert_eq!(k, ["u:1025374", "u:1215753", "u:484967"]);
        assert!(yours.iter().all(|m| !m.pack_newer), "yours stay by default");
        assert_eq!(updates(&out), ["Explorify v1.6.5.mod.jar"]);

        // With the installed version (1.79.0) known: the same answer.
        let had: HashMap<u64, u64> = [(484967, 8125214), (1025374, 6997789), (1215753, 9256646), (698309, 8082824)].into();
        let (out, _, yours) = sort_pack_files(&inst, files(), &HashMap::new(), Some(&had), true);
        assert_eq!(yours.len(), 3);
        assert_eq!(updates(&out), ["Explorify v1.6.5.mod.jar"]);

        // A reinstall of the installed version takes the pack's files back.
        let (out, _, yours) = sort_pack_files(&inst, files(), &HashMap::new(), None, false);
        assert!(yours.is_empty());
        assert_eq!(updates(&out).len(), 4);
    }
}

#[cfg(test)]
mod real {
    use super::*;

    /// Plans (never applies) the pending update of a real instance:
    /// `HOPPER_PLAN=<instance folder> cargo test plan_real -- --ignored --nocapture`
    #[test]
    #[ignore = "network and a real instance"]
    fn plan_real() {
        let Ok(dir) = std::env::var("HOPPER_PLAN") else { return };
        crate::env::load(Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../../.env")));
        let inst = crate::instances::load(Path::new(&dir)).expect("instance");
        let p = inst.pack.clone().expect("a pack");
        let ups = crate::instance_ops::pack_updates(&[(
            p.clone(),
            inst.game_version.clone(),
            inst.settings.release_channel,
        )])
        .unwrap();
        let file = ups.into_iter().next().flatten().expect("an update");
        let jobs = crate::jobs::Jobs::new(crate::waker::noop());
        let plan = plan(&inst, &file, &jobs.start("plan")).unwrap();
        println!("{} -> {} (base known: {})", p.file_name, file.file_name, plan.base_known);
        for a in [ModAction::Add, ModAction::Update, ModAction::Remove] {
            println!("mods {a:?}: {}", plan.mod_count(a));
        }
        println!("mods you added (kept): {}", plan.kept_mods);
        for a in [
            FileAction::Add,
            FileAction::Update,
            FileAction::KeepYours,
            FileAction::Merge,
            FileAction::Conflict,
            FileAction::Remove,
            FileAction::KeepDropped,
        ] {
            println!("files {a:?}: {}", plan.count(a));
        }
        println!("files identical: {}", plan.same.len());
        for c in plan.conflicts().take(15) {
            println!("  conflict: {}", c.rel);
        }
        if let Some(c) = plan.conflicts().next() {
            let d = plan.diff(&inst.root, &c.rel).unwrap();
            println!("{}", d.unwrap_or("(binary)".into()).lines().take(25).collect::<Vec<_>>().join("\n"));
        }
    }
}

/// The whole way on a throwaway copy of a real pack instance: update,
/// undo, update again, go back, wipe, undo. Every file is hashed between the
/// steps. `HOPPER_PROOF=<copy>` (it is changed!), `HOPPER_PROOF_TO=<file id>`:
/// `cargo test pack_update_proof -- --ignored --nocapture`
#[cfg(test)]
mod proof {
    use super::*;
    use std::time::Instant;

    type Snap = std::collections::BTreeMap<String, String>;

    fn snap(root: &Path) -> Snap {
        let mut out = Snap::new();
        let mut stack = vec![root.to_path_buf()];
        while let Some(d) = stack.pop() {
            for e in fs::read_dir(&d).unwrap().flatten() {
                let p = e.path();
                let rel = p.strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/");
                if rel.starts_with(".hopper") || rel == "hopper.json" {
                    continue;
                }
                if p.is_dir() { stack.push(p) } else { out.insert(rel, file_hash(&p).unwrap()); }
            }
        }
        out
    }

    /// Paths that differ: only in `a`, only in `b`, other content.
    fn differ(a: &Snap, b: &Snap) -> (Vec<String>, Vec<String>, Vec<String>) {
        (
            a.keys().filter(|k| !b.contains_key(*k)).cloned().collect(),
            b.keys().filter(|k| !a.contains_key(*k)).cloned().collect(),
            a.iter().filter(|(k, v)| b.get(*k).is_some_and(|w| w != *v)).map(|(k, _)| k.clone()).collect(),
        )
    }

    fn now() -> u64 {
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs()
    }

    /// As the app does it: update, then mark the History entry.
    fn run(inst: &mut Instance, file: &cf::File, o: &Overrides, job: &Job) -> u64 {
        // History folders are named by the second.
        let t = now();
        crate::waker::noop();
        while now() == t {
            std::thread::yield_now();
        }
        let (since, before) = (now(), crate::backups::PackBefore::of_instance(inst));
        let pid = inst.pack.as_ref().unwrap().project_id;
        let done = modpack::update_any(inst, pid, file, Some(o), job).unwrap();
        println!("   came {} went {}", done.came.len(), done.went.len());
        let mark = crate::backups::PackMark { before: Some(before), file_id: inst.pack.as_ref().unwrap().file_id, came: done.came, went: done.went, ..crate::backups::PackMark::new(inst.name.clone(), file.display_name.clone()) };
        crate::backups::mark_pack(&inst.root, since, &mark);
        since
    }

    /// History's Undo all of the update made since `since`.
    fn undo(inst: &mut Instance, since: u64) {
        // As the app does it.
        let sets = crate::backups::history(&inst.root);
        let mark = sets.iter().find(|s| s.when >= since as i64 && s.pack.is_some()).and_then(|s| s.pack.clone()).expect("a pack entry");
        let files: Vec<_> = sets.iter().filter(|s| s.when >= since as i64 && s.pack.is_some()).flat_map(|s| s.files.clone()).filter(|f| f.change.undoable()).collect();
        let (n, at) = (files.len(), now());
        for f in &files {
            if let Err(e) = crate::undo::undo(inst, f) {
                println!("   couldn't undo {}: {e:#}", f.restore_to);
            }
        }
        println!("   {n} files put back, {:?}", crate::undo::restore_pack(inst, &mark, at).unwrap());
    }

    fn say(p: &UpdatePlan) {
        println!("   mods +{} ~{} -{}", p.mod_count(ModAction::Add), p.mod_count(ModAction::Update), p.mod_count(ModAction::Remove));
        for a in [FileAction::Add, FileAction::Update, FileAction::KeepYours, FileAction::Merge, FileAction::Conflict, FileAction::Remove, FileAction::KeepDropped] {
            print!("   {a:?} {}", p.count(a));
        }
        println!("   same {} left out {} | asks: {}", p.same.len(), p.leave.len(), p.needs_say());
        for s in &p.stayed {
            println!("   stayed {:?} {} {}", s.why, s.rel, s.settings.iter().map(|d| format!("{}: {} / pack {}", d.key, d.yours, d.pack)).collect::<Vec<_>>().join("; "));
        }
    }

    fn top(what: &str, v: &[String]) {
        println!("   {what}: {} {:?}", v.len(), v.iter().take(12).collect::<Vec<_>>());
    }

    #[test]
    #[ignore = "network, and changes the instance it is given"]
    fn pack_update_proof() {
        let Ok(dir) = std::env::var("HOPPER_PROOF") else { return };
        assert!(dir.contains("proof"), "only on a throwaway copy");
        if let Ok(e) = std::env::var("HOPPER_PROOF_ENV") {
            crate::env::load(Path::new(&e));
        }
        let root = PathBuf::from(&dir);
        let mut inst = crate::instances::load(&root).expect("instance");
        let p = inst.pack.clone().expect("a pack");
        let to: u64 = std::env::var("HOPPER_PROOF_TO").unwrap().parse().unwrap();
        let (new, old) = (cf::file(p.project_id, to).unwrap(), cf::file(p.project_id, p.file_id).unwrap());
        let jobs = crate::jobs::Jobs::new(crate::waker::noop());
        let job = jobs.start("proof");

        println!("== as it is");
        let t = Instant::now();
        let first = plan(&inst, &new, &job).unwrap();
        println!("   worked out in {:.2?}", t.elapsed());
        let t = Instant::now();
        assert!(!first.stale(&inst));
        println!("   checked again in {:.2?}", t.elapsed());
        say(&first);

        // What a player does: a script added, one edited, one deleted, a
        // quest added, a mod dropped in.
        let w = |rel: &str, t: &str| {
            fs::create_dir_all(root.join(rel).parent().unwrap()).unwrap();
            fs::write(root.join(rel), t).unwrap();
        };
        let in_pack: Vec<String> = first.same.iter().filter(|r| r.starts_with("kubejs/server_scripts/") && r.ends_with(".js")).cloned().collect();
        let (edited, deleted) = (in_pack[0].clone(), in_pack[1].clone());
        let text = fs::read_to_string(root.join(&edited)).unwrap();
        w(&edited, &format!("{text}\n// my own line\n"));
        fs::remove_file(root.join(&deleted)).unwrap();
        w("kubejs/server_scripts/my_recipes.js", "// mine\n");
        w("mods/my-own-mod.jar", "not really a jar");
        let chapters: Vec<String> = first.files.iter().filter(|f| f.action == FileAction::Update && f.rel.contains("quests/chapters/")).map(|f| f.rel.clone()).collect();
        let chapter = chapters.first().cloned().expect("a chapter the pack changed");
        let t = fs::read_to_string(root.join(&chapter)).unwrap();
        let cut = t.rfind("\t]").unwrap();
        let at = t.find("quests: [").unwrap() + "quests: [".len();
        assert!(cut > at);
        w(&chapter, &format!("{}\n\t\t{{\n\t\t\tid: \"0123456789ABCDEF\"\n\t\t\tx: 99.0d\n\t\t\ty: 99.0d\n\t\t}}{}", &t[..at], &t[at..]));
        assert!(first.stale(&inst), "the plan notices the edits");
        let start = snap(&root);
        let had_mods: HashMap<u64, u64> = inst.addons.iter().map(|a| (a.project_id, a.file_id)).collect();

        println!("== update");
        let t = Instant::now();
        let p1 = plan(&inst, &new, &job).unwrap();
        println!("   worked out in {:.2?}", t.elapsed());
        assert!(!p1.needs_say(), "nothing to ask");
        let why = |r: &str| p1.stayed.iter().find(|s| s.rel == r).map(|s| s.why);
        assert_eq!((why(&edited), why(&deleted), why("kubejs/server_scripts/my_recipes.js"), why(&chapter)), (Some(Why::Script), Some(Why::Deleted), Some(Why::Script), Some(Why::Quests)));
        let o = p1.keep_decisions(true);
        let t = Instant::now();
        let since = run(&mut inst, &new, &o, &job);
        println!("   updated in {:.2?} (with downloads)", t.elapsed());
        assert_eq!(inst.pack.as_ref().unwrap().file_id, to);
        let after = snap(&root);
        let (gone, came, changed) = differ(&start, &after);
        top("gone", &gone);
        top("came", &came);
        top("changed", &changed);
        assert_eq!(after.get("mods/my-own-mod.jar"), start.get("mods/my-own-mod.jar"));
        assert_eq!(after.get(&edited), start.get(&edited));
        assert_eq!(after.get("kubejs/server_scripts/my_recipes.js"), start.get("kubejs/server_scripts/my_recipes.js"));
        assert!(!after.contains_key(&deleted));
        assert!(fs::read_to_string(root.join(&chapter)).unwrap().contains("0123456789ABCDEF"));
        assert_eq!(after.get("options.txt"), start.get("options.txt"));
        // Every setting you had that the old pack didn't have is as it was.
        let mut old_z = PackZip::open(&modpack::cached_pack(&p).unwrap(), vec!["overrides".into()]).unwrap();
        let mut kept = 0;
        for rel in start.keys().filter(|r| crate::packmerge::mergeable(r) && changed.contains(r)) {
            let f = crate::configedit::Format::of(rel).unwrap();
            let file = inst.root.join(crate::sync::BACKUP_DIR);
            let saved = fs::read_dir(file).unwrap().flatten().map(|d| d.path().join("pack-update").join(rel)).find(|p| p.is_file());
            let Some(saved) = saved else { panic!("{rel} changed with no copy in History") };
            let read = |t: &str| -> Option<HashMap<(Vec<String>, String), crate::configedit::Value>> { Some(crate::configedit::parse_as(f, t).ok()?.into_iter().flat_map(|s| s.entries).map(|e| ((e.path, e.key), e.value)).collect()) };
            let Some(base) = old_z.read(rel).and_then(|b| read(std::str::from_utf8(&b).ok()?)) else { continue };
            let (Some(had), Some(has)) = (read(&fs::read_to_string(saved).unwrap()), read(&fs::read_to_string(root.join(rel)).unwrap())) else { continue };
            for (k, v) in &had {
                if base.get(k).is_some_and(|b| !crate::configedit::same(b, v)) && let Some(n) = has.get(k) {
                    assert!(crate::configedit::same(n, v) || p1.stayed.iter().any(|s| s.rel == *rel && s.why == Why::Refused), "{rel} {k:?}: had {v:?}, now {n:?}");
                    kept += 1;
                }
            }
        }
        println!("   {kept} changed settings checked in rewritten files");

        for s in p1.stayed.iter().filter(|s| matches!(s.why, Why::Settings | Why::File | Why::Deleted)) {
            p1.use_packs(&root, since, s).unwrap();
            println!("   took the pack's {}", s.rel);
        }
        assert!(snap(&root).contains_key(&deleted), "brought back");
        println!("== undo");
        let t = Instant::now();
        undo(&mut inst, since);
        println!("   undone in {:.2?}", t.elapsed());
        assert_eq!(inst.pack.as_ref().unwrap().file_id, p.file_id);
        let (gone, came, changed) = differ(&start, &snap(&root));
        top("missing", &gone);
        top("left over", &came);
        top("different", &changed);
        assert!(gone.is_empty() && came.is_empty() && changed.is_empty(), "undo is exact");

        println!("== update again, then go back to the old version");
        let p2 = plan(&inst, &new, &job).unwrap();
        run(&mut inst, &new, &p2.keep_decisions(true), &job);
        let t = Instant::now();
        let back = plan(&inst, &old, &job).unwrap();
        println!("   worked out in {:.2?}", t.elapsed());
        say(&back);
        assert!(!back.needs_say());
        run(&mut inst, &old, &back.keep_decisions(true), &job);
        let (gone, came, changed) = differ(&start, &snap(&root));
        top("missing", &gone);
        top("left over", &came);
        top("different", &changed);
        assert!(root.join("kubejs/server_scripts/my_recipes.js").is_file() && root.join("mods/my-own-mod.jar").is_file());
        // Every mod the old version lists is at its version, except the ones
        // you had moved to a version neither pack has.
        let pins = |z: &Path| modpack::read_manifest(z).unwrap().files.iter().map(|f| (f.project_id, f.file_id)).collect::<HashMap<_, _>>();
        let (old_pins, new_pins) = (pins(&modpack::cached_pack(&p).unwrap()), pins(&p2.new_zip));
        let (mut at_pack, mut own) = (0, 0);
        for (project, pin) in &old_pins {
            let Some(a) = inst.addons.iter().find(|a| a.project_id == *project) else { continue };
            if a.file_id == *pin {
                at_pack += 1;
                continue;
            }
            // Only on the CurseForge website: the download window brings it.
            if modpack::pending_downloads(&inst).iter().any(|w| w.project_id == *project) {
                println!("   {} waits for the download window", a.file_name);
                continue;
            }
            assert_ne!(Some(&a.file_id), new_pins.get(project), "{} is still the newer pack's", a.file_name);
            assert_eq!(Some(a.file_id), had_mods.get(project).copied(), "{} isn't what you had", a.file_name);
            own += 1;
        }
        let was = zip_overrides(&modpack::cached_pack(&p).unwrap(), &["overrides".into()]).unwrap();
        // Listed by the old pack, or a jar in its files.
        let theirs: Vec<_> = inst.addons.iter().filter(|a| a.from_pack && !old_pins.contains_key(&a.project_id) && !was.contains_key(&format!("{}/{}", a.folder(), a.file_name))).map(|a| a.file_name.clone()).collect();
        println!("   {at_pack} mods at the old pack's version, {own} at your own version");
        assert!(theirs.is_empty(), "only the newer pack has {theirs:?}");
        let strange: Vec<String> = came.iter().filter(|r| !was.contains_key(*r) && !in_mods(r) && !r.starts_with("shaderpacks/") && !r.starts_with("resourcepacks/")).cloned().collect();
        assert!(strange.is_empty(), "left from the newer version: {strange:?}");

        println!("== wipe, then undo");
        let before = snap(&root);
        let p3 = plan(&inst, &new, &job).unwrap();
        let o = p3.wipe_decisions(&inst);
        let since = run(&mut inst, &new, &o, &job);
        let clean = snap(&root);
        assert!(!clean.contains_key("kubejs/server_scripts/my_recipes.js") && !clean.contains_key("mods/my-own-mod.jar") && clean.contains_key(&deleted));
        assert_eq!(clean.get("options.txt"), before.get("options.txt"));
        // Windows keeps a file's old spelling (636C0F.snbt, 636c0f.snbt): the
        // content is what counts.
        let lower = |m: Snap| m.into_iter().map(|(k, v)| (k.to_lowercase(), v)).collect::<Snap>();
        let clean = lower(clean);
        let ships = lower(zip_overrides(&p3.new_zip, &p3.prefixes).unwrap().into_iter().collect());
        let wrong: Vec<String> = ships.iter().filter(|(r, h)| !crate::packpicks::survives_wipe(r) && clean.get(*r) != Some(*h)).map(|(r, _)| r.clone()).collect();
        top("pack files that aren't the pack's", &wrong);
        assert!(wrong.is_empty(), "the pack's files are the pack's");
        let extra: Vec<String> = clean.keys().filter(|r| !ships.contains_key(*r) && WIPED.iter().any(|d| r.starts_with(d))).cloned().collect();
        top("left in the wiped folders", &extra);
        undo(&mut inst, since);
        let (gone, came, changed) = differ(&lower(before), &lower(snap(&root)));
        top("missing", &gone);
        top("left over", &came);
        top("different", &changed);
        assert!(gone.is_empty() && came.is_empty() && changed.is_empty(), "undoing a wipe is exact");
    }
}

#[cfg(test)]
mod carry_tests {
    use super::*;

    /// What an update kept as the player's goes to a paired server too:
    /// "Mine", merges, and real edits of files the pack didn't change. A
    /// file a mod only wrote out again, or one where the pack's copy was
    /// taken, doesn't.
    #[test]
    fn what_the_player_kept_is_carried() {
        let mut p = UpdatePlan::sample(0, 0);
        p.files = [
            ("config/mine.toml", FileAction::Conflict),
            ("config/taken.toml", FileAction::Conflict),
            ("config/merged.toml", FileAction::Merge),
            ("config/rewritten.toml", FileAction::KeepYours),
            ("kubejs/server_scripts/edited.js", FileAction::KeepYours),
            ("config/new.toml", FileAction::Add),
        ]
        .iter()
        .map(|(r, a)| FileChange { rel: r.to_string(), action: *a })
        .collect();
        p.merged.insert("config/merged.toml".into(), b"m".to_vec());
        p.your_edits = vec!["kubejs/server_scripts/edited.js".into()];
        let take: HashSet<String> = ["config/taken.toml".to_string()].into();
        let mut o = p.decisions(&take);
        o.carry.sort();
        assert_eq!(o.carry, ["config/merged.toml", "config/mine.toml", "kubejs/server_scripts/edited.js"]);
        // A clean update gives every edit way to the pack: nothing to carry.
        assert!(p.clean_decisions().carry.is_empty(), "{:?}", p.clean_decisions().carry);
    }

    /// The live test (2026-12-18): a changed value in ae2-common.toml and a
    /// changed script count in a compared update as they do in a quick one.
    #[test]
    fn a_changed_value_is_an_edit_and_a_rewrite_is_not() {
        let pack = b"[a]\nx = 1\ny = true\n";
        assert!(really_edited("config/a.toml", b"[a]\nx = 2\ny = true\n", pack));
        assert!(!really_edited("config/a.toml", b"# made by a mod\n[a]\ny = true\nx = 1\nz = 3\n", pack));
        assert!(really_edited("kubejs/server_scripts/a.js", b"a()\nmine()\n", b"a()\n"));
        assert!(!really_edited("kubejs/server_scripts/a.js", b"a()\r\n", b"a()\n"));
        assert!(quest_file("config/ftbquests/quests/chapters/aether.snbt") && !quest_file("config/a.toml"));
    }

    #[test]
    fn both_sides_changes_settle_without_a_question() {
        let conflict = |rel: &str| FileChange { rel: rel.into(), action: FileAction::Conflict };
        let mut files: Vec<FileChange> = [
            "config/a-common.toml",
            "config/b.toml",
            "kubejs/server_scripts/clash.js",
            "kubejs/server_scripts/far.js",
            "config/ftbquests/quests/chapters/c.snbt",
            "config/ftbquests/quests/data.snbt",
            "options.txt",
        ]
        .map(conflict)
        .into();
        let text = |c: Copy, rel: &str| -> Option<&'static str> {
            Some(match (rel, c) {
                ("config/a-common.toml", Copy::Base) => "x = 1\ny = 1\n",
                ("config/a-common.toml", Copy::Yours) => "x = 5\ny = 1\n",
                ("config/a-common.toml", Copy::Theirs) => "x = 2\ny = 2\n",
                // Every change was the mod's own or the pack's already.
                ("config/b.toml", Copy::Base) => "x = 1\n",
                ("config/b.toml", Copy::Yours) => "#Default: 3\nz = 3\nx = 1\n",
                ("config/b.toml", Copy::Theirs) => "x = 2\n",
                ("kubejs/server_scripts/clash.js", Copy::Base) => "a\n",
                ("kubejs/server_scripts/clash.js", Copy::Yours) => "mine\n",
                ("kubejs/server_scripts/clash.js", Copy::Theirs) => "pack\n",
                ("kubejs/server_scripts/far.js", Copy::Base) => "1\n2\n3\n4\n5\n",
                ("kubejs/server_scripts/far.js", Copy::Yours) => "me\n2\n3\n4\n5\n",
                ("kubejs/server_scripts/far.js", Copy::Theirs) => "1\n2\n3\n4\npack\n",
                ("config/ftbquests/quests/chapters/c.snbt", Copy::Base) => "{ quests: [ { id: \"A\" } ] }",
                ("config/ftbquests/quests/chapters/c.snbt", Copy::Yours) => "{ quests: [ { id: \"A\" } { id: \"ME\" } ] }",
                ("config/ftbquests/quests/chapters/c.snbt", Copy::Theirs) => "{ quests: [ { id: \"A\" } { id: \"B\" } ] }",
                ("config/ftbquests/quests/data.snbt", Copy::Base) => "{ a: 1 }",
                ("config/ftbquests/quests/data.snbt", Copy::Yours) => "{ a: 1, b: 1 }",
                ("config/ftbquests/quests/data.snbt", Copy::Theirs) => "{ a: 2 }",
                _ => return None,
            })
        };
        let s = settle(&mut files, |c, r| text(c, r).map(|t| t.as_bytes().to_vec()), |_| false);
        let act = |r: &str| files.iter().find(|f| f.rel == r).unwrap().action;
        let why = |r: &str| s.stayed.iter().find(|x| x.rel == r).map(|x| x.why);
        let out = |r: &str| String::from_utf8(s.merged[r].clone()).unwrap();
        assert_eq!((act("config/a-common.toml"), why("config/a-common.toml")), (FileAction::Merge, Some(Why::Settings)));
        assert_eq!(out("config/a-common.toml"), "x = 5\ny = 2\n");
        assert_eq!((act("config/b.toml"), why("config/b.toml")), (FileAction::Update, None));
        assert!(s.quiet.contains(&"config/b.toml".to_string()));
        assert_eq!((act("kubejs/server_scripts/clash.js"), why("kubejs/server_scripts/clash.js")), (FileAction::Conflict, Some(Why::File)));
        assert_eq!((act("kubejs/server_scripts/far.js"), why("kubejs/server_scripts/far.js")), (FileAction::Merge, Some(Why::Merged)));
        assert_eq!(out("kubejs/server_scripts/far.js"), "me\n2\n3\n4\npack\n");
        assert_eq!((act("config/ftbquests/quests/chapters/c.snbt"), why("config/ftbquests/quests/chapters/c.snbt")), (FileAction::Merge, Some(Why::Quests)));
        assert!(out("config/ftbquests/quests/chapters/c.snbt").contains("\"B\"") && out("config/ftbquests/quests/chapters/c.snbt").contains("\"ME\""));
        assert_eq!((act("config/ftbquests/quests/data.snbt"), why("config/ftbquests/quests/data.snbt")), (FileAction::Update, None));
        assert_eq!((act("options.txt"), why("options.txt")), (FileAction::Conflict, None));
        // What's left a conflict is yours: nothing is taken by default.
        let mut p = UpdatePlan::sample(0, 0);
        (p.base_known, p.files) = (true, files);
        assert!(p.default_take().is_empty() && !p.needs_say());
    }

    #[test]
    fn deleted_scripts_and_merged_texts_stay_out() {
        let root = std::env::temp_dir().join(format!("hopper-left-out-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let lang = "config/ftbquests/quests/lang/en_us/";
        fs::create_dir_all(root.join(lang)).unwrap();
        for n in ["a", "b"] {
            fs::write(root.join(format!("{lang}{n}.snbt_merged")), "").unwrap();
        }
        let add = |rel: &str| FileChange { rel: rel.to_string(), action: FileAction::Add };
        let (a, b, c) = (format!("{lang}a.snbt"), format!("{lang}b.snbt"), format!("{lang}c.snbt"));
        let side = |v: &str| -> HashMap<String, String> {
            [("kubejs/server_scripts/gone.js", "1"), ("config/reset.toml", "1"), (&a, "1"), (&b, v), (&c, "1")].into_iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()
        };
        let (old, mut new) = (side("1"), side("2"));
        new.insert("kubejs/server_scripts/new.js".into(), "1".into());
        let mut files: Vec<FileChange> = ["kubejs/server_scripts/gone.js", "kubejs/server_scripts/new.js", "config/reset.toml", &a, &b, &c].map(add).into();
        let mut leave = Vec::new();
        let said = left_out(&mut files, &old, &new, &root, &mut leave);
        assert_eq!(said.iter().map(|s| (s.rel.as_str(), s.why)).collect::<Vec<_>>(), [("kubejs/server_scripts/gone.js", Why::Deleted)]);
        assert_eq!(leave, ["kubejs/server_scripts/gone.js".to_string(), a]);
        // New scripts, a config deleted to reset it, a text the pack changed
        // and one that was never merged all arrive.
        assert_eq!(files.len(), 4);
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_wipe_takes_what_you_added_and_leaves_your_own_things() {
        let root = std::env::temp_dir().join(format!("hopper-wipe-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let gone = ["config/mine.toml", "kubejs/server_scripts/mine.js", "resourcepacks/mine.zip", "mods/hand.jar"];
        let stay = [
            "options.txt",
            "servers.dat",
            "saves/W/level.dat",
            "screenshots/a.png",
            "config/xaero/minimap/settings.txt",
            "config/sodium-options.json",
            "journeymap/data/x.json",
            "shaderpacks/x.zip.txt",
            "config/pack.toml",
        ];
        for rel in gone.iter().chain(&stay) {
            fs::create_dir_all(root.join(rel).parent().unwrap()).unwrap();
            fs::write(root.join(rel), "x").unwrap();
        }
        let inst = Instance { root: root.clone(), ..Default::default() };
        let mut p = UpdatePlan::sample(0, 0);
        p.base_known = true;
        p.same = vec!["config/pack.toml".into()];
        p.files = vec![FileChange { rel: "options.txt".into(), action: FileAction::Conflict }, FileChange { rel: "kubejs/edited.js".into(), action: FileAction::Merge }];
        p.merged.insert("kubejs/edited.js".into(), b"both".to_vec());
        let o = p.wipe_decisions(&inst);
        let mut out = o.remove.clone();
        out.sort();
        let mut want: Vec<String> = gone.iter().map(|s| s.to_string()).collect();
        want.sort();
        assert_eq!(out, want);
        assert!(o.wipe && o.write.is_empty() && o.skip.contains("options.txt") && !o.skip.contains("kubejs/edited.js"));
        fs::remove_dir_all(&root).unwrap();
    }
}
