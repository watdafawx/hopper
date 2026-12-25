//! What waits for the player before it lands on this PC (design §4). Pure.
//!
//! No clock is read, so a PC with a wrong clock gates the same.

use super::model::{Change, Key, MemberId, Value, Why};
use super::register::Register;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// How this PC takes one member's changes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Trust {
    #[default]
    Auto,
    AskFirst,
    Ignore,
}

/// Why a record waits.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Risk {
    /// A removal or turn-off made at the same time as someone's update.
    Clash,
    /// The pack moved to an older version.
    PackBack,
    /// The pack moved to another project.
    OtherPack,
    /// A file from a link this PC hasn't allowed (a GitHub release is not
    /// asked about, [`is_github_release`]).
    NewSource,
    /// The member is set to "Ask me first".
    AskFirst,
    /// A friend put a mod back to the file it had before someone else's
    /// update of it, after taking that update in: "QuietCarrot put FTB
    /// Quests back to an older version". Landing it by itself rolled the
    /// update back on every PC (user report 2026-11-26). An undo from
    /// History says so in as many words and lands as before.
    MovedBack,
    /// Not a held record: this PC and a friend's have the same records and
    /// have both landed everything, yet their mods differ (the first start
    /// after an upgrade began from each disk with an empty log). The gate
    /// never returns it; `Engine::reviews` raises it from the friends'
    /// state digests.
    Differs,
}

/// What the gate knows besides the record.
pub struct GateCtx<'a> {
    pub trust: &'a BTreeMap<MemberId, Trust>,
    pub registers: &'a BTreeMap<super::model::Key, Register>,
    /// Source keys ("src:<file>") the player has allowed on this PC.
    pub allowed_sources: &'a BTreeSet<String>,
}

/// One held record and every reason it waits.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Held {
    pub dot: super::model::Dot,
    pub risks: Vec<Risk>,
}

/// The risks of one incoming record; empty: it lands by itself. Neither a
/// friend's time away nor how much changed is a risk: opening Hopper and
/// pressing Play must bring a friend up to date without a question.
pub fn risks(change: &Change, ctx: &GateCtx) -> Vec<Risk> {
    let mut out = Vec::new();
    if is_clash(change, ctx) {
        out.push(Risk::Clash);
    }
    if change.key == Key::Pack {
        match pack_move(change) {
            Some(PackMove::Back) => out.push(Risk::PackBack),
            Some(PackMove::Other) => out.push(Risk::OtherPack),
            None => {}
        }
    }
    if let (Key::Mod(k), Value::File { file, .. }) = (&change.key, &change.now) {
        if is_link_source(k) && !ctx.allowed_sources.contains(k) && !is_github_release(file) {
            out.push(Risk::NewSource);
        }
    }
    if ctx.trust.get(&change.dot.author) == Some(&Trust::AskFirst) {
        out.push(Risk::AskFirst);
    }
    out
}

/// The records that wait, each with its reasons.
pub fn held(items: &[Change], ctx: &GateCtx) -> Vec<Held> {
    items
        .iter()
        .filter_map(|c| {
            let risks = risks(c, ctx);
            (!risks.is_empty()).then(|| Held { dot: c.dot.clone(), risks })
        })
        .collect()
}

/// Whether this record is one side of an open clash in its key's register.
fn is_clash(change: &Change, ctx: &GateCtx) -> bool {
    ctx.registers.get(&change.key).is_some_and(|r| {
        r.is_clash() && (r.winner.dot == change.dot || r.open.iter().any(|o| o.dot == change.dot))
    })
}

/// GitHub files ("src:<file>"), with or without a folder prefix such as
/// "shader:" or "rp:".
pub(crate) fn is_link_source(key: &str) -> bool {
    key.starts_with("src:") || key.split(':').skip(1).any(|p| p == "src")
}

/// A file of a GitHub repository's own releases. It lands like any mod:
/// friends open Hopper and press Play. The address is checked, so a file
/// that only calls itself GitHub's still asks.
fn is_github_release(file: &str) -> bool {
    super::link::LinkRef::parse(file).is_some_and(|l| {
        let download = l.download.to_ascii_lowercase();
        let releases = format!("https://github.com/{}/releases/download/", l.url.to_ascii_lowercase());
        l.kind == crate::sources::Kind::GitHub
            && l.url.split('/').count() == 2
            && !l.url.contains("..")
            && (download.is_empty() || download.starts_with(&releases) && !download.contains("..") && !download.contains('%'))
    })
}

