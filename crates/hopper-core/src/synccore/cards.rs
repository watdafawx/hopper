//! The words and numbers behind the friend-sync screens (design/sync-rewrite-ui.md):
//! the "Needs you" cards, the rows of "This PC differs", the plain-language
//! "Why" of a History row, and the rows of "Put back a friend's changes".
//!
//! Pure: every function reads an [`Engine`] and returns values, so the
//! wording, the order of the cards and the thresholds are unit tests, and a
//! preview can build the same structs without a friend.
//!
//! A mod's name is not in a record (only its key and file), so the texts here
//! carry `{mod}` where the screen puts the mod's icon and name as a link.

use super::engine::{Answer, Differs, Engine, Review};
use super::gate::Risk;
use super::local::{Drift, Snapshot};
use super::model::{Change, Key, Value, Why};
use std::collections::BTreeSet;

/// Where the screen puts a mod's icon and name in a text.
pub const MOD: &str = "{mod}";

/// What one record did to one mod, for a row of a card.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum What {
    Updated,
    Removed,
    TurnedOff,
    TurnedOn,
    Added,
    /// Two PCs have it differently (a "Differs" card's row).
    Differs,
    Other,
}

impl What {
    /// "turned off", for the small grey text after the mod's name.
    pub fn says(&self) -> &'static str {
        match self {
            What::Updated => "updated",
            What::Removed => "removed",
            What::TurnedOff => "turned off",
            What::TurnedOn => "turned on",
            What::Added => "added",
            What::Differs => "differs",
            What::Other => "changed",
        }
    }
}

/// What a record did, from what the author had and what they made it.
pub fn what_of(c: &Change) -> What {
    what_between(&c.was, &c.now)
}

/// What going from `was` to `now` did to a mod.
pub fn what_between(was: &Value, now: &Value) -> What {
    match (was, now) {
        (_, Value::Gone | Value::PackRemoved) => What::Removed,
        (_, Value::PackOff | Value::File { on: false, .. }) => What::TurnedOff,
        (Value::PackOff | Value::File { on: false, .. }, Value::PackDefault | Value::File { on: true, .. }) => What::TurnedOn,
        (Value::Gone | Value::PackRemoved, Value::File { .. } | Value::PackDefault) => What::Added,
        (Value::File { file: a, .. }, Value::File { file: b, .. }) if a != b => What::Updated,
        _ => What::Other,
    }
}

/// The file a value is, when it is one.
fn file_of(v: &Value) -> &str {
    match v {
        Value::File { file, .. } => file,
        _ => "",
    }
}

/// The version a pack move went to, as players know it ("" when its record
/// doesn't say, or says more than a version: it is a friend's text).
fn pack_to(c: &Change) -> &str {
    match &c.why {
        Why::PackUpdate { to, .. } if to.chars().count() <= 24 => to,
        _ => "",
    }
}

/// Where a link mod's file comes from, for a card: "GitHub: owner/repo",
/// "a link on host". `None` for a file that isn't a link's.
fn place_of(v: &Value) -> Option<String> {
    use crate::sources::Kind;
    let l = super::link::LinkRef::parse(file_of(v))?;
    let host = || {
        let rest = l.url.split_once("://").map_or(l.url.as_str(), |(_, r)| r);
        rest.split('/').next().unwrap_or(rest).to_string()
    };
    Some(match l.kind {
        Kind::GitHub => format!("GitHub: {}", l.url.trim_end_matches('/')),
        Kind::Url => format!("a link on {}", host()),
        k => format!("{} on {}", k.label(), host()),
    })
}

/// The one place every added link mod of a card comes from, if they share one.
fn one_place(changes: &[&Change]) -> Option<String> {
    let mut places = changes.iter().filter(|c| matches!(c.key, Key::Mod(_))).filter_map(|c| place_of(&c.now));
    let first = places.next()?;
    places.all(|p| p == first).then_some(first)
}

/// One mod of a card.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CardMod {
    pub key: Key,
    /// The author's file (or the one it replaced): a name when the mod isn't
    /// known here.
    pub file: String,
    pub what: What,
    /// What the grey chip says instead of `what` when set ("off here, on for
    /// Mia").
    pub note: String,
}

/// One button of a card.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Btn {
    pub label: String,
    /// `None`: only hides the card (it comes back when the friend sends
    /// something new, and on the next start).
    pub answer: Option<Answer>,
    /// The card's one filled button: the safe answer.
    pub lead: bool,
    /// Off until the tick is ticked.
    pub needs_tick: bool,
    /// The label once ticked ("Remove 12 mods").
    pub ticked: Option<String>,
}

/// One "Needs you" card: a friend and a batch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Card {
    pub id: u64,
    pub risk: Risk,
    pub who: String,
    pub who_id: String,
    /// What happened, with [`MOD`] for the first mod when the card is about
    /// one mod.
    pub headline: String,
    /// What stays meanwhile, in grey.
    pub stays: String,
    pub mods: Vec<CardMod>,
    /// How many of them take a mod away or turn it off.
    pub removes: usize,
    /// "I looked at the list. Remove all 12 from this PC too.", when the
    /// answer that removes needs it.
    pub tick: Option<String>,
    /// How many other cards of the same kind a tick can answer together.
    pub others: usize,
    pub buttons: Vec<Btn>,
    /// The highest record number in it: a hidden card shows again when its
    /// friend sends something newer.
    pub latest: u64,
}

fn who_name(r: &Review) -> String {
    if r.who.trim().is_empty() { "A friend".to_string() } else { r.who.clone() }
}

/// The player's own answer removing more mods than this needs a tick.
pub const MANY_REMOVALS: usize = 5;

fn count_mods(n: usize) -> String {
    if n == 1 { "1 mod".to_string() } else { format!("{n} mods") }
}

/// How a kind of card ranks: clashes, pack moves, new sources, "Ask me
/// first".
fn rank(r: &Risk) -> u8 {
    match r {
        Risk::Clash => 0,
        Risk::PackBack | Risk::OtherPack => 1,
        Risk::MovedBack => 2,
        Risk::NewSource => 3,
        Risk::AskFirst => 4,
        Risk::Differs => 5,
    }
}

/// "2 mods, the mod loader and the pack version": what records changed, so a
/// card about something else than a mod still names it.
fn changed_what(changes: &[&Change]) -> String {
    let count = |f: fn(&Key) -> bool| changes.iter().filter(|c| f(&c.key)).count();
    let mut parts = Vec::new();
    let mods = count(|k| matches!(k, Key::Mod(_)));
    if mods > 0 {
        parts.push(count_mods(mods));
    }
    match count(|k| matches!(k, Key::Lock(_))) {
        0 => {}
        1 => parts.push("the version lock of 1 mod".to_string()),
        n => parts.push(format!("the version locks of {n} mods")),
    }
    let others: [(fn(&Key) -> bool, &str); 5] = [
        (|k| *k == Key::Loader, "the mod loader"),
        (|k| *k == Key::Game, "the Minecraft version"),
        (Key::is_java, "the Java settings"),
        (|k| matches!(k, Key::Unknown(_)), "a setting this Hopper is too old for"),
        (|k| *k == Key::Pack, "the pack version"),
    ];
    parts.extend(others.into_iter().filter(|(is, _)| count(*is) > 0).map(|(_, says)| says.to_string()));
    match parts.split_last() {
        Some((last, [])) => last.clone(),
        Some((last, rest)) => format!("{} and {last}", rest.join(", ")),
        None => String::new(),
    }
}

