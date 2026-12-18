//! What the crash rules read from mod jars. They ask through this trait
//! instead of reading jars themselves, so they can live apart from Hopper's
//! jar caches (hopper-core's `deps::Jars` answers in the app;
//! [`crate::modjar::Plain`] reads the jars directly).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

pub trait ModFacts {
    /// The mod ids the jar itself is (not nested ones) and its display name.
    fn own_ids(&self, jar: &Path) -> (Vec<String>, String);
    /// The version of the jar's own (first) mod, empty when it doesn't say.
    fn own_version(&self, jar: &Path) -> String;
    /// The mod ids the jar names as needed or optional.
    fn wants(&self, jar: &Path) -> Vec<String>;
    /// The mod ids the jar provides (nested jars included).
    fn provides(&self, jar: &Path) -> Vec<String>;
    /// The version range the jar declares for mod `id`, when it limits any.
    fn range_for(&self, jar: &Path, id: &str) -> Option<String>;
    /// How many turned-on mods in `mods_dir` need each mod id.
    fn dependents(&self, mods_dir: &Path) -> HashMap<String, usize>;
    /// [`own_ids`](ModFacts::own_ids) for a jar whose [`Stamp`] a listing of its folder already gave.
    fn own_ids_at(&self, jar: &Path, _stamp: Stamp) -> (Vec<String>, String) {
        self.own_ids(jar)
    }
    /// [`dependents`](ModFacts::dependents) with the [`Stamp`] of each jar in the folder, from one listing.
    fn dependents_at(&self, mods_dir: &Path, _listed: &HashMap<PathBuf, Stamp>) -> HashMap<String, usize> {
        self.dependents(mods_dir)
    }
    /// The mod ids the jar needs (not the optional ones). Read from the jar
    /// (cached per run) unless the app has its own cache.
    fn requires(&self, jar: &Path) -> Vec<String> {
        crate::modjar::jar(jar).map(|j| j.requires.iter().map(|(i, _)| i.clone()).collect()).unwrap_or_default()
    }
}

/// A file's size and modified time, as its folder's listing gives them. On
/// Windows one listing of a pack's ~1,100 jars takes a millisecond; asking
/// the disk about each jar on its own takes ~60.
pub type Stamp = (u64, Option<std::time::SystemTime>);

/// The plain files in `dir` with their [`Stamp`]s (a link is left out: its
/// listing entry says nothing of the file it points to).
pub fn list(dir: &Path) -> HashMap<PathBuf, Stamp> {
    let mut out = HashMap::new();
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        if let Ok(m) = e.metadata()
            && m.is_file()
        {
            out.insert(e.path(), (m.len(), m.modified().ok()));
        }
    }
    out
}

type Ids = (Vec<String>, String);

/// The answers of another [`ModFacts`], kept for as long as this lives. One
/// reading of a crash asks the same jars the same things thousands of times
/// (every mod id, for every name the crash mentions), and each ask is a trip
/// to the disk to check the jar hasn't changed. Nothing changes the jars
/// while one crash is read, so each answer is worked out once.
pub struct Memo<'a> {
    inner: &'a dyn ModFacts,
    own: Mutex<HashMap<PathBuf, Ids>>,
    version: Mutex<HashMap<PathBuf, String>>,
    wants: Mutex<HashMap<PathBuf, Vec<String>>>,
    provides: Mutex<HashMap<PathBuf, Vec<String>>>,
    requires: Mutex<HashMap<PathBuf, Vec<String>>>,
    range: Mutex<HashMap<(PathBuf, String), Option<String>>>,
    dependents: Mutex<HashMap<PathBuf, HashMap<String, usize>>>,
    /// The jars of one folder as it was listed when this was made.
    listed: Option<(PathBuf, HashMap<PathBuf, Stamp>)>,
}

impl<'a> Memo<'a> {
    pub fn new(inner: &'a dyn ModFacts) -> Self {
        Memo {
            inner,
            own: Default::default(),
            version: Default::default(),
            wants: Default::default(),
            provides: Default::default(),
            requires: Default::default(),
            range: Default::default(),
            dependents: Default::default(),
            listed: None,
        }
    }

    /// Lists the jars in `dir` once, so what is asked of them needn't stat each.
    pub fn listing(mut self, dir: &Path) -> Self {
        self.listed = Some((dir.to_path_buf(), list(dir)));
        self
    }
}

/// What `map` has for `key`, else what `ask` works out (kept). The lock isn't
/// held while asking, so a slow answer doesn't block the others.
fn memo<K: std::hash::Hash + Eq + Clone, V: Clone>(map: &Mutex<HashMap<K, V>>, key: &K, ask: impl FnOnce() -> V) -> V {
    if let Some(v) = map.lock().unwrap_or_else(|e| e.into_inner()).get(key) {
        return v.clone();
    }
    let v = ask();
    map.lock().unwrap_or_else(|e| e.into_inner()).insert(key.clone(), v.clone());
    v
}

