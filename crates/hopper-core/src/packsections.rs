//! How "Keep my changes" lays out the files a pack update asks about, so
//! Hopper desktop and Hopper Server's web UI read the same: game and mod
//! settings on their own, pack content (quests, scripts, default configs)
//! folded into folders, each file with a readable name.

use crate::packdiff::{self, FileAction, UpdatePlan};

/// A folder of pack content, as the update dialog folds it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, serde::Serialize)]
pub enum Folder {
    FtbQuests,
    Heracles,
    KubeJs,
    CraftTweaker,
    DefaultConfigs,
    Other,
}

impl Folder {
    /// The group's title: "FTB Quests · quest chapters".
    pub fn label(self) -> &'static str {
        match self {
            Folder::FtbQuests => "FTB Quests · quest chapters",
            Folder::Heracles => "Heracles · quests",
            Folder::KubeJs => "KubeJS · scripts",
            Folder::CraftTweaker => "CraftTweaker · scripts",
            Folder::DefaultConfigs => "Default configs for new worlds",
            Folder::Other => "Other pack content",
        }
    }

    /// What a count of its files is called: "410 quest chapters".
    fn noun(self) -> &'static str {
        match self {
            Folder::FtbQuests => "quest chapters",
            Folder::Heracles => "quests",
            Folder::KubeJs | Folder::CraftTweaker => "scripts",
            Folder::DefaultConfigs => "default configs",
            Folder::Other => "more",
        }
    }

    /// A stable id for the web UI.
    pub fn key(self) -> &'static str {
        match self {
            Folder::FtbQuests => "ftbquests",
            Folder::Heracles => "heracles",
            Folder::KubeJs => "kubejs",
            Folder::CraftTweaker => "crafttweaker",
            Folder::DefaultConfigs => "defaultconfigs",
            Folder::Other => "other",
        }
    }
}

/// The folder `rel` is folded into.
pub fn folder_of(rel: &str) -> Folder {
    let r = rel.to_ascii_lowercase();
    if r.starts_with("config/ftbquests/") {
        Folder::FtbQuests
    } else if r.starts_with("config/heracles/") {
        Folder::Heracles
    } else if r.starts_with("kubejs/") {
        Folder::KubeJs
    } else if r.starts_with("scripts/") {
        Folder::CraftTweaker
    } else if r.starts_with("defaultconfigs/") {
        Folder::DefaultConfigs
    } else {
        Folder::Other
    }
}

/// Files of one folder, in the order they came.
#[derive(Clone, Debug, PartialEq, serde::Serialize)]
pub struct FolderGroup {
    pub folder: Folder,
    pub key: &'static str,
    pub label: &'static str,
    pub rels: Vec<String>,
}

/// `rels` folded into folders: the named ones first, "Other pack content"
/// last; empty folders are left out.
pub fn folder_groups<'a>(rels: impl IntoIterator<Item = &'a str>) -> Vec<FolderGroup> {
    let mut by: std::collections::BTreeMap<Folder, Vec<String>> = Default::default();
    for r in rels {
        by.entry(folder_of(r)).or_default().push(r.to_string());
    }
    by.into_iter().map(|(folder, rels)| FolderGroup { folder, key: folder.key(), label: folder.label(), rels }).collect()
}

/// "410 quest chapters, 316 scripts, 142 default configs, 211 more"; a
/// list with nothing but other files says "211 files".
pub fn breakdown(groups: &[FolderGroup]) -> String {
    let mut parts: Vec<(&str, usize)> = Vec::new();
    for g in groups {
        let noun = if g.folder == Folder::Other && groups.len() == 1 { "files" } else { g.folder.noun() };
        match parts.iter_mut().find(|(n, _)| *n == noun) {
            Some(p) => p.1 += g.rels.len(),
            None => parts.push((noun, g.rels.len())),
        }
    }
    // One of a plural noun drops its "s": "1 quest chapter", "1 file"; "1 more" stays.
    parts.iter().map(|(noun, n)| format!("{n} {}", if *n == 1 { noun.strip_suffix('s').unwrap_or(noun) } else { noun })).collect::<Vec<_>>().join(", ")
}

