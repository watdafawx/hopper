//! Merging one file of a pack update from three copies: the installed
//! pack's (`base`), the player's (`yours`) and the new pack's (`theirs`).
//!
//! Settings files are merged setting by setting: one you never changed
//! takes the new pack's value, one you did keeps yours. Where the new pack
//! wanted something else for a setting you changed, yours stays and it is
//! listed, so nothing has to be asked before the update.

use crate::configedit::{self, Entry, Format, Value};
use crate::packdiff::SettingDiff;
use std::collections::HashMap;

type Key = (Vec<String>, String);

/// A settings file after the merge.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Merged {
    pub text: String,
    /// Your settings that stayed although the new pack wants another value.
    pub kept: Vec<SettingDiff>,
    /// Yours that the new version doesn't accept any more (out of its range
    /// or not one of its choices): they took the pack's value.
    pub refused: Vec<SettingDiff>,
}

/// Whether a file is mod settings an update merges setting by setting: not
/// scripts, quests or other pack content, where a value can be anything.
pub fn mergeable(rel: &str) -> bool {
    Format::of(rel).is_some() && (rel.starts_with("defaultconfigs/") || rel.starts_with("config/") && !crate::packdiff::pack_content(rel))
}

/// The settings of `text`, or `None` when the reader doesn't see all of the
/// file (lists of tables, YAML lists, a key written twice): merging by
/// setting would lose what it can't see.
fn whole(f: Format, rel: &str, text: &str) -> Option<HashMap<Key, Entry>> {
    let entries: Vec<Entry> = configedit::parse_as(f, text).ok()?.into_iter().flat_map(|s| s.entries).collect();
    let code = |l: &str| !l.is_empty() && !l.starts_with(['#', ';', '!']);
    match f {
        Format::Toml if text.lines().any(|l| l.trim_start().starts_with("[[")) => return None,
        Format::Flat => {
            let seen: std::collections::HashSet<usize> = entries.iter().map(|e| e.line).collect();
            let yaml = rel.ends_with(".yml") || rel.ends_with(".yaml");
            for (i, l) in text.lines().enumerate().map(|(i, l)| (i + 1, l.trim())).filter(|(_, l)| code(l)) {
                let header = l.starts_with('[') && l.ends_with(']') || yaml && l.ends_with(':');
                if !header && !seen.contains(&i) || l.ends_with('\\') {
                    return None;
                }
            }
        }
        _ => {}
    }
    let n = entries.len();
    let map: HashMap<Key, Entry> = entries.into_iter().map(|e| ((e.path.clone(), e.key.clone()), e)).collect();
    (n > 0 && map.len() == n).then_some(map)
}

fn diff(e: &Entry, yours: &Value, pack: &Value) -> SettingDiff {
    SettingDiff { path: e.path.clone(), key: e.key.clone(), label: e.label(), yours: yours.text(), pack: pack.text(), changed_by_you: true }
}

/// Your value was one your file listed and the new version's list no longer
/// has it. One you typed yourself was never listed, and stays.
fn dropped_choice(ye: &Entry, te: &Entry) -> bool {
    let v = ye.value.text();
    ye.allowed.contains(&v) && !te.allowed.is_empty() && !te.allowed.contains(&v)
}

