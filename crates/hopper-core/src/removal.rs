//! What removing or turning off mods does to the rest (Hopper desktop and
//! Hopper Server): the mods that stop the game starting without them, the
//! libraries nothing else needs, and the words for both. Removing acts at
//! once: [`Run`] is what the one undo toast counts, [`Change`] is what the
//! banner above the list says until it's fixed.
//!
//! The web UI walks the same [`Graph`] in `ui/src/lib/removeplan.js`; keep
//! the two the same.

use crate::instances::Instance;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};

/// One requirement of a turned-on mod: `file` stops loading once every jar
/// in `any` is gone.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Need {
    pub file: String,
    pub any: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Graph {
    pub needs: Vec<Need>,
    /// (user, what it pulls in) by the download site's project info,
    /// turned-off mods included: what a removal may leave unused.
    pub uses: Vec<(String, String)>,
    /// Display names of jars Hopper doesn't track.
    pub loose: BTreeMap<String, String>,
}

/// What a set of mods going (removed or turned off) does to the rest.
#[derive(Debug, Default, PartialEq)]
pub struct Plan {
    /// Mods that won't load without what's going.
    pub need: Vec<String>,
    /// Libraries nothing staying needs.
    pub spare: Vec<String>,
}

impl Graph {
    /// From the project info alone: at once, without opening any jar.
    pub fn of_projects(inst: &Instance) -> Graph {
        let mut g = Graph::default();
        for b in &inst.addons {
            for &r in b.requires.iter().filter(|r| **r != 0 && **r != b.project_id) {
                let of = || inst.addons.iter().filter(move |a| a.project_id == r && a.file_name != b.file_name);
                g.uses.extend(of().map(|a| (b.file_name.clone(), a.file_name.clone())));
                // Only a mod can stop the game, and only by losing one that's on.
                if b.enabled && b.folder() == "mods" {
                    let mut any: Vec<String> = of().filter(|a| a.enabled).map(|a| a.file_name.clone()).collect();
                    // Only turned-off copies: it already can't load, and removing the
                    // last of them is what the banner should say.
                    if any.is_empty() {
                        any = of().map(|a| a.file_name.clone()).collect();
                    }
                    if !any.is_empty() {
                        g.needs.push(Need { file: b.file_name.clone(), any });
                    }
                }
            }
        }
        g.sort(inst);
        g
    }

    /// The project info and what each jar says it needs (what the loader
    /// checks). Opens every jar: run it off the UI thread.
    pub fn read(inst: &Instance) -> Graph {
        Self::read_with(inst, &[])
    }

    /// [`Self::read`] as it was with `extra` still there: jars that went since
    /// (removed or turned off), each by where it is now and the file name it
    /// had. For a graph that arrives after the change it has to judge.
    pub fn read_with(inst: &Instance, extra: &[(std::path::PathBuf, String)]) -> Graph {
        let mut g = Self::of_projects(inst);
        let dir = inst.mods_dir();
        let tracked = |f: &str| inst.addons.iter().find(|a| a.folder() == "mods" && a.file_name.eq_ignore_ascii_case(f));
        let name = |f: String| tracked(&f).map_or(f, |a| a.file_name.clone());
        // A mod whose requirement is only turned off: it can't load now, and
        // removing that jar is what the banner should say.
        for m in crate::deps::missing(&dir) {
            let Some(off) = m.disabled_provider else { continue };
            let need = Need { file: name(m.file_name), any: vec![name(off.trim_end_matches(".disabled").to_string())] };
            if !g.needs.contains(&need) {
                g.needs.push(need);
            }
        }
        for (file, any) in crate::deps::met_needs_with(&dir, extra) {
            if tracked(&file).is_none() {
                let own = crate::deps::own_ids(&dir.join(&file)).1;
                g.loose.insert(file.clone(), if own.is_empty() { file.clone() } else { own });
            }
            let need = Need { file: name(file), any: any.into_iter().map(name).collect() };
            if !g.needs.contains(&need) {
                g.needs.push(need);
            }
        }
        g.sort(inst);
        g
    }