/// The cards of the copy, in the order they show: clashes, pack moves, new
/// sources, "Ask me first"; oldest first within each. Same friend and batch is one card (the engine groups them).
pub fn cards(e: &Engine) -> Vec<Card> {
    let reviews = e.reviews();
    let many = MANY_REMOVALS;
    let mut out: Vec<(u8, u64, Card)> = Vec::new();
    for r in &reviews {
        if let Some(d) = &r.differs {
            let others = reviews.iter().filter(|o| o.id != r.id && rank(&o.risk) == rank(&r.risk)).count();
            out.push((rank(&r.risk), 0, differs_card(e, r, d, others)));
            continue;
        }
        let changes: Vec<&Change> = r.changes.iter().filter_map(|d| e.log.changes.get(d).map(|(c, _)| c)).collect();
        let who = who_name(r);
        let who_id = r.changes.first().map(|d| d.author.clone()).unwrap_or_default();
        let mods: Vec<CardMod> = changes
            .iter()
            .filter(|c| matches!(c.key, Key::Mod(_)))
            .map(|c| CardMod {
                key: c.key.clone(),
                // A pack's own mod turned off or removed has no file in its record
                // (PackOff / PackRemoved), so name it by its key: the app finds the
                // mod from that id, and the card never shows a blank row.
                //
                // A put-back is named by the file this PC has (the friend's `was`):
                // the file they put it back to is the old one, which this PC no
                // longer has, so a lookup by it found no mod and the card said "a mod".
                file: match (file_of(&c.now), file_of(&c.was), &c.key) {
                    (_, f, _) if r.risk == Risk::MovedBack && !f.is_empty() => f.to_string(),
                    (f, _, _) if !f.is_empty() => f.to_string(),
                    (_, f, _) if !f.is_empty() => f.to_string(),
                    (_, _, Key::Mod(id)) => id.clone(),
                    _ => String::new(),
                },
                what: what_of(c),
                note: if r.risk == Risk::MovedBack { "put back".to_string() } else { String::new() },
            })
            .collect();
        let removes = changes.iter().filter(|c| matches!(c.key, Key::Mod(_)) && c.now.takes_away(&c.was)).count();
        let latest = r.changes.iter().map(|d| d.n).max().unwrap_or(0);
        let first_lamport = changes.iter().map(|c| c.lamport).min().unwrap_or(0);
        let others = reviews.iter().filter(|o| o.id != r.id && rank(&o.risk) == rank(&r.risk)).count();
        let tick_label = |n: usize| format!("I looked at the list. Remove all {n} from this PC too.");
        let big = removes > many;
        let btn = |label: &str, answer: Option<Answer>, lead: bool| Btn { label: label.to_string(), answer, lead, needs_tick: false, ticked: None };
        let (headline, stays, buttons, tick) = match &r.risk {
            Risk::Clash => {
                let winner = changes.first();
                let other = changes.get(1);
                let pack = r.keys.first() == Some(&Key::Pack);
                let off = other.is_some_and(|o| matches!(o.now, Value::File { on: false, .. } | Value::PackOff));
                let by_me = winner.is_some_and(|w| w.dot.author == e.me);
                let winner_name = if by_me { "You".to_string() } else { winner.map(|w| w.name.clone()).filter(|n| !n.is_empty()).unwrap_or_else(|| "Someone".to_string()) };
                // The other side can be this player's own change (they were
                // offline, a friend changed the same mod): say "You", not the
                // player's own name.
                let other_by_me = other.is_some_and(|o| o.dot.author == e.me);
                let who_clash = if other_by_me { "You".to_string() } else { who.clone() };
                if pack {
                    // By version, and by person where one isn't known (a
                    // record from an older Hopper, an undo).
                    let (kept, used) = (winner.map_or("", |c| pack_to(c)), other.map_or("", |c| pack_to(c)));
                    let (headline, stays, keep, take) = if !kept.is_empty() && !used.is_empty() && kept != used {
                        let went = if other_by_me { [(&who_clash, used), (&winner_name, kept)] } else { [(&winner_name, kept), (&who_clash, used)] };
                        (
                            format!("{} moved the pack to {} and {} to {} at the same time.", went[0].0, went[0].1, went[1].0, went[1].1),
                            format!("{kept} stays for everyone until someone answers."),
                            format!("Keep {kept}"),
                            format!("Use {used}"),
                        )
                    } else {
                        let (first, second) = if other_by_me { (&who_clash, &winner_name) } else { (&winner_name, &who_clash) };
                        (
                            format!("{first} and {second} moved the pack at the same time."),
                            format!("{} version stays for everyone until someone answers.", if by_me { "Your".to_string() } else { format!("{winner_name}'s") }),
                            if by_me { "Keep yours".to_string() } else { format!("Keep {winner_name}'s") },
                            if other_by_me { "Use yours".to_string() } else { format!("Use {who}'s") },
                        )
                    };
                    (headline, stays, vec![btn(&keep, Some(Answer::Keep), true), btn(&take, Some(Answer::Take), false)], None)
                } else {
                    let verb = if off { "turned off" } else { "removed" };
                    (
                        format!("{who_clash} {verb} {MOD}."),
                        format!("{winner_name} changed it too. It stays on for everyone until someone answers."),
                        vec![btn(&format!("Keep {MOD}"), Some(Answer::Keep), true), btn(if off { "Turn it off" } else { "Remove it" }, Some(Answer::Take), false)],
                        None,
                    )
                }
            }
            // The value names a version by its file's id; the move's record
            // says its number, and so does the earlier move to the one left.
            Risk::PackBack => (
                {
                    let back = changes.iter().find(|c| c.key == Key::Pack);
                    let to = back.map_or("", |c| pack_to(c));
                    let from = back
                        .and_then(|b| e.log.changes.values().map(|(c, _)| c).find(|c| c.key == Key::Pack && c.now == b.was && !pack_to(c).is_empty()))
                        .map_or("", pack_to);
                    match (from, to) {
                        (_, "") => format!("{who} moved the pack back to an older version."),
                        ("", to) => format!("{who} moved the pack back to {to}."),
                        (from, to) => format!("{who} moved the pack back from {from} to {to}."),
                    }
                },
                "Moving back changes mods here. History can undo it.".to_string(),
                vec![btn("Stay here", None, true), btn("Move back too", Some(Answer::Take), false)],
                None,
            ),
            Risk::MovedBack => {
                let one = mods.len() == 1;
                (
                    if one { format!("{who} put {MOD} back to an older version.") } else { format!("{who} put {} back to older versions.", count_mods(mods.len())) },
                    if one { "The update stays on this PC until you answer.".to_string() } else { "The updates stay on this PC until you answer.".to_string() },
                    vec![btn(if one { "Keep the update" } else { "Keep the updates" }, Some(Answer::Keep), true), btn("Move back too", Some(Answer::Take), false)],
                    None,
                )
            }
            Risk::OtherPack => (
                format!("{who} switched to another pack."),
                "Your copy of this pack stays as it is.".to_string(),
                vec![btn("Stay here", None, true), btn("Switch here too", Some(Answer::Take), false)],
                None,
            ),
            Risk::NewSource => {
                // Named by where it comes from, never as a bare file: the
                // player decides whether to trust that place. With one mod the
                // place goes on the line under the headline: text after the
                // mod's name wraps as one block, so a long place there would
                // drop to its own line.
                let place = one_place(&changes);
                let unchecked = "Hopper hasn't checked where it comes from. Nothing installs until you allow it.";
                let (headline, stays) = match (mods.len(), place) {
                    (1, Some(p)) => (format!("{who} added {MOD}."), format!("It comes from {p}, which Hopper hasn't checked. Nothing installs until you allow it.")),
                    (1, None) => (format!("{who} added {MOD} from a link."), unchecked.to_string()),
                    (n, Some(p)) => (format!("{who} added {n} mods from {p}."), unchecked.to_string()),
                    (n, None) => (format!("{who} added {n} mods from links."), unchecked.to_string()),
                };
                (headline, stays, vec![btn("Allow and install", Some(Answer::Take), true), btn("Not now", None, false)], None)
            }
            // Built by `differs_card` above; its review carries no records.
            Risk::Differs => (String::new(), String::new(), Vec::new(), None),
            Risk::AskFirst => {
                let take = Btn { label: "Take them".into(), answer: Some(Answer::Take), lead: true, needs_tick: big, ticked: big.then(|| format!("Remove {}", count_mods(removes))) };
                (
                    format!("{who} changed {}.", changed_what(&changes)),
                    format!("You asked to check {who}'s changes first."),
                    vec![take, btn("Keep ours", Some(Answer::Keep), false)],
                    big.then(|| tick_label(removes)),
                )
            }
        };
        out.push((rank(&r.risk), first_lamport, Card { id: r.id, risk: r.risk.clone(), who, who_id, headline, stays, mods, removes, tick, others, buttons, latest }));
    }
    out.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(&b.1)));
    out.into_iter().map(|(_, _, c)| c).collect()
}