/// A file's name as words: "config/ftbquests/quests/chapters/getting_started.snbt"
/// reads "Getting started", "customOres.js" "Custom ores".
pub fn friendly_name(rel: &str) -> String {
    let file = rel.rsplit('/').next().unwrap_or(rel);
    let stem = match file.find('.') {
        Some(0) | None => file,
        Some(i) => &file[..i],
    };
    let mut words: Vec<String> = Vec::new();
    let mut cur = String::new();
    let mut prev_lower = false;
    for c in stem.chars() {
        if matches!(c, '_' | '-' | ' ' | '.') {
            if !cur.is_empty() {
                words.push(std::mem::take(&mut cur));
            }
            prev_lower = false;
            continue;
        }
        // camelCase splits; "JEI" stays whole.
        if c.is_uppercase() && prev_lower && !cur.is_empty() {
            words.push(std::mem::take(&mut cur));
        }
        prev_lower = c.is_lowercase() || c.is_ascii_digit();
        cur.push(c);
    }
    if !cur.is_empty() {
        words.push(cur);
    }
    if words.is_empty() {
        return file.to_string();
    }
    let words: Vec<String> = words
        .into_iter()
        .enumerate()
        .map(|(i, w)| {
            // "Ores" after a camel split reads lower case; "JEI" stays.
            let caps = w.chars().filter(|c| c.is_uppercase()).count();
            let w = if caps == 1 && w.chars().next().is_some_and(char::is_uppercase) { w.to_lowercase() } else { w };
            if i == 0 {
                let mut c = w.chars();
                c.next().map(|f| f.to_uppercase().chain(c).collect()).unwrap_or_default()
            } else {
                w
            }
        })
        .collect();
    words.join(" ")
}

/// The files of an update that ask for a pick, split as the dialog shows
/// them: game and mod settings, and pack content (folded into folders).
#[derive(Clone, Debug, Default, PartialEq, serde::Serialize)]
pub struct Sections {
    pub settings: Vec<String>,
    pub content: Vec<FolderGroup>,
}

impl Sections {
    pub fn of(plan: &UpdatePlan) -> Sections {
        let (content, settings): (Vec<&str>, Vec<&str>) =
            plan.conflicts().map(|f| f.rel.as_str()).partition(|r| packdiff::pack_content(r));
        Sections { settings: settings.into_iter().map(str::to_string).collect(), content: folder_groups(content) }
    }

    /// Every pack content file, folder by folder.
    pub fn content_rels(&self) -> impl Iterator<Item = &String> {
        self.content.iter().flat_map(|g| &g.rels)
    }
}

/// Files only the pack changed (you never edited them): they take the
/// pack's copy without asking. Shown folded once compared.
pub fn pack_only(plan: &UpdatePlan) -> Vec<FolderGroup> {
    folder_groups(plan.files.iter().filter(|f| f.action == FileAction::Update).map(|f| f.rel.as_str()))
}

/// The pack version as people say it: "8.7" for "All-the-Mods-10-8.7.zip",
/// else its display name.
pub fn version_tag(file_name: &str, display_name: &str) -> String {
    let stem = file_name.strip_suffix(".zip").or_else(|| file_name.strip_suffix(".mrpack")).unwrap_or(file_name);
    let v = crate::scan::short_version(&format!("{stem}.jar"));
    if v.is_empty() { display_name.to_string() } else { v }
}