/// Whether `x` puts a mod back to what it had before `update`, another
/// member's update that `x`'s author had taken in ([`Risk::MovedBack`]).
/// Only a plain change counts: an undo from History, an answer to a card and
/// "Use mine for everyone" say what they do in as many words.
pub fn moves_back(x: &Change, update: &Change) -> bool {
    matches!(x.key, Key::Mod(_))
        && x.key == update.key
        && x.why == Why::Player
        && x.dot.author != update.dot.author
        && x.seen.covers(&update.dot)
        && x.now == update.was
        && x.was == update.now
        && is_update(&update.was, &update.now)
}

/// A move of a mod that stays on to another file: a newer CurseForge file,
/// or another file of any kind (Modrinth versions and links have no order to
/// read), or off the pack's own file.
pub(crate) fn is_update(from: &Value, to: &Value) -> bool {
    let cf = |f: &str| f.strip_prefix("cf:").and_then(|n| n.parse::<u64>().ok());
    match (from, to) {
        (Value::File { file: a, on: true }, Value::File { file: b, on: true }) if a != b => match (cf(a), cf(b)) {
            (Some(a), Some(b)) => b > a,
            _ => true,
        },
        (Value::PackDefault, Value::File { on: true, .. }) => true,
        _ => false,
    }
}

enum PackMove {
    Back,
    Other,
}

/// "cf:<project>/<file>" or "mr:<project>/<version>" -> (site and project,
/// file or version).
fn pack_parts(v: &Value) -> Option<(&str, &str)> {
    let Value::Text(t) = v else { return None };
    t.rsplit_once('/')
}

