//! What the crash rules read from mod jars. They ask through this trait
//! instead of reading jars themselves, so they can live apart from Hopper's
//! jar caches (hopper-core's `deps::Jars` answers in the app;
//! [`crate::modjar::Plain`] reads the jars directly).

use std::collections::HashMap;
use std::path::Path;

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
}
