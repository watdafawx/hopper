//! Who a mod is when this PC doesn't have it: its name, icon and page.
//!
//! Friend sync names a mod by a key ("cf:<project>", "mr:<project>") or by a
//! file id ("cf:<file>", "mr:<version>", a link id, a jar name). A mod that is
//! missing from the mods folder is not in the instance's list, so the screens
//! used to say "a mod". This module answers in four steps, cheapest first:
//!
//! 1. the instance's own list (the mod is there under another file),
//! 2. History (`.hopper-backups`): a mod this PC took out or lost is there,
//! 3. what was already looked up this session ([`Names`]),
//! 4. one batched question to CurseForge and one to Modrinth for every key
//!    still unknown ([`lookup`]); nothing else asks.
//!
//! The lookup runs off the UI thread and the screens only ever read
//! [`Names`]: a key being asked about shows as [`Who::Asking`] (a skeleton),
//! one the sites didn't answer is asked again later ([`retry_after`]), never
//! once per row per frame.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use crate::instances::Addon;
use crate::synccore::Key;
use crate::synccore::local::{addon_for_id, key_of};

/// What a key's text says it is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum KeyRef {
    /// A CurseForge project ("cf:<project>").
    Curse(u64),
    /// A Modrinth project ("mr:<project id>").
    Modrinth(String),
    /// A mod with no site page to ask: the words its text carries, if any
    /// ("src:jade-1.2.jar", "src:github:owner/repo").
    Plain(String),
}

/// Reads a key's text. Resource and shader packs carry a folder prefix
/// ("rp:cf:5") that doesn't change which project they are.
pub fn parse_key(text: &str) -> KeyRef {
    let t = text.trim();
    let t = ["shader:", "rp:"].iter().find_map(|p| t.strip_prefix(p)).unwrap_or(t);
    if let Some(id) = t.strip_prefix("cf:") {
        return match id.parse::<u64>() {
            Ok(n) if crate::modrinth::is_mr(n) => crate::modrinth::real_id(n)
                .map(KeyRef::Modrinth)
                .unwrap_or_else(|_| KeyRef::Plain(String::new())),
            Ok(n) => KeyRef::Curse(n),
            Err(_) => KeyRef::Plain(String::new()),
        };
    }
    if let Some(id) = t.strip_prefix("mr:") {
        return if id.is_empty() { KeyRef::Plain(String::new()) } else { KeyRef::Modrinth(id.to_string()) };
    }
    KeyRef::Plain(readable(t))
}

/// "jade-1.2.jar" is "jade-1.2"; "src:github:owner/repo" is "repo"; a link
/// id is the jar name it carries. Empty for ids that carry no words
/// ("cf:51").
pub fn readable(text: &str) -> String {
    let t = text.trim().trim_end_matches(".disabled");
    if let Some(l) = crate::synccore::link::LinkRef::parse(t) {
        return stem(&l.file_name);
    }
    if t.starts_with("cf:") || t.starts_with("mr:") {
        return String::new();
    }
    let t = t.strip_prefix("src:").unwrap_or(t);
    // "github:owner/repo" and "maven:group:artifact": the last part names it.
    let last = t.rsplit(['/', ':']).next().unwrap_or(t);
    stem(last)
}

/// A jar's name without its extension.
pub fn stem(file: &str) -> String {
    let f = file.trim_end_matches(".disabled");
    f.strip_suffix(".jar").unwrap_or(f).to_string()
}

/// A mod looked up on a site.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Found {
    pub name: String,
    /// The icon's address; empty when the project has none.
    pub icon: String,
    /// The number the app opens the mod's page with (a Modrinth project's is
    /// [`crate::modrinth::num_id`]).
    pub project: u64,
}

/// What is known about one key.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Known {
    Found(Found),
    /// A question is out; the answer comes later.
    Asking,
    /// The sites didn't name it (yet): the words wait for the next try.
    Missed,
    /// Nothing asked.
    Unasked,
}

#[derive(Clone, Debug)]
enum Slot {
    /// A question is out; `tries` misses came before it.
    Asking { tries: u32 },
    Found(Found),
    Missed { at: Instant, tries: u32 },
}