/// `rel` merged setting by setting. `shared`: the group shares this file's
/// settings (`configsync`), so its values aren't "yours" and aren't listed.
/// `None` when the file can't be merged this way without losing something.
pub fn settings(rel: &str, base: Option<&str>, yours: &str, theirs: &str, shared: bool) -> Option<Merged> {
    if !mergeable(rel) {
        return None;
    }
    let f = Format::of(rel)?;
    // No base: the installed pack didn't ship this file, so all of it is yours.
    let b = match base {
        Some(b) => whole(f, rel, b)?,
        None => HashMap::new(),
    };
    let (y, t) = (whole(f, rel, yours)?, whole(f, rel, theirs)?);
    let mut out = Merged::default();
    // The value every setting of the new pack's file ends with, where it
    // isn't the pack's.
    let mut mine: Vec<(&Key, &Value)> = Vec::new();
    for (k, te) in &t {
        let Some(ye) = y.get(k) else { continue };
        if configedit::same(&ye.value, &te.value) || b.get(k).is_some_and(|be| configedit::same(&be.value, &ye.value)) {
            continue;
        }
        if te.check(&ye.value).is_some() || dropped_choice(ye, te) {
            out.refused.push(diff(te, &ye.value, &te.value));
            continue;
        }
        mine.push((k, &ye.value));
        // The pack left this one alone: nothing to tell.
        let pack_moved = b.get(k).is_none_or(|be| !configedit::same(&be.value, &te.value));
        if pack_moved && !shared {
            out.kept.push(diff(te, &ye.value, &te.value));
        }
    }
    // Settings only your copy has: ones you (or a mod) added. One the pack
    // had and dropped goes, unless you changed it; one still at the mod's
    // own default is written again by the mod.
    let mut only_yours: Vec<&Entry> = y
        .iter()
        .filter(|(k, _)| !t.contains_key(*k))
        .filter(|(k, e)| b.get(*k).is_none_or(|be| !configedit::same(&be.value, &e.value)))
        .map(|(_, e)| e)
        .filter(|e| e.is_default() != Some(true))
        .collect();
    only_yours.sort_by_key(|e| e.line);

    let mut text = theirs.to_string();
    for (k, v) in &mine {
        text = configedit::set_as(f, &text, &k.0, &k.1, v).ok()?;
    }
    for e in &only_yours {
        text = insert(f, rel, &text, e)?;
    }
    // Read back: every setting must have come out as decided.
    let after = whole(f, rel, &text)?;
    let want = |k: &Key, v: &Value| after.get(k).is_some_and(|e| configedit::same(&e.value, v));
    let kept_ok = mine.iter().all(|(k, v)| want(k, v)) && only_yours.iter().all(|e| want(&(e.path.clone(), e.key.clone()), &e.value));
    if !kept_ok || after.len() != t.len() + only_yours.len() {
        return None;
    }
    out.text = text;
    out.kept.sort_by(|a, b| (&a.path, &a.key).cmp(&(&b.path, &b.key)));
    out.refused.sort_by(|a, b| (&a.path, &a.key).cmp(&(&b.path, &b.key)));
    Some(out)
}