/// "on", "off" or "not installed": how a PC has a mod, for a sentence.
fn state_word(v: &Value) -> &'static str {
    match v {
        Value::File { on: true, .. } | Value::PackDefault => "on",
        Value::File { on: false, .. } | Value::PackOff => "off",
        _ => "not installed",
    }
}

/// The card for one friend whose mods differ from this PC's after the first
/// start from each disk (no record explains it). Two answers, each a record
/// of this player's: take the friend's mods, or keep these and let everyone
/// follow. The answer that takes fewer mods away is the filled one; one
/// that would take more than the usual five away needs the tick.
fn differs_card(e: &Engine, r: &Review, d: &Differs, others: usize) -> Card {
    let who = who_name(r);
    let many = MANY_REMOVALS;
    // Taking the friend's mods away from this PC, and keeping these away
    // from everyone.
    let theirs_removes = d.rows.iter().filter(|x| x.theirs.is_away() && !x.mine.is_away()).count();
    let mine_removes = d.rows.iter().filter(|x| x.mine.is_away() && !x.theirs.is_away()).count();
    let mods: Vec<CardMod> = d
        .rows
        .iter()
        .map(|x| {
            let file = match (&x.theirs, &x.mine, &x.key) {
                (Value::File { file, .. }, ..) | (_, Value::File { file, .. }, _) if !file.is_empty() => file.clone(),
                (.., Key::Mod(id)) => id.clone(),
                _ => String::new(),
            };
            let (here, there) = (state_word(&x.mine), state_word(&x.theirs));
            let note = if here == there { format!("another file than {who}'s") } else { format!("{here} here, {there} for {who}") };
            CardMod { key: x.key.clone(), file, what: What::Differs, note }
        })
        .collect();
    let headline = match d.rows.as_slice() {
        [x] => {
            let (here, there) = (state_word(&x.mine), state_word(&x.theirs));
            if here == there {
                format!("{who} has another file of {MOD} than this PC.")
            } else {
                let theirs = match there {
                    "not installed" => format!("{who} doesn't have {MOD}"),
                    s => format!("{who} has {MOD} {s}"),
                };
                let mine = match here {
                    "not installed" => "this PC doesn't have it".to_string(),
                    s => format!("this PC has it {s}"),
                };
                format!("{theirs}, {mine}.")
            }
        }
        rows => format!("{who} and this PC differ on {}.", count_mods(rows.len())),
    };
    let button = |label: String, answer: Answer, lead: bool, removes: usize| {
        let big = removes > many;
        let ticked = big.then(|| format!("{label}, remove {}", count_mods(removes)));
        Btn { label, answer: Some(answer), lead, needs_tick: big, ticked }
    };
    let take = button(format!("Use {who}'s"), Answer::Take, theirs_removes < mine_removes, theirs_removes);
    let keep = button("Use mine".to_string(), Answer::Keep, theirs_removes >= mine_removes, mine_removes);
    let buttons = if take.lead { vec![take, keep] } else { vec![keep, take] };
    let tick = match (theirs_removes > many, mine_removes > many) {
        (false, false) => None,
        (true, false) => Some(format!("I looked at the list. Remove all {theirs_removes} from this PC too.")),
        (false, true) => Some(format!("I looked at the list. Remove all {mine_removes} for everyone.")),
        (true, true) => Some(format!("I looked at the list. Remove {theirs_removes} here, or {mine_removes} for everyone.")),
    };
    let latest = e.members.get(&d.member).map_or(0, |m| m.seen.0.values().sum());
    Card {
        id: r.id,
        risk: Risk::Differs,
        who,
        who_id: d.member.clone(),
        headline,
        stays: "These PCs started out different. Nothing changes until you answer.".to_string(),
        mods,
        removes: theirs_removes.max(mine_removes),
        tick,
        others,
        buttons,
        latest,
    }
}

/// A card's button as it reads now: ticked cards say how many.
pub fn button_label(b: &Btn, ticked: bool) -> String {
    match (&b.ticked, ticked) {
        (Some(t), true) => t.clone(),
        _ => b.label.clone(),
    }
}

/// Whether a card's button can be pressed.
pub fn button_ready(b: &Btn, ticked: bool) -> bool {
    !b.needs_tick || ticked
}

// ---- This PC differs ----------------------------------------------------------

/// One row of "This PC differs".
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DriftRow {
    pub drift: Drift,
    /// The jar's file name, or the mod's key ("cf:<project>") when a pack's
    /// mod is simply on or off and no file is named: the app looks the mod
    /// up by either, so its name and icon show.
    pub file: String,
    /// "missing from the mods folder".
    pub reason: String,
    /// The one word for a narrow row.
    pub short: &'static str,
    /// A jar added outside Hopper, only here ("Take it out" / "Add for everyone").
    pub added: bool,
    pub put_back: &'static str,
    pub share: &'static str,
    /// "Use mine for everyone": only for a mod that is here as another file
    /// than the group's (an update undone outside the sync, a version put in
    /// by hand). Its file becomes everyone's.
    pub mine: Option<&'static str>,
    /// Changed here in Hopper while someone led the group
    /// ([`super::lead::Apart`]), not outside it: sharing it makes the group's
    /// like it is here.
    pub pinned: bool,
}

/// The rows of the copy's differences, in the order of the mods' keys.
pub fn drift_rows(e: &Engine, disk: &Snapshot) -> Vec<DriftRow> {
    e.drift(disk).into_iter().map(drift_row).chain(e.apart().into_iter().map(apart_row)).collect()
}

