//! Quests a player added to a pack, carried into the pack's new quest files.
//!
//! FTB Quests saves every quest file again with new fields and spacing, so a
//! file that differs says nothing about who edited it. The ids do: a quest
//! the installed pack doesn't have was added here. Those go into the pack's
//! new chapter as they are written; the rest of the file is the pack's.

use std::collections::{HashMap, HashSet};
use std::ops::Range;

/// A quest file after the merge.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Merged {
    pub text: String,
    /// Quests (or texts) of yours that went into the pack's new file.
    pub added: usize,
    /// Quests of the pack you had removed or reworded: they are the pack's
    /// again.
    pub replaced: usize,
}

/// A chapter or a text file of FTB Quests that can be merged.
pub fn mergeable(rel: &str) -> bool {
    rel.starts_with("config/ftbquests/quests/") && rel.ends_with(".snbt") && (chapter(rel) || lang(rel))
}

fn chapter(rel: &str) -> bool {
    rel.starts_with("config/ftbquests/quests/chapters/")
}

fn lang(rel: &str) -> bool {
    rel.starts_with("config/ftbquests/quests/lang/")
}

/// Reads just enough SNBT to find where things start and end.
struct Scan<'a> {
    b: &'a [u8],
    i: usize,
}

impl Scan<'_> {
    /// Past spaces, commas and comments.
    fn skip(&mut self) {
        while let Some(&c) = self.b.get(self.i) {
            match c {
                b' ' | b'\t' | b'\r' | b'\n' | b',' => self.i += 1,
                b'#' => {
                    while self.b.get(self.i).is_some_and(|c| *c != b'\n') {
                        self.i += 1;
                    }
                }
                _ => break,
            }
        }
    }

    fn string(&mut self) -> Option<()> {
        let q = *self.b.get(self.i)?;
        self.i += 1;
        loop {
            match *self.b.get(self.i)? {
                b'\\' => self.i += 2,
                c => {
                    self.i += 1;
                    if c == q {
                        return Some(());
                    }
                }
            }
        }
    }

    fn word(&mut self) -> Option<()> {
        let from = self.i;
        while self.b.get(self.i).is_some_and(|c| !b" \t\r\n,:;{}[]\"'".contains(c)) {
            self.i += 1;
        }
        (self.i > from).then_some(())
    }

    fn value(&mut self) -> Option<Range<usize>> {
        self.skip();
        let from = self.i;
        match *self.b.get(self.i)? {
            b'"' | b'\'' => self.string()?,
            b'{' | b'[' => {
                let mut depth = 0usize;
                loop {
                    match *self.b.get(self.i)? {
                        b'"' | b'\'' => {
                            self.string()?;
                            continue;
                        }
                        b'#' => {
                            self.skip();
                            continue;
                        }
                        b'{' | b'[' => depth += 1,
                        b'}' | b']' => depth -= 1,
                        _ => {}
                    }
                    self.i += 1;
                    if depth == 0 {
                        break;
                    }
                }
            }
            _ => self.word()?,
        }
        Some(from..self.i)
    }
}

fn unquote(s: &str) -> &str {
    s.trim_matches(['"', '\''])
}

/// The `key: value` pairs of the compound at `at` (its braces included), as
/// (key, the pair's text, the value's text), and where its closing brace is.
type Members<'a> = (Vec<(&'a str, Range<usize>, Range<usize>)>, usize);

fn members(text: &str, at: Range<usize>) -> Option<Members<'_>> {
    let mut s = Scan { b: &text.as_bytes()[..at.end], i: at.start };
    s.skip();
    if s.b.get(s.i) != Some(&b'{') {
        return None;
    }
    s.i += 1;
    let mut out = Vec::new();
    loop {
        s.skip();
        let from = s.i;
        match *s.b.get(s.i)? {
            b'}' => return Some((out, s.i)),
            b'"' | b'\'' => s.string()?,
            _ => s.word()?,
        }
        let key = unquote(text.get(from..s.i)?);
        s.skip();
        if s.b.get(s.i) != Some(&b':') {
            return None;
        }
        s.i += 1;
        let v = s.value()?;
        out.push((key, from..v.end, v));
    }
}