    /// By the name shown, so the lists read in order.
    fn sort(&mut self, inst: &Instance) {
        let shown = |f: &str| {
            inst.addons
                .iter()
                .find(|a| a.file_name == f && !a.name.is_empty())
                .map(|a| a.name.as_str())
                .or_else(|| self.loose.get(f).map(String::as_str))
                .unwrap_or(f)
                .to_lowercase()
        };
        self.needs.sort_by_cached_key(|n| (shown(&n.file), n.file.clone()));
        self.uses.sort_by_cached_key(|(_, lib)| (shown(lib), lib.clone()));
    }

    /// Adds what `other` knows (a graph read after an earlier change), so
    /// the walk covers every file that went since.
    pub fn merge(&mut self, other: Graph) {
        for n in other.needs {
            if !self.needs.contains(&n) {
                self.needs.push(n);
            }
        }
        for u in other.uses {
            if !self.uses.contains(&u) {
                self.uses.push(u);
            }
        }
        for (k, v) in other.loose {
            self.loose.entry(k).or_insert(v);
        }
    }

    /// What `going` (removed or turned off) does to the rest.
    pub fn plan(&self, going: &[String]) -> Plan {
        let going: HashSet<&str> = going.iter().map(String::as_str).collect();
        let mut found = HashSet::new();
        let need: Vec<&str> = self
            .needs
            .iter()
            .filter(|n| n.any.iter().all(|f| going.contains(f.as_str())))
            .map(|n| n.file.as_str())
            .filter(|f| !going.contains(f) && found.insert(*f))
            .collect();
        let mut seen = HashSet::new();
        let spare: Vec<&str> = self
            .uses
            .iter()
            .map(|(_, lib)| lib.as_str())
            .filter(|lib| seen.insert(*lib) && !going.contains(lib) && !need.contains(lib))
            .filter(|lib| {
                let goes = |f: &str| f == *lib || going.contains(f);
                let users = || self.uses.iter().filter(|(_, l)| l == lib).map(|(u, _)| u.as_str());
                users().any(|u| u != *lib && going.contains(u))
                    && users().all(goes)
                    && self.needs.iter().filter(|n| n.any.iter().any(|f| f == lib)).all(|n| goes(&n.file))
            })
            .collect();
        Plan { need: need.into_iter().map(str::to_string).collect(), spare: spare.into_iter().map(str::to_string).collect() }
    }
}

// ---- the toast: one run of removals ------------------------------------

/// What a removal took out, for "Removed 3 packs".
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Noun {
    Mod,
    Pack,
    File,
}

impl Noun {
    fn many(self) -> &'static str {
        match self {
            Noun::Mod => "mods",
            Noun::Pack => "packs",
            Noun::File => "files",
        }
    }
}

/// Who else gets a change: "Weekend crew and 3 friends".
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reach {
    pub who: String,
    /// A group or several friends: "get", not "gets".
    pub many: bool,
}

impl Reach {
    /// The toast's muted line.
    pub fn line(&self) -> String {
        format!("{} {} this too.", self.who, if self.many { "get" } else { "gets" })
    }
}

/// Everything removed while one undo toast stays open. A removal while it's
/// open joins it: the toast counts up and Undo puts the whole run back. Each
/// removal is still its own step in History. `T` is what Undo needs for one
/// removal (where the file went, or the panel's token).
#[derive(Clone, Debug)]
pub struct Run<T> {
    pub items: Vec<T>,
    names: Vec<(String, Noun)>,
    pub reach: Option<Reach>,
}

impl<T> Default for Run<T> {
    fn default() -> Self {
        Run { items: Vec::new(), names: Vec::new(), reach: None }
    }
}

