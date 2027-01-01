//! "Restart to load": which mods and packs changed while a game or server
//! runs, so its chip can say what the restart will load.
//!
//! The disk watch keeps a stamp of what a run started with
//! ([`crate::disk_watch::content_stamp`]: each jar, zip or pack folder in
//! mods, resourcepacks and shaderpacks, with its size). [`rows`] compares
//! that with the stamp now and names each difference once. What is known of
//! the mods (names, icons, projects) comes from the instance's entries; a
//! jar nothing knows shows its file name. A version is shown only when both
//! file names carry one; nobody is named unless History noted who did it.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;

use crate::instances::Addon;

/// What happened to one mod or pack since the run started.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Added,
    Updated,
    TurnedOff,
    TurnedOn,
    Removed,
}

impl Kind {
    /// The chip's word for it.
    pub fn label(self) -> &'static str {
        match self {
            Kind::Added => "Added",
            Kind::Updated => "Updated",
            Kind::TurnedOff => "Turned off",
            Kind::TurnedOn => "Turned on",
            Kind::Removed => "Removed",
        }
    }
}

/// One line of the list.
#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    pub kind: Kind,
    /// The mod's name, or its file name when nothing knows it.
    pub name: String,
    /// The file as it is now (as it was, for a removed one), without `.disabled`.
    pub file: String,
    pub icon: String,
    /// Its CurseForge or Modrinth project for the mod page, 0 when unknown.
    pub project: u64,
    /// An update's old and new version, only when both file names carry one
    /// and they differ; empty otherwise.
    pub from: String,
    pub to: String,
    /// Who did it, only when History says another person did.
    pub by: Option<String>,
}

/// What is known of one jar or pack file.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Known {
    /// Its folder and name without `.disabled`, as the stamp has it
    /// ("mods/jade-1.2.jar"), lower case.
    pub key: String,
    pub name: String,
    pub icon: String,
    /// For its mod page ([`Addon::shown_project`]).
    pub project: u64,
    /// The mod it is, whichever file: `p:<project>` or `m:<modrinth slug>`;
    /// empty when the file isn't identified.
    pub id: String,
}

/// The entries of an instance, to look names up by file.
pub fn known_of(addons: &[Addon]) -> Vec<Known> {
    addons
        .iter()
        .map(|a| {
            let id = if a.project_id != 0 {
                format!("p:{}", a.project_id)
            } else if !a.mr_project.is_empty() {
                format!("m:{}", a.mr_project.to_lowercase())
            } else {
                String::new()
            };
            Known { key: key_of(a.folder(), &a.file_name), name: a.name.clone(), icon: a.icon.clone(), project: a.shown_project(), id }
        })
        .collect()
}

fn key_of(folder: &str, file: &str) -> String {
    format!("{folder}/{}", file.trim_end_matches(".disabled")).to_lowercase()
}

/// A file of the stamp.
struct File {
    key: String,
    /// Its name as written, without `.disabled`.
    file: String,
    on: bool,
    size: u64,
}

fn files(stamp: &BTreeSet<(String, u64)>) -> BTreeMap<String, File> {
    let mut out: BTreeMap<String, File> = BTreeMap::new();
    for (path, size) in stamp {
        let on = !path.ends_with(".disabled");
        let (folder, name) = path.split_once('/').unwrap_or(("", path));
        let file = name.trim_end_matches(".disabled").to_string();
        let key = key_of(folder, name);
        // x.jar beside x.jar.disabled: the one that is on is what the game loads.
        if out.get(&key).is_some_and(|f| f.on && !on) {
            continue;
        }
        out.insert(key.clone(), File { key, file, on, size: *size });
    }
    out
}

/// "1.2.3" for a file name, when it has one.
fn version(file: &str) -> String {
    crate::scan::short_version(file)
}