/// `text` with setting `e` added. `None` for a format where that isn't safe.
fn insert(f: Format, rel: &str, text: &str, e: &Entry) -> Option<String> {
    match f {
        Format::Toml => configedit::insert_toml(text, &e.path, &e.key, &e.value).ok(),
        // Order doesn't matter in a flat properties file.
        Format::Flat if rel.ends_with(".properties") && e.path.is_empty() => {
            let nl = if text.contains("\r\n") { "\r\n" } else { "\n" };
            let gap = if text.is_empty() || text.ends_with('\n') { "" } else { nl };
            Some(format!("{text}{gap}{}={}{nl}", e.key, e.value.text()))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const REL: &str = "config/x-common.toml";

    fn m(base: &str, yours: &str, theirs: &str) -> Merged {
        settings(REL, Some(base), yours, theirs, false).expect("merges")
    }

    #[test]
    fn untouched_settings_take_the_packs_and_yours_stay() {
        let r = m("a = 1\nb = 1\nc = 1\n", "a = 1\nb = 9\nc = 1\n", "a = 2\nb = 1\nc = 1\nnew = 5\n");
        assert_eq!(r.text, "a = 2\nb = 9\nc = 1\nnew = 5\n");
        assert!(r.kept.is_empty(), "the pack left b alone: nothing to tell");
    }

    #[test]
    fn both_changed_keeps_yours_and_tells() {
        let r = m("a = 1\n", "a = 5\n", "a = 2\n");
        assert_eq!(r.text, "a = 5\n");
        assert_eq!((r.kept.len(), r.kept[0].yours.as_str(), r.kept[0].pack.as_str()), (1, "5", "2"));
    }

    #[test]
    fn a_setting_the_old_pack_never_had_is_yours() {
        let r = m("a = 1\n", "a = 1\nb = 3\n", "a = 1\nb = 4\n");
        assert_eq!(r.text, "a = 1\nb = 3\n");
        assert_eq!(r.kept.len(), 1);
    }

    #[test]
    fn your_own_settings_are_carried_into_tables() {
        let r = m("[t]\na = 1\n", "[t]\na = 1\nmine = \"x\"\n[own]\nz = true\n", "[t]\na = 2\n");
        let again = configedit::parse(&r.text).unwrap();
        let has = |p: &str, k: &str| again.iter().flat_map(|s| &s.entries).any(|e| e.path == [p.to_string()] && e.key == k);
        assert!(has("t", "mine") && has("own", "z"), "{}", r.text);
        assert!(r.text.contains("a = 2"));
    }

    #[test]
    fn a_mods_own_default_is_not_carried() {
        let r = m("a = 1\n", "a = 1\n#Default: 4\nb = 4\n", "a = 2\n");
        assert_eq!(r.text, "a = 2\n");
    }

    #[test]
    fn a_value_the_new_version_refuses_takes_the_packs() {
        let r = m("#Range: 1 ~ 100\na = 10\n", "#Range: 1 ~ 100\na = 90\n", "#Range: 1 ~ 50\na = 10\n");
        assert!(r.text.contains("a = 10"));
        assert_eq!((r.kept.len(), r.refused.len()), (0, 1));
    }

    #[test]
    fn a_custom_choice_stays_but_a_dropped_one_goes() {
        let f = |list: &str, v: &str| format!("#Allowed Values: {list}\na = \"{v}\"\n");
        let r = m(&f("X, Y, Z", "X"), &f("X, Y, Z", "mine"), &f("X, Z", "Z"));
        assert!(r.text.contains("a = \"mine\""));
        let r = m(&f("X, Y, Z", "X"), &f("X, Y, Z", "Y"), &f("X, Z", "Z"));
        assert!(r.text.contains("a = \"Z\""));
        assert_eq!((r.kept.len(), r.refused.len()), (0, 1));
    }

    #[test]
    fn lists_are_one_value() {
        let r = m("l = [\"a\"]\n", "l = [\"a\", \"mine\"]\n", "l = [\"a\", \"pack\"]\n");
        assert_eq!(r.text, "l = [\"a\", \"mine\"]\n");
        assert_eq!(r.kept.len(), 1);
    }

    #[test]
    fn files_the_reader_cant_see_whole_are_left_to_the_line_merge() {
        assert!(settings(REL, Some("[[r]]\na = 1\n"), "[[r]]\na = 2\n", "b = 1\n", false).is_none());
        assert!(settings("config/x.yml", Some("a: 1\nl:\n  - x\n"), "a: 2\nl:\n  - y\n", "a: 1\nl:\n  - z\n", false).is_none());
        assert!(settings("kubejs/data/x.json", Some("{\"a\":1}"), "{\"a\":2}", "{\"a\":3}", false).is_none(), "a script's data isn't settings");
    }

    #[test]
    fn a_groups_shared_settings_are_not_listed_as_yours() {
        let r = settings(REL, Some("a = 1\n"), "a = 5\n", "a = 2\n", true).unwrap();
        assert_eq!((r.text.as_str(), r.kept.len()), ("a = 5\n", 0));
    }

    #[test]
    fn json_and_properties_merge_too() {
        let j = settings("config/x.json", Some("{\n  \"a\": 1,\n  \"b\": 1\n}"), "{\n  \"a\": 7,\n  \"b\": 1\n}", "{\n  \"a\": 1,\n  \"b\": 2\n}", false).unwrap();
        assert_eq!(j.text, "{\n  \"a\": 7,\n  \"b\": 2\n}");
        let p = settings("config/x.properties", Some("a=1\nb=1\n"), "a=1\nb=1\nmine=3\n", "a=2\nb=1\n", false).unwrap();
        assert_eq!(p.text, "a=2\nb=1\nmine=3\n");
    }
}