impl<T> Run<T> {
    /// One removal: the files it took out (`names`, one per file) and what
    /// puts them back. The newest word on who gets it wins.
    pub fn join(&mut self, items: Vec<T>, names: Vec<(String, Noun)>, reach: Option<Reach>) {
        self.items.extend(items);
        self.names.extend(names);
        if reach.is_some() {
            self.reach = reach;
        }
    }

    pub fn count(&self) -> usize {
        self.names.len()
    }

    /// "Removed Jade", "Removed 3 mods". Short: Undo sits beside it.
    pub fn text(&self) -> String {
        match self.names.as_slice() {
            [] => "Nothing was removed".to_string(),
            all => said("Removed", all),
        }
    }

    /// While `more` are still on their way to History (with what went
    /// already): "Removing Jade…", "Removing 3 mods…".
    pub fn text_removing(&self, more: &[(String, Noun)]) -> String {
        let all: Vec<(String, Noun)> = self.names.iter().chain(more).cloned().collect();
        format!("{}…", said("Removing", &all))
    }
}

/// "<verb> Jade", "<verb> 3 mods" (a mix of kinds counts as files).
fn said(verb: &str, all: &[(String, Noun)]) -> String {
    match all {
        [(name, _)] => format!("{verb} {name}"),
        _ => {
            let noun = if all.iter().all(|(_, n)| *n == all[0].1) { all[0].1 } else { Noun::File };
            format!("{verb} {} {}", all.len(), noun.many())
        }
    }
}

/// The toast's line when mods need what went: "2 mods need it."
pub fn need_line(need: usize, going: usize) -> String {
    format!("{need} mod{} need{} {}.", if need == 1 { "" } else { "s" }, if need == 1 { "s" } else { "" }, if going == 1 { "it" } else { "them" })
}

// ---- the banner: what the change left broken ---------------------------

/// Whether files were removed or turned off.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Removed,
    Off,
}

/// What removing or turning off mods left: the banner above the list says
/// so while it's true, and clears itself once it's fixed. A second change of
/// the same kind joins it, so the banner stays one.
#[derive(Clone, Debug)]
pub struct Change {
    pub kind: Kind,
    /// The files that went (removed or turned off), over every change that joined.
    pub gone: Vec<String>,
    /// What each one needed and what needed it, as of before the change.
    pub graph: Graph,
    /// The player closed it; the next change shows it again.
    pub dismissed: bool,
}

/// Where a file is now: gone, installed but turned off, or on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Has {
    No,
    Off,
    On,
}

/// What the banner says now.
#[derive(Debug, PartialEq)]
pub struct Banner {
    /// What its buttons do: put removed files back, or turn them on. A
    /// removal whose files came back turned off (a mod that was off when it
    /// went) is a switch-off from then on.
    pub kind: Kind,
    /// The files still gone that mods need.
    pub gone: Vec<String>,
    /// Turned-on mods that can't load.
    pub need: Vec<String>,
    /// Libraries nothing else needs (after a removal only).
    pub spare: Vec<String>,
}

impl Default for Banner {
    fn default() -> Self {
        Banner { kind: Kind::Removed, gone: Vec::new(), need: Vec::new(), spare: Vec::new() }
    }
}

impl Banner {
    pub fn is_empty(&self) -> bool {
        self.need.is_empty() && self.spare.is_empty()
    }
}

impl Change {
    pub fn new(kind: Kind, gone: Vec<String>, graph: Graph) -> Self {
        Change { kind, gone, graph, dismissed: false }
    }

    /// Another change of the same kind: one banner for both.
    pub fn join(&mut self, gone: Vec<String>, graph: Graph) {
        for f in gone {
            if !self.gone.contains(&f) {
                self.gone.push(f);
            }
        }
        self.graph.merge(graph);
        self.dismissed = false;
    }