/// The items of the list at `at` (its brackets included), and where its
/// closing bracket is.
fn items(text: &str, at: Range<usize>) -> Option<(Vec<Range<usize>>, usize)> {
    let mut s = Scan { b: &text.as_bytes()[..at.end], i: at.start + 1 };
    let mut out = Vec::new();
    loop {
        s.skip();
        if s.b.get(s.i) == Some(&b']') {
            return Some((out, s.i));
        }
        out.push(s.value()?);
    }
}

fn field<'a>(text: &'a str, at: &Range<usize>, key: &str) -> Option<&'a str> {
    let (m, _) = members(text, at.clone())?;
    let v = m.into_iter().find(|(k, ..)| *k == key)?.2;
    text.get(v)
}

/// The chapter's quests by id, and where the quest list ends (`None` when
/// the file has no quest list).
struct Chapter<'a> {
    text: &'a str,
    quests: Vec<(&'a str, Range<usize>)>,
    end: usize,
}

fn read_chapter(text: &str) -> Option<Chapter<'_>> {
    let (m, _) = members(text, 0..text.len())?;
    let list = m.into_iter().find(|(k, ..)| *k == "quests")?.2;
    let (all, end) = items(text, list)?;
    let quests = all
        .into_iter()
        .map(|r| field(text, &r, "id").map(|id| (unquote(id), r)))
        .collect::<Option<Vec<_>>>()?;
    Some(Chapter { text, quests, end })
}

/// Puts `parts` in front of `end` in `text`, one per line at `indent` tabs.
fn put(text: &str, end: usize, parts: &[&str], indent: &str) -> String {
    let head = text[..end].trim_end();
    let close = if indent.len() > 1 { &indent[1..] } else { "" };
    let mut out = String::with_capacity(text.len() + parts.iter().map(|p| p.len() + 4).sum::<usize>());
    out.push_str(head);
    for p in parts {
        out.push('\n');
        out.push_str(indent);
        out.push_str(p);
    }
    out.push('\n');
    out.push_str(close);
    out.push_str(&text[end..]);
    out
}

/// The pack's new quest file with what you added to yours. `None` when a
/// copy can't be read: the caller then uses the pack's and tells.
pub fn merge(rel: &str, base: &str, yours: &str, theirs: &str) -> Option<Merged> {
    if chapter(rel) { merge_chapter(base, yours, theirs) } else if lang(rel) { merge_lang(base, yours, theirs) } else { None }
}

fn merge_chapter(base: &str, yours: &str, theirs: &str) -> Option<Merged> {
    let (b, y, t) = (read_chapter(base)?, read_chapter(yours)?, read_chapter(theirs)?);
    let had: HashMap<&str, &Range<usize>> = b.quests.iter().map(|(id, r)| (*id, r)).collect();
    let new: HashSet<&str> = t.quests.iter().map(|(id, _)| *id).collect();
    let here: HashSet<&str> = y.quests.iter().map(|(id, _)| *id).collect();
    let added: Vec<&str> = y.quests.iter().filter(|(id, _)| !had.contains_key(id) && !new.contains(id)).map(|(_, r)| &yours[r.clone()]).collect();
    let words = |c: &Chapter, r: &Range<usize>, k: &str| field(c.text, r, k).map(|s| s.split_whitespace().collect::<String>());
    let removed = had.keys().filter(|id| !here.contains(*id) && new.contains(*id)).count();
    let reworded = y
        .quests
        .iter()
        .filter(|(id, r)| {
            had.get(id).is_some_and(|br| {
                // Both must have the text: an upgrade moves it to lang files.
                ["title", "subtitle", "description"].iter().any(|k| matches!((words(&b, br, k), words(&y, r, k)), (Some(p), Some(q)) if p != q))
            })
        })
        .count();
    let text = if added.is_empty() { theirs.to_string() } else { put(theirs, t.end, &added, "\t\t") };
    // It must still read, with every quest in it.
    if read_chapter(&text)?.quests.len() != t.quests.len() + added.len() {
        return None;
    }
    Some(Merged { text, added: added.len(), replaced: removed + reworded })
}

