//! What removing mods does to the rest, for the Remove dialog (Hopper
//! desktop and Hopper Server): the mods that stop the game starting without
//! them, the libraries nothing else needs, and the words for both.
//!
//! The web UI walks the same [`Graph`] in `ui/src/lib/removeplan.js`; keep
//! the two the same.

use crate::instances::Instance;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashSet};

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

/// What the dialog lists for one set of ticks.
#[derive(Debug, Default, PartialEq)]
pub struct Plan {
    /// Mods that won't load without what's going. Rows stay put as more are
    /// ticked: the ones a tick brings in are added at the end.
    pub need: Vec<String>,
    /// Libraries nothing staying needs.
    pub spare: Vec<String>,
    /// The ticks still listed: the ones to remove too.
    pub ticked: BTreeSet<String>,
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
                    let any: Vec<String> = of().filter(|a| a.enabled).map(|a| a.file_name.clone()).collect();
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
        let mut g = Self::of_projects(inst);
        let dir = inst.mods_dir();
        let tracked = |f: &str| inst.addons.iter().find(|a| a.folder() == "mods" && a.file_name.eq_ignore_ascii_case(f));
        let name = |f: String| tracked(&f).map_or(f, |a| a.file_name.clone());
        for (file, any) in crate::deps::met_needs(&dir) {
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

    /// What to list when `removing` go and `ticked` go with them. A tick on
    /// a mod no longer listed (the one that brought it in was unticked)
    /// doesn't count.
    pub fn plan(&self, removing: &[String], ticked: &BTreeSet<String>) -> Plan {
        let removing: HashSet<&str> = removing.iter().map(String::as_str).collect();
        let mut gone = removing.clone();
        let mut need: Vec<&str> = Vec::new();
        loop {
            let mut found = HashSet::new();
            let more: Vec<&str> = self
                .needs
                .iter()
                .filter(|n| n.any.iter().all(|f| gone.contains(f.as_str())))
                .map(|n| n.file.as_str())
                .filter(|f| !removing.contains(f) && !need.contains(f) && found.insert(*f))
                .collect();
            need.extend(more);
            let mut seen = HashSet::new();
            let spare: Vec<&str> = self
                .uses
                .iter()
                .map(|(_, lib)| lib.as_str())
                .filter(|lib| seen.insert(*lib) && !removing.contains(lib) && !need.contains(lib))
                .filter(|lib| {
                    let goes = |f: &str| f == *lib || gone.contains(f);
                    let users = || self.uses.iter().filter(|(_, l)| l == lib).map(|(u, _)| u.as_str());
                    users().any(|u| u != *lib && gone.contains(u))
                        && users().all(goes)
                        && self.needs.iter().filter(|n| n.any.iter().any(|f| f == lib)).all(|n| goes(&n.file))
                })
                .collect();
            let before = gone.len();
            gone.extend(ticked.iter().map(String::as_str).filter(|t| need.contains(t) || spare.contains(t)));
            if gone.len() == before {
                return Plan {
                    ticked: gone.difference(&removing).map(|f| f.to_string()).collect(),
                    need: need.into_iter().map(str::to_string).collect(),
                    spare: spare.into_iter().map(str::to_string).collect(),
                };
            }
        }
    }

    /// `ticked` with every mod that needs what's going, down the chain.
    pub fn tick_all(&self, removing: &[String], ticked: &BTreeSet<String>) -> BTreeSet<String> {
        let mut t = ticked.clone();
        loop {
            let before = t.len();
            t.extend(self.plan(removing, &t).need);
            if t.len() == before {
                return t;
            }
        }
    }
}

/// The dialog's intro for this PC: `n` files go, `unknown` of them can't be
/// downloaded again, and `reach` names who else loses them.
pub fn intro(n: usize, unknown: usize, reach: Option<&str>) -> String {
    let (file, they) = if n == 1 { ("The file is", "It's") } else { ("The files are", "They're") };
    let mut s = format!("{file} deleted from this PC. You can undo this from History");
    s.push_str(&match unknown.min(n) {
        0 => ".".to_string(),
        u if u == n && n == 1 => ", which keeps a copy because it can't be downloaded again.".to_string(),
        u if u == n => ", which keeps copies because they can't be downloaded again.".to_string(),
        1 => ". One of them can't be downloaded again, so History keeps a copy of it.".to_string(),
        u => format!(". {u} can't be downloaded again, so History keeps copies of them."),
    });
    if let Some(who) = reach {
        s.push_str(&format!(" {they} removed for {who} too."));
    }
    s
}

/// The intro on a Hopper Server.
pub fn server_intro(n: usize) -> String {
    let goes = if n == 1 { "It goes" } else { "They go" };
    format!("{goes} to the server's backups. You can undo this from Mods › History.")
}

/// Over the mods that need what's going: `rows` of them, for `removing`
/// mods picked; `all` once every one is ticked.
pub fn need_heading(rows: usize, removing: usize, all: bool, server: bool) -> String {
    let what = if removing == 1 { "it" } else { "them" };
    let game = if server { "server" } else { "game" };
    match (rows == 1, all) {
        (true, false) => format!("This mod needs {what}. The {game} won't start if it stays."),
        (false, false) => format!("These mods need {what}. The {game} won't start if they stay."),
        (true, true) => format!("This mod needs {what}, so it's removed too."),
        (false, true) => format!("These mods need {what}, so they're removed too."),
    }
}

/// Over the libraries that could go too.
pub fn spare_heading(n: usize) -> &'static str {
    if n == 1 { "Also remove this? Nothing else needs it." } else { "Also remove these? Nothing else needs them." }
}