/// How long a miss waits before the key is asked about again: a minute,
/// doubling to a quarter of an hour.
pub fn retry_after(tries: u32) -> Duration {
    Duration::from_secs((60u64 << tries.saturating_sub(1).min(4)).min(15 * 60))
}

/// What the screens have learned this session, by key text.
#[derive(Default)]
pub struct Names {
    slots: Mutex<HashMap<String, Slot>>,
    /// History's mods per copy, and when each list was read.
    past: Mutex<HashMap<PathBuf, (Instant, Arc<Vec<Addon>>)>>,
}

impl Names {
    fn slots(&self) -> std::sync::MutexGuard<'_, HashMap<String, Slot>> {
        self.slots.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn known(&self, key: &str) -> Known {
        match self.slots().get(key) {
            Some(Slot::Found(f)) => Known::Found(f.clone()),
            Some(Slot::Asking { .. }) => Known::Asking,
            Some(Slot::Missed { .. }) => Known::Missed,
            None => Known::Unasked,
        }
    }

    /// Records a mod known without asking a site (another instance has it).
    pub fn put(&self, key: &str, f: Found) {
        self.slots().insert(key.to_string(), Slot::Found(f));
    }

    /// The keys of `wanted` that a site can name and that nobody has asked
    /// about (or whose last miss is old enough), each once. They are marked
    /// as being asked: ask for the same keys again and they are not handed
    /// out twice, so a screen may call this on every draw.
    pub fn due(&self, wanted: &[String], now: Instant) -> Vec<String> {
        let mut slots = self.slots();
        let mut out: Vec<String> = Vec::new();
        for k in wanted {
            if matches!(parse_key(k), KeyRef::Plain(_)) || out.contains(k) {
                continue;
            }
            // The misses so far, so the wait keeps growing; a key being
            // retried reads as asking while the question is out.
            let tries = match slots.get(k) {
                None => Some(0),
                Some(Slot::Missed { at, tries }) if now.duration_since(*at) >= retry_after(*tries) => Some(*tries),
                Some(_) => None,
            };
            if let Some(tries) = tries {
                slots.insert(k.clone(), Slot::Asking { tries });
                out.push(k.clone());
            }
        }
        out
    }

    /// The answer for `asked`: what was found is kept; the rest waits for
    /// its next try.
    pub fn settle(&self, asked: &[String], found: HashMap<String, Found>, now: Instant) {
        let mut slots = self.slots();
        for k in asked {
            let tries = match slots.get(k) {
                Some(Slot::Asking { tries }) => *tries,
                _ => 0,
            };
            let slot = match found.get(k) {
                Some(f) => Slot::Found(f.clone()),
                None => Slot::Missed { at: now, tries: tries + 1 },
            };
            slots.insert(k.clone(), slot);
        }
    }

    /// How long until the soonest missed key may be asked again: the screen
    /// that showed it redraws then, so it is retried without the player doing
    /// anything. `None` when nothing is waiting for a retry.
    pub fn next_retry(&self, now: Instant) -> Option<Duration> {
        self.slots()
            .values()
            .filter_map(|s| match s {
                Slot::Missed { at, tries } => Some(retry_after(*tries).saturating_sub(now.duration_since(*at))),
                _ => None,
            })
            .min()
    }

    /// History's mods of the copy at `root`, read again when the list is
    /// more than `STALE` old: screens call this on every draw, the disk is
    /// read now and then.
    pub fn past(&self, root: &Path, now: Instant) -> Arc<Vec<Addon>> {
        const STALE: Duration = Duration::from_secs(10);
        let mut all = self.past.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((at, list)) = all.get(root)
            && now.duration_since(*at) < STALE
        {
            return list.clone();
        }
        let list = Arc::new(load_past(&root.join(crate::sync::BACKUP_DIR)));
        all.insert(root.to_path_buf(), (now, list.clone()));
        list
    }
}

/// Every mod History (`dir`, the copy's `.hopper-backups`) remembers, the
/// newest record of each file first.
pub fn load_past(dir: &Path) -> Vec<Addon> {
    let mut folders: Vec<_> = std::fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.path()).collect();
    folders.sort();
    folders.reverse();
    folders.iter().flat_map(|f| crate::actor::read_records(f)).map(|r| r.addon).collect()
}

/// The process's cache: one per run, shared by every screen.
pub fn names() -> &'static Names {
    static NAMES: OnceLock<Names> = OnceLock::new();
    NAMES.get_or_init(Names::default)
}