/// The footer's "After update" line: "3 mine · 1 pack's · 2 both · undo
/// from History" (the server's instead of mine on a server).
pub fn after_line(mine: usize, pack: usize, both: usize, server: bool) -> String {
    let mut parts = Vec::new();
    if mine > 0 {
        parts.push(format!("{mine} {}", if server { "the server's" } else { "mine" }));
    }
    if pack > 0 {
        parts.push(format!("{pack} pack's"));
    }
    if both > 0 {
        parts.push(format!("{both} both"));
    }
    parts.push("undo from History".into());
    parts.join(" · ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folders() {
        assert_eq!(folder_of("config/ftbquests/quests/chapters/a.snbt"), Folder::FtbQuests);
        assert_eq!(folder_of("kubejs/server_scripts/ores.js"), Folder::KubeJs);
        assert_eq!(folder_of("defaultconfigs/x.toml"), Folder::DefaultConfigs);
        assert_eq!(folder_of("scripts/recipes.zs"), Folder::CraftTweaker);
        assert_eq!(folder_of("config/heracles/quests/a.json"), Folder::Heracles);
        assert_eq!(folder_of("config/paxi/datapacks/a.zip"), Folder::Other);
    }

    #[test]
    fn groups_in_order_and_breakdown() {
        let g = folder_groups(["config/paxi/a", "kubejs/a.js", "config/ftbquests/quests/b.snbt", "kubejs/b.js", "scripts/c.zs"]);
        let keys: Vec<_> = g.iter().map(|g| g.key).collect();
        assert_eq!(keys, ["ftbquests", "kubejs", "crafttweaker", "other"]);
        assert_eq!(g[1].rels, ["kubejs/a.js", "kubejs/b.js"]);
        // KubeJS and CraftTweaker scripts add up.
        assert_eq!(breakdown(&g), "1 quest chapter, 3 scripts, 1 more");
        assert_eq!(breakdown(&folder_groups(["config/a.toml"])), "1 file");
        assert_eq!(breakdown(&folder_groups(["config/a.toml", "config/b.toml"])), "2 files");
        assert_eq!(breakdown(&[]), "");
    }

    #[test]
    fn friendly_names() {
        assert_eq!(friendly_name("config/ftbquests/quests/chapters/getting_started.snbt"), "Getting started");
        assert_eq!(friendly_name("kubejs/server_scripts/customOres.js"), "Custom ores");
        assert_eq!(friendly_name("config/jei/jei-client.ini"), "Jei client");
        assert_eq!(friendly_name("config/JEI_client.toml"), "JEI client");
        assert_eq!(friendly_name("defaultconfigs/mekanism-world.toml"), "Mekanism world");
        assert_eq!(friendly_name("options.txt"), "Options");
        assert_eq!(friendly_name("config/.hidden"), "Hidden");
        assert_eq!(friendly_name("chapter2.snbt"), "Chapter2");
    }

    #[test]
    fn sections_split_settings_from_content() {
        let mut p = UpdatePlan::sample(0, 0);
        p.files = ["config/jei/jei-client.ini", "kubejs/a.js", "options.txt", "config/ftbquests/quests/x.snbt"]
            .iter()
            .map(|r| packdiff::FileChange { rel: r.to_string(), action: FileAction::Conflict })
            .chain([packdiff::FileChange { rel: "kubejs/b.js".into(), action: FileAction::Update }])
            .collect();
        let s = Sections::of(&p);
        assert_eq!(s.settings, ["config/jei/jei-client.ini", "options.txt"]);
        assert_eq!(s.content.iter().map(|g| g.key).collect::<Vec<_>>(), ["ftbquests", "kubejs"]);
        assert_eq!(s.content_rels().count(), 2);
        let only = pack_only(&p);
        assert_eq!(only.len(), 1);
        assert_eq!(only[0].rels, ["kubejs/b.js"]);
    }

    #[test]
    fn version_tags() {
        assert_eq!(version_tag("All-the-Mods-10-8.7.zip", "All the Mods 10-8.7"), "8.7");
        assert_eq!(version_tag("TNP-Limitless-8-1.78.1.zip", "x"), "1.78.1");
        assert_eq!(version_tag("pack.zip", "Pack 2"), "Pack 2");
    }

    #[test]
    fn after_lines() {
        assert_eq!(after_line(3, 1, 2, false), "3 mine · 1 pack's · 2 both · undo from History");
        assert_eq!(after_line(1, 1084, 0, false), "1 mine · 1084 pack's · undo from History");
        assert_eq!(after_line(2, 0, 0, true), "2 the server's · undo from History");
    }
}