/// The mod a file is without its version: what pairs an old file with a
/// new one when no entry names the project.
fn stem(f: &File) -> String {
    let (folder, _) = f.key.split_once('/').unwrap_or(("", ""));
    let lower = f.file.to_lowercase();
    let bare = lower.strip_suffix(".zip").unwrap_or(&lower);
    format!("{folder}/{}", crate::scan::strip_version_suffix(bare))
}

/// The changes between two stamps, one row per mod: an update is one row
/// (matched by project when `known` has one, else by the file name without
/// its version), a jar turned off or on is one row, and a mod put back as it
/// was isn't there. A file added or removed while turned off changes
/// nothing the game loads, so it has no row. `by` says who did what, by file
/// name (lower case, without `.disabled`; see [`actors_since`]).
pub fn rows(start: &BTreeSet<(String, u64)>, now: &BTreeSet<(String, u64)>, known: &[Known], by: &HashMap<String, String>) -> Vec<Row> {
    if start == now {
        return Vec::new();
    }
    let (then, nowf) = (files(start), files(now));
    let info: HashMap<&str, &Known> = known.iter().map(|k| (k.key.as_str(), k)).collect();
    let who = |keys: &[&str]| -> Option<String> {
        keys.iter().find_map(|k| {
            let file = k.rsplit('/').next().unwrap_or(k);
            by.get(*k).or_else(|| by.get(file)).filter(|n| !n.is_empty()).cloned()
        })
    };
    let row = |kind: Kind, old: Option<&File>, new: Option<&File>| -> Row {
        let shown = new.or(old).expect("a row has a file");
        let k = new.and_then(|f| info.get(f.key.as_str())).or_else(|| old.and_then(|f| info.get(f.key.as_str())));
        let (from, to) = match (kind, old, new) {
            (Kind::Updated, Some(o), Some(n)) => {
                let (a, b) = (version(&o.file), version(&n.file));
                if !a.is_empty() && !b.is_empty() && a != b { (a, b) } else { Default::default() }
            }
            _ => Default::default(),
        };
        let keys: Vec<&str> = new.iter().chain(old.iter()).map(|f| f.key.as_str()).collect();
        Row {
            kind,
            name: k.map(|k| k.name.clone()).filter(|n| !n.is_empty()).unwrap_or_else(|| shown.file.clone()),
            file: shown.file.clone(),
            icon: k.map(|k| k.icon.clone()).unwrap_or_default(),
            project: k.map_or(0, |k| k.project),
            from,
            to,
            by: who(&keys),
        }
    };
    // What each pair of an old and a new file means, by whether each is on.
    let pair = |old: &File, new: &File| -> Option<Kind> {
        match (old.on, new.on) {
            (true, true) => Some(Kind::Updated),
            (true, false) => Some(Kind::TurnedOff),
            (false, true) => Some(Kind::TurnedOn),
            (false, false) => None,
        }
    };

    let mut out = Vec::new();
    // The same file in both.
    for (key, new) in &nowf {
        let Some(old) = then.get(key) else { continue };
        let kind = match (old.on, new.on) {
            (true, true) if old.size != new.size => Some(Kind::Updated),
            (true, true) | (false, false) => None,
            _ => pair(old, new),
        };
        if let Some(kind) = kind {
            out.push(row(kind, Some(old), Some(new)));
        }
    }
    // Files gone and files new: the same mod in another file is one row.
    let mut gone: Vec<&File> = then.iter().filter(|(k, _)| !nowf.contains_key(*k)).map(|(_, f)| f).collect();
    let mut new: Vec<&File> = nowf.iter().filter(|(k, _)| !then.contains_key(*k)).map(|(_, f)| f).collect();
    let identity = |f: &File| info.get(f.key.as_str()).map(|k| k.id.clone()).filter(|i| !i.is_empty());
    // By project first, then by name without version.
    for by_project in [true, false] {
        let mut i = 0;
        while i < gone.len() {
            let found = new.iter().position(|n| {
                if by_project {
                    identity(gone[i]).is_some() && identity(gone[i]) == identity(n)
                } else {
                    stem(gone[i]) == stem(n)
                }
            });
            match found {
                Some(j) => {
                    let (old, n) = (gone.remove(i), new.remove(j));
                    if let Some(kind) = pair(old, n) {
                        out.push(row(kind, Some(old), Some(n)));
                    }
                }
                None => i += 1,
            }
        }
    }
    for f in gone.into_iter().filter(|f| f.on) {
        out.push(row(Kind::Removed, Some(f), None));
    }
    for f in new.into_iter().filter(|f| f.on) {
        out.push(row(Kind::Added, None, Some(f)));
    }
    out.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()).then(a.file.cmp(&b.file)));
    out
}