/// Who a mod is, as far as this PC knows.
#[derive(Clone, Debug, PartialEq)]
pub enum Who<'a> {
    /// In the instance's list.
    Here(&'a Addon),
    /// Only in History.
    Past(&'a Addon),
    /// Named by a site.
    Site(Found),
    /// A site is being asked: show a placeholder.
    Asking,
    /// Nothing names it. `site` says which site its id is from when the
    /// sites were asked and didn't name it; `words` is what the id itself
    /// says (a jar name), possibly empty.
    Nothing { words: String, site: Option<Site> },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Site {
    Curse,
    Modrinth,
}

impl Site {
    /// "CurseForge" / "Modrinth".
    pub fn says(self) -> &'static str {
        match self {
            Site::Curse => "CurseForge",
            Site::Modrinth => "Modrinth",
        }
    }
}

/// The mod a file id names ("cf:<file>", "mr:<version>", a link id, a jar
/// name): in the instance's list, else in History, else what the id says.
/// A site is never asked from here: a file id isn't a project.
pub fn resolve_file<'a>(file: &str, live: &'a [Addon], past: &'a [Addon]) -> Who<'a> {
    if let Some(a) = addon_for_id(live, file) {
        return Who::Here(a);
    }
    if let Some(a) = addon_for_id(past, file) {
        return Who::Past(a);
    }
    Who::Nothing { words: readable(file), site: None }
}

/// The addon a key's text ("cf:<project>" or "mr:<project>", including legacy
/// `cf:<modrinth::num_id>`) belongs to.
pub fn by_key<'a>(list: &'a [Addon], key: &str) -> Option<&'a Addon> {
    list.iter().find(|a| match key_of(a) {
        Key::Mod(k) if k == key => true,
        Key::Mod(k) if crate::modrinth::is_mr(a.project_id) && !a.mr_project.is_empty() => {
            let prefix = k.strip_suffix(&format!("mr:{}", a.mr_project)).unwrap_or_default();
            key == format!("{prefix}cf:{}", a.project_id)
        }
        _ => false,
    })
}

/// The mod a key's text names: this PC's list, History, what a site said
/// ([`Names`]). Where a site is yet to say, [`Who::Asking`] while a question
/// is out; the caller asks with [`Names::due`] and [`lookup`].
pub fn resolve_key<'a>(key: &str, live: &'a [Addon], past: &'a [Addon], names: &Names) -> Who<'a> {
    if let Some(a) = by_key(live, key) {
        return Who::Here(a);
    }
    if let Some(a) = by_key(past, key) {
        return Who::Past(a);
    }
    let site = match parse_key(key) {
        KeyRef::Curse(_) => Some(Site::Curse),
        KeyRef::Modrinth(_) => Some(Site::Modrinth),
        KeyRef::Plain(words) => return Who::Nothing { words, site: None },
    };
    match names.known(key) {
        Known::Found(f) => Who::Site(f),
        Known::Asking | Known::Unasked => Who::Asking,
        Known::Missed => Who::Nothing { words: String::new(), site },
    }
}

/// The two sites, as [`lookup`] asks them (a fake in the tests).
pub trait Sites {
    /// The projects with these ids, as `(id, mod)`; an id a site doesn't know
    /// is left out.
    fn curse(&self, ids: &[u64]) -> anyhow::Result<Vec<(u64, Found)>>;
    fn modrinth(&self, ids: &[String]) -> anyhow::Result<Vec<(String, Found)>>;
}

/// CurseForge and Modrinth for real: one question each.
pub struct Live;

impl Sites for Live {
    fn curse(&self, ids: &[u64]) -> anyhow::Result<Vec<(u64, Found)>> {
        Ok(crate::cf::get_mods(ids)?.into_iter().map(|m| (m.id, Found { icon: m.icon().unwrap_or_default().to_string(), project: m.id, name: m.name })).collect())
    }

    fn modrinth(&self, ids: &[String]) -> anyhow::Result<Vec<(String, Found)>> {
        Ok(crate::modrinth::projects(ids)?
            .into_iter()
            .map(|p| {
                let project = crate::modrinth::num_id(&p.id);
                (p.id.clone(), Found { name: p.title, icon: p.icon_url.unwrap_or_default(), project })
            })
            .collect())
    }
}