/// Quest texts: a key the installed pack doesn't have belongs to something
/// you added; one you reworded stays as you wrote it.
fn merge_lang(base: &str, yours: &str, theirs: &str) -> Option<Merged> {
    let read = |text: &'_ str| members(text, 0..text.len()).map(|(m, end)| (m.into_iter().map(|(k, p, v)| (k.to_string(), (p, v))).collect::<HashMap<_, _>>(), end));
    let ((b, _), (y, _), (t, end)) = (read(base)?, read(yours)?, read(theirs)?);
    let flat = |text: &str, r: &Range<usize>| text[r.clone()].split_whitespace().collect::<String>();
    let mut add: Vec<(usize, &str)> = Vec::new();
    let mut swap: Vec<(Range<usize>, &str)> = Vec::new();
    for (k, (pair, v)) in &y {
        let mine = flat(yours, v);
        match (b.get(k), t.get(k)) {
            (None, None) => add.push((pair.start, &yours[pair.clone()])),
            (Some((_, bv)), Some((_, tv))) if flat(base, bv) != mine && flat(theirs, tv) != mine => swap.push((tv.clone(), &yours[v.clone()])),
            _ => {}
        }
    }
    let n = add.len() + swap.len();
    add.sort_by_key(|a| a.0);
    let mut text = if add.is_empty() { theirs.to_string() } else { put(theirs, end, &add.iter().map(|a| a.1).collect::<Vec<_>>(), "\t") };
    // From the end, so the earlier places stay where they are.
    swap.sort_by_key(|s| std::cmp::Reverse(s.0.start));
    for (r, v) in swap {
        text.replace_range(r, v);
    }
    (read(&text)?.0.len() == t.len() + add.len()).then_some(Merged { text, added: n, replaced: 0 })
}

#[cfg(test)]
mod tests {
    use super::*;

    const CH: &str = "config/ftbquests/quests/chapters/a.snbt";
    const LANG: &str = "config/ftbquests/quests/lang/en_us.snbt";

    fn ch(quests: &[&str]) -> String {
        format!("{{\n\tfilename: \"a\"\n\tid: \"CH\"\n\tquests: [\n{}\t]\n}}\n", quests.iter().map(|q| format!("\t\t{q}\n")).collect::<String>())
    }

    #[test]
    fn your_quests_go_into_the_new_chapter() {
        let base = ch(&["{ id: \"A\", x: 0.0d }", "{ id: \"B\", x: 1.0d }"]);
        let yours = ch(&["{ id: \"A\"\n x: 0.0d\n new_field: true }", "{ id: \"B\", x: 1.0d }", "{\n\t\t\tid: \"MINE\"\n\t\t\tdependencies: [\"A\"]\n\t\t\ttitle: \"a } in ] text\"\n\t\t}"]);
        let theirs = ch(&["{ id: \"A\", x: 5.0d }", "{ id: \"C\", x: 1.0d }"]);
        let m = merge(CH, &base, &yours, &theirs).unwrap();
        assert_eq!((m.added, m.replaced), (1, 0));
        let ids: Vec<String> = read_chapter(&m.text).unwrap().quests.iter().map(|q| q.0.to_string()).collect();
        assert_eq!(ids, ["A", "C", "MINE"]);
        assert!(m.text.contains("x: 5.0d") && m.text.contains("a } in ] text"));
        assert!(m.text.ends_with("\t]\n}\n"), "{}", m.text);
    }