fn pack_move(c: &Change) -> Option<PackMove> {
    let (wp, wf) = pack_parts(&c.was)?;
    let (np, nf) = pack_parts(&c.now)?;
    // Modrinth's version ids have no order: the updater's record says it.
    let said = matches!(c.why, Why::PackUpdate { back: true, .. });
    let older = np.starts_with("cf:") && matches!((nf.parse::<u64>(), wf.parse::<u64>()), (Ok(n), Ok(w)) if n < w);
    if wp != np {
        Some(PackMove::Other)
    } else if wf != nf && (older || said) {
        Some(PackMove::Back)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::synccore::model::{Dot, Seen};
    use crate::synccore::register::{fold, Log};

    fn change(author: &str, n: u64, key: Key, was: Value, now: Value) -> Change {
        Change {
            dot: Dot { author: author.into(), n },
            key,
            was,
            now,
            name: author.into(),
            lamport: n,
            seen: Seen::default(),
            online_at: 1000,
            batch: "b1".into(),
            why: Default::default(),
            era: 0,
        }
    }

    fn file(f: &str) -> Value {
        Value::File { file: f.into(), on: true }
    }

    fn modk(n: u32) -> Key {
        Key::Mod(format!("cf:{n}"))
    }

    fn removal(author: &str, n: u64) -> Change {
        change(author, n, modk(n as u32), file("a.jar"), Value::Gone)
    }

    struct Env {
        trust: BTreeMap<MemberId, Trust>,
        registers: BTreeMap<Key, Register>,
        allowed: BTreeSet<String>,
    }

    impl Env {
        fn new() -> Env {
            Env {
                trust: BTreeMap::new(),
                registers: BTreeMap::new(),
                allowed: BTreeSet::new(),
            }
        }
        fn run(&self, c: &Change) -> Vec<Risk> {
            let ctx = GateCtx {
                trust: &self.trust,
                registers: &self.registers,
                allowed_sources: &self.allowed,
            };
            risks(c, &ctx)
        }
    }

    #[test]
    fn plain_change_from_a_present_friend_lands() {
        let env = Env::new();
        let c = change("mia", 1, modk(1), Value::Gone, file("a.jar"));
        assert!(env.run(&c).is_empty());
    }

    #[test]
    fn clash_holds_both_sides() {
        let mut env = Env::new();
        let was = file("a.jar");
        let remove = change("mia", 1, modk(1), was.clone(), Value::Gone);
        let update = change("noah", 1, modk(1), was, file("b.jar"));
        let mut log = Log::default();
        log.insert(remove.clone(), None);
        log.insert(update.clone(), None);
        env.registers = fold(&log);
        assert!(env.registers[&modk(1)].is_clash());
        assert_eq!(env.run(&remove), vec![Risk::Clash]);
        assert_eq!(env.run(&update), vec![Risk::Clash]);
    }

    #[test]
    fn settled_register_is_not_a_clash() {
        let mut env = Env::new();
        let c = change("mia", 1, modk(1), file("a.jar"), file("b.jar"));
        let mut log = Log::default();
        log.insert(c.clone(), None);
        env.registers = fold(&log);
        assert!(env.run(&c).is_empty());
    }

    #[test]
    fn pack_back_other_pack_and_forward() {
        let env = Env::new();
        let pack = |was: &str, now: &str| {
            change("mia", 1, Key::Pack, Value::Text(was.into()), Value::Text(now.into()))
        };
        assert_eq!(env.run(&pack("cf:9/200", "cf:9/100")), vec![Risk::PackBack]);
        assert_eq!(env.run(&pack("cf:9/200", "cf:7/300")), vec![Risk::OtherPack]);
        assert!(env.run(&pack("cf:9/100", "cf:9/200")).is_empty());
        // A Modrinth pack, and one from the other site: another project asks.
        assert_eq!(env.run(&pack("mr:AAA/x", "mr:BBB/y")), vec![Risk::OtherPack]);
        assert_eq!(env.run(&pack("cf:9/200", "mr:BBB/y")), vec![Risk::OtherPack]);
        // Its versions have no order of their own, so the record says it.
        assert!(env.run(&pack("mr:AAA/x", "mr:AAA/y")).is_empty());
        let why = Why::PackUpdate { mode: Default::default(), picks: Default::default(), back: true, to: String::new() };
        assert_eq!(env.run(&Change { why, ..pack("mr:AAA/x", "mr:AAA/y") }), vec![Risk::PackBack]);
        // First pack of a copy (nothing before it) is not a move.
        let first = change("mia", 1, Key::Pack, Value::Gone, Value::Text("cf:9/100".into()));
        assert!(env.run(&first).is_empty());
    }

    #[test]
    fn new_link_source_holds_until_allowed() {
        let mut env = Env::new();
        let key = Key::Mod("src:thing.jar".into());
        let add = change("mia", 1, key.clone(), Value::Gone, file("thing.jar"));
        assert_eq!(env.run(&add), vec![Risk::NewSource]);
        env.allowed.insert("src:thing.jar".into());
        assert!(env.run(&add).is_empty());
        // Removing a source file is never a source risk.
        let rm = change("mia", 2, key, file("thing.jar"), Value::Gone);
        env.allowed.clear();
        assert!(env.run(&rm).is_empty());
    }

    #[test]
    fn a_github_release_lands_and_a_lookalike_asks() {
        use crate::sources::{Kind, ModSource};
        let env = Env::new();
        let add = |kind, download: &str| {
            let src = ModSource { kind, url: "o/r".into(), seen: "v1".into(), ..Default::default() };
            let mut link = crate::synccore::link::LinkRef::of(&src, "tweaks.jar");
            link.download = download.into();
            change("mia", 1, Key::Mod("src:github:o/r".into()), Value::Gone, file(&link.id()))
        };
        assert!(env.run(&add(Kind::GitHub, "https://github.com/O/R/releases/download/v1/tweaks.jar")).is_empty());
        assert!(env.run(&add(Kind::GitHub, "")).is_empty());
        for bad in ["https://example.org/tweaks.jar", "https://github.com/other/r/releases/download/v1/tweaks.jar", "https://github.com/o/r/releases/download/../../../x/y/releases/download/v1/t.jar"] {
            assert_eq!(env.run(&add(Kind::GitHub, bad)), vec![Risk::NewSource], "{bad}");
        }
        assert_eq!(env.run(&add(Kind::Url, "https://example.org/tweaks.jar")), vec![Risk::NewSource]);
    }

    #[test]
    fn ask_me_first_holds_every_record_from_that_friend() {
        let mut env = Env::new();
        env.trust.insert("mia".into(), Trust::AskFirst);
        let c = change("mia", 1, modk(1), Value::Gone, file("a.jar"));
        assert_eq!(env.run(&c), vec![Risk::AskFirst]);
        let other = change("noah", 1, modk(1), Value::Gone, file("a.jar"));
        assert!(env.run(&other).is_empty());
    }

    #[test]
    fn held_names_only_the_records_that_wait() {
        let mut env = Env::new();
        env.trust.insert("noah".into(), Trust::AskFirst);
        let items: Vec<Change> = (1..=6).map(|i| removal("noah", i)).chain([change("mia", 1, modk(90), Value::Gone, file("m.jar"))]).collect();
        let ctx = GateCtx { trust: &env.trust, registers: &env.registers, allowed_sources: &env.allowed };
        let out = held(&items, &ctx);
        assert_eq!(out.len(), 6);
        assert_eq!(out[0].risks, vec![Risk::AskFirst]);
        assert!(out.iter().all(|h| h.dot.author == "noah"));
    }
}