/// The mods behind `keys` (key texts): one question to CurseForge and one to
/// Modrinth for all of them. A site that doesn't answer leaves its keys out;
/// they are asked about again later ([`Names::settle`]).
pub fn lookup(keys: &[String], sites: &dyn Sites) -> HashMap<String, Found> {
    let mut out = HashMap::new();
    let mut cf: Vec<u64> = Vec::new();
    let mut mr: Vec<String> = Vec::new();
    let mut seen: HashSet<&str> = HashSet::new();
    for k in keys.iter().filter(|k| seen.insert(k.as_str())) {
        match parse_key(k) {
            KeyRef::Curse(id) => cf.push(id),
            KeyRef::Modrinth(id) => mr.push(id),
            KeyRef::Plain(_) => {}
        }
    }
    // A pack's key can carry a folder prefix ("rp:cf:5"): the answer is for
    // every key that names the project.
    let texts_of = |wanted: &dyn Fn(&KeyRef) -> bool| -> Vec<&String> { keys.iter().filter(|k| wanted(&parse_key(k))).collect() };
    if !cf.is_empty() {
        cf.sort_unstable();
        cf.dedup();
        match sites.curse(&cf) {
            Ok(found) => {
                for (id, f) in found {
                    for k in texts_of(&|r| *r == KeyRef::Curse(id)) {
                        out.insert(k.clone(), f.clone());
                    }
                }
            }
            // Never the request itself: it can carry the CurseForge key.
            Err(e) => log::warn!("naming {} CurseForge mod(s) of a friend sync row: {e:#}", cf.len()),
        }
    }
    if !mr.is_empty() {
        mr.sort();
        mr.dedup();
        match sites.modrinth(&mr) {
            Ok(found) => {
                for (id, f) in found {
                    for k in texts_of(&|r| *r == KeyRef::Modrinth(id.clone())) {
                        out.insert(k.clone(), f.clone());
                    }
                }
            }
            Err(e) => log::warn!("naming {} Modrinth mod(s) of a friend sync row: {e:#}", mr.len()),
        }
    }
    out
}