/// What to say above the rows when some were kept here under a lead: those
/// changed in Hopper, not outside it. `None`: the usual words hold.
pub fn kept_line(rows: &[DriftRow]) -> Option<&'static str> {
    match rows.iter().filter(|r| r.pinned).count() {
        0 => None,
        1 if rows.len() == 1 => Some("You changed it while someone else led the group. Nobody gets it unless you send it."),
        n if n == rows.len() => Some("You changed them while someone else led the group. Nobody gets them unless you send them."),
        _ => Some("They are only on this PC. Only you see this."),
    }
}

/// The row of something this PC kept for itself under a lead.
pub fn apart_row(a: super::lead::Apart) -> DriftRow {
    let is_mod = matches!(a.key, Key::Mod(_));
    let r = drift_row(Drift { key: a.key, expected: a.group, found: a.here });
    // Only a mod is added or taken out; a lock, the loader or a Java setting
    // is one way or another.
    let r = DriftRow { added: r.added && is_mod, ..r };
    let (reason, share) = match (&r.drift.expected, &r.drift.found) {
        (_, here) if matches!(r.drift.key, Key::Lock(_)) => (if *here == Value::Gone { "unlocked only on this PC" } else { "locked only on this PC" }, "Use mine for everyone"),
        _ if !is_mod => ("changed only on this PC", "Use mine for everyone"),
        _ if r.added => ("only on this PC", "Add for everyone"),
        (_, Value::Gone | Value::PackRemoved) => ("removed only on this PC", "Remove for everyone"),
        (_, Value::File { on: false, .. } | Value::PackOff) => ("turned off only on this PC", "Use mine for everyone"),
        (e, _) if e.is_away() => ("turned on only on this PC", "Use mine for everyone"),
        (Value::File { .. }, Value::File { .. }) => ("another version only on this PC", "Use mine for everyone"),
        _ => ("changed only on this PC", "Use mine for everyone"),
    };
    DriftRow { reason: reason.to_string(), share, mine: None, pinned: true, ..r }
}

pub fn drift_row(d: Drift) -> DriftRow {
    let file = match (&d.found, &d.expected) {
        (Value::File { file, .. }, _) | (_, Value::File { file, .. }) => file.clone(),
        // A pack's mod turned off here is `PackOff`/`PackDefault`, with no file
        // in either value: the key still says which mod it is.
        _ => match &d.key {
            Key::Mod(k) => k.clone(),
            _ => String::new(),
        },
    };
    let (reason, short, added) = match (&d.expected, &d.found) {
        (Value::Gone | Value::PackRemoved, _) => ("added outside Hopper, only here".to_string(), "added", true),
        (_, Value::Gone) => ("missing from the mods folder".to_string(), "missing", false),
        (_, Value::File { on: false, .. } | Value::PackOff) => ("turned off outside Hopper".to_string(), "turned off", false),
        (_, Value::File { on: true, .. }) if d.expected.is_away() => ("turned on outside Hopper".to_string(), "turned on", false),
        (Value::File { .. }, Value::File { .. }) => ("another file here than the group's".to_string(), "other file", false),
        _ => ("differs from the group's".to_string(), "differs", false),
    };
    let mine = super::local::other_file(&d).then_some("Use mine for everyone");
    DriftRow { file, reason, short, added, put_back: if added { "Take it out" } else { "Put back" }, share: if added { "Add for everyone" } else { "Remove for everyone" }, mine, pinned: false, drift: d }
}

/// "Remove Jade for everyone" / "Add it for everyone", the row's second
/// button once the tick is in; `name` is the mod's name.
pub fn share_label(row: &DriftRow, name: &str) -> String {
    if row.pinned && row.share.starts_with("Use") {
        return row.share.to_string();
    }
    if row.added { format!("Add {name} for everyone") } else { format!("Remove {name} for everyone") }
}

/// What the tick beside that button says.
pub fn share_tick(row: &DriftRow) -> &'static str {
    match row.share {
        _ if row.added => "Everyone gets this mod.",
        "Use mine for everyone" => "Everyone gets it as it is here.",
        _ => "It goes from everyone's PC too.",
    }
}

/// What a row is about when that isn't a mod; None for a mod or its lock.
pub fn key_title(key: &Key) -> Option<&'static str> {
    match key {
        Key::Mod(_) | Key::Lock(_) => None,
        Key::Pack => Some("Modpack version"),
        Key::Loader => Some("Mod loader"),
        Key::Game => Some("Minecraft version"),
        Key::JvmArgs | Key::Memory | Key::Java => Some(crate::java_sync::title(key)),
        Key::Unknown(_) => Some("A setting"),
    }
}

// ---- History's Why ---------------------------------------------------------------

/// Is `c` the change that a History row of one file swapped for another
/// made? `old` and `new` are the group's file ids of the row's two jars (None
/// when this copy never had that jar). A change of one file to another that
/// does not fit them belongs to another row of the same mod, so it must not
/// lend its reason (an Undo's "went back to", "Use mine for everyone") to an
/// older update. With neither file known nothing fits. Changes that are not a
/// file for a file (pack defaults, removals) say nothing here.
pub fn swaps_files(c: &Change, old: Option<&str>, new: Option<&str>) -> bool {
    let (Value::File { file: was, .. }, Value::File { file: now, .. }) = (&c.was, &c.now) else { return true };
    (old.is_some() || new.is_some()) && old.is_none_or(|o| o == was) && new.is_none_or(|n| n == now)
}

/// The change behind a History row, out of the author's changes of its mod.
/// A row that swaps one file for another keeps only the changes that fit its
/// files ([`swaps_files`]); when only one end of the swap is known and more
/// than one change fits it (an update undone, then done again), nothing is
/// chosen rather than a neighbour's line. Otherwise the latest wins.
pub fn row_change<'a>(found: Vec<&'a Change>, swaps: bool, old: Option<&str>, new: Option<&str>) -> Option<&'a Change> {
    let found: Vec<&Change> = found.into_iter().filter(|c| !swaps || swaps_files(c, old, new)).collect();
    let files = found.iter().filter(|c| matches!((&c.was, &c.now), (Value::File { .. }, Value::File { .. }))).count();
    if swaps && (old.is_none() || new.is_none()) && files > 1 {
        return None;
    }
    found.into_iter().max_by_key(|c| c.lamport)
}

/// The reason line under a History row, only when Hopper made the change for
/// someone (an answer, a pack update, a put back, a missing file); a change
/// the player made by hand has none. `None` for those.
pub fn why_line(e: &Engine, c: &Change) -> Option<String> {
    why_line_with(e, c, None)
}