impl ModFacts for Memo<'_> {
    fn own_ids(&self, jar: &Path) -> Ids {
        memo(&self.own, &jar.to_path_buf(), || match self.listed.as_ref().and_then(|(_, l)| l.get(jar)) {
            Some(stamp) => self.inner.own_ids_at(jar, *stamp),
            None => self.inner.own_ids(jar),
        })
    }
    fn own_version(&self, jar: &Path) -> String {
        memo(&self.version, &jar.to_path_buf(), || self.inner.own_version(jar))
    }
    fn wants(&self, jar: &Path) -> Vec<String> {
        memo(&self.wants, &jar.to_path_buf(), || self.inner.wants(jar))
    }
    fn requires(&self, jar: &Path) -> Vec<String> {
        memo(&self.requires, &jar.to_path_buf(), || self.inner.requires(jar))
    }
    fn provides(&self, jar: &Path) -> Vec<String> {
        memo(&self.provides, &jar.to_path_buf(), || self.inner.provides(jar))
    }
    fn range_for(&self, jar: &Path, id: &str) -> Option<String> {
        memo(&self.range, &(jar.to_path_buf(), id.to_string()), || self.inner.range_for(jar, id))
    }
    fn dependents(&self, mods_dir: &Path) -> HashMap<String, usize> {
        memo(&self.dependents, &mods_dir.to_path_buf(), || match &self.listed {
            Some((dir, l)) if dir == mods_dir => self.inner.dependents_at(mods_dir, l),
            _ => self.inner.dependents(mods_dir),
        })
    }
}

/// A jar as a crash report's mod list names it.
#[derive(Clone, Debug, PartialEq)]
pub struct Listed {
    pub file: String,
    pub name: String,
    pub id: String,
    pub version: String,
    /// History's kept copy of it, when there is one: its own facts.
    pub kept: Option<PathBuf>,
}

/// The mods `listed` (a crash report's mod list) that are gone from `dir`
/// since: no jar there (turned off or not) is that file or has that mod id.
/// By file name. A crash is read as it happened, so a mod deleted after it
/// still counts (it never makes an old crash look surer).
pub fn gone(facts: &dyn ModFacts, dir: &Path, present: &[String], listed: Vec<Listed>) -> HashMap<String, Listed> {
    let here: std::collections::HashSet<String> = present.iter().map(|f| f.trim_end_matches(".disabled").to_ascii_lowercase()).collect();
    let mut left: Vec<Listed> = listed.into_iter().filter(|l| !here.contains(&l.file.to_ascii_lowercase())).collect();
    if left.is_empty() {
        return HashMap::new();
    }
    // Most are nested jars (a jar inside another): their id is still here.
    let mut ids: std::collections::HashSet<String> = std::collections::HashSet::new();
    for f in present {
        let p = dir.join(f);
        ids.extend(facts.own_ids(&p).0.into_iter().map(|i| i.to_ascii_lowercase()));
    }
    left.retain(|l| !ids.contains(&l.id.to_ascii_lowercase()));
    if !left.is_empty() {
        for f in present {
            ids.extend(facts.provides(&dir.join(f)).into_iter().map(|i| i.to_ascii_lowercase()));
        }
        left.retain(|l| !ids.contains(&l.id.to_ascii_lowercase()));
    }
    left.into_iter().map(|l| (l.file.clone(), l)).collect()
}

/// Another [`ModFacts`], answering for the jars in `gone` (by file name, in
/// `dir`) from the crash report's list instead of the disk.
pub struct WithGone<'a> {
    inner: &'a dyn ModFacts,
    dir: PathBuf,
    gone: &'a HashMap<String, Listed>,
}

impl<'a> WithGone<'a> {
    pub fn new(inner: &'a dyn ModFacts, dir: &Path, gone: &'a HashMap<String, Listed>) -> Self {
        WithGone { inner, dir: dir.to_path_buf(), gone }
    }
    fn of(&self, jar: &Path) -> Option<&Listed> {
        if self.gone.is_empty() || jar.parent() != Some(self.dir.as_path()) {
            return None;
        }
        self.gone.get(jar.file_name()?.to_str()?)
    }
}