/// What a screen says for a name nothing could give: "A CurseForge mod" once
/// the site was asked, so the row still tells where the mod is from.
pub fn unknown_name(site: Option<Site>) -> String {
    match site {
        Some(s) => format!("A {} mod", s.says()),
        None => "A mod".to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};

    fn jar(project: u64, file: u64, name: &str) -> Addon {
        Addon { project_id: project, file_id: file, name: name.into(), file_name: format!("{}.jar", name.to_lowercase()), enabled: true, ..Default::default() }
    }

    fn found(name: &str, project: u64) -> Found {
        Found { name: name.into(), icon: format!("https://img/{project}.png"), project }
    }

    struct Fake {
        curse_calls: RefCell<Vec<Vec<u64>>>,
        mr_calls: RefCell<Vec<Vec<String>>>,
        curse: Vec<(u64, Found)>,
        mr: Vec<(String, Found)>,
        curse_down: Cell<bool>,
    }

    impl Fake {
        fn new() -> Self {
            Fake { curse_calls: Default::default(), mr_calls: Default::default(), curse: vec![(10, found("Jade", 10)), (11, found("Create", 11))], mr: vec![("AbCd".into(), found("Lithium", 99))], curse_down: Cell::new(false) }
        }
    }

    impl Sites for Fake {
        fn curse(&self, ids: &[u64]) -> anyhow::Result<Vec<(u64, Found)>> {
            self.curse_calls.borrow_mut().push(ids.to_vec());
            if self.curse_down.get() {
                anyhow::bail!("offline");
            }
            Ok(self.curse.iter().filter(|(id, _)| ids.contains(id)).cloned().collect())
        }

        fn modrinth(&self, ids: &[String]) -> anyhow::Result<Vec<(String, Found)>> {
            self.mr_calls.borrow_mut().push(ids.to_vec());
            Ok(self.mr.iter().filter(|(id, _)| ids.contains(id)).cloned().collect())
        }
    }

    fn keys(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    // ---- key text ----

    #[test]
    fn a_key_says_which_site_and_project_it_is() {
        assert_eq!(parse_key("cf:306612"), KeyRef::Curse(306612));
        assert_eq!(parse_key("mr:AANobbMI"), KeyRef::Modrinth("AANobbMI".into()));
        // A pack's folder prefix doesn't change the project.
        assert_eq!(parse_key("rp:cf:5"), KeyRef::Curse(5));
        assert_eq!(parse_key("shader:mr:Xy"), KeyRef::Modrinth("Xy".into()));
        // Not an id at all: no site to ask, the words it carries.
        assert_eq!(parse_key("cf:abc"), KeyRef::Plain(String::new()));
        assert_eq!(parse_key("mr:"), KeyRef::Plain(String::new()));
        assert_eq!(parse_key("src:jade-1.2.jar"), KeyRef::Plain("jade-1.2".into()));
        assert_eq!(parse_key("src:github:owner/EZActions"), KeyRef::Plain("EZActions".into()));
    }

    #[test]
    fn an_id_with_no_words_reads_as_empty_and_a_jar_as_its_name() {
        assert_eq!(readable("cf:51"), "");
        assert_eq!(readable("mr:AbCd1234"), "");
        assert_eq!(readable("jade-1.2.jar"), "jade-1.2");
        assert_eq!(readable("jade-1.2.jar.disabled"), "jade-1.2");
    }

    // ---- the instance's list, then History ----

    #[test]
    fn a_mod_missing_from_the_folder_is_found_in_history_by_its_file_id_or_its_key() {
        let live: Vec<Addon> = vec![jar(1, 100, "Sodium")];
        // History holds the jar this PC lost; its file id is "cf:555".
        let past = vec![jar(10, 555, "Jade")];
        // By the file id the row names...
        assert!(matches!(resolve_file("cf:555", &live, &past), Who::Past(a) if a.name == "Jade"));
        // ...and by the key, when a pack's mod has no file in the row.
        assert!(matches!(resolve_key("cf:10", &live, &past, &Names::default()), Who::Past(a) if a.name == "Jade"));
        // Not in History and not asked yet: it reads as being looked up, not "a mod".
        assert!(matches!(resolve_key("cf:77", &live, &past, &Names::default()), Who::Asking));
    }

    #[test]
    fn a_modrinth_mod_is_found_by_its_version_or_its_project() {
        let mut lith = jar(0, 0, "Lithium");
        lith.mr_project = "AbCd".into();
        lith.mr_version = "V1v1".into();
        lith.file_id = 1 << 63 | 5;
        let past = vec![lith];
        assert!(matches!(resolve_file("mr:V1v1", &[], &past), Who::Past(_)));
        assert!(matches!(resolve_key("mr:AbCd", &[], &past, &Names::default()), Who::Past(_)));
    }

    #[test]
    fn a_file_id_is_never_taken_for_a_project_id() {
        // The instance has project 555's neighbour: a mod whose FILE is 555.
        let live = vec![jar(1, 555, "Sodium")];
        // The key "cf:555" is a project, not that file.
        assert!(!matches!(resolve_key("cf:555", &live, &[], &Names::default()), Who::Here(_)));
        // The same text as a file id is that jar.
        assert!(matches!(resolve_file("cf:555", &live, &[]), Who::Here(a) if a.name == "Sodium"));
    }

    #[test]
    fn this_pcs_own_list_wins_over_history_and_a_site() {
        let names = Names::default();
        names.put("cf:10", found("From the site", 10));
        let live = vec![jar(10, 1, "Jade")];
        let past = vec![jar(10, 2, "Old Jade")];
        assert!(matches!(resolve_key("cf:10", &live, &past, &names), Who::Here(a) if a.name == "Jade"));
        assert!(matches!(resolve_key("cf:10", &[], &past, &names), Who::Past(a) if a.name == "Old Jade"));
        assert!(matches!(resolve_key("cf:10", &[], &[], &names), Who::Site(f) if f.name == "From the site"));
    }

    #[test]
    fn a_file_with_no_words_and_no_record_says_nothing_instead_of_guessing_a_project() {
        match resolve_file("cf:123", &[], &[]) {
            Who::Nothing { words, site } => assert!(words.is_empty() && site.is_none()),
            other => panic!("{other:?}"),
        }
        match resolve_file("jade-1.2.jar", &[], &[]) {
            Who::Nothing { words, .. } => assert_eq!(words, "jade-1.2"),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn history_is_read_from_the_copys_backups() {
        let root = std::env::temp_dir().join(format!("hopper-modnames-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let dir = root.join(crate::sync::BACKUP_DIR).join("100");
        std::fs::create_dir_all(&dir).unwrap();
        let rec = serde_json::json!([{ "did": "Added", "key": "cf:10", "addon": jar(10, 555, "Jade") }]);
        std::fs::write(dir.join(crate::actor::RECORDS_FILE), rec.to_string()).unwrap();
        let names = Names::default();
        let now = Instant::now();
        let past = names.past(&root, now);
        assert_eq!(past.len(), 1);
        assert!(matches!(resolve_file("cf:555", &[], &past), Who::Past(a) if a.name == "Jade"));
        // Read again only when the list is old: a file added now isn't seen yet.
        let dir2 = root.join(crate::sync::BACKUP_DIR).join("200");
        std::fs::create_dir_all(&dir2).unwrap();
        std::fs::write(dir2.join(crate::actor::RECORDS_FILE), serde_json::json!([{ "did": "Added", "key": "cf:11", "addon": jar(11, 556, "Create") }]).to_string()).unwrap();
        assert_eq!(names.past(&root, now + Duration::from_secs(1)).len(), 1);
        assert_eq!(names.past(&root, now + Duration::from_secs(11)).len(), 2);
        let _ = std::fs::remove_dir_all(&root);
    }

    // ---- the lookup: one question per site ----

    #[test]
    fn many_keys_are_one_question_per_site() {
        let fake = Fake::new();
        let got = lookup(&keys(&["cf:10", "cf:11", "cf:10", "mr:AbCd", "src:jade.jar", "rp:cf:10"]), &fake);
        assert_eq!(fake.curse_calls.borrow().as_slice(), [vec![10, 11]], "CurseForge asked once, each project once");
        assert_eq!(fake.mr_calls.borrow().len(), 1);
        assert_eq!(got["cf:10"].name, "Jade");
        assert_eq!(got["cf:11"].project, 11);
        assert_eq!(got["mr:AbCd"].name, "Lithium");
        assert_eq!(got["rp:cf:10"].name, "Jade", "a pack's folder prefix gets the same answer");
        assert!(!got.contains_key("src:jade.jar"));
    }

    #[test]
    fn nothing_is_asked_when_nothing_needs_a_site() {
        let fake = Fake::new();
        assert!(lookup(&keys(&["src:jade.jar"]), &fake).is_empty());
        assert!(fake.curse_calls.borrow().is_empty() && fake.mr_calls.borrow().is_empty());
    }

    #[test]
    fn a_site_that_is_down_leaves_only_its_keys_out() {
        let fake = Fake::new();
        fake.curse_down.set(true);
        let got = lookup(&keys(&["cf:10", "mr:AbCd"]), &fake);
        assert!(!got.contains_key("cf:10"));
        assert_eq!(got["mr:AbCd"].name, "Lithium");
    }

    // ---- the cache and its retries ----

    #[test]
    fn a_key_is_handed_out_once_while_its_question_is_out() {
        let names = Names::default();
        let now = Instant::now();
        let wanted = keys(&["cf:10", "mr:AbCd", "src:jade.jar", "cf:10"]);
        assert_eq!(names.due(&wanted, now), keys(&["cf:10", "mr:AbCd"]), "a jar name has no site to ask, and each key once");
        // Every redraw asks again: nothing more goes out.
        assert!(names.due(&wanted, now).is_empty());
        assert_eq!(names.known("cf:10"), Known::Asking);
        assert_eq!(names.known("src:jade.jar"), Known::Unasked);
    }

    #[test]
    fn an_answer_is_kept_and_never_asked_again() {
        let names = Names::default();
        let now = Instant::now();
        let asked = names.due(&keys(&["cf:10"]), now);
        let got = lookup(&asked, &Fake::new());
        names.settle(&asked, got, now);
        assert_eq!(names.known("cf:10"), Known::Found(found("Jade", 10)));
        assert!(names.due(&keys(&["cf:10"]), now + Duration::from_secs(3600)).is_empty());
    }

    #[test]
    fn a_miss_is_asked_again_later_and_the_wait_grows() {
        let names = Names::default();
        let t0 = Instant::now();
        let asked = names.due(&keys(&["cf:99"]), t0);
        names.settle(&asked, HashMap::new(), t0);
        assert_eq!(names.known("cf:99"), Known::Missed);
        // Too soon: not asked. After the wait: asked again, and it reads as asking meanwhile.
        assert!(names.due(&keys(&["cf:99"]), t0 + retry_after(1) - Duration::from_secs(1)).is_empty());
        let t1 = t0 + retry_after(1);
        assert_eq!(names.due(&keys(&["cf:99"]), t1), keys(&["cf:99"]));
        assert_eq!(names.known("cf:99"), Known::Asking);
        assert!(names.due(&keys(&["cf:99"]), t1).is_empty(), "one question at a time");
        // Missed again: the next wait is longer.
        names.settle(&keys(&["cf:99"]), HashMap::new(), t1);
        assert!(retry_after(2) > retry_after(1));
        assert!(names.due(&keys(&["cf:99"]), t1 + retry_after(1)).is_empty(), "the second wait is longer than the first");
        assert_eq!(names.due(&keys(&["cf:99"]), t1 + retry_after(2)), keys(&["cf:99"]));
        // It finally answers.
        let t2 = t1 + retry_after(2);
        names.settle(&keys(&["cf:99"]), [("cf:99".to_string(), found("Late", 99))].into(), t2);
        assert_eq!(names.known("cf:99"), Known::Found(found("Late", 99)));
    }

    #[test]
    fn the_screen_is_told_when_the_next_retry_is_due() {
        let names = Names::default();
        let t0 = Instant::now();
        assert_eq!(names.next_retry(t0), None);
        let asked = names.due(&keys(&["cf:99", "cf:98"]), t0);
        assert_eq!(names.next_retry(t0), None, "a question that is out isn't waiting for a retry");
        names.settle(&asked, HashMap::new(), t0);
        assert_eq!(names.next_retry(t0), Some(retry_after(1)));
        assert_eq!(names.next_retry(t0 + Duration::from_secs(20)), Some(retry_after(1) - Duration::from_secs(20)));
        assert_eq!(names.next_retry(t0 + Duration::from_secs(500)), Some(Duration::ZERO));
    }

    #[test]
    fn the_wait_between_tries_is_capped() {
        assert_eq!(retry_after(1), Duration::from_secs(60));
        assert_eq!(retry_after(2), Duration::from_secs(120));
        assert_eq!(retry_after(50), Duration::from_secs(15 * 60));
    }

    #[test]
    fn a_missed_key_reads_as_a_site_mod_and_an_asked_one_as_asking() {
        let names = Names::default();
        let now = Instant::now();
        assert!(matches!(resolve_key("cf:99", &[], &[], &names), Who::Asking));
        let asked = names.due(&keys(&["cf:99", "mr:Zz"]), now);
        assert!(matches!(resolve_key("cf:99", &[], &[], &names), Who::Asking));
        names.settle(&asked, HashMap::new(), now);
        assert!(matches!(resolve_key("cf:99", &[], &[], &names), Who::Nothing { site: Some(Site::Curse), .. }));
        assert!(matches!(resolve_key("mr:Zz", &[], &[], &names), Who::Nothing { site: Some(Site::Modrinth), .. }));
        assert_eq!(unknown_name(Some(Site::Curse)), "A CurseForge mod");
        assert_eq!(unknown_name(None), "A mod");
    }

    #[test]
    fn legacy_modrinth_hash_key_is_never_treated_as_curseforge() {
        let mr_hash = (1u64 << 63) | 0x1234_5678;
        let legacy = format!("cf:{mr_hash}");
        assert_eq!(parse_key(&legacy), KeyRef::Plain(String::new()));

        let mut a = jar(crate::modrinth::num_id("dhseed99"), crate::modrinth::num_id("ver99999"), "Distant Horizons SeedGen");
        a.mr_project = "dhseed99".into();
        a.mr_version = "ver99999".into();
        let legacy_known = format!("cf:{}", a.project_id);
        assert_eq!(by_key(&[a.clone()], &legacy_known).map(|x| x.name.as_str()), Some("Distant Horizons SeedGen"));
        assert_eq!(parse_key(&legacy_known), KeyRef::Modrinth("dhseed99".into()));
    }
}