/// [`why_line`] with the name of the file the row's mod is on now (History
/// knows it; a CurseForge or Modrinth record only has the file's id), so an
/// undone update can say the version it went back to.
pub fn why_line_with(e: &Engine, c: &Change, now_file: Option<&str>) -> Option<String> {
    let name = |ch: &Change| if ch.dot.author == e.me { "You".to_string() } else if ch.name.is_empty() { "Someone".to_string() } else { ch.name.clone() };
    let whose = |ch: &Change| if ch.dot.author == e.me { "your".to_string() } else { format!("{}'s", name(ch)) };
    match &c.why {
        Why::Player => None,
        Why::Answer { .. } => {
            let other = e
                .log
                .changes
                .values()
                .map(|(o, _)| o)
                .filter(|o| o.key == c.key && o.dot.author != c.dot.author && o.lamport < c.lamport)
                .max_by_key(|o| o.lamport);
            // This player's own earlier change of the mod, the one the answer
            // dropped: "kept their change instead of my removal".
            let mine = e
                .log
                .changes
                .values()
                .map(|(o, _)| o)
                .filter(|o| o.key == c.key && o.dot.author == c.dot.author && o.dot != c.dot && o.lamport < c.lamport)
                .max_by_key(|o| o.lamport);
            Some(match other {
                // "Move back too" on a friend's put-back: the same file as theirs,
                // from an update of this PC's.
                Some(o) if o.now == c.now && o.why == Why::Player && super::gate::is_update(&c.now, &c.was) => {
                    format!("{} moved it back too, as {} did, when asked.", name(c), name(o))
                }
                Some(o) if o.now == c.now && mine.is_some_and(|m| m.now.is_away() && !c.now.is_away()) => {
                    let m = mine.expect("checked above");
                    format!("{} kept {} change instead of {} {}, when asked.", name(c), whose(o), if m.dot.author == e.me { "your own" } else { "their" }, if matches!(m.now, Value::Gone | Value::PackRemoved) { "removal" } else { "turn-off" })
                }
                Some(o) if o.now == c.now => format!("{} let {} change in when asked.", name(c), whose(o)),
                // Removing after someone changed the mod is not "keeping it as it was".
                Some(o) if matches!(c.now, Value::Gone | Value::PackRemoved) => format!("{} chose to remove it after {} change, when asked.", name(c), whose(o)),
                Some(o) if o.now.is_away() && !c.now.is_away() => {
                    format!("{} kept it after {} {}, when asked.", name(c), whose(o), if matches!(o.now, Value::Gone | Value::PackRemoved) { "removal" } else { "turn-off" })
                }
                Some(o) => format!("{} kept it as it was after {} change, when asked.", name(c), whose(o)),
                None => format!("{} answered a question about it.", name(c)),
            })
        }
        Why::PackUpdate { mode, picks, .. } => Some(match mode.friends {
            super::model::ConfigMode::Keep if picks.sent => {
                "It came with a pack update. Everyone got the same files; their own keybinds, video and minimap settings stayed theirs.".to_string()
            }
            super::model::ConfigMode::Keep => "It came with a pack update. Everyone kept their own settings files.".to_string(),
            super::model::ConfigMode::Clean => "It came with a pack update. Everyone got the pack's own settings files.".to_string(),
        }),
        Why::Undo { of } => {
            let of = e.log.changes.get(of).map(|(o, _)| o);
            // An update undone: say the version it went back to.
            if let (Value::File { file: was, .. }, Value::File { file: now, on: true }) = (&c.was, &c.now)
                && was != now
            {
                let named = now_file.map(str::to_string).or_else(|| super::link::LinkRef::parse(now).map(|l| l.file_name));
                return Some(match named.map(|f| crate::undo::version_of(&f)).filter(|v| !v.is_empty()) {
                    Some(v) => format!("{} went back to {v}.", name(c)),
                    None => format!("{} went back to the earlier version.", name(c)),
                });
            }
            Some(match of {
                Some(o) if o.dot.author == c.dot.author => "It undoes an earlier change of the same person.".to_string(),
                Some(o) => format!("It undoes {} change.", whose(o)),
                None => "It undoes an earlier change.".to_string(),
            })
        }
        Why::SharedDrift if matches!((&c.was, &c.now), (Value::File { .. }, Value::File { on: true, .. })) => {
            Some(format!("{} had another version of it and chose Use mine for everyone.", name(c)))
        }
        Why::SharedDrift => Some(if matches!(c.now, Value::Gone | Value::PackRemoved) {
            format!("It was missing from {} mods folder, and {} chose Remove for everyone.", whose(c), name(c))
        } else {
            format!("{} added it outside Hopper and chose Add for everyone.", name(c))
        }),
    }
}

// ---- Put back a friend's changes ---------------------------------------------------

/// One row of the "Put back" dialog.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UndoRow {
    pub key: Key,
    pub file: String,
    /// "removed it · comes back".
    pub says: String,
    pub takes_away: bool,
}

/// What putting back a friend's changes since `since` does.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct UndoPlan {
    pub rows: Vec<UndoRow>,
    /// Keys someone changed after the friend: left alone, with who.
    pub left: Vec<(Key, String)>,
    /// How many of the rows take a mod away from everyone.
    pub removes: usize,
}

/// The rows of `Engine::undo_member_plan`, in words.
pub fn undo_plan(e: &Engine, member: &str, since: u64) -> UndoPlan {
    let (edits, left) = e.undo_member_plan(member, since);
    let name = e
        .log
        .changes
        .values()
        .map(|(c, _)| c)
        .find(|c| c.dot.author == member && !c.name.is_empty())
        .map_or_else(|| "They".to_string(), |c| c.name.clone());
    let mut rows = Vec::new();
    for ed in &edits {
        let now = e.value(&ed.key);
        let file = match (&ed.now, &now) {
            (Value::File { file, .. }, _) | (_, Value::File { file, .. }) => file.clone(),
            _ => String::new(),
        };
        let takes_away = matches!(ed.key, Key::Mod(_)) && ed.now.takes_away(&now);
        let says = match (&now, &ed.now) {
            (_, Value::Gone | Value::PackRemoved) => format!("{name} added it · goes away"),
            (Value::Gone | Value::PackRemoved, _) => format!("{name} removed it · comes back"),
            (n, t) if t.is_away() && !n.is_away() => format!("{name} turned it on · back off"),
            (n, t) if n.is_away() && !t.is_away() => format!("{name} turned it off · back on"),
            _ => format!("{name} changed it · back as it was"),
        };
        rows.push(UndoRow { key: ed.key.clone(), file, says, takes_away });
    }
    let removes = rows.iter().filter(|r| r.takes_away).count();
    let left: Vec<(Key, String)> = left
        .into_iter()
        .map(|k| {
            let by = e.last_change(&k).map(|c| c.name.clone()).filter(|n| !n.is_empty()).unwrap_or_else(|| "Someone".to_string());
            (k, by)
        })
        .collect();
    UndoPlan { rows, left, removes }
}

/// "Put back 5 changes" (the dialog's button) and its tick sentence.
pub fn undo_button(n: usize, removes: usize, many: usize) -> (String, Option<String>) {
    let label = if n == 1 { "Put back 1 change".to_string() } else { format!("Put back {n} changes") };
    let tick = (removes > many).then(|| format!("I looked at the list. Remove {removes} mods for everyone."));
    (label, tick)
}