    /// A graph that arrived after the change (read with the files that went
    /// still counted): it only adds what the banner can say, so a banner the
    /// player closed stays closed.
    pub fn learn(&mut self, graph: Graph) {
        self.graph.merge(graph);
    }

    /// What's wrong now. `has` says where a file is right now: a file that's
    /// back on doesn't count as gone, and a mod that was removed or turned
    /// off since isn't waiting to load. `packed` says whether the modpack
    /// ships a file: those are never offered for removal. What needs them is
    /// only judged by the sites' project info, and a pack ships mods for
    /// their own sake that another mod happens to list.
    pub fn banner(&self, has: impl Fn(&str) -> Has, packed: impl Fn(&str) -> bool) -> Banner {
        let on = |f: &str| has(f) == Has::On;
        let gone: Vec<String> = self.gone.iter().filter(|f| !on(f)).cloned().collect();
        let plan = self.graph.plan(&gone);
        let need: Vec<String> = plan.need.into_iter().filter(|f| on(f)).collect();
        // Only what the need rows wait for.
        let gone: Vec<String> = gone
            .into_iter()
            .filter(|g| self.graph.needs.iter().any(|n| need.contains(&n.file) && n.any.contains(g)))
            .collect();
        // Put back from History, they're there but still off: turning them on is what's left.
        let kind = if self.kind == Kind::Removed && !gone.is_empty() && gone.iter().all(|f| has(f) == Has::Off) { Kind::Off } else { self.kind };
        let spare: Vec<String> = if kind == Kind::Removed { plan.spare.into_iter().filter(|f| on(f) && !packed(f)).collect() } else { Vec::new() };
        Banner { kind, gone, need, spare }
    }
}

/// "A", "A and B", "A, B and 3 more".
pub fn name_list(names: &[String]) -> String {
    match names {
        [] => String::new(),
        [a] => a.clone(),
        [a, b] => format!("{a} and {b}"),
        [a, b, rest @ ..] => format!("{a}, {b} and {} more", rest.len()),
    }
}

/// The banner's line: "3 mods can't load without Curios API."
pub fn cant_load(need: usize, without: &[String]) -> String {
    format!("{need} mod{} can't load without {}.", if need == 1 { "" } else { "s" }, name_list(without))
}

/// Under it, after who they are: what happens at start.
pub fn start_tail(need: usize, server: bool) -> String {
    format!("The {} won't start with {} on.", if server { "server" } else { "game" }, if need == 1 { "it" } else { "them" })
}

/// Under it: who they are, and what happens at start.
pub fn wont_start(need: &[String], server: bool) -> String {
    format!("{}. {}", name_list(need), start_tail(need.len(), server))
}

/// The banner's line over libraries nothing else needs.
pub fn spare_line(libs: &[String]) -> String {
    match libs {
        [one] => format!("Nothing else needs {one} now."),
        many => format!("Nothing else needs {} libraries now.", many.len()),
    }
}