/// Whether the game would load something other than it did: [`rows`] isn't
/// empty. Needs no names, so it is cheap enough to ask of every server on
/// every refresh.
pub fn differs(start: &BTreeSet<(String, u64)>, now: &BTreeSet<(String, u64)>) -> bool {
    start != now && !rows(start, now, &[], &HashMap::new()).is_empty()
}

/// "5 changes load after a restart".
pub fn title(n: usize) -> String {
    if n == 1 { "1 change loads after a restart".to_string() } else { format!("{n} changes load after a restart") }
}

/// Who changed each file since `since` (unix seconds), as History noted it:
/// file name (lower case, without `.disabled`) → the person's name, empty
/// for you. Only History folders from then on are read, so it stays small
/// however long the history is. The newest action on a file wins, so a mod
/// Mia changed and you changed again isn't Mia's.
pub fn actors_since(root: &Path, since: i64) -> HashMap<String, String> {
    let mut folders: Vec<(i64, std::path::PathBuf)> = std::fs::read_dir(root.join(crate::sync::BACKUP_DIR))
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| Some((e.file_name().to_string_lossy().parse::<i64>().ok()?, e.path())))
        .filter(|(when, _)| *when >= since)
        .collect();
    folders.sort_by_key(|(when, _)| *when);
    let mut out = HashMap::new();
    for (_, dir) in folders {
        for (name, tag) in crate::actor::read_tags(&dir) {
            out.insert(name.trim_end_matches(".disabled").to_lowercase(), tag.who.name);
        }
        for r in crate::actor::read_records(&dir) {
            if matches!(r.did, crate::actor::Did::Added | crate::actor::Did::On | crate::actor::Did::Off) {
                out.insert(r.addon.file_name.trim_end_matches(".disabled").to_lowercase(), r.who.name);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stamp(files: &[(&str, u64)]) -> BTreeSet<(String, u64)> {
        files.iter().map(|(n, s)| (n.to_string(), *s)).collect()
    }

    fn known(file: &str, name: &str, project: u64) -> Known {
        Known { key: file.to_lowercase(), name: name.into(), icon: format!("https://img/{project}.png"), project, id: if project == 0 { String::new() } else { format!("p:{project}") } }
    }

    fn none() -> HashMap<String, String> {
        HashMap::new()
    }

    #[test]
    fn nothing_changed_nothing_listed() {
        let s = stamp(&[("mods/a.jar", 10)]);
        assert!(rows(&s, &s, &[], &none()).is_empty());
        assert!(!differs(&s, &s));
    }

    #[test]
    fn an_update_is_one_row_with_both_versions() {
        let start = stamp(&[("mods/jade-1.21-15.9.2.jar", 10), ("mods/keep.jar", 5)]);
        let now = stamp(&[("mods/jade-1.21-15.10.0.jar", 12), ("mods/keep.jar", 5)]);
        let k = [known("mods/jade-1.21-15.9.2.jar", "Jade", 324717), known("mods/jade-1.21-15.10.0.jar", "Jade", 324717)];
        let r = rows(&start, &now, &k, &none());
        assert_eq!(r.len(), 1);
        assert_eq!((r[0].kind, r[0].name.as_str(), r[0].from.as_str(), r[0].to.as_str()), (Kind::Updated, "Jade", "15.9.2", "15.10.0"));
        assert_eq!(r[0].project, 324717);
        assert_eq!(r[0].icon, "https://img/324717.png");
    }

    #[test]
    fn an_update_pairs_by_project_even_when_the_file_names_differ_a_lot() {
        let start = stamp(&[("mods/Old Name.jar", 10)]);
        let now = stamp(&[("mods/completely-new-2.0.jar", 11)]);
        let k = [known("mods/Old Name.jar", "Thing", 7), known("mods/completely-new-2.0.jar", "Thing", 7)];
        let r = rows(&start, &now, &k, &none());
        assert_eq!(r.len(), 1);
        assert_eq!(r[0].kind, Kind::Updated);
        // Only one file name has a version: none is invented.
        assert_eq!((r[0].from.as_str(), r[0].to.as_str()), ("", ""));
    }

    #[test]
    fn an_update_of_an_unknown_jar_pairs_by_name_without_version() {
        let start = stamp(&[("mods/mystery-1.0.0.jar", 10)]);
        let now = stamp(&[("mods/mystery-1.1.0.jar", 11)]);
        let r = rows(&start, &now, &[], &none());
        assert_eq!(r.len(), 1);
        assert_eq!((r[0].kind, r[0].name.as_str(), r[0].from.as_str(), r[0].to.as_str()), (Kind::Updated, "mystery-1.1.0.jar", "1.0.0", "1.1.0"));
    }

    #[test]
    fn the_same_file_with_new_content_is_an_update_without_versions() {
        let start = stamp(&[("mods/a-1.0.jar", 10)]);
        let now = stamp(&[("mods/a-1.0.jar", 12)]);
        let r = rows(&start, &now, &[], &none());
        assert_eq!((r.len(), r[0].kind, r[0].from.as_str()), (1, Kind::Updated, ""));
    }

    #[test]
    fn off_and_on_are_not_removed_and_added() {
        let start = stamp(&[("mods/a.jar", 10), ("mods/b.jar.disabled", 20)]);
        let now = stamp(&[("mods/a.jar.disabled", 10), ("mods/b.jar", 20)]);
        let r = rows(&start, &now, &[], &none());
        assert_eq!(r.iter().map(|r| (r.name.as_str(), r.kind)).collect::<Vec<_>>(), vec![("a.jar", Kind::TurnedOff), ("b.jar", Kind::TurnedOn)]);
    }

    #[test]
    fn a_mod_changed_back_leaves_the_list() {
        let start = stamp(&[("mods/a.jar", 10)]);
        let off = stamp(&[("mods/a.jar.disabled", 10)]);
        assert_eq!(rows(&start, &off, &[], &none()).len(), 1);
        assert!(rows(&start, &start, &[], &none()).is_empty());
        let gone = stamp(&[]);
        assert_eq!(rows(&start, &gone, &[], &none())[0].kind, Kind::Removed);
    }

    #[test]
    fn added_and_removed() {
        let start = stamp(&[("mods/old.jar", 10)]);
        let now = stamp(&[("mods/new.jar", 11)]);
        let r = rows(&start, &now, &[], &none());
        assert_eq!(r.iter().map(|r| (r.name.as_str(), r.kind)).collect::<Vec<_>>(), vec![("new.jar", Kind::Added), ("old.jar", Kind::Removed)]);
    }

    #[test]
    fn a_mod_added_or_removed_while_off_changes_nothing_the_game_loads() {
        let start = stamp(&[("mods/off.jar.disabled", 10)]);
        let now = stamp(&[("mods/new.jar.disabled", 11)]);
        assert!(rows(&start, &now, &[], &none()).is_empty());
        assert!(!differs(&start, &now));
        // The stamp does differ: the chip no longer follows it alone.
        assert_ne!(start, now);
    }

    #[test]
    fn an_update_that_arrives_turned_off_is_turned_off() {
        let start = stamp(&[("mods/x-1.0.jar", 10)]);
        let now = stamp(&[("mods/x-2.0.jar.disabled", 11)]);
        let r = rows(&start, &now, &[], &none());
        assert_eq!(r.len(), 1);
        assert_eq!(r[0].kind, Kind::TurnedOff);
        // And the other way round: an off copy replaced by a new one that is on.
        let r = rows(&now, &start, &[], &none());
        assert_eq!(r[0].kind, Kind::TurnedOn);
    }

    #[test]
    fn packs_and_shaders_are_listed_too() {
        let start = stamp(&[("resourcepacks/Faithful.zip", 1)]);
        let now = stamp(&[("resourcepacks/Faithful.zip", 1), ("shaderpacks/BSL.zip", 2), ("resourcepacks/Folder", 0)]);
        let r = rows(&start, &now, &[], &none());
        assert_eq!(r.iter().map(|r| (r.name.as_str(), r.kind)).collect::<Vec<_>>(), vec![("BSL.zip", Kind::Added), ("Folder", Kind::Added)]);
    }

    #[test]
    fn a_person_is_named_only_when_history_says_so() {
        let start = stamp(&[("mods/a-1.0.jar", 10), ("mods/b.jar", 5), ("mods/c.jar", 5)]);
        let now = stamp(&[("mods/a-2.0.jar", 11), ("mods/c.jar.disabled", 5), ("mods/d.jar", 6)]);
        let by: HashMap<String, String> = [("a-2.0.jar", "Mia"), ("c.jar", ""), ("b.jar", "Noah")].into_iter().map(|(a, b)| (a.to_string(), b.to_string())).collect();
        let r = rows(&start, &now, &[], &by);
        let by_name = |n: &str| r.iter().find(|r| r.name == n).unwrap().by.clone();
        assert_eq!(by_name("a-2.0.jar"), Some("Mia".into()));
        // Yours (an empty name), or noted by nobody.
        assert_eq!(by_name("c.jar"), None);
        assert_eq!(by_name("d.jar"), None);
        // The removed one is Noah's.
        assert_eq!(by_name("b.jar"), Some("Noah".into()));
    }

    #[test]
    fn titles_count_the_changes() {
        assert_eq!(title(1), "1 change loads after a restart");
        assert_eq!(title(5), "5 changes load after a restart");
    }

    #[test]
    fn history_names_who_since_the_start() {
        let d = std::env::temp_dir().join(format!("hopper-restart-list-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        let folder = |t: i64| d.join(crate::sync::BACKUP_DIR).join(t.to_string());
        let rec = |file: &str, who: crate::actor::Who| crate::actor::Record {
            did: crate::actor::Did::Added,
            key: file.into(),
            addon: Addon { file_name: file.into(), ..Default::default() },
            who,
            batch: String::new(),
            via: String::new(),
            note: String::new(),
            put: false,
            mark: None,
            back: false,
            row: String::new(),
        };
        let write = |t: i64, recs: Vec<crate::actor::Record>| {
            std::fs::create_dir_all(folder(t)).unwrap();
            std::fs::write(folder(t).join(crate::actor::RECORDS_FILE), serde_json::to_vec(&recs).unwrap()).unwrap();
        };
        // Before the run started: not read. Mia's, then yours over it.
        write(50, vec![rec("old.jar", crate::actor::Who::friend("Zed", "z", "g", ""))]);
        write(100, vec![rec("A.jar", crate::actor::Who::friend("Mia", "m", "g", "")), rec("b.jar", crate::actor::Who::friend("Mia", "m", "g", ""))]);
        write(200, vec![rec("a.jar", crate::actor::Who::you())]);
        let m = actors_since(&d, 100);
        assert_eq!(m.get("a.jar").map(String::as_str), Some(""));
        assert_eq!(m.get("b.jar").map(String::as_str), Some("Mia"));
        assert!(!m.contains_key("old.jar"));
        let _ = std::fs::remove_dir_all(&d);
    }
}