/// The confirm button: "Remove", or "Remove 3 mods".
pub fn remove_label(n: usize, mods: bool) -> String {
    match n {
        0 | 1 => "Remove".to_string(),
        n => format!("Remove {n} {}", if mods { "mods" } else { "files" }),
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

    fn set(v: &[&str]) -> BTreeSet<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn a_tick_brings_in_what_needs_it_and_unticking_takes_it_out() {
        // top -> mid -> maid, and kitchen -> maid.
        let g = Graph::of_projects(&inst(&[("maid", 1, &[]), ("mid", 2, &[1]), ("kitchen", 3, &[1]), ("top", 4, &[2])]));
        let going = s(&["maid"]);
        assert_eq!(g.plan(&going, &set(&[])).need, ["kitchen", "mid"]);
        let p = g.plan(&going, &set(&["mid"]));
        assert_eq!(p.need, ["kitchen", "mid", "top"]);
        let p = g.plan(&going, &set(&["mid", "top"]));
        assert_eq!(p.ticked, set(&["mid", "top"]));
        // "mid" unticked: "top" is no longer listed, so it isn't ticked either.
        let p = g.plan(&going, &set(&["top"]));
        assert_eq!(p.need, ["kitchen", "mid"]);
        assert!(p.ticked.is_empty());
        assert_eq!(g.tick_all(&going, &set(&[])), set(&["kitchen", "mid", "top"]));
    }

    #[test]
    fn a_second_jar_that_meets_the_need_keeps_it_off_the_list() {
        let g = Graph { needs: vec![Need { file: "user".into(), any: s(&["a", "b"]) }], ..Default::default() };
        assert!(g.plan(&s(&["a"]), &set(&[])).need.is_empty());
        assert_eq!(g.plan(&s(&["a", "b"]), &set(&[])).need, ["user"]);
    }

    #[test]
    fn only_libraries_nothing_else_needs_are_offered() {
        let i = inst(&[("big", 1, &[2, 3]), ("lib-a", 2, &[4]), ("shared", 3, &[]), ("lib-deep", 4, &[]), ("other", 5, &[3]), ("loose", 0, &[])]);
        let g = Graph::of_projects(&i);
        // lib-deep shows once lib-a, which needs it, is going too.
        assert_eq!(g.plan(&s(&["big"]), &set(&[])).spare, ["lib-a"]);
        assert_eq!(g.plan(&s(&["big"]), &set(&["lib-a"])).spare, ["lib-a", "lib-deep"]);
        assert_eq!(g.plan(&s(&["big"]), &set(&["lib-deep"])).ticked, set(&[]));
        assert_eq!(g.plan(&s(&["big", "other"]), &set(&[])).spare, ["lib-a", "shared"]);
        assert!(g.plan(&s(&["lib-deep"]), &set(&[])).spare.is_empty());
    }

    #[test]
    fn a_library_of_a_mod_that_goes_too_is_offered() {
        // addon needs maid and its own library.
        let g = Graph::of_projects(&inst(&[("maid", 1, &[]), ("addon", 2, &[1, 3]), ("addon-lib", 3, &[])]));
        assert!(g.plan(&s(&["maid"]), &set(&[])).spare.is_empty());
        assert_eq!(g.plan(&s(&["maid"]), &set(&["addon"])).spare, ["addon-lib"]);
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
        let p = g.plan(&s(&["Maid.jar"]), &set(&[]));
        assert_eq!(p.need, ["kitchen.jar"]);
        // The stray jar needs the library, so it isn't offered.
        assert!(p.spare.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_words() {
        assert_eq!(intro(1, 0, None), "The file is deleted from this PC. You can undo this from History.");
        assert_eq!(
            intro(1, 1, Some("Mia")),
            "The file is deleted from this PC. You can undo this from History, which keeps a copy because it can't be downloaded again. It's removed for Mia too."
        );
        assert_eq!(
            intro(3, 1, Some("Weekend crew and 3 friends")),
            "The files are deleted from this PC. You can undo this from History. One of them can't be downloaded again, so History keeps a copy of it. They're removed for Weekend crew and 3 friends too."
        );
        assert_eq!(server_intro(1), "It goes to the server's backups. You can undo this from Mods › History.");
        assert_eq!(need_heading(2, 1, false, false), "These mods need it. The game won't start if they stay.");
        assert_eq!(need_heading(1, 2, false, true), "This mod needs them. The server won't start if it stays.");
        assert_eq!(need_heading(2, 1, true, false), "These mods need it, so they're removed too.");
        assert_eq!(remove_label(1, true), "Remove");
        assert_eq!(remove_label(3, true), "Remove 3 mods");
    }
}