/// The banner's two buttons: put the files back, or take the mods that need
/// them along (`gone`: files the first brings back, `need`: mods the second acts on).
pub fn fix_labels(kind: Kind, gone: usize, need: usize) -> (String, String) {
    let it = if gone == 1 { "it" } else { "them" };
    match kind {
        Kind::Removed => (format!("Put {it} back"), format!("Remove {} too", if need == 1 { "it" } else { "those" })),
        Kind::Off => (
            if gone == 1 { "Turn it back on".to_string() } else { "Turn them back on".to_string() },
            format!("Turn {} off too", if need == 1 { "it" } else { "those" }),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::instances::Addon;

    fn inst(list: &[(&str, u64, &[u64])]) -> Instance {
        Instance {
            addons: list
                .iter()
                .map(|(f, id, req)| Addon { file_name: f.to_string(), name: f.to_string(), project_id: *id, requires: req.to_vec(), enabled: true, class_id: crate::cf::CLASS_MODS, ..Default::default() })
                .collect(),
            ..Default::default()
        }
    }

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    /// `has` for a set of files that are installed and turned on.
    fn on<'a>(files: &'a [&'a str]) -> impl Fn(&str) -> Has + 'a {
        move |f| if files.contains(&f) { Has::On } else { Has::No }
    }

    #[test]
    fn a_second_jar_that_meets_the_need_keeps_it_off_the_list() {
        let g = Graph { needs: vec![Need { file: "user".into(), any: s(&["a", "b"]) }], ..Default::default() };
        assert!(g.plan(&s(&["a"])).need.is_empty());
        assert_eq!(g.plan(&s(&["a", "b"])).need, ["user"]);
    }

    #[test]
    fn only_libraries_nothing_else_needs_are_offered() {
        let i = inst(&[("big", 1, &[2, 3]), ("lib-a", 2, &[4]), ("shared", 3, &[]), ("lib-deep", 4, &[]), ("other", 5, &[3]), ("loose", 0, &[])]);
        let g = Graph::of_projects(&i);
        assert_eq!(g.plan(&s(&["big"])).spare, ["lib-a"]);
        assert_eq!(g.plan(&s(&["big", "other"])).spare, ["lib-a", "shared"]);
        // lib-deep shows once lib-a, which needs it, goes too.
        assert_eq!(g.plan(&s(&["big", "lib-a"])).spare, ["lib-deep"]);
        assert!(g.plan(&s(&["lib-deep"])).spare.is_empty());
    }

    #[test]
    fn a_library_a_staying_mod_still_needs_is_kept() {
        // addon needs maid and its own library; maid goes, addon stays (it can't load).
        let g = Graph::of_projects(&inst(&[("maid", 1, &[]), ("addon", 2, &[1, 3]), ("addon-lib", 3, &[])]));
        let p = g.plan(&s(&["maid"]));
        assert_eq!(p.need, ["addon"]);
        assert!(p.spare.is_empty());
        // Once the addon goes too, its library is spare.
        assert_eq!(g.plan(&s(&["maid", "addon"])).spare, ["addon-lib"]);
    }

    #[test]
    fn merging_graphs_keeps_every_need() {
        let mut a = Graph { needs: vec![Need { file: "x".into(), any: s(&["a"]) }], ..Default::default() };
        let b = Graph { needs: vec![Need { file: "x".into(), any: s(&["a"]) }, Need { file: "y".into(), any: s(&["b"]) }], loose: [("l.jar".to_string(), "L".to_string())].into(), ..Default::default() };
        a.merge(b);
        assert_eq!(a.needs.len(), 2);
        assert_eq!(a.loose.len(), 1);
    }

    #[test]
    fn jar_needs_keep_a_library_and_list_loose_jars() {
        let dir = std::env::temp_dir().join(format!("hopper-removal-{}", std::process::id()));
        let mods = dir.join("mods");
        std::fs::create_dir_all(&mods).unwrap();
        let jar = |file: &str, id: &str, needs: &[&str]| {
            use std::io::Write;
            let mut z = zip::ZipWriter::new(std::fs::File::create(mods.join(file)).unwrap());
            z.start_file("META-INF/neoforge.mods.toml", zip::write::SimpleFileOptions::default()).unwrap();
            let mut t = format!("modLoader=\"javafml\"\n[[mods]]\nmodId=\"{id}\"\ndisplayName=\"Name {id}\"\n");
            for n in needs {
                t.push_str(&format!("[[dependencies.{id}]]\nmodId=\"{n}\"\ntype=\"required\"\n"));
            }
            z.write_all(t.as_bytes()).unwrap();
            z.finish().unwrap();
        };
        jar("Maid.jar", "maid", &[]);
        jar("lib.jar", "lib", &[]);
        jar("kitchen.jar", "kitchen", &["maid", "neoforge"]);
        jar("stray.jar", "stray", &["lib"]);
        let mut i = inst(&[("Maid.jar", 1, &[2]), ("lib.jar", 2, &[])]);
        i.root = dir.clone();
        let g = Graph::read(&i);
        assert_eq!(g.loose.get("stray.jar").map(String::as_str), Some("Name stray"));
        let p = g.plan(&s(&["Maid.jar"]));
        assert_eq!(p.need, ["kitchen.jar"]);
        // The stray jar needs the library, so it isn't offered.
        assert!(p.spare.is_empty());
        // Read after Maid went to History: without it the graph can't say who needed it,
        // with its backup counted it says the same as before.
        let backup = dir.join("backup");
        std::fs::create_dir_all(&backup).unwrap();
        std::fs::rename(mods.join("Maid.jar"), backup.join("Maid.jar")).unwrap();
        assert!(Graph::read(&i).plan(&s(&["Maid.jar"])).need.is_empty());
        let late = Graph::read_with(&i, &[(backup.join("Maid.jar"), "Maid.jar".to_string())]);
        assert_eq!(late.plan(&s(&["Maid.jar"])).need, ["kitchen.jar"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    // ---- toast ----

    #[test]
    fn one_removal_is_plain_and_a_bulk_one_is_one_line() {
        let mut run: Run<u8> = Run::default();
        run.join(vec![1], vec![("Jade".into(), Noun::Mod)], None);
        assert_eq!(run.text(), "Removed Jade");
        let mut bulk: Run<u8> = Run::default();
        bulk.join((0..12).collect(), (0..12).map(|i| (format!("m{i}"), Noun::Mod)).collect(), None);
        assert_eq!(bulk.text(), "Removed 12 mods");
        assert_eq!(bulk.items.len(), 12);
    }

    #[test]
    fn files_still_moving_read_as_removing_with_what_went() {
        let mut run: Run<u8> = Run::default();
        assert_eq!(run.text_removing(&[("Jade".into(), Noun::Mod)]), "Removing Jade…");
        run.join(vec![1], vec![("Jade".into(), Noun::Mod)], None);
        let more: Vec<(String, Noun)> = (0..578).map(|i| (format!("m{i}"), Noun::Mod)).collect();
        assert_eq!(run.text_removing(&more), "Removing 579 mods…");
        assert_eq!(run.text_removing(&[("A".into(), Noun::Pack)]), "Removing 2 files…");
        // Once they're in, the usual words.
        assert_eq!(run.text(), "Removed Jade");
    }

    #[test]
    fn rapid_removals_join_and_the_toast_counts_up() {
        let mut run: Run<&str> = Run::default();
        run.join(vec!["jade"], vec![("Jade".into(), Noun::Mod)], None);
        assert_eq!(run.text(), "Removed Jade");
        run.join(vec!["jei"], vec![("JEI".into(), Noun::Mod)], None);
        assert_eq!(run.text(), "Removed 2 mods");
        run.join(vec!["curios"], vec![("Curios API".into(), Noun::Mod)], None);
        assert_eq!(run.text(), "Removed 3 mods");
        // Undo has all three.
        assert_eq!(run.items, ["jade", "jei", "curios"]);
        assert_eq!(run.count(), 3);
    }

    #[test]
    fn packs_count_as_packs_and_a_mix_as_files() {
        let mut run: Run<u8> = Run::default();
        run.join(vec![1], vec![("A".into(), Noun::Pack)], None);
        run.join(vec![2], vec![("B".into(), Noun::Pack)], None);
        run.join(vec![3, 4], vec![("C".into(), Noun::Pack), ("D".into(), Noun::Pack)], None);
        assert_eq!(run.text(), "Removed 4 packs");
        run.join(vec![5], vec![("E".into(), Noun::Mod)], None);
        assert_eq!(run.text(), "Removed 5 files");
    }

    #[test]
    fn the_friends_line_follows_the_newest_word() {
        let mut run: Run<u8> = Run::default();
        let crew = Reach { who: "Weekend crew and 3 friends".into(), many: true };
        run.join(vec![1], vec![("A".into(), Noun::Mod)], Some(crew.clone()));
        // A removal nobody gets (Only on this PC) doesn't take the line away.
        run.join(vec![2], vec![("B".into(), Noun::Mod)], None);
        assert_eq!(run.reach, Some(crew.clone()));
        assert_eq!(crew.line(), "Weekend crew and 3 friends get this too.");
        assert_eq!(Reach { who: "Mia".into(), many: false }.line(), "Mia gets this too.");
    }

    // ---- banner ----

    fn curios() -> Graph {
        // Ars and Artifacts need Curios; Jade needs nothing.
        Graph {
            needs: vec![Need { file: "ars".into(), any: s(&["curios"]) }, Need { file: "artifacts".into(), any: s(&["curios"]) }],
            ..Default::default()
        }
    }

    #[test]
    fn removing_a_mod_others_need_shows_them_and_clears_when_it_is_back() {
        let c = Change::new(Kind::Removed, s(&["curios"]), curios());
        let b = c.banner(on(&["ars", "artifacts", "jade"]), |_| false);
        assert_eq!(b.need, ["ars", "artifacts"]);
        assert_eq!(b.gone, ["curios"]);
        // Put it back: nothing left to say.
        assert!(c.banner(on(&["ars", "artifacts", "jade", "curios"]), |_| false).is_empty());
    }

    #[test]
    fn a_needer_removed_too_leaves_the_banner() {
        let c = Change::new(Kind::Removed, s(&["curios"]), curios());
        assert_eq!(c.banner(on(&["artifacts"]), |_| false).need, ["artifacts"]);
        assert!(c.banner(on(&[]), |_| false).is_empty());
    }

    #[test]
    fn a_second_removal_joins_the_banner() {
        let mut c = Change::new(Kind::Removed, s(&["curios"]), curios());
        c.dismissed = true;
        let g2 = Graph { needs: vec![Need { file: "jade".into(), any: s(&["geckolib"]) }], ..Default::default() };
        c.join(s(&["geckolib"]), g2);
        assert!(!c.dismissed, "the next change shows it again");
        let b = c.banner(on(&["ars", "artifacts", "jade"]), |_| false);
        assert_eq!(b.need, ["ars", "artifacts", "jade"]);
        assert_eq!(b.gone, ["curios", "geckolib"]);
    }

    #[test]
    fn nothing_needing_it_means_no_banner() {
        let c = Change::new(Kind::Removed, s(&["jade"]), curios());
        assert!(c.banner(on(&["ars", "artifacts"]), |_| false).is_empty());
    }

    #[test]
    fn spare_libraries_are_offered_after_a_removal_but_not_a_switch_off() {
        let g = Graph::of_projects(&inst(&[("big", 1, &[2]), ("lib", 2, &[])]));
        let c = Change::new(Kind::Removed, s(&["big"]), g.clone());
        assert_eq!(c.banner(on(&["lib"]), |_| false).spare, ["lib"]);
        let off = Change::new(Kind::Off, s(&["big"]), g);
        assert!(off.banner(on(&["lib"]), |_| false).is_empty());
    }

    #[test]
    fn a_mod_of_the_packs_is_never_offered_but_still_reported() {
        let g = Graph::of_projects(&inst(&[("big", 1, &[2, 3]), ("content", 2, &[]), ("lib", 3, &[]), ("needy", 4, &[1])]));
        let c = Change::new(Kind::Removed, s(&["big"]), g);
        let b = c.banner(on(&["content", "lib", "needy"]), |f| f == "content" || f == "needy");
        assert_eq!(b.spare, ["lib"]);
        // One the pack ships that can't load now is still named.
        assert_eq!(b.need, ["needy"]);
    }

    #[test]
    fn a_removal_put_back_turned_off_is_a_switch_off_from_then_on() {
        // B was off when it was removed; Put it back restores it off. Ars still can't load.
        let g = Graph { needs: vec![Need { file: "ars".into(), any: s(&["b"]) }], ..Default::default() };
        let c = Change::new(Kind::Removed, s(&["b"]), g);
        let gone = c.banner(on(&["ars"]), |_| false);
        assert_eq!((gone.kind, gone.need.as_slice()), (Kind::Removed, ["ars".to_string()].as_slice()));
        let off = c.banner(|f| match f {
            "ars" => Has::On,
            "b" => Has::Off,
            _ => Has::No,
        }, |_| false);
        assert_eq!((off.kind, off.need, off.gone), (Kind::Off, s(&["ars"]), s(&["b"])));
        assert!(off.spare.is_empty());
        // Turned on: nothing left.
        assert!(c.banner(on(&["ars", "b"]), |_| false).is_empty());
    }

    #[test]
    fn a_late_graph_only_adds_and_keeps_the_banner_closed() {
        let mut c = Change::new(Kind::Removed, s(&["curios"]), Graph::default());
        c.dismissed = true;
        assert!(c.banner(on(&["ars"]), |_| false).is_empty(), "nothing known yet");
        c.learn(curios());
        assert!(c.dismissed);
        assert_eq!(c.banner(on(&["ars", "artifacts"]), |_| false).need, ["ars", "artifacts"]);
    }

    #[test]
    fn a_provider_that_is_only_off_is_what_removing_it_breaks() {
        // Ars needs Curios (project 2); the only copy is turned off. Removing it leaves Ars unable to load.
        let mut i = inst(&[("ars", 1, &[2]), ("curios", 2, &[])]);
        i.addons[1].enabled = false;
        let g = Graph::of_projects(&i);
        assert_eq!(g.plan(&s(&["curios"])).need, ["ars"]);
        // An enabled copy beside it is what counts, as before: the off one going changes nothing.
        let mut j = inst(&[("ars", 1, &[2]), ("curios", 2, &[]), ("curios-old", 2, &[])]);
        j.addons[2].enabled = false;
        let g = Graph::of_projects(&j);
        assert!(g.plan(&s(&["curios-old"])).need.is_empty());
        assert_eq!(g.plan(&s(&["curios"])).need, ["ars"]);
    }

    #[test]
    fn the_words() {
        assert_eq!(need_line(2, 1), "2 mods need it.");
        assert_eq!(need_line(1, 3), "1 mod needs them.");
        assert_eq!(name_list(&s(&["Ars Nouveau", "Artifacts", "Jade"])), "Ars Nouveau, Artifacts and 1 more");
        assert_eq!(name_list(&s(&["A", "B"])), "A and B");
        assert_eq!(cant_load(3, &s(&["Curios API"])), "3 mods can't load without Curios API.");
        assert_eq!(cant_load(1, &s(&["A", "B", "C", "D"])), "1 mod can't load without A, B and 2 more.");
        assert_eq!(wont_start(&s(&["Ars Nouveau", "Artifacts"]), false), "Ars Nouveau and Artifacts. The game won't start with them on.");
        assert_eq!(wont_start(&s(&["Ars Nouveau"]), true), "Ars Nouveau. The server won't start with it on.");
        assert_eq!(spare_line(&s(&["GeckoLib"])), "Nothing else needs GeckoLib now.");
        assert_eq!(spare_line(&s(&["A", "B"])), "Nothing else needs 2 libraries now.");
        assert_eq!(fix_labels(Kind::Removed, 1, 3), ("Put it back".to_string(), "Remove those too".to_string()));
        assert_eq!(fix_labels(Kind::Removed, 2, 1), ("Put them back".to_string(), "Remove it too".to_string()));
        assert_eq!(fix_labels(Kind::Off, 1, 2), ("Turn it back on".to_string(), "Turn those off too".to_string()));
    }
}