impl ModFacts for WithGone<'_> {
    fn own_ids(&self, jar: &Path) -> Ids {
        match self.of(jar) {
            Some(l) => (vec![l.id.clone()], l.name.clone()),
            None => self.inner.own_ids(jar),
        }
    }
    fn own_ids_at(&self, jar: &Path, stamp: Stamp) -> Ids {
        self.inner.own_ids_at(jar, stamp)
    }
    fn own_version(&self, jar: &Path) -> String {
        match self.of(jar) {
            Some(l) => l.version.clone(),
            None => self.inner.own_version(jar),
        }
    }
    fn wants(&self, jar: &Path) -> Vec<String> {
        match self.of(jar) {
            Some(l) => l.kept.as_ref().map(|k| self.inner.wants(k)).unwrap_or_default(),
            None => self.inner.wants(jar),
        }
    }
    fn requires(&self, jar: &Path) -> Vec<String> {
        match self.of(jar) {
            Some(l) => l.kept.as_ref().map(|k| self.inner.requires(k)).unwrap_or_default(),
            None => self.inner.requires(jar),
        }
    }
    fn provides(&self, jar: &Path) -> Vec<String> {
        match self.of(jar) {
            Some(l) => l.kept.as_ref().map(|k| self.inner.provides(k)).filter(|v| !v.is_empty()).unwrap_or_else(|| vec![l.id.clone()]),
            None => self.inner.provides(jar),
        }
    }
    fn range_for(&self, jar: &Path, id: &str) -> Option<String> {
        match self.of(jar) {
            Some(l) => l.kept.as_ref().and_then(|k| self.inner.range_for(k, id)),
            None => self.inner.range_for(jar, id),
        }
    }
    fn dependents(&self, mods_dir: &Path) -> HashMap<String, usize> {
        self.inner.dependents(mods_dir)
    }
    fn dependents_at(&self, mods_dir: &Path, listed: &HashMap<PathBuf, Stamp>) -> HashMap<String, usize> {
        self.inner.dependents_at(mods_dir, listed)
    }
}

/// `ids` (a jar's mod ids by file name) asking the disk once per jar.
pub fn once<'a>(ids: &'a impl Fn(&str) -> Vec<String>) -> impl Fn(&str) -> Vec<String> + 'a {
    let seen = std::cell::RefCell::new(HashMap::<String, Vec<String>>::new());
    move |file| {
        if let Some(v) = seen.borrow().get(file) {
            return v.clone();
        }
        let v = ids(file);
        seen.borrow_mut().insert(file.to_string(), v.clone());
        v
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    /// Counts what it is asked, and whether it was given a listed stamp.
    #[derive(Default)]
    struct Counting {
        asked: Cell<usize>,
        stamped: Cell<usize>,
        dependents: Cell<usize>,
    }

    impl ModFacts for Counting {
        fn own_ids(&self, jar: &Path) -> (Vec<String>, String) {
            self.asked.set(self.asked.get() + 1);
            (vec![jar.file_name().unwrap().to_string_lossy().into_owned()], String::new())
        }
        fn own_version(&self, _: &Path) -> String {
            String::new()
        }
        fn wants(&self, _: &Path) -> Vec<String> {
            Vec::new()
        }
        fn provides(&self, _: &Path) -> Vec<String> {
            Vec::new()
        }
        fn range_for(&self, _: &Path, _: &str) -> Option<String> {
            None
        }
        fn dependents(&self, _: &Path) -> HashMap<String, usize> {
            self.dependents.set(self.dependents.get() + 1);
            HashMap::new()
        }
        fn own_ids_at(&self, jar: &Path, _: Stamp) -> (Vec<String>, String) {
            self.stamped.set(self.stamped.get() + 1);
            self.own_ids(jar)
        }
    }

    #[test]
    fn a_jar_is_asked_once_and_a_listed_one_with_its_stamp() {
        let dir = std::env::temp_dir().join(format!("hopper-memo-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.jar"), b"x").unwrap();
        let inner = Counting::default();
        let memo = Memo::new(&inner).listing(&dir);
        for _ in 0..5 {
            assert_eq!(memo.own_ids(&dir.join("a.jar")).0, ["a.jar"]);
            // Not in the listing: asked without a stamp, once.
            assert_eq!(memo.own_ids(&dir.join("b.jar")).0, ["b.jar"]);
            memo.dependents(&dir);
        }
        assert_eq!((inner.asked.get(), inner.stamped.get(), inner.dependents.get()), (2, 1, 1));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn once_asks_each_file_one_time() {
        let n = Cell::new(0);
        let ids = |f: &str| {
            n.set(n.get() + 1);
            vec![f.to_string()]
        };
        let once = once(&ids);
        assert_eq!(once("a.jar"), ["a.jar"]);
        assert_eq!(once("a.jar"), ["a.jar"]);
        assert_eq!(once("b.jar"), ["b.jar"]);
        assert_eq!(n.get(), 2);
    }
}