    #[test]
    fn a_file_only_saved_again_is_the_packs() {
        let base = ch(&["{ id: \"A\", title: \"T\" }"]);
        let yours = ch(&["{ id: \"A\", optional: false }"]);
        let theirs = ch(&["{ id: \"A\", title: \"T2\" }"]);
        let m = merge(CH, &base, &yours, &theirs).unwrap();
        assert_eq!((m.text.as_str(), m.added, m.replaced), (theirs.as_str(), 0, 0));
    }

    #[test]
    fn removed_and_reworded_quests_are_counted() {
        let base = ch(&["{ id: \"A\", title: \"T\" }", "{ id: \"B\" }"]);
        let yours = ch(&["{ id: \"A\", title: \"Mine\" }"]);
        let theirs = ch(&["{ id: \"A\", title: \"T\" }", "{ id: \"B\" }"]);
        assert_eq!(merge(CH, &base, &yours, &theirs).unwrap().replaced, 2);
    }

    #[test]
    fn an_empty_quest_list_takes_yours() {
        let m = merge(CH, "{ quests: [ ] }", "{ quests: [ { id: \"M\" } ] }", "{ quests: [ ] }").unwrap();
        assert_eq!(read_chapter(&m.text).unwrap().quests.len(), 1);
    }

    #[test]
    fn texts_you_added_or_reworded_stay() {
        let base = "{\n\tquest.A.title: \"a\"\n\tquest.B.title: \"b\"\n}\n";
        let yours = "{\n\tquest.A.title: \"mine\"\n\tquest.B.title: \"b\"\n\tquest.M.title: \"new\"\n\tquest.M.quest_desc: [\"one\", \"two\"]\n}\n";
        let theirs = "{\n\tquest.A.title: \"a2\"\n\tquest.B.title: \"b2\"\n\tquest.C.title: \"c\"\n}\n";
        let m = merge(LANG, base, yours, theirs).unwrap();
        assert_eq!(m.added, 3);
        assert_eq!(m.text, "{\n\tquest.A.title: \"mine\"\n\tquest.B.title: \"b2\"\n\tquest.C.title: \"c\"\n\tquest.M.title: \"new\"\n\tquest.M.quest_desc: [\"one\", \"two\"]\n}\n");
    }

    #[test]
    fn broken_files_are_not_merged() {
        assert!(merge(CH, "{", "{", "{").is_none());
        assert!(merge(CH, &ch(&[]), "{ quests: [ { id: \"A\" ", &ch(&[])).is_none());
        assert!(!mergeable("config/ftbquests/quests/data.snbt") && mergeable(CH) && mergeable(LANG));
    }

    /// Every chapter and text file of the instance in `HOPPER_QUEST_ROOT`
    /// (read only): merged with itself it comes out unchanged.
    #[test]
    #[ignore]
    fn real_quest_files() {
        let Ok(root) = std::env::var("HOPPER_QUEST_ROOT") else { return };
        let root = std::path::PathBuf::from(root);
        let (mut n, mut stack) = (0, vec![root.join("config/ftbquests/quests")]);
        while let Some(d) = stack.pop() {
            for e in std::fs::read_dir(&d).into_iter().flatten().flatten() {
                let p = e.path();
                if p.is_dir() {
                    stack.push(p);
                    continue;
                }
                let rel = p.strip_prefix(&root).unwrap().to_string_lossy().replace('\\', "/");
                if !mergeable(&rel) {
                    continue;
                }
                let t = std::fs::read_to_string(&p).unwrap();
                let m = merge(&rel, &t, &t, &t).unwrap_or_else(|| panic!("{rel} doesn't read"));
                assert_eq!((m.text.as_str(), m.added, m.replaced), (t.as_str(), 0, 0), "{rel}");
                n += 1;
            }
        }
        println!("{n} quest files read");
        assert!(n > 0);
    }
}