/// Members (id, name) who have records in the log, for the Friends page and
/// the History filter.
pub fn authors(e: &Engine) -> BTreeSet<(String, String)> {
    e.log.changes.values().map(|(c, _)| (c.dot.author.clone(), c.name.clone())).filter(|(id, _)| *id != e.me).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::synccore::model::{Arrival, Dot, Edit, Seen};
    use crate::synccore::wire::{Body, Packet, WIRE_VERSION};

    fn change(author: &str, n: u64, key: &str, was: Value, now: Value, batch: &str, online_at: u64) -> Change {
        Change {
            dot: Dot { author: author.to_string(), n },
            key: Key::Mod(key.to_string()),
            was,
            now,
            name: author.to_string(),
            lamport: n,
            seen: Seen::default(),
            online_at,
            batch: batch.to_string(),
            why: Why::Player,
            era: 0,
        }
    }

    fn file(f: &str) -> Value {
        Value::File { file: f.to_string(), on: true }
    }

    /// An engine for "me" that took in `changes` from Noah at relay time `at`.
    fn engine_with(changes: Vec<Change>, at: u64) -> Engine {
        let mut e = Engine::new("c", "me", "Me");
        let mut copies = std::collections::BTreeMap::new();
        copies.insert("c".to_string(), (Body::Tail(changes), Default::default(), String::new()));
        let packet = Packet { version: WIRE_VERSION, from: "noah".into(), group: "g".into(), copies };
        e.receive(packet, Arrival { seq: 1, at });
        e
    }

    /// The same, on a PC that asked to check Noah's changes first.
    fn asking(changes: Vec<Change>) -> Engine {
        let mut e = engine_with(changes, 200);
        e.trust.insert("noah".into(), crate::synccore::Trust::AskFirst);
        e
    }

    #[test]
    fn five_removals_need_no_tick() {
        let ch = |n| (1..=n).map(|i| change("noah", i, &format!("cf:{i}"), file("a.jar"), Value::Gone, "b", 100)).collect::<Vec<_>>();
        assert!(cards(&asking(ch(6)))[0].tick.is_some());
        assert!(cards(&asking(ch(5)))[0].tick.is_none());
        // Without "Ask me first" they land with no card at all.
        assert!(cards(&engine_with(ch(12), 200)).is_empty());
    }

    #[test]
    fn a_pack_clash_names_both_versions_and_you_first() {
        let to = |v: &str| Why::PackUpdate { mode: Default::default(), picks: Default::default(), back: false, to: v.into() };
        // Mine is recorded with the older file (it loses) or the newer one.
        for (mine, my_v, headline, keep, take) in [
            ("cf:9/300", "14.2.0", "You moved the pack to 14.2.0 and noah to 14.1.2 at the same time.", "Keep 14.2.0", "Use 14.1.2"),
            ("cf:9/150", "14.1.1", "You moved the pack to 14.1.1 and noah to 14.1.2 at the same time.", "Keep 14.1.2", "Use 14.1.1"),
        ] {
            let mut e = Engine::new("c", "me", "Me");
            e.applied.insert(Key::Pack, Value::Text("cf:9/100".into()));
            e.record(Edit { key: Key::Pack, now: Value::Text(mine.into()), why: to(my_v), batch: String::new() }, 0);
            let mut copies = std::collections::BTreeMap::new();
            let theirs = Change { why: to("14.1.2"), ..pack_move("noah", 9, "cf:9/100", "cf:9/200") };
            copies.insert("c".to_string(), (Body::Tail(vec![theirs]), Default::default(), String::new()));
            e.receive(Packet { version: WIRE_VERSION, from: "noah".into(), group: "g".into(), copies }, Arrival { seq: 1, at: 10 });
            let c = cards(&e).into_iter().find(|c| c.risk == Risk::Clash).expect("a clash card");
            assert_eq!(c.headline, headline);
            assert_eq!(c.stays, format!("{} stays for everyone until someone answers.", &keep[5..]));
            assert_eq!(c.buttons.iter().map(|b| b.label.as_str()).collect::<Vec<_>>(), [keep, take]);
        }
    }

    fn pack_move(author: &str, n: u64, was: &str, now: &str) -> Change {
        Change { key: Key::Pack, ..change(author, n, "", Value::Text(was.into()), Value::Text(now.into()), "p", 100) }
    }

    #[test]
    fn a_pack_moved_back_shows_no_file_ids() {
        let e = engine_with(vec![pack_move("noah", 1, "cf:925200/6100000", "cf:925200/6000085")], 200);
        let c = &cards(&e)[0];
        assert_eq!(c.risk, Risk::PackBack);
        assert_eq!(c.headline, "noah moved the pack back to an older version.");
        assert_eq!(c.buttons.iter().map(|b| b.label.as_str()).collect::<Vec<_>>(), ["Stay here", "Move back too"]);
    }

    #[test]
    fn a_pack_moved_back_names_the_versions_it_knows() {
        let to = |v: &str, back: bool| Why::PackUpdate { mode: Default::default(), picks: Default::default(), back, to: v.into() };
        let back = Change { why: to("26.4.0", true), ..pack_move("noah", 2, "cf:9/200", "cf:9/100") };
        let e = engine_with(vec![back.clone()], 200);
        assert_eq!(cards(&e)[0].headline, "noah moved the pack back to 26.4.0.");
        // The move to the version it left said its number.
        let up = Change { why: to("26.7.0", false), ..pack_move("noah", 1, "cf:9/100", "cf:9/200") };
        let mut back = back;
        back.seen.0.insert("noah".into(), 1);
        let mut e = engine_with(vec![up, back], 200);
        e.applied.insert(Key::Pack, Value::Text("cf:9/200".into()));
        let c = cards(&e).into_iter().find(|c| c.risk == Risk::PackBack).expect("the card");
        assert_eq!(c.headline, "noah moved the pack back from 26.7.0 to 26.4.0.");
    }

    #[test]
    fn a_pack_clash_names_whose_version_stays() {
        let mut e = Engine::new("c", "me", "Me");
        let was = Value::Text("cf:9/100".into());
        e.applied.insert(Key::Pack, was.clone());
        e.record(Edit { key: Key::Pack, now: Value::Text("cf:9/300".into()), why: Why::Player, batch: String::new() }, 0);
        let mut copies = std::collections::BTreeMap::new();
        copies.insert("c".to_string(), (Body::Tail(vec![pack_move("noah", 9, "cf:9/100", "cf:9/200")]), Default::default(), String::new()));
        e.receive(Packet { version: WIRE_VERSION, from: "noah".into(), group: "g".into(), copies }, Arrival { seq: 1, at: 10 });
        let c = cards(&e).into_iter().find(|c| c.risk == Risk::Clash).expect("a clash card");
        assert_eq!(c.headline, "You and noah moved the pack at the same time.");
        assert_eq!(c.stays, "Your version stays for everyone until someone answers.");
        assert_eq!(c.buttons.iter().map(|b| b.label.as_str()).collect::<Vec<_>>(), ["Keep yours", "Use noah's"]);
    }

    #[test]
    fn a_card_to_check_first_names_what_isnt_a_mod() {
        let text = |t: &str| Value::Text(t.into());
        let loader = Change { key: Key::Loader, ..change("noah", 1, "", text("neoforge-1"), text("neoforge-2"), "b", 100) };
        let c = &cards(&asking(vec![loader.clone()]))[0];
        assert_eq!((c.headline.as_str(), c.mods.len()), ("noah changed the mod loader.", 0));
        let mods = (2..=3).map(|i| change("noah", i, &format!("cf:{i}"), Value::Gone, file("a.jar"), "b", 100));
        let pack = Change { batch: "b".into(), ..pack_move("noah", 4, "cf:9/100", "cf:9/200") };
        let c = &cards(&asking([loader].into_iter().chain(mods).chain([pack]).collect()))[0];
        assert_eq!((c.headline.as_str(), c.mods.len()), ("noah changed 2 mods, the mod loader and the pack version.", 2));
    }

    #[test]
    fn a_pack_mod_turned_off_is_named_by_its_key() {
        // PackOff carries no file, so the card row falls back to the key id.
        let ch: Vec<Change> = (1..=7).map(|i| change("noah", i, &format!("cf:{i}"), Value::PackDefault, Value::PackOff, "b", 100)).collect();
        let e = asking(ch);
        let c = &cards(&e)[0];
        assert_eq!(c.mods.len(), 7);
        assert!(c.mods.iter().all(|m| m.file.starts_with("cf:")), "{:?}", c.mods);
    }

    #[test]
    fn a_clash_over_my_own_removal_says_you_not_my_name() {
        let mut e = Engine::new("c", "me", "Me");
        e.applied.insert(Key::Mod("cf:1".into()), file("a.jar"));
        e.record(Edit { key: Key::Mod("cf:1".into()), now: Value::Gone, why: Why::Player, batch: String::new() }, 0);
        // Noah updated the same mod while this PC was offline, and wins on time.
        let theirs = change("noah", 5, "cf:1", file("a.jar"), file("a-2.jar"), "b", 0);
        let mut copies = std::collections::BTreeMap::new();
        copies.insert("c".to_string(), (Body::Tail(vec![theirs]), Default::default(), String::new()));
        e.receive(Packet { version: WIRE_VERSION, from: "noah".into(), group: "g".into(), copies }, Arrival { seq: 1, at: 10 });
        let cards = cards(&e);
        let clash = cards.iter().find(|c| c.risk == Risk::Clash).expect("a clash card");
        assert!(clash.headline.starts_with("You removed "), "{}", clash.headline);
        assert!(clash.stays.starts_with("noah changed it too."), "{}", clash.stays);
    }

    #[test]
    fn cards_come_clashes_first_then_by_kind() {
        assert!(rank(&Risk::Clash) < rank(&Risk::PackBack));
        assert_eq!(rank(&Risk::PackBack), rank(&Risk::OtherPack));
        assert!(rank(&Risk::PackBack) < rank(&Risk::NewSource));
        assert!(rank(&Risk::NewSource) < rank(&Risk::AskFirst));
    }

    /// A friend's GitHub mod waits for the player's yes. The card says where
    /// it comes from (and that Hopper hasn't checked it), never only "a link".
    #[test]
    fn a_new_source_card_names_where_the_mod_comes_from() {
        use crate::sources::{Kind, ModSource};
        let src = ModSource { kind: Kind::Url, url: "https://files.example.org/x/tweaks.jar".into(), sha256: "ab".repeat(32), ..Default::default() };
        let link = super::super::link::LinkRef::of(&src, "tweaks-1.2.jar").id();
        let key = super::super::link::key_text(&src);
        let e = engine_with(vec![change("noah", 1, &key, Value::Gone, file(&link), "b", 100)], 200);
        let c = cards(&e).into_iter().find(|c| c.risk == Risk::NewSource).expect("a card for the new source");
        assert_eq!(c.headline, format!("noah added {MOD}."));
        assert!(c.stays.starts_with("It comes from a link on files.example.org, "), "{}", c.stays);
        assert!(c.stays.contains("hasn't checked"), "{}", c.stays);
        assert_eq!(c.buttons[0].label, "Allow and install");
        // Two places: no single name.
        let other = ModSource { kind: Kind::Url, url: "https://files.example.org/x/a.jar".into(), sha256: "cd".repeat(32), ..Default::default() };
        assert_eq!(place_of(&file(&super::super::link::LinkRef::of(&other, "a.jar").id())).as_deref(), Some("a link on files.example.org"));
        assert_eq!(place_of(&file("cf:11")), None);
    }

    #[test]
    fn drift_rows_say_what_differs_and_name_the_buttons() {
        let gone = drift_row(Drift { key: Key::Mod("cf:1".into()), expected: file("a.jar"), found: Value::Gone });
        assert_eq!((gone.short, gone.reason.as_str(), gone.put_back, gone.share), ("missing", "missing from the mods folder", "Put back", "Remove for everyone"));
        let off = drift_row(Drift { key: Key::Mod("cf:2".into()), expected: file("b.jar"), found: Value::File { file: "b.jar".into(), on: false } });
        assert_eq!(off.short, "turned off");
        let added = drift_row(Drift { key: Key::Mod("src:j.jar".into()), expected: Value::Gone, found: file("j.jar") });
        assert!(added.added);
        assert_eq!((added.put_back, added.share, added.file.as_str()), ("Take it out", "Add for everyone", "j.jar"));
        assert_eq!(share_label(&added, "Jade"), "Add Jade for everyone");
        assert_eq!(share_label(&gone, "Jade"), "Remove Jade for everyone");
        // Only another file that is on gets "Use mine for everyone".
        let other = drift_row(Drift { key: Key::Mod("cf:3".into()), expected: file("c-2.jar"), found: file("c-1.jar") });
        assert_eq!((other.short, other.put_back, other.share, other.mine), ("other file", "Put back", "Remove for everyone", Some("Use mine for everyone")));
        assert_eq!((gone.mine, off.mine, added.mine), (None, None, None));
    }

    #[test]
    fn an_undone_update_says_the_version_it_went_back_to() {
        let e = Engine::new("c", "me", "Me");
        let undo = Change { why: Why::Undo { of: Dot { author: "me".into(), n: 1 } }, ..change("bob", 2, "cf:1", file("cf:12"), file("cf:11"), "b", 0) };
        assert_eq!(why_line_with(&e, &undo, Some("foxs-tweaks-1.42.1.jar")).as_deref(), Some("bob went back to 1.42.1."));
        assert_eq!(why_line(&e, &undo).as_deref(), Some("bob went back to the earlier version."));
        // A link mod's record carries its file's name.
        let src = crate::sources::ModSource { kind: crate::sources::Kind::GitHub, url: "fox/tweaks".into(), seen: "v1.42.1".into(), ..Default::default() };
        let link = super::super::link::LinkRef::of(&src, "foxs-tweaks-1.42.1.jar").id();
        let undo = Change { now: Value::File { file: link, on: true }, ..undo };
        assert_eq!(why_line(&e, &undo).as_deref(), Some("bob went back to 1.42.1."));
        // Use mine for everyone says so.
        let mine = Change { why: Why::SharedDrift, ..change("bob", 3, "cf:1", file("cf:12"), file("cf:11"), "c", 0) };
        assert_eq!(why_line(&e, &mine).as_deref(), Some("bob had another version of it and chose Use mine for everyone."));
    }

    #[test]
    fn an_older_update_does_not_borrow_a_later_undos_line() {
        // 11 -> 12 (update), 12 -> 11 (undo), 11 -> 13 (use mine): each History
        // row of the mod fits only its own change.
        let update = change("bob", 1, "cf:1", file("cf:11"), file("cf:12"), "a", 0);
        let undo = change("bob", 2, "cf:1", file("cf:12"), file("cf:11"), "b", 0);
        let mine = change("bob", 3, "cf:1", file("cf:11"), file("cf:13"), "c", 0);
        let fits = |c: &Change, old: Option<&str>, new: Option<&str>| swaps_files(c, old, new);
        // The update row: jar of 11 became jar of 12.
        assert!(fits(&update, Some("cf:11"), Some("cf:12")));
        assert!(!fits(&undo, Some("cf:11"), Some("cf:12")));
        assert!(!fits(&mine, Some("cf:11"), Some("cf:12")));
        // The roll back row: 12 -> 11 is the undo alone.
        assert!(fits(&undo, Some("cf:12"), Some("cf:11")));
        assert!(!fits(&update, Some("cf:12"), Some("cf:11")));
        // One end known is enough; neither known fits no swap.
        assert!(fits(&mine, None, Some("cf:13")) && !fits(&undo, None, Some("cf:13")));
        assert!(!fits(&update, None, None));
        // A change that is not a file for a file is not this filter's business.
        assert!(swaps_files(&change("bob", 4, "cf:1", Value::PackDefault, Value::PackOff, "d", 0), Some("cf:11"), None));
    }

    #[test]
    fn a_row_with_one_known_file_picks_nothing_when_two_changes_fit() {
        // 11 -> 12 (update), 12 -> 11 (undo), 11 -> 13 (use mine), 12 -> 13 (undo again).
        let update = change("bob", 1, "cf:1", file("cf:11"), file("cf:12"), "a", 0);
        let undo = change("bob", 2, "cf:1", file("cf:12"), file("cf:11"), "b", 0);
        let mine = change("bob", 3, "cf:1", file("cf:11"), file("cf:13"), "c", 0);
        let undo2 = change("bob", 4, "cf:1", file("cf:12"), file("cf:13"), "d", 0);
        let all = || vec![&update, &undo, &mine, &undo2];
        let lamport = |c: Option<&Change>| c.map(|c| c.lamport);
        // Both ends known: exactly its own change.
        assert_eq!(lamport(row_change(all(), true, Some("cf:11"), Some("cf:13"))), Some(3));
        assert_eq!(lamport(row_change(all(), true, Some("cf:12"), Some("cf:13"))), Some(4));
        // One end known and two fit (both end on 13): no line rather than the wrong one.
        assert_eq!(lamport(row_change(all(), true, None, Some("cf:13"))), None);
        assert_eq!(lamport(row_change(all(), true, Some("cf:11"), None)), None);
        // One end known and one fits: that one.
        assert_eq!(lamport(row_change(vec![&update, &undo], true, None, Some("cf:12"))), Some(1));
        // A row that is not a swap takes the latest, as before.
        assert_eq!(lamport(row_change(all(), false, None, None)), Some(4));
    }

    #[test]
    fn a_pack_mod_turned_off_here_names_itself_by_its_key() {
        // A pack's mod is `PackDefault` / `PackOff` (no file in either), so the
        // row used to carry no name at all; the key lets the app find the mod.
        let off = drift_row(Drift { key: Key::Mod("cf:1076278".into()), expected: Value::PackDefault, found: Value::PackOff });
        assert_eq!((off.short, off.file.as_str()), ("turned off", "cf:1076278"));
        let loader = drift_row(Drift { key: Key::Loader, expected: Value::Text("a".into()), found: Value::Text("b".into()) });
        assert_eq!(loader.file, "");
    }

    #[test]
    fn what_was_kept_under_a_lead_is_not_called_a_change_outside_hopper() {
        let outside = drift_row(Drift { key: Key::Mod("cf:1".into()), expected: file("a.jar"), found: Value::Gone });
        let kept = DriftRow { pinned: true, ..outside.clone() };
        assert_eq!(kept_line(&[]), None);
        assert_eq!(kept_line(&[outside.clone()]), None);
        assert!(kept_line(&[kept.clone()]).unwrap().starts_with("You changed it while"));
        assert!(kept_line(&[kept.clone(), kept.clone()]).unwrap().starts_with("You changed them while"));
        assert_eq!(kept_line(&[kept, outside]), Some("They are only on this PC. Only you see this."));
    }

    #[test]
    fn why_is_only_for_changes_hopper_made_for_someone() {
        let mut e = Engine::new("c", "me", "Me");
        let by_hand = Change { why: Why::Player, ..change("noah", 1, "cf:1", file("a.jar"), Value::Gone, "b", 0) };
        assert_eq!(why_line(&e, &by_hand), None);
        let drift = Change { why: Why::SharedDrift, ..by_hand.clone() };
        assert_eq!(why_line(&e, &drift).as_deref(), Some("It was missing from noah's mods folder, and noah chose Remove for everyone."));
        let pack = Change { why: Why::PackUpdate { mode: Default::default(), picks: Default::default(), back: false, to: String::new() }, ..by_hand.clone() };
        assert_eq!(why_line(&e, &pack).as_deref(), Some("It came with a pack update. Everyone kept their own settings files."));
        let picked = Change { why: Why::PackUpdate { mode: Default::default(), picks: crate::packpicks::PackPicks { sent: true, ..Default::default() }, back: false, to: String::new() }, ..by_hand.clone() };
        assert!(why_line(&e, &picked).unwrap().contains("Everyone got the same files"));
        // An answer says whose change it answered.
        let theirs = change("noah", 2, "cf:9", file("s.jar"), Value::Gone, "x", 0);
        e.log.insert(theirs.clone(), None);
        let answer = Change { why: Why::Answer { review: 1 }, lamport: 9, dot: Dot { author: "me".into(), n: 1 }, name: "Me".into(), ..change("me", 1, "cf:9", Value::Gone, file("s.jar"), "y", 0) };
        assert_eq!(why_line(&e, &answer).as_deref(), Some("You kept it after noah's removal, when asked."));
        // Answering Remove, after someone changed the mod: a removal, not a keep.
        let turned_on = change("noah", 3, "cf:8", file("t.jar"), Value::File { file: "t.jar".into(), on: false }, "z", 0);
        e.log.insert(turned_on, None);
        let remove = Change { why: Why::Answer { review: 2 }, lamport: 9, dot: Dot { author: "me".into(), n: 2 }, name: "Me".into(), ..change("me", 2, "cf:8", file("t.jar"), Value::Gone, "w", 0) };
        assert_eq!(why_line(&e, &remove).as_deref(), Some("You chose to remove it after noah's change, when asked."));
        // Keeping a friend's change over this player's own removal says so.
        let friend_on = change("noah", 4, "cf:7", Value::File { file: "u.jar".into(), on: false }, file("u.jar"), "v", 0);
        let my_removal = change("me", 3, "cf:7", file("u.jar"), Value::Gone, "u", 0);
        e.log.insert(friend_on, None);
        e.log.insert(my_removal, None);
        let keep = Change { why: Why::Answer { review: 3 }, lamport: 9, dot: Dot { author: "me".into(), n: 4 }, name: "Me".into(), ..change("me", 4, "cf:7", Value::Gone, file("u.jar"), "t", 0) };
        assert_eq!(why_line(&e, &keep).as_deref(), Some("You kept noah's change instead of your own removal, when asked."));
        let edit = Edit { key: Key::Mod("cf:9".into()), now: Value::Gone, why: Why::Player, batch: String::new() };
        let _ = edit;
    }

    #[test]
    fn undo_button_asks_for_a_tick_over_five_removals() {
        assert_eq!(undo_button(5, 0, 5), ("Put back 5 changes".to_string(), None));
        assert_eq!(undo_button(1, 0, 5).0, "Put back 1 change");
        let (label, tick) = undo_button(9, 8, 5);
        assert_eq!(label, "Put back 9 changes");
        assert_eq!(tick.as_deref(), Some("I looked at the list. Remove 8 mods for everyone."));
    }
}
