//! The crash card's answer (design/crash-card.md): how sure Hopper is
//! (Sure, Narrowed, Unsure) and the parts the card shows beside it: how far
//! the game got, what changed since it last worked, the first error from
//! the log, why Hopper is (or isn't) sure, and which mods only failed
//! because of another. Built from a [`Crash`] the rules already read, its
//! report and its start's log; nothing here is saved, so a card is always
//! read with today's rules.
//!
//! The rule: the card points at ONE mod only when Hopper is sure. A false
//! "Sure" is the worst answer, so anything in doubt is Narrowed.

use crate::crashcard::{Certainty, Changed, Crash, CrashKind, Suspect};
use crate::crashdetect::{Env, before_crash, changes_from, good_run_before, jar_name_with, only_read, side_note};
use crate::crashengine::HistoryChange;
use crate::pattern::{re, Regex};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

/// The card's three cases.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Sureness {
    /// One mod, and Hopper is sure.
    Sure,
    /// Two or three mods; the crash doesn't say which.
    Narrowed,
    /// No mod Hopper can name.
    Unsure,
}

/// A mod as the card names it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ModRef {
    /// Its jar in the mods folder.
    pub file_name: String,
    pub mod_id: String,
    /// Its name for people.
    pub name: String,
    /// Its version (empty when the jar doesn't say).
    pub version: String,
    /// Where it is now: a crash is read as it happened, so a mod turned
    /// off or removed since still counts; the card says so instead of
    /// offering to turn it off.
    #[serde(default)]
    pub now: ModNow,
    /// When History removed it, for [`ModNow::Gone`] (seconds).
    #[serde(default)]
    pub gone_since: Option<i64>,
}

/// A mod the card names, in the folder now.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModNow {
    #[default]
    On,
    /// Turned off (`.disabled`).
    Off,
    /// Not in the folder any more (only the crash report names it).
    Gone,
}

/// A mod the verdict names.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Candidate {
    #[serde(flatten)]
    pub m: ModRef,
    /// How sure the rules are of it; `None` for the other half of a pair
    /// that the crash names only through its partner.
    pub certainty: Option<Certainty>,
    /// The rules' plain sentence about it (the suspect's `why`).
    pub why: String,
    /// The candidate this one is the other half of (its jar), in a pair:
    /// a mod made for another version of this one, or one the loader
    /// refused because of this one's version.
    pub pair_of: Option<String>,
    /// Its add-ons, which go with it (turned off along with it).
    pub add_ons: Vec<ModRef>,
    /// The other turned-on mods that need it (or need one that does),
    /// through any mod id it carries: they go with it too, so turning it
    /// off doesn't leave mods missing what they need.
    #[serde(default)]
    pub needed_by: Vec<ModRef>,
    /// Its change since the game last worked, when there is one (the
    /// card's "involved" tag).
    pub changed: Option<ChangeEntry>,
    /// Turned-off jars the fix turns back on (the suspect's `turn_on`).
    #[serde(default)]
    pub turn_on: Vec<String>,
}

/// How sure Hopper is, with the mods it names.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "case", rename_all = "snake_case")]
pub enum Verdict {
    Sure {
        suspect: Candidate,
    },
    Narrowed {
        candidates: Vec<Candidate>,
        /// The candidate to act on first (its jar): the only one that
        /// changed since the game last worked. `None` when none or several
        /// did.
        act_on: Option<String>,
    },
    Unsure,
}

/// The verdict in one sentence, for a notice ("Soph Upgrade Addons stopped
/// the game.", "It stopped in one of 3 mods."). `name` gives a jar's name
/// for people.
pub fn verdict_line(card: &Card, name: &dyn Fn(&str) -> String) -> String {
    let what = if card.server { "server" } else { "game" };
    match &card.verdict {
        Verdict::Sure { suspect } if !suspect.turn_on.is_empty() => format!("{} is turned off, and the pack needs it.", name(&suspect.m.file_name)),
        Verdict::Sure { suspect } => format!("{} stopped the {what}.", name(&suspect.m.file_name)),
        Verdict::Narrowed { candidates, .. } if candidates.len() == 1 => {
            format!("Most likely {}, but Hopper isn't sure.", name(&candidates[0].m.file_name))
        }
        Verdict::Narrowed { candidates, .. } => format!("It stopped in one of {} mods.", candidates.len()),
        Verdict::Unsure if card.memory => format!("The {what} ran out of memory."),
        Verdict::Unsure => card.headline.clone().unwrap_or_else(|| "Hopper can't tell which mod this was.".to_string()),
    }
}

/// What a "The server crashed" notice says, the same in both apps. A mod is
/// named, and a roll back offered, only when the card is sure of it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CrashNotice {
    pub line: String,
    /// The jar Hopper is sure of.
    pub file: Option<String>,
    /// What follows that mod's name in `line`.
    pub tail: Option<String>,
    /// The update to roll back.
    pub rollback: Option<Changed>,
}

pub fn crash_notice(card: &Card, c: &Crash, name: &dyn Fn(&str) -> String) -> CrashNotice {
    match &card.verdict {
        Verdict::Sure { suspect } => {
            let file = &suspect.m.file_name;
            let what = if card.server { "server" } else { "game" };
            let tail = if c.stopped.as_ref().is_some_and(|s| &s.file_name == file) { "stopped it from starting".to_string() } else { format!("stopped the {what}.") };
            let rollback = crate::crashdetect::lead_rollback(c).filter(|_| crate::crashdetect::lead(c).is_some_and(|l| &l.file_name == file)).cloned();
            CrashNotice { line: format!("{} {tail}", name(file)), file: Some(file.clone()), tail: Some(tail), rollback }
        }
        // Unsure keeps the plain reason (out of memory, a broken config...).
        Verdict::Unsure => CrashNotice { line: crate::crashdetect::verdict(c, &|s| name(&s.file_name)), file: None, tail: None, rollback: None },
        Verdict::Narrowed { .. } => CrashNotice { line: verdict_line(card, name), file: None, tail: None, rollback: None },
    }
}

impl Verdict {
    pub fn sureness(&self) -> Sureness {
        match self {
            Verdict::Sure { .. } => Sureness::Sure,
            Verdict::Narrowed { .. } => Sureness::Narrowed,
            Verdict::Unsure => Sureness::Unsure,
        }
    }

    /// The mods it names, lead first.
    pub fn candidates(&self) -> Vec<&Candidate> {
        match self {
            Verdict::Sure { suspect } => vec![suspect],
            Verdict::Narrowed { candidates, .. } => candidates.iter().collect(),
            Verdict::Unsure => Vec::new(),
        }
    }
}

/// What the verdict rule asks about the jars in the folder.
pub trait Kin {
    /// The mod ids a jar is.
    fn ids(&self, file: &str) -> Vec<String>;
    /// The mod ids it needs (not optional ones).
    fn requires(&self, file: &str) -> Vec<String>;
    /// The turned-on jars.
    fn installed(&self) -> Vec<String>;
    /// The turned-on jar that is mod `id`.
    fn jar_of(&self, id: &str) -> Option<String> {
        self.installed().into_iter().find(|j| self.ids(j).iter().any(|i| i.eq_ignore_ascii_case(id)))
    }
}

/// One mod the rule picked: its jar, its suspect (index into
/// `Crash::suspects`; `None` for a pair's other half that isn't one), and
/// the jar it is the other half of.
#[derive(Clone, Debug, PartialEq)]
pub struct Picked {
    pub file_name: String,
    pub suspect: Option<usize>,
    pub pair_of: Option<String>,
    /// Suspects that are its add-ons (they travel with it).
    pub add_on_suspects: Vec<usize>,
}

/// `x_y` is an add-on id of `x` (`hephaestus_tools` of `hephaestus`).
fn id_family(x: &str, y: &str) -> bool {
    let (x, y) = (x.to_ascii_lowercase(), y.to_ascii_lowercase());
    x.len() >= 3 && y.len() > x.len() + 1 && y.starts_with(&x) && y[x.len()..].starts_with(['_', '-'])
}

/// One family: one jar's mod id is the other's plus `_…`, or one needs the
/// other (an add-on). Add-ons of a mod travel with it.
fn family(kin: &dyn Kin, a: &str, b: &str) -> bool {
    let (ia, ib) = (kin.ids(a), kin.ids(b));
    let has = |ids: &[String], x: &str| ids.iter().any(|i| i.eq_ignore_ascii_case(x));
    ia.iter().any(|x| ib.iter().any(|y| id_family(x, y) || id_family(y, x)))
        || kin.requires(a).iter().any(|r| has(&ib, r))
        || kin.requires(b).iter().any(|r| has(&ia, r))
}

/// A loader refusal in a reason: "Mod x requires y 5.12.0 / Currently, y is
/// 5.13.0" (also "only supports y 1.3.8 or above"). (y, wanted, have), for
/// a y that is installed (a missing one is a plain `needs`).
pub fn refusals(why: &str) -> Vec<(String, String, String)> {
    static REFUSED: LazyLock<Regex> = LazyLock::new(|| {
        re(r"Mod [\w.-]+ (?:requires|only supports) ([\w.-]+) (.+?)\.?\s+Currently, ([\w.-]+) is (\S+?)\.?(?:\s|$)")
    });
    REFUSED
        .captures_iter(why)
        .filter(|c| c[1] == c[3] && &c[4] != "not")
        .map(|c| (c[1].to_string(), c[2].trim().to_string(), c[4].to_string()))
        .collect()
}

/// Whether a suspect counts toward the verdict: not a knock-on, not a mod
/// that only read another's value, not a side note.
fn counts(s: &Suspect) -> bool {
    !s.knock_on && !only_read(s) && !side_note(s)
}

/// The verdict rule, on a crash's suspects:
/// - **Sure** only when exactly one suspect is Certain (not a knock-on),
///   it has no partner, and no other suspect that counts is Certain or
///   Likely. Its add-ons (same id family, or mods that need it) travel
///   with it; a partner that is its own base mod (an add-on made for
///   another version of the mod it extends) is family, not a second mod.
/// - **Narrowed** when a Certain suspect has a partner (a mod made for
///   another version of the mod it changes; a loader refusal over the
///   other mod's version), 2-3 families of Certain/Likely suspects, or a
///   single Likely family (shown as "most likely", never as sure).
/// - **Unsure** otherwise (no Certain/Likely suspect, or more than three).
pub fn pick(c: &Crash, kin: &dyn Kin) -> (Sureness, Vec<Picked>) {
    // A stuck start has no crash kind: its suspects (from the thread dump)
    // count like a crash's, so the card says what the list row says.
    if c.kind == CrashKind::Memory || c.kind != CrashKind::Mods && !c.stuck {
        return (Sureness::Unsure, Vec::new());
    }
    let strong: Vec<usize> = (0..c.suspects.len()).filter(|&i| counts(&c.suspects[i]) && c.suspects[i].certainty <= Certainty::Likely).collect();
    // Families of strong suspects, most certain first in each.
    let mut units: Vec<Vec<usize>> = Vec::new();
    for i in strong {
        match units.iter_mut().find(|u| u.iter().any(|&j| family(kin, &c.suspects[i].file_name, &c.suspects[j].file_name))) {
            Some(u) => u.push(i),
            None => units.push(vec![i]),
        }
    }
    for u in &mut units {
        u.sort_by_key(|&i| c.suspects[i].certainty);
    }
    // The other halves of pairs: (jar, the jar it pairs with).
    let mut partners: Vec<(String, String)> = Vec::new();
    for &i in units.iter().flatten() {
        let s = &c.suspects[i];
        if s.certainty != Certainty::Certain {
            continue;
        }
        if let Some(p) = s.partner.as_ref().filter(|p| !p.file_name.is_empty() && p.file_name != s.file_name)
            && !family(kin, &s.file_name, &p.file_name)
        {
            partners.push((p.file_name.clone(), s.file_name.clone()));
        }
        for (id, _, _) in refusals(&s.why) {
            if let Some(j) = kin.jar_of(&id).filter(|j| *j != s.file_name) {
                partners.push((j, s.file_name.clone()));
            }
        }
    }
    let index_of = |f: &str| c.suspects.iter().position(|s| s.file_name == f);
    let mut picked: Vec<Picked> = units
        .iter()
        .map(|u| Picked { file_name: c.suspects[u[0]].file_name.clone(), suspect: Some(u[0]), pair_of: None, add_on_suspects: u[1..].to_vec() })
        .collect();
    for (jar, of) in &partners {
        // Already one of the picked families: it is that pick's pair.
        let in_unit = units.iter().position(|u| u.iter().any(|&j| c.suspects[j].file_name == *jar));
        match in_unit {
            Some(k) => {
                if picked[k].file_name != *of && !units[k].iter().any(|&j| c.suspects[j].file_name == *of) {
                    picked[k].pair_of.get_or_insert_with(|| of.clone());
                }
            }
            None if !picked.iter().any(|p| p.file_name == *jar) => {
                picked.push(Picked { file_name: jar.clone(), suspect: index_of(jar), pair_of: Some(of.clone()), add_on_suspects: Vec::new() })
            }
            None => {}
        }
    }
    let certain = |u: &Vec<usize>| u.iter().any(|&i| c.suspects[i].certainty == Certainty::Certain);
    if units.len() == 1 && certain(&units[0]) && partners.is_empty() {
        return (Sureness::Sure, picked);
    }
    // One Likely family alone still names a mod worth showing, just not
    // as sure: the card says "most likely" instead of pointing.
    if !units.is_empty() && (1..=3).contains(&picked.len()) {
        return (Sureness::Narrowed, picked);
    }
    (Sureness::Unsure, Vec::new())
}

/// What happened to a mod since the game last worked.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChangeKind {
    Added,
    Updated,
    RolledBack,
    Removed,
    TurnedOn,
    TurnedOff,
}

/// One change to the mods since the last good start, from History and the
/// instance's added dates.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ChangeEntry {
    pub kind: ChangeKind,
    /// The jar: the one in the mods folder now, or the one that went
    /// (Removed).
    pub file_name: String,
    /// Its name for people.
    pub name: String,
    /// Versions before and after (Updated, RolledBack; either may be empty).
    pub from: String,
    pub to: String,
    /// When (seconds since the epoch).
    pub when: i64,
    /// History's kept copy, which undoing an update or removal puts back
    /// (`crashdetect::put_back` takes it as a `Changed`). `None` for an
    /// added mod and a turn on/off (undone by turning it off/on again).
    pub backup: Option<PathBuf>,
    /// It is one of the verdict's mods (or their add-ons).
    pub involved: bool,
}

/// What changed before a crash.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Changes {
    /// When the last good start before the crash ended; `None` when Hopper
    /// never saw one: then `entries` are the two weeks before the crash.
    pub since: Option<i64>,
    /// Oldest first.
    pub entries: Vec<ChangeEntry>,
}

/// The mods added, updated, rolled back, removed or switched since the
/// last good start before `before` (else two weeks back).
pub fn changes_since(env: &Env, root: &Path, before: i64) -> Changes {
    let since = good_run_before(root, before);
    let from = changes_from(root, before);
    let dir = root.join("mods");
    let jar_like = |n: &str| {
        let n = n.to_ascii_lowercase();
        n.trim_end_matches(".hopper-ref").trim_end_matches(".disabled").ends_with(".jar")
    };
    let bare = |n: &str| n.trim_end_matches(".hopper-ref").trim_end_matches(".disabled").to_string();
    let mut entries: Vec<ChangeEntry> = Vec::new();
    for set in (env.history)(root).iter().filter(|s| s.when > from && s.when <= before + 1) {
        for f in set.files.iter().filter(|f| f.restore_to.starts_with("mods/") && jar_like(&f.name)) {
            let kind = match f.change {
                HistoryChange::Added => ChangeKind::Added,
                HistoryChange::Updated => ChangeKind::Updated,
                HistoryChange::RolledBack => ChangeKind::RolledBack,
                HistoryChange::Removed => ChangeKind::Removed,
                HistoryChange::TurnedOn => ChangeKind::TurnedOn,
                HistoryChange::TurnedOff => ChangeKind::TurnedOff,
                HistoryChange::Other if f.now.is_some() => ChangeKind::Updated,
                HistoryChange::Other => ChangeKind::Removed,
            };
            let old = bare(&f.name);
            let file_name = match kind {
                ChangeKind::Removed => old.clone(),
                _ => f.now.clone().unwrap_or_else(|| old.clone()),
            };
            let name = if f.title.is_empty() { jar_name_with(env.facts, &dir, &file_name) } else { f.title.clone() };
            let (from_v, to_v) = match kind {
                ChangeKind::Updated | ChangeKind::RolledBack => {
                    let now = f.now.clone().unwrap_or_default();
                    let to = env.facts.own_version(&dir.join(&now));
                    let was = env.facts.own_version(&f.path);
                    (if was.is_empty() { crate::modjar::version_of(&old) } else { was }, if to.is_empty() { crate::modjar::version_of(&now) } else { to })
                }
                _ => (String::new(), String::new()),
            };
            let backup = matches!(kind, ChangeKind::Updated | ChangeKind::RolledBack | ChangeKind::Removed).then(|| f.path.clone());
            entries.push(ChangeEntry { kind, file_name, name, from: from_v, to: to_v, when: set.when, backup, involved: false });
        }
    }
    for (file, t) in (env.added)(root) {
        if t > from && t <= before + 1 && !entries.iter().any(|e| e.file_name.trim_end_matches(".disabled") == file.trim_end_matches(".disabled")) {
            let name = jar_name_with(env.facts, &dir, &file);
            entries.push(ChangeEntry { kind: ChangeKind::Added, file_name: file, name, from: String::new(), to: String::new(), when: t, backup: None, involved: false });
        }
    }
    entries.sort_by(|a, b| (a.when, &a.name).cmp(&(b.when, &b.name)));
    entries.dedup_by(|a, b| a.kind == b.kind && a.file_name == b.file_name);
    Changes { since, entries }
}

/// How far the game (or server) got before it crashed: the card's load bar.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Stage {
    /// Java itself (before the mod loader ran).
    Java,
    /// The mod loader (finding mods, checking what they need).
    Loader,
    /// Loading mods.
    Mods,
    /// The main menu (a server: preparing the world).
    Menu,
    /// In a world (a server: running).
    World,
}

impl Stage {
    /// Its place on the bar, 0-4.
    pub fn index(self) -> usize {
        self as usize
    }

    /// The bar's five labels, in order.
    pub fn labels(server: bool) -> [&'static str; 5] {
        if server {
            ["Java", "Mod loader", "Loading mods", "Preparing the world", "Running"]
        } else {
            ["Java", "Mod loader", "Loading mods", "Main menu", "World"]
        }
    }

    pub fn label(self, server: bool) -> &'static str {
        Self::labels(server)[self.index()]
    }
}

/// Crash descriptions written while the game was still loading.
const LOADING_DESCRIPTIONS: [&str; 5] = ["Initializing game", "Mod loading failures have occurred", "Mod loading has failed", "Rendering overlay", "Loading NeoForge"];

/// How far a game or server got, from its crash report and its start's log.
pub fn stage_of(report: &str, log: &str, server: bool, kind: CrashKind) -> Stage {
    let desc = report.lines().find_map(|l| l.strip_prefix("Description:")).map(str::trim).unwrap_or_default();
    let refused = report.lines().any(|l| {
        let l = l.trim();
        l.starts_with("Failure message:") && (l.contains(" requires ") || l.contains(" only supports ") || l.contains("is not installed"))
    }) || log.contains("Missing or unsupported mandatory dependencies");
    let has = |marks: &[&str]| marks.iter().any(|m| log.contains(m));
    let world = report.contains("-- Affected level --")
        || ["Exception in server tick loop", "Ticking entity", "Ticking block entity", "Exception ticking world", "Watching Server"].iter().any(|d| desc.starts_with(d))
        || if server { has(&["]: Done (", "INFO]: Done ("]) } else { has(&["Starting integrated minecraft server", "Connecting to ", "joined the game", "logged in with entity id"]) };
    if world && !LOADING_DESCRIPTIONS.iter().any(|d| desc.starts_with(d)) {
        return Stage::World;
    }
    if refused {
        return Stage::Loader;
    }
    if LOADING_DESCRIPTIONS.iter().any(|d| desc.starts_with(d)) {
        return Stage::Mods;
    }
    if server && has(&["Preparing level", "Preparing start region"]) {
        return Stage::Menu;
    }
    // A client report past loading, not in a world: the menus.
    if !server && !desc.is_empty() {
        return Stage::Menu;
    }
    if has(&["Launching target", "modloading-worker", "Loading Minecraft ", "Loading NeoForge"]) {
        return Stage::Mods;
    }
    if has(&["ModLauncher running", "Fabric Loader", "Quilt Loader"]) || !report.is_empty() {
        return Stage::Loader;
    }
    let _ = kind;
    Stage::Java
}

/// One line of an excerpt, with its real line number in its file.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LogLine {
    /// 1-based.
    pub number: usize,
    pub text: String,
    /// The first error: highlight it.
    #[serde(default)]
    pub first_error: bool,
    /// The line that names the mod: highlight it (lighter).
    #[serde(default)]
    pub names_mod: bool,
}

/// "The error, from the log": a few lines around the first error.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Excerpt {
    /// The file, relative to the folder with `/` ("logs/2026-12-17-6.log.gz",
    /// "logs/latest.log", or the crash report when the log has nothing).
    pub file: String,
    /// In file order; numbers may skip (a gap between two parts).
    pub lines: Vec<LogLine>,
}

/// An error line in a game log: `[… thread/ERROR]`, `/FATAL]`.
fn is_error_line(l: &str) -> bool {
    l.starts_with('[') && (l.contains("/ERROR]") || l.contains("/FATAL]"))
}

/// Whether `text` names `needle` as a word (ids: a mod id never runs on
/// into letters, digits or `_` on either side).
fn names(text: &str, needle: &str) -> bool {
    if needle.len() < 3 {
        return false;
    }
    let (t, n) = (text.to_ascii_lowercase(), needle.to_ascii_lowercase());
    let word = |c: Option<char>| c.is_some_and(|c| c.is_ascii_alphanumeric() || c == '_');
    t.match_indices(&n).any(|(i, _)| !word(t[..i].chars().next_back()) && !word(t[i + n.len()..].chars().next()))
}

fn cut_line(l: &str, n: usize) -> String {
    let l = l.trim_end();
    if l.chars().count() <= n { l.to_string() } else { format!("{}…", l.chars().take(n).collect::<String>()) }
}

/// The first error in `log` that is about one of `ids` (the error line or
/// the trace under it names one), and the line naming the mod, the lead's
/// own (`lead`) first: (first error, names line), 0-based.
fn first_error_about(lines: &[&str], lead: &[String], ids: &[String]) -> Option<(usize, usize)> {
    let mut i = 0;
    while i < lines.len() {
        if !is_error_line(lines[i]) {
            i += 1;
            continue;
        }
        let end = (i + 1..lines.len()).take(300).find(|&k| lines[k].starts_with('[')).unwrap_or(lines.len().min(i + 301));
        let about = |set: &[String]| (i..end).find(|&k| set.iter().any(|id| names(lines[k], id)));
        if let Some(k) = about(ids) {
            return Some((i, about(lead).unwrap_or(k)));
        }
        i = end;
    }
    None
}

/// The card's excerpt: the first error about the verdict's mods (`ids`,
/// the lead's own `lead`) with a line before and two after, and the line
/// naming the mod with one around it. Without one, the crash report's own
/// error: its first loading issue, else its exception and "Caused by" lines.
pub fn excerpt(log_rel: Option<&str>, log: &str, report_rel: &str, report: &str, lead: &[String], ids: &[String]) -> Option<Excerpt> {
    let lines: Vec<&str> = log.lines().collect();
    if let (Some(rel), Some((e, k))) = (log_rel, first_error_about(&lines, lead, ids)) {
        let mut take: Vec<usize> = (e.saturating_sub(1)..=(e + 2).min(lines.len() - 1)).collect();
        if k > e + 2 {
            take.extend(k.saturating_sub(1).max(e + 3)..=(k + 1).min(lines.len() - 1));
        }
        take.sort();
        take.dedup();
        let lines = take
            .into_iter()
            .take(10)
            .map(|n| LogLine { number: n + 1, text: cut_line(lines[n], 240), first_error: n == e, names_mod: n == k })
            .collect();
        return Some(Excerpt { file: rel.to_string(), lines });
    }
    let rl: Vec<&str> = report.lines().collect();
    let named_in = |take: &[usize]| {
        take.iter().copied().find(|&n| lead.iter().any(|id| names(rl[n], id))).or_else(|| take.iter().copied().find(|&n| ids.iter().any(|id| names(rl[n], id))))
    };
    // A loading issue says it in the loader's words: the block up to its
    // exception message.
    if let Some(h) = rl.iter().position(|l| l.starts_with("-- Mod loading issue for:") || l.starts_with("-- MOD ")) {
        let take: Vec<usize> = (h..rl.len()).take(9).take_while(|&n| n == h || !rl[n].starts_with("-- ")).collect();
        let failure = take.iter().copied().find(|&n| rl[n].trim_start().starts_with("Failure message:"));
        let named = failure.filter(|&n| ids.iter().any(|id| names(rl[n], id))).or_else(|| named_in(&take));
        let lines = take.into_iter().map(|n| LogLine { number: n + 1, text: cut_line(rl[n], 240), first_error: n == h, names_mod: Some(n) == named }).collect();
        return Some(Excerpt { file: report_rel.to_string(), lines });
    }
    let d = rl.iter().position(|l| l.starts_with("Description:"))?;
    let exc = (d + 1..rl.len()).find(|&n| !rl[n].trim().is_empty())?;
    let mut take: Vec<usize> = vec![exc];
    take.extend((exc + 1..rl.len()).take_while(|&n| !rl[n].trim().is_empty()).take(4));
    let caused: Vec<usize> = (exc..rl.len()).take(400).filter(|&n| rl[n].starts_with("Caused by:")).take(2).collect();
    take.extend(caused);
    take.sort();
    take.dedup();
    let named = named_in(&take);
    let lines = take.into_iter().map(|n| LogLine { number: n + 1, text: cut_line(rl[n], 240), first_error: n == exc, names_mod: Some(n) == named }).collect();
    Some(Excerpt { file: report_rel.to_string(), lines })
}

/// Which check an [`Evidence`] item is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Check {
    /// Its error came first; the rest followed.
    FirstToFail,
    /// The error names only this mod (or more than one).
    NamesOne,
    /// It changed since the last good start.
    Changed,
    /// The loader named another mod, and Hopper set that guess aside (or
    /// the loader names it too).
    LoaderGuess,
}

/// One line of "Why Hopper is sure" / "Why Hopper isn't sure".
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Evidence {
    pub check: Check,
    /// ✓ (true) or ✕ (false). Titles read with their mark: "Not the
    /// loader's guess" is ✕ (the loader named another mod).
    pub yes: bool,
    /// Short, bold.
    pub title: String,
    /// One or two plain sentences.
    pub text: String,
}

/// The mods that failed because another did, and those only near it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct KnockOns {
    /// The mod they followed: the verdict's lead, else the first mod that
    /// failed.
    pub because_of: Option<ModRef>,
    /// "Failed because X failed": knock-on errors, mods that only read
    /// X's value, and mods the loader skipped because they need it.
    pub failed: Vec<ModRef>,
    /// "Were only running nearby": in the trace or the log, but nothing
    /// points at them.
    pub nearby: Vec<ModRef>,
}

/// Everything the crash card shows beside the crash itself.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Card {
    pub verdict: Verdict,
    /// How far it got (the load bar).
    pub stage: Stage,
    /// A server's crash (labels say "server").
    pub server: bool,
    /// Since it last worked.
    pub changes: Changes,
    /// The error, from the log.
    pub excerpt: Option<Excerpt>,
    /// Why Hopper is sure / isn't.
    pub evidence: Vec<Evidence>,
    /// What it took down.
    pub knock_ons: KnockOns,
    /// The crash report (absolute).
    pub report: PathBuf,
    /// The log of that start, relative to the folder.
    pub log_file: Option<String>,
    /// Said instead of "can't tell which mod" when mods are only missing
    /// something: what isn't installed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub headline: Option<String>,
    /// It ran out of memory: no mod is named, and more memory is the fix.
    #[serde(default)]
    pub memory: bool,
}

/// A mod the crash says isn't installed, and the jars that need it.
#[derive(Clone, Debug, PartialEq)]
pub struct MissingMod {
    pub id: String,
    /// The versions asked for, in the first asker's words.
    pub versions: String,
    pub needed_by: Vec<String>,
}

/// Each missing mod once, however many mods need it.
pub fn missing_mods(c: &Crash) -> Vec<MissingMod> {
    let mut out: Vec<MissingMod> = Vec::new();
    for s in c.suspects.iter().filter(|s| !s.knock_on) {
        for (id, versions) in &s.needs {
            match out.iter_mut().find(|m| &m.id == id) {
                Some(m) if m.needed_by.contains(&s.file_name) => {}
                Some(m) => m.needed_by.push(s.file_name.clone()),
                None => out.push(MissingMod { id: id.clone(), versions: versions.clone(), needed_by: vec![s.file_name.clone()] }),
            }
        }
    }
    out
}

/// The headline when all the crash is sure of is that several mods lack
/// something: the fix is what they lack, not one of them.
fn missing_headline(c: &Crash) -> Option<String> {
    let strong: Vec<&Suspect> = c.suspects.iter().filter(|s| counts(s) && s.certainty <= Certainty::Likely).collect();
    if strong.len() < 2 || strong.iter().any(|s| s.needs.is_empty()) {
        return None;
    }
    let missing = missing_mods(c);
    let n = strong.len();
    Some(match &missing[..] {
        [a] => format!("{} isn't installed, and {n} mods need it.", a.id),
        [a, b] => format!("{} and {} aren't installed, and {n} mods need them.", a.id, b.id),
        _ => format!("{} mods that {n} others need aren't installed.", missing.len()),
    })
}

/// The jars of a mods folder as [`Kin`] reads them.
struct Folder<'a> {
    facts: &'a dyn crate::modfacts::ModFacts,
    dir: PathBuf,
    ids: HashMap<String, Vec<String>>,
    /// The turned-off jars, and those only the crash report still names.
    off: Vec<String>,
    gone: Vec<String>,
}

impl<'a> Folder<'a> {
    fn new(facts: &'a dyn crate::modfacts::ModFacts, dir: &Path) -> Self {
        let files: Vec<String> = std::fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        let ids = files
            .iter()
            .filter(|n| n.ends_with(".jar"))
            .map(|n| {
                let ids = facts.own_ids(&dir.join(n)).0;
                (n.clone(), ids)
            })
            .collect();
        let off = files.into_iter().filter(|n| n.ends_with(".jar.disabled")).collect();
        Folder { facts, dir: dir.to_path_buf(), ids, off, gone: Vec::new() }
    }
}

impl Kin for Folder<'_> {
    fn ids(&self, file: &str) -> Vec<String> {
        self.ids.get(file).cloned().unwrap_or_else(|| self.facts.own_ids(&self.dir.join(file)).0)
    }
    fn requires(&self, file: &str) -> Vec<String> {
        self.facts.requires(&self.dir.join(file))
    }
    fn installed(&self) -> Vec<String> {
        let mut v: Vec<String> = self.ids.keys().cloned().collect();
        v.sort();
        v
    }
    /// A turned-on jar that is mod `id` (or carries it inside, as Kotlin
    /// for Forge's jar does), else one turned off or gone since the crash:
    /// a mod that was there at the crash still counts.
    fn jar_of(&self, id: &str) -> Option<String> {
        let is = |j: &String| self.ids(j).iter().any(|i| i.eq_ignore_ascii_case(id));
        let on = self.installed();
        on.iter()
            .find(|j| is(j))
            .or_else(|| on.iter().find(|j| self.facts.provides(&self.dir.join(j)).iter().any(|i| i.eq_ignore_ascii_case(id))))
            .or_else(|| self.off.iter().chain(&self.gone).find(|j| is(j)))
            .cloned()
    }
}

fn modified_secs(p: &Path) -> Option<i64> {
    let t = std::fs::metadata(p).ok()?.modified().ok()?;
    Some(t.duration_since(std::time::UNIX_EPOCH).ok()?.as_secs() as i64)
}

/// A crash's report text and its start's log (relative path, text up to
/// the crash).
pub fn crash_texts(root: &Path, c: &Crash) -> (String, Option<(String, String)>) {
    let is_report = c.source.extension().is_some_and(|e| e == "txt");
    let report = if is_report { std::fs::read(&c.source).map(|b| String::from_utf8_lossy(&b).into_owned()).unwrap_or_default() } else { String::new() };
    let run = match &c.log_file {
        Some(rel) => crate::runlog::read_text(&root.join(rel)).map(|t| (rel.clone(), t)),
        None => {
            let written = modified_secs(&c.source).unwrap_or(c.when);
            if c.stuck { crate::runlog::for_stuck(root, written) } else { crate::runlog::for_report(root, written) }.map(|r| (r.rel, r.text))
        }
    };
    (report, run.map(|(rel, t)| (rel, before_crash(&t).to_string())))
}

/// The card for crash `c` of the game or server in `root`.
pub fn card_with(env: &Env, root: &Path, c: &Crash) -> Card {
    let dir = root.join("mods");
    // One listing of the mods folder, and each jar asked once.
    let memo = crate::modfacts::Memo::new(env.facts).listing(&dir);
    let (report, run) = crash_texts(root, c);
    // Mods removed since the crash still count, as its report names them.
    let present: Vec<String> = std::fs::read_dir(&dir).into_iter().flatten().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
    let before = modified_secs(&c.source).unwrap_or(c.when);
    let gone = crate::crashdetect::gone_mods(&env.with_facts(&memo), root, &present, &report, before);
    let with_gone = crate::modfacts::WithGone::new(&memo, &dir, &gone);
    let env = &env.with_facts(&with_gone);
    let mut folder = Folder::new(env.facts, &dir);
    folder.gone = gone.keys().cloned().collect();
    folder.gone.sort();
    let history = std::cell::OnceCell::new();
    let mref = |file: &str, id: &str| {
        let version = env.facts.own_version(&dir.join(file));
        let id = if id.is_empty() { folder.ids(file).into_iter().next().unwrap_or_default() } else { id.to_string() };
        let bare = file.trim_end_matches(".disabled");
        let now = if dir.join(bare).is_file() {
            ModNow::On
        } else if dir.join(format!("{bare}.disabled")).is_file() {
            ModNow::Off
        } else {
            ModNow::Gone
        };
        // When History removed it after the crash.
        let gone_since = (now == ModNow::Gone)
            .then(|| {
                history
                    .get_or_init(|| (env.history)(root))
                    .iter()
                    .filter(|s| s.when > before && s.files.iter().any(|f| matches!(f.change, HistoryChange::Removed) && f.name.trim_end_matches(".disabled") == bare))
                    .map(|s| s.when)
                    .min()
            })
            .flatten();
        ModRef {
            file_name: file.to_string(),
            mod_id: id,
            name: jar_name_with(env.facts, &dir, file),
            version: if version.is_empty() { crate::modjar::version_of(file) } else { version },
            now,
            gone_since,
        }
    };
    let mut changes = changes_since(env, root, before);
    let headline = missing_headline(c);
    let (sureness, picked) = if headline.is_some() { (Sureness::Unsure, Vec::new()) } else { pick(c, &folder) };
    // A pick's add-ons: its add-on suspects, and installed mods of its id
    // family that need it.
    let add_ons = |p: &Picked| -> Vec<ModRef> {
        let mut v: Vec<ModRef> = p.add_on_suspects.iter().map(|&i| mref(&c.suspects[i].file_name, &c.suspects[i].mod_id)).collect();
        let own = folder.ids(&p.file_name);
        for j in folder.installed() {
            if j == p.file_name || v.iter().any(|m| m.file_name == j) {
                continue;
            }
            let ids = folder.ids(&j);
            let needs = folder.requires(&j);
            if own.iter().any(|o| ids.iter().any(|i| id_family(o, i)) && needs.iter().any(|n| n.eq_ignore_ascii_case(o))) {
                v.push(mref(&j, ""));
            }
        }
        v
    };
    let mut cands: Vec<Candidate> = picked
        .iter()
        .map(|p| {
            let s = p.suspect.map(|i| &c.suspects[i]);
            Candidate {
                m: mref(&p.file_name, s.map_or("", |s| s.mod_id.as_str())),
                certainty: s.map(|s| s.certainty),
                why: s.map(|s| s.why.clone()).unwrap_or_default(),
                pair_of: p.pair_of.clone(),
                add_ons: add_ons(p),
                needed_by: Vec::new(),
                changed: None,
                turn_on: s.map(|s| s.turn_on.clone()).unwrap_or_default(),
            }
        })
        .collect();
    for cd in &mut cands {
        let going: Vec<String> = std::iter::once(cd.m.file_name.clone()).chain(cd.add_ons.iter().map(|a| a.file_name.clone())).collect();
        cd.needed_by = needed_by(env.facts, &dir, &folder.installed(), &going).iter().map(|f| mref(f, "")).collect();
    }
    // Changes that are the verdict's mods.
    for e in &mut changes.entries {
        let bare = e.file_name.trim_end_matches(".disabled");
        let hit = cands.iter_mut().find(|cd| {
            cd.m.file_name.trim_end_matches(".disabled") == bare
                || cd.add_ons.iter().any(|a| a.file_name.trim_end_matches(".disabled") == bare)
                || (!cd.m.name.is_empty() && cd.m.name == e.name)
        });
        if let Some(cd) = hit {
            e.involved = true;
            if cd.changed.is_none() || cd.m.file_name.trim_end_matches(".disabled") == bare {
                cd.changed = Some(e.clone());
            }
        }
    }
    // When Hopper isn't sure (`Narrowed`) and none of the picked suspects
    // changed since the last good start, promote any non-knock-on suspect from
    // the same crash trace that *did* change (e.g. a newly updated caller mod
    // passing null into an unchanged mixin like FerriteCore) so it isn't
    // buried under "Were only running nearby" and `act_on` can offer it.
    // A promoted one leads, unless the thrower is plainly at fault on its
    // own: no caller makes a mod read a private part of the game.
    let own_fault = crate::crashtrace::report_error(&report).is_some_and(|e| e.contains("IllegalAccessError") && e.contains(" private ") && e.contains(" net.minecraft."));
    if sureness == Sureness::Narrowed && cands.iter().all(|cd| cd.changed.is_none()) {
        for s in c.suspects.iter().filter(|s| !s.knock_on && !only_read(s)) {
            let bare_s = s.file_name.trim_end_matches(".disabled");
            if cands.iter().any(|cd| cd.m.file_name.trim_end_matches(".disabled") == bare_s) {
                continue;
            }
            let m = mref(&s.file_name, &s.mod_id);
            let changed_entry = changes.entries.iter_mut().find(|e| {
                let eb = e.file_name.trim_end_matches(".disabled");
                eb.eq_ignore_ascii_case(bare_s) || (!m.name.is_empty() && m.name.eq_ignore_ascii_case(&e.name))
            });
            if let Some(e) = changed_entry {
                e.involved = true;
                let going = vec![s.file_name.clone()];
                let nb = needed_by(env.facts, &dir, &folder.installed(), &going).iter().map(|f| mref(f, "")).collect();
                cands.insert(
                    if own_fault { cands.len() } else { 0 },
                    Candidate {
                        m,
                        certainty: Some(s.certainty),
                        why: s.why.clone(),
                        pair_of: None,
                        add_ons: Vec::new(),
                        needed_by: nb,
                        changed: Some(e.clone()),
                        turn_on: s.turn_on.clone(),
                    },
                );
                if cands.len() >= 3 {
                    break;
                }
            }
        }
    }
    let verdict = match sureness {
        Sureness::Sure => Verdict::Sure { suspect: cands.remove(0) },
        Sureness::Narrowed => {
            let changed: Vec<&Candidate> = cands.iter().filter(|cd| cd.changed.is_some()).collect();
            let act_on = (changed.len() == 1).then(|| changed[0].m.file_name.clone());
            Verdict::Narrowed { candidates: cands, act_on }
        }
        Sureness::Unsure => Verdict::Unsure,
    };
    let log = run.as_ref().map(|r| r.1.as_str()).unwrap_or_default();
    let stage = stage_of(&report, log, c.server, c.kind);
    let ids_of = |cd: &Candidate| -> Vec<String> {
        std::iter::once(cd.m.mod_id.clone()).chain(folder.ids(&cd.m.file_name)).chain(cd.add_ons.iter().map(|a| a.mod_id.clone())).filter(|i| !i.is_empty()).collect()
    };
    let named_ids: Vec<String> = verdict.candidates().into_iter().flat_map(ids_of).collect();
    let lead_ids: Vec<String> = verdict.candidates().first().map(|cd| ids_of(cd)).unwrap_or_default();
    let report_rel = c
        .source
        .strip_prefix(root)
        .map(|p| p.to_string_lossy().replace('\\', "/"))
        .unwrap_or_else(|_| c.source.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default());
    let excerpt = excerpt(run.as_ref().map(|r| r.0.as_str()), log, &report_rel, &report, &lead_ids, &named_ids);
    let knock_ons = knock_ons(c, &verdict, &mref);
    let evidence = evidence(c, &verdict, &changes, excerpt.as_ref(), &knock_ons, &report, log, &mref, &folder);
    Card { verdict, stage, server: c.server, changes, excerpt, evidence, knock_ons, report: c.source.clone(), log_file: run.map(|r| r.0), headline, memory: c.kind == CrashKind::Memory }
}

/// The turned-on jars in `on` that need a mod id only the `going` jars
/// carry, and those that need one of them in turn.
fn needed_by(facts: &dyn crate::modfacts::ModFacts, dir: &Path, on: &[String], going: &[String]) -> Vec<String> {
    let mut gone: Vec<String> = going.iter().map(|f| f.trim_end_matches(".disabled").to_string()).collect();
    let mut out: Vec<String> = Vec::new();
    loop {
        let staying: Vec<&String> = on.iter().filter(|j| !gone.contains(j)).collect();
        let still: std::collections::HashSet<String> = staying.iter().flat_map(|j| facts.provides(&dir.join(j))).map(|i| i.to_ascii_lowercase()).collect();
        let lost: std::collections::HashSet<String> = gone
            .iter()
            .flat_map(|j| facts.provides(&dir.join(j)).into_iter().chain(facts.own_ids(&dir.join(j)).0))
            .map(|i| i.to_ascii_lowercase())
            .filter(|i| !still.contains(i))
            .collect();
        let next: Vec<String> = staying
            .into_iter()
            .filter(|j| facts.requires(&dir.join(j)).iter().any(|r| lost.contains(&r.to_ascii_lowercase())))
            .cloned()
            .collect();
        if next.is_empty() {
            return out;
        }
        gone.extend(next.iter().cloned());
        out.extend(next);
    }
}

/// The card's "What it took down" lists.
fn knock_ons(c: &Crash, v: &Verdict, mref: &dyn Fn(&str, &str) -> ModRef) -> KnockOns {
    let named: Vec<&str> = v
        .candidates()
        .iter()
        .flat_map(|cd| std::iter::once(cd.m.file_name.as_str()).chain(cd.add_ons.iter().map(|a| a.file_name.as_str())))
        .collect();
    let mut failed: Vec<ModRef> = Vec::new();
    let mut nearby: Vec<ModRef> = Vec::new();
    for s in c.suspects.iter().filter(|s| !named.contains(&s.file_name.as_str())) {
        // In a stuck start the others only wait: nothing failed.
        if !c.stuck && (s.knock_on || only_read(s)) {
            failed.push(mref(&s.file_name, &s.mod_id));
        } else if c.stuck || s.certainty == Certainty::Possible {
            nearby.push(mref(&s.file_name, &s.mod_id));
        }
    }
    if let Some(st) = &c.stopped {
        for f in &st.skipped {
            if !named.contains(&f.as_str()) && !failed.iter().any(|m| m.file_name == *f) {
                failed.push(mref(f, ""));
            }
        }
    }
    let because_of = match v.candidates().first() {
        Some(cd) => Some(cd.m.clone()),
        None => c.stopped.as_ref().map(|st| mref(&st.file_name, &st.mod_id)),
    }
    .filter(|_| !failed.is_empty());
    KnockOns { because_of, failed, nearby }
}

/// The mod the loader itself named: the report's first loading issue, else
/// the first mod the log says failed.
fn loader_named(report: &str, log: &str) -> Option<String> {
    let from_report = report.lines().find_map(|l| l.trim().strip_prefix("-- Mod loading issue for: ")?.strip_suffix(" --").map(str::to_string));
    from_report.or_else(|| {
        log.lines().filter(|l| is_error_line(l)).find_map(|l| {
            let rest = l.split_once("dispatch for modid ").or_else(|| l.split_once("ModID: "))?.1;
            let id: String = rest.chars().take_while(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.')).collect();
            (!id.is_empty()).then_some(id)
        })
    })
}

/// "16 Nov (1.0.20 → 1.0.21)", "16 Nov".
fn change_words(e: &ChangeEntry) -> String {
    let day = crate::time::day_month(e.when);
    let what = match e.kind {
        ChangeKind::Added => "Added",
        ChangeKind::Updated => "Updated",
        ChangeKind::RolledBack => "Rolled back",
        ChangeKind::Removed => "Removed",
        ChangeKind::TurnedOn => "Turned on",
        ChangeKind::TurnedOff => "Turned off",
    };
    let v = if e.from.is_empty() || e.to.is_empty() { String::new() } else { format!(" ({} → {})", e.from, e.to) };
    format!("{what} {day}{v}")
}

/// A log line's clock time, "19:28:38", when it has one.
fn line_clock(l: &str) -> Option<String> {
    let t = l.strip_prefix('[')?.split(']').next()?;
    let clock = t.split_whitespace().last()?;
    let clock = clock.split('.').next()?;
    (clock.len() == 8 && clock.as_bytes()[2] == b':').then(|| clock.to_string())
}

/// "Create's", "Villager Guard Gunners'".
fn poss(name: &str) -> String {
    if name.ends_with('s') { format!("{name}'") } else { format!("{name}'s") }
}

/// "A", "A and B", "A, B and C".
fn list(names: &[String]) -> String {
    match names {
        [] => String::new(),
        [a] => a.clone(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    }
}

/// The checks behind the verdict, as the rules used them.
#[allow(clippy::too_many_arguments)]
fn evidence(c: &Crash, v: &Verdict, changes: &Changes, ex: Option<&Excerpt>, k: &KnockOns, report: &str, log: &str, mref: &dyn Fn(&str, &str) -> ModRef, kin: &dyn Kin) -> Vec<Evidence> {
    let what = if c.server { "server" } else { "game" };
    let cands = v.candidates();
    let mut out: Vec<Evidence> = Vec::new();
    let first_at = ex.and_then(|e| e.lines.iter().find(|l| l.first_error)).and_then(|l| line_clock(&l.text));
    let at = first_at.map(|t| format!(" ({t})")).unwrap_or_default();
    let after = if k.failed.is_empty() { String::new() } else { format!(" The {} {} that failed after it only followed.", k.failed.len(), if k.failed.len() == 1 { "mod" } else { "mods" }) };
    match v {
        _ if c.kind == CrashKind::Memory => out.push(Evidence { check: Check::NamesOne, yes: true, title: "Java ran out of memory".into(), text: "Java's out-of-memory error is in the log or the crash report of this start. What stopped after it only ran into that.".into() }),
        // Nothing threw: "it failed first" and "the error names" would be made up.
        _ if c.stuck => out.push(Evidence { check: Check::NamesOne, yes: false, title: "Stuck, not crashed".into(), text: "The thread dump shows where loading waits. That doesn't prove which mod caused it.".into() }),
        Verdict::Sure { suspect } => {
            let n = &suspect.m.name;
            out.push(Evidence { check: Check::FirstToFail, yes: true, title: "It failed first".into(), text: format!("{} error came first{at}.{after}", poss(n)) });
            out.push(Evidence { check: Check::NamesOne, yes: true, title: format!("The error names only {n}"), text: suspect.why.clone() });
        }
        Verdict::Narrowed { candidates, .. } => {
            let lead = &candidates[0];
            out.push(Evidence { check: Check::FirstToFail, yes: true, title: "It failed first".into(), text: format!("{} error came first{at}.{after}", poss(&lead.m.name)) });
            let names: Vec<String> = candidates.iter().map(|cd| cd.m.name.clone()).collect();
            let pair = candidates.iter().find(|cd| cd.pair_of.is_some());
            let text = match pair {
                Some(p) => {
                    let of = candidates.iter().find(|cd| Some(&cd.m.file_name) == p.pair_of.as_ref()).map_or(lead, |x| x);
                    let refused = refusals(&of.why).into_iter().find(|(id, _, _)| kin.ids(&p.m.file_name).iter().any(|i| i.eq_ignore_ascii_case(id)));
                    match refused {
                        Some((_, want, have)) => format!("{} needs {} {want}, and you have {have}. Changing either one can fix it.", of.m.name, p.m.name),
                        None => format!("{} changes {} code and was made for another version of it. Either one may need to change.", of.m.name, poss(&p.m.name)),
                    }
                }
                None if names.len() == 1 => format!("The log points at {}, but not clearly enough to be sure.", names[0]),
                None => format!("The log points at {}, and doesn't say which one.", list(&names)),
            };
            out.push(Evidence { check: Check::NamesOne, yes: false, title: if names.len() == 1 { "The error involves one mod".into() } else { format!("The error involves {} mods", names.len()) }, text });
        }
        Verdict::Unsure => {
            out.push(Evidence { check: Check::FirstToFail, yes: false, title: "No mod's error came first".into(), text: format!("The log doesn't show one mod failing before the {what} crashed.") });
            let strong = c.suspects.iter().filter(|s| counts(s) && s.certainty <= Certainty::Likely).count();
            let text = if strong > 3 { format!("It points at {strong} mods at once, too many to narrow down.") } else { "Nothing in the report or the log points clearly at one mod.".to_string() };
            out.push(Evidence { check: Check::NamesOne, yes: false, title: "The error names no single mod".into(), text });
        }
    }
    // What changed.
    let changed: Vec<&Candidate> = cands.iter().copied().filter(|cd| cd.changed.is_some()).collect();
    let others = changes.entries.iter().filter(|e| !e.involved).count();
    if changes.since.is_none() {
        let text = if changes.entries.is_empty() {
            format!("So it can't tell what changed before the crash. Nothing changed in the two weeks before it.")
        } else {
            format!("So it can't tell what changed since then. The list shows the two weeks before the crash.")
        };
        out.push(Evidence { check: Check::Changed, yes: false, title: format!("Hopper hasn't seen this {what} start fine"), text });
    } else if let Some(cd) = changed.first() {
        let e = cd.changed.as_ref().expect("filtered");
        let title = if cands.len() == 1 { "It changed since the last good start".to_string() } else { format!("{} changed since the last good start", cd.m.name) };
        out.push(Evidence { check: Check::Changed, yes: true, title, text: format!("{}. The start before that worked.", change_words(e)) });
    } else if !cands.is_empty() {
        let more = if others == 0 { String::new() } else { format!(", but {} other {} did", others, if others == 1 { "mod" } else { "mods" }) };
        let who = list(&cands.iter().map(|cd| cd.m.name.clone()).collect::<Vec<_>>());
        out.push(Evidence { check: Check::Changed, yes: false, title: "Not changed since the last good start".into(), text: format!("{who} didn't change since the {what} last worked{more}.") });
    } else {
        let text = if others == 0 { "No mods changed since then.".to_string() } else { format!("{} {} changed since then.", others, if others == 1 { "mod" } else { "mods" }) };
        out.push(Evidence { check: Check::Changed, yes: others > 0, title: format!("The {what} last worked on {}", crate::time::day_month(changes.since.unwrap_or_default())), text });
    }
    // The loader's own guess.
    if let Some(id) = loader_named(report, log).filter(|_| !c.stuck) {
        let is_cand = cands.iter().any(|cd| {
            cd.m.mod_id.eq_ignore_ascii_case(&id) || kin.ids(&cd.m.file_name).iter().any(|i| i.eq_ignore_ascii_case(&id)) || cd.add_ons.iter().any(|a| a.mod_id.eq_ignore_ascii_case(&id))
        });
        let name = kin.jar_of(&id).map(|j| mref(&j, &id).name).unwrap_or_else(|| id.clone());
        if is_cand {
            out.push(Evidence { check: Check::LoaderGuess, yes: true, title: "The loader names it too".into(), text: format!("The {what}'s own error names {name} as well.") });
        } else if !cands.is_empty() {
            out.push(Evidence {
                check: Check::LoaderGuess,
                yes: false,
                title: "Not the loader's guess".into(),
                text: format!("The {what} blamed {name} because its code was running at the time. Hopper checked and set that aside."),
            });
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::crashcard::Partner;

    /// Jars by file: (ids, required ids).
    struct Jars(Vec<(&'static str, &'static str, Vec<&'static str>)>);

    impl Kin for Jars {
        fn ids(&self, file: &str) -> Vec<String> {
            self.0.iter().filter(|j| j.0 == file).map(|j| j.1.to_string()).collect()
        }
        fn requires(&self, file: &str) -> Vec<String> {
            self.0.iter().filter(|j| j.0 == file).flat_map(|j| j.2.iter().map(|s| s.to_string())).collect()
        }
        fn installed(&self) -> Vec<String> {
            self.0.iter().map(|j| j.0.to_string()).collect()
        }
    }

    fn s(file: &str, id: &str, c: Certainty) -> Suspect {
        Suspect { file_name: file.into(), mod_id: id.into(), certainty: c, ..Default::default() }
    }

    fn crash(suspects: Vec<Suspect>) -> Crash {
        Crash { kind: CrashKind::Mods, suspects, ..Default::default() }
    }

    fn files(p: &[Picked]) -> Vec<&str> {
        p.iter().map(|p| p.file_name.as_str()).collect()
    }

    #[test]
    fn mods_that_only_lack_one_thing_name_what_is_missing() {
        let lacks = |file: &str| Suspect {
            file_name: file.into(),
            certainty: Certainty::Certain,
            needs: vec![("papyrus".into(), "1.1.0 or above".into())],
            ..Default::default()
        };
        let mut c = Crash { kind: CrashKind::Mods, suspects: vec![lacks("wormhole.jar"), lacks("magnets.jar")], ..Default::default() };
        assert_eq!(missing_headline(&c).as_deref(), Some("papyrus isn't installed, and 2 mods need it."));
        assert_eq!(missing_mods(&c)[0].needed_by, ["wormhole.jar", "magnets.jar"]);
        c.suspects.push(Suspect { file_name: "other.jar".into(), certainty: Certainty::Certain, ..Default::default() });
        assert!(missing_headline(&c).is_none(), "something else is wrong too");
    }

    #[test]
    fn one_certain_mod_alone_is_sure() {
        let kin = Jars(vec![("a.jar", "a", vec![]), ("b.jar", "b", vec![])]);
        let mut knock = s("b.jar", "b", Certainty::Possible);
        knock.knock_on = true;
        let (v, p) = pick(&crash(vec![s("a.jar", "a", Certainty::Certain), knock]), &kin);
        assert_eq!((v, files(&p)), (Sureness::Sure, vec!["a.jar"]));
        // Possible mods nearby don't make it less sure.
        let (v, _) = pick(&crash(vec![s("a.jar", "a", Certainty::Certain), s("b.jar", "b", Certainty::Possible)]), &kin);
        assert_eq!(v, Sureness::Sure);
    }

    #[test]
    fn a_second_likely_mod_narrows_instead_of_sure() {
        // Cull Particles' change failed; Async Particles had rewritten the code.
        let kin = Jars(vec![("cull.jar", "cullparticles", vec![]), ("async.jar", "asyncparticles", vec![])]);
        let (v, p) = pick(&crash(vec![s("cull.jar", "cullparticles", Certainty::Certain), s("async.jar", "asyncparticles", Certainty::Likely)]), &kin);
        assert_eq!((v, files(&p)), (Sureness::Narrowed, vec!["cull.jar", "async.jar"]));
    }

    #[test]
    fn a_partner_narrows_unless_it_is_the_mods_own_base() {
        let kin = Jars(vec![
            ("poly.jar", "polymorph_plus", vec![]),
            ("heph.jar", "hephaestus", vec![]),
            ("heph_tools.jar", "hephaestus_tools", vec!["hephaestus"]),
            ("addons.jar", "soph_upgrade_addons", vec!["sophisticatedbackpacks"]),
            ("backpacks.jar", "sophisticatedbackpacks", vec![]),
        ]);
        let mut poly = s("poly.jar", "polymorph_plus", Certainty::Certain);
        poly.partner = Some(Partner { file_name: "heph.jar".into(), name: "Hephaestus".into(), version: "1.0.21".into() });
        let (v, p) = pick(&crash(vec![poly, s("heph.jar", "hephaestus", Certainty::Possible)]), &kin);
        assert_eq!((v, files(&p)), (Sureness::Narrowed, vec!["poly.jar", "heph.jar"]));
        assert_eq!(p[1].pair_of.as_deref(), Some("poly.jar"));
        assert_eq!(p[1].suspect, Some(1));
        // An add-on made for another version of the mod it extends: the
        // add-on, sure.
        let mut addons = s("addons.jar", "soph_upgrade_addons", Certainty::Certain);
        addons.partner = Some(Partner { file_name: "backpacks.jar".into(), name: "Sophisticated Backpacks".into(), version: "3.26".into() });
        let (v, p) = pick(&crash(vec![addons, s("backpacks.jar", "sophisticatedbackpacks", Certainty::Possible)]), &kin);
        assert_eq!((v, files(&p)), (Sureness::Sure, vec!["addons.jar"]));
    }

    #[test]
    fn add_ons_travel_with_their_mod() {
        let kin = Jars(vec![("heph.jar", "hephaestus", vec![]), ("heph_tools.jar", "hephaestus_tools", vec!["hephaestus"]), ("x.jar", "x", vec![])]);
        let (v, p) = pick(&crash(vec![s("heph.jar", "hephaestus", Certainty::Certain), s("heph_tools.jar", "hephaestus_tools", Certainty::Likely)]), &kin);
        assert_eq!((v, files(&p)), (Sureness::Sure, vec!["heph.jar"]));
        assert_eq!(p[0].add_on_suspects, vec![1]);
    }

    #[test]
    fn a_loader_refusal_pairs_both_mods() {
        let kin = Jars(vec![("vgg.jar", "villagerguardgunners", vec!["kotlinforforge"]), ("kff.jar", "kotlinforforge", vec![])]);
        let mut vgg = s("vgg.jar", "villagerguardgunners", Certainty::Certain);
        vgg.why = "Mod villagerguardgunners requires kotlinforforge 5.12.0\n\t\tCurrently, kotlinforforge is 5.13.0".into();
        assert_eq!(refusals(&vgg.why), [("kotlinforforge".to_string(), "5.12.0".to_string(), "5.13.0".to_string())]);
        let (v, p) = pick(&crash(vec![vgg]), &kin);
        assert_eq!((v, files(&p)), (Sureness::Narrowed, vec!["vgg.jar", "kff.jar"]));
        assert_eq!(p[1].suspect, None);
        // A missing mod isn't a refusal: install it.
        assert!(refusals("Mod a requires b 1.0\nCurrently, b is not installed").is_empty());
    }

    #[test]
    fn nothing_sure_enough_is_unsure() {
        let kin = Jars(vec![("a.jar", "a", vec![]), ("b.jar", "b", vec![]), ("c.jar", "c", vec![]), ("d.jar", "d", vec![])]);
        // One Likely mod alone is "most likely", never sure.
        assert_eq!(pick(&crash(vec![s("a.jar", "a", Certainty::Likely)]), &kin).0, Sureness::Narrowed);
        assert_eq!(pick(&crash(vec![s("a.jar", "a", Certainty::Possible)]), &kin).0, Sureness::Unsure);
        // Four at once: too many.
        let four = ["a", "b", "c", "d"].iter().map(|i| s(&format!("{i}.jar"), i, Certainty::Likely)).collect();
        assert_eq!(pick(&crash(four), &kin).0, Sureness::Unsure);
        // Not a mod's crash at all.
        let mut mem = crash(vec![s("a.jar", "a", Certainty::Certain)]);
        mem.kind = CrashKind::Memory;
        assert_eq!(pick(&mem, &kin).0, Sureness::Unsure);
    }

    #[test]
    fn a_stuck_start_names_what_its_dump_names() {
        let kin = Jars(vec![("a.jar", "a", vec![]), ("b.jar", "b", vec![])]);
        let stuck = |c: Certainty| Crash { stuck: true, suspects: vec![s("a.jar", "a", c), s("b.jar", "b", Certainty::Possible)], ..Default::default() };
        let (v, p) = pick(&stuck(Certainty::Likely), &kin);
        assert_eq!((v, files(&p)), (Sureness::Narrowed, vec!["a.jar"]));
        assert_eq!(pick(&stuck(Certainty::Possible), &kin).0, Sureness::Unsure);
        // Out of memory: no mod to turn off.
        assert_eq!(pick(&Crash { kind: CrashKind::Memory, ..stuck(Certainty::Likely) }, &kin).0, Sureness::Unsure);
    }

    #[test]
    fn stages_from_the_report_and_log() {
        let report = |d: &str| format!("---- Minecraft Crash Report ----\nDescription: {d}\n\njava.lang.X: y\n");
        assert_eq!(stage_of(&report("Initializing game"), "", false, CrashKind::Mods), Stage::Mods);
        let refusal = "Description: Mod loading failures have occurred\n-- Mod loading issue for: a --\n\tFailure message: Mod a requires b 1.0\n";
        assert_eq!(stage_of(refusal, "", false, CrashKind::Mods), Stage::Loader);
        let world = format!("{}-- Affected level --\n", report("Ticking entity"));
        assert_eq!(stage_of(&world, "", false, CrashKind::Mods), Stage::World);
        assert_eq!(stage_of(&report("Rendering screen"), "", false, CrashKind::Mods), Stage::Menu);
        assert_eq!(stage_of(&report("Exception in server tick loop"), "", true, CrashKind::Mods), Stage::World);
        assert_eq!(stage_of("", "[x] [main/INFO] [x/]: Preparing level \"world\"\n", true, CrashKind::Unknown), Stage::Menu);
        assert_eq!(stage_of("", "", false, CrashKind::Native), Stage::Java);
        assert_eq!(Stage::Mods.label(false), "Loading mods");
        assert_eq!(Stage::World.label(true), "Running");
    }

    #[test]
    fn the_excerpt_starts_at_the_first_error_about_the_mod() {
        let log = "[a] [main/INFO] [x/]: start\n\
                   [b] [worker/ERROR] [x/]: some other mod's harmless error\n\
                   [c] [worker/INFO] [x/]: loading\n\
                   [d] [worker/ERROR] [fml/]: Caught exception during event for modid hephaestus\n\
                   java.lang.RuntimeException: boom\n\
                   \tat a.B.c(B.java:1)\n\
                   \tat a.B.d(B.java:2)\n\
                   \tat a.B.e(B.java:3)\n\
                   Caused by: InjectionError: Redirector in polymorph.mixins.json from mod polymorph_plus failed\n\
                   [e] [worker/ERROR] [fml/]: later\n";
        let ex = excerpt(Some("logs/latest.log"), log, "crash-reports/x.txt", "", &[], &["polymorph_plus".into(), "hephaestus".into()]).unwrap();
        assert_eq!(ex.file, "logs/latest.log");
        let first = ex.lines.iter().find(|l| l.first_error).unwrap();
        assert_eq!(first.number, 4);
        assert!(first.names_mod, "the error line names Hephaestus");
        assert_eq!(ex.lines.first().unwrap().number, 3, "one line before");
        // Only Polymorph+: the error is the same, the line naming it further down.
        let ex = excerpt(Some("logs/latest.log"), log, "", "", &[], &["polymorph_plus".into()]).unwrap();
        assert_eq!(ex.lines.iter().find(|l| l.first_error).unwrap().number, 4);
        assert_eq!(ex.lines.iter().find(|l| l.names_mod).unwrap().number, 9);
        assert!(ex.lines.iter().any(|l| l.number == 10), "a line after the naming one");
        // Not in the log: the report's own error.
        let report = "---- Minecraft Crash Report ----\nTime: x\nDescription: Initializing game\n\njava.lang.IllegalStateException: boom\n\tat a.B(B.java:1)\n\nCaused by: x from mod zeta\n";
        let ex = excerpt(Some("logs/latest.log"), log, "crash-reports/x.txt", report, &[], &["zeta".into()]).unwrap();
        assert_eq!(ex.file, "crash-reports/x.txt");
        assert_eq!(ex.lines[0].number, 5);
        assert!(ex.lines[0].first_error);
        assert!(ex.lines.iter().any(|l| l.names_mod && l.number == 8));
        // Words, not parts of words.
        assert!(names("for modid create.", "create"));
        assert!(!names("Failed to create mod", "createaddition"));
        assert!(!names("hephaestus_tools", "hephaestus"));
    }
}


/// The 17 Dec 2026 TNP Limitless 8 crashes, end to end: from the report
/// and its start's log (cut down) to the card.
#[cfg(test)]
mod tnp {
    use super::*;
    use crate::crashengine::{HistoryFile, HistorySet};
    use std::io::Write;

    /// History for a test folder: a Kotlin for Forge update set aside in
    /// `backup/` (when that copy is there), at the time in `backup/when`.
    fn history(root: &Path) -> Vec<HistorySet> {
        // Jars removed after the crash (`backup/removed/<jar>`, its time in `<jar>.when`).
        let mut sets: Vec<HistorySet> = std::fs::read_dir(root.join("backup/removed"))
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|x| x == "jar"))
            .map(|p| {
                let name = p.file_name().unwrap().to_string_lossy().into_owned();
                let when = std::fs::read_to_string(p.with_extension("jar.when")).unwrap().trim().parse().unwrap();
                HistorySet { when, files: vec![HistoryFile { path: p, restore_to: format!("mods/{name}"), name, change: HistoryChange::Removed, ..Default::default() }] }
            })
            .collect();
        let kept = root.join("backup/kotlinforforge-5.12.0.jar");
        let Ok(when) = std::fs::read_to_string(root.join("backup/when")) else { return sets };
        sets.push(HistorySet {
            when: when.trim().parse().unwrap(),
            files: vec![HistoryFile {
                path: kept,
                name: "kotlinforforge-5.12.0.jar".into(),
                restore_to: "mods/kotlinforforge-5.12.0.jar".into(),
                now: Some("kotlinforforge-5.13.0.jar".into()),
                title: "Kotlin for Forge".into(),
                change: HistoryChange::Updated,
            }],
        });
        sets
    }
    fn no_dates(_: &Path) -> HashMap<String, i64> {
        HashMap::new()
    }
    fn no_switches(_: &Path, _: &str, _: &str, _: &[Suspect], _: bool) -> (Vec<crate::crashcard::Switch>, Vec<crate::crashcard::Switch>) {
        Default::default()
    }
    fn kept(p: &Path) -> bool {
        p.exists()
    }
    const ENV: Env<'static> = Env { facts: &crate::modjar::Plain, history: &history, added: &no_dates, switches: &no_switches, kept: &kept };

    /// A jar with its mod id, name, version, the mods it needs and classes.
    fn jar(p: &Path, id: &str, name: &str, ver: &str, needs: &[&str], classes: &[&str]) {
        let mut z = zip::ZipWriter::new(std::fs::File::create(p).unwrap());
        z.start_file::<_, ()>("META-INF/neoforge.mods.toml", Default::default()).unwrap();
        write!(z, "modLoader=\"javafml\"\n[[mods]]\nmodId=\"{id}\"\nversion=\"{ver}\"\ndisplayName=\"{name}\"\n").unwrap();
        for n in needs {
            write!(z, "[[dependencies.{id}]]\nmodId=\"{n}\"\ntype=\"required\"\nversionRange=\"[0,)\"\n").unwrap();
        }
        for c in classes {
            z.start_file::<_, ()>(format!("{}.class", c.replace('.', "/")), Default::default()).unwrap();
            z.write_all(b"\xca\xfe\xba\xbe").unwrap();
        }
        z.finish().unwrap();
    }

    fn set_mtime(p: &Path, t: i64) {
        std::fs::File::options().write(true).open(p).unwrap().set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(t as u64)).unwrap();
    }

    type Jar<'a> = (&'a str, &'a str, &'a str, &'a [&'a str], &'a [&'a str]);

    /// A folder with these jars, the report and the log (and debug.log),
    /// all written 100 s into the start; the crash read as the app reads it.
    fn read(tag: &str, jars: &[Jar], report: (&str, &str), log: &str, debug: &str) -> (PathBuf, Crash) {
        read_later(tag, jars, report, log, debug, &|_| {})
    }

    /// [`read`], after `later` changed the mods folder (a mod removed or
    /// turned off since the crash).
    fn read_later(tag: &str, jars: &[Jar], report: (&str, &str), log: &str, debug: &str, later: &dyn Fn(&Path)) -> (PathBuf, Crash) {
        let root = std::env::temp_dir().join(format!("hopper-verdict-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for d in ["crash-reports", "logs", "mods"] {
            std::fs::create_dir_all(root.join(d)).unwrap();
        }
        let dir = root.join("mods");
        for (file, id, name, needs, classes) in jars {
            jar(&dir.join(file), id, name, crate::modjar::version_of(file).as_str(), needs, classes);
        }
        let at = crate::runlog::first_time(log).unwrap_or(1_797_500_000) + 100;
        let rp = root.join("crash-reports").join(report.0);
        std::fs::write(&rp, report.1).unwrap();
        std::fs::write(root.join("logs/latest.log"), log).unwrap();
        let mut files = vec![rp.clone(), root.join("logs/latest.log")];
        if !debug.is_empty() {
            std::fs::write(root.join("logs/debug.log"), debug).unwrap();
            files.push(root.join("logs/debug.log"));
        }
        for f in &files {
            set_mtime(f, at);
        }
        later(&dir);
        let mods: Vec<String> = std::fs::read_dir(&dir).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        let c = crate::crashdetect::from_report_with(&ENV, &root, &rp, &mods, |f| crate::modjar::own_ids(&dir.join(f)).0).unwrap();
        (root, c)
    }

    fn names_of(v: &Verdict) -> Vec<String> {
        v.candidates().iter().map(|c| c.m.mod_id.clone()).collect()
    }

    fn check<'a>(card: &'a Card, which: Check) -> &'a Evidence {
        card.evidence.iter().find(|e| e.check == which).unwrap_or_else(|| panic!("{which:?}: {:?}", card.evidence))
    }

    const NO: &[&str] = &[];

    /// 19:16:35: the loader refused Villager Guard Gunners, which wants Kotlin
    /// for Forge 5.12.0, and 5.13.0 was installed. Either one can change:
    /// Narrowed, the pair. Kotlin for Forge changed since the last good start
    /// (History), so the card acts on it.
    #[test]
    fn a_refused_version_is_a_pair_acted_on_where_it_changed() {
        let jars: [Jar; 2] = [
            ("villagerguardgunners-1.21.1-neoforge-1.13-neoforge.jar", "villagerguardgunners", "Villager Guard Gunners", &["kotlinforforge"], NO),
            ("kotlinforforge-5.13.0.jar", "kotlinforforge", "Kotlin for Forge", NO, NO),
        ];
        let report = include_str!("crashdetect_fixtures/tnp-1217-fml-crash.txt");
        let (root, c) = read("fml", &jars, ("crash-2026-12-17_19.16.35-fml.txt", report), "", "");
        // Before Hopper saw a good start: the pair, nothing to act on first.
        let card = card_with(&ENV, &root, &c);
        assert_eq!(card.verdict.sureness(), Sureness::Narrowed, "{:?}", c.suspects);
        assert_eq!(names_of(&card.verdict), ["villagerguardgunners", "kotlinforforge"]);
        assert_eq!(card.stage, Stage::Loader);
        let ex = card.excerpt.as_ref().expect("the report's loading issue");
        assert_eq!(ex.file, "crash-reports/crash-2026-12-17_19.16.35-fml.txt");
        assert!(ex.lines.iter().any(|l| l.first_error && l.text.contains("Mod loading issue for: villagerguardgunners")), "{ex:?}");
        assert!(ex.lines.iter().any(|l| l.names_mod && l.text.contains("requires kotlinforforge 5.12.0")), "{ex:?}");
        assert_eq!(check(&card, Check::NamesOne).text, "Villager Guard Gunners needs Kotlin for Forge 5.12.0, and you have 5.13.0. Changing either one can fix it.");
        assert!(!check(&card, Check::Changed).yes, "no good start known");
        // A good start, then Kotlin for Forge was updated: it acts on that.
        let written = modified_secs(&c.source).unwrap();
        std::fs::create_dir_all(root.join("backup")).unwrap();
        std::fs::write(root.join("backup/kotlinforforge-5.12.0.jar"), b"old").unwrap();
        std::fs::write(root.join("backup/when"), (written - 600).to_string()).unwrap();
        std::fs::write(root.join(crate::crashdetect::GOOD_RUN_FILE), format!("{}\n{}", written - 86_400, written - 3600)).unwrap();
        let card = card_with(&ENV, &root, &c);
        let Verdict::Narrowed { act_on, candidates } = &card.verdict else { panic!("{:?}", card.verdict) };
        assert_eq!(act_on.as_deref(), Some("kotlinforforge-5.13.0.jar"));
        let kff = candidates[1].changed.as_ref().expect("its update");
        assert_eq!((kff.kind, kff.from.as_str(), kff.to.as_str()), (ChangeKind::Updated, "5.12.0", "5.13.0"));
        assert!(kff.backup.as_ref().is_some_and(|b| b.ends_with("kotlinforforge-5.12.0.jar")), "undo puts this back");
        assert_eq!(card.changes.since, Some(written - 3600), "the good start just before the crash");
        assert!(card.changes.entries.iter().all(|e| e.involved));
        let changed = check(&card, Check::Changed);
        assert!(changed.yes && changed.title.starts_with("Kotlin for Forge changed"), "{changed:?}");
        // A good start after the update: the update isn't what changed.
        std::fs::write(root.join(crate::crashdetect::GOOD_RUN_FILE), (written - 60).to_string()).unwrap();
        let card = card_with(&ENV, &root, &c);
        assert!(card.changes.entries.is_empty());
        assert!(matches!(card.verdict, Verdict::Narrowed { act_on: None, .. }));
        let _ = std::fs::remove_dir_all(&root);
    }

    /// 19:19:50: Cull Particles' change to the particle engine found nothing
    /// to attach to (Async Particles had rewritten it), and Soph Upgrade
    /// Addons' own change failed in the same start. Three mods, none sure.
    #[test]
    fn two_failed_changes_and_a_rewriter_narrow_to_three() {
        let jars: [Jar; 7] = [
            ("cullparticles-1.21.1-3.1.jar", "cullparticles", "CullParticles", NO, NO),
            ("SophUpgradeAddons-1.21.1-0.9.2.1.jar", "soph_upgrade_addons", "Soph Upgrade Addons", &["sophisticatedbackpacks"], NO),
            ("sophisticatedbackpacks-1.21.1-3.26.27.2292.jar", "sophisticatedbackpacks", "Sophisticated Backpacks", NO, NO),
            ("AsyncParticles-21.1.4.14-1.21.1.jar", "asyncparticles", "AsyncParticles", NO, NO),
            ("SubtleEffects-neoforge-1.21.1-1.15.3.jar", "subtle_effects", "Subtle Effects", NO, NO),
            ("findme-3.3.5-neoforge.jar", "findme", "FindMe", NO, NO),
            ("libjf-unsafe-v0-3.17.4+forge.jar", "libjf_unsafe_v0", "LibJF Unsafe", NO, NO),
        ];
        let (root, c) = read(
            "cull",
            &jars,
            ("crash-2026-12-17_19.19.50-client.txt", include_str!("crashdetect_fixtures/tnp-1217-cull-crash.txt")),
            include_str!("crashdetect_fixtures/tnp-1217-cull-latest.log"),
            "",
        );
        let card = card_with(&ENV, &root, &c);
        assert_eq!(card.verdict.sureness(), Sureness::Narrowed, "{:?}", c.suspects);
        assert_eq!(names_of(&card.verdict), ["cullparticles", "soph_upgrade_addons", "asyncparticles"]);
        assert_eq!(card.stage, Stage::Mods);
        let ex = card.excerpt.as_ref().unwrap();
        assert_eq!(ex.file, "logs/latest.log");
        assert!(ex.lines.iter().any(|l| l.first_error && l.text.contains("ModID: subtle_effects")), "{ex:?}");
        assert!(ex.lines.iter().any(|l| l.names_mod && l.text.to_lowercase().contains("cullparticles")), "{ex:?}");
        let guess = check(&card, Check::LoaderGuess);
        assert!(!guess.yes && guess.text.contains("Subtle Effects"), "{guess:?}");
        assert!(card.knock_ons.nearby.iter().any(|m| m.mod_id == "subtle_effects"), "{:?}", card.knock_ons);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// 19:21:42: Re:Animal's change instead of Cull Particles', the rest the same.
    #[test]
    fn a_failed_change_with_its_rewriter_is_narrowed() {
        let jars: [Jar; 6] = [
            ("reanimal-neoforge-0.7.2-1.21.1.jar", "reanimal", "Re:Animal", NO, NO),
            ("SophUpgradeAddons-1.21.1-0.9.2.1.jar", "soph_upgrade_addons", "Soph Upgrade Addons", &["sophisticatedbackpacks"], NO),
            ("SubtleEffects-neoforge-1.21.1-1.15.3.jar", "subtle_effects", "Subtle Effects", NO, NO),
            ("sophisticatedbackpacks-1.21.1-3.26.27.2292.jar", "sophisticatedbackpacks", "Sophisticated Backpacks", NO, NO),
            ("findme-3.3.5-neoforge.jar", "findme", "FindMe", NO, NO),
            ("AsyncParticles-21.1.4.14-1.21.1.jar", "asyncparticles", "AsyncParticles", NO, NO),
        ];
        let (root, c) = read(
            "rewrite",
            &jars,
            ("crash-2026-12-17_19.21.42-client.txt", include_str!("crashdetect_fixtures/tnp-injection-rewrite-crash.txt")),
            include_str!("crashdetect_fixtures/tnp-injection-rewrite-latest.log"),
            "",
        );
        let card = card_with(&ENV, &root, &c);
        assert_eq!(card.verdict.sureness(), Sureness::Narrowed, "{:?}", c.suspects);
        let got = names_of(&card.verdict);
        assert_eq!(got[0], "reanimal");
        assert!(got.contains(&"asyncparticles".to_string()), "{got:?}");
        assert!(!got.iter().any(|g| ["subtle_effects", "findme", "sophisticatedbackpacks"].contains(&g.as_str())), "only loading: {got:?}");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// 19:25:57: Soph Upgrade Addons alone; its change to Sophisticated
    /// Backpacks (the mod it extends) found nothing to attach to. Its own
    /// base mod is family, not a second suspect: sure.
    #[test]
    fn an_add_on_made_for_another_version_of_its_base_is_sure() {
        let jars: [Jar; 4] = [
            ("SophUpgradeAddons-1.21.1-0.9.2.1.jar", "soph_upgrade_addons", "Soph Upgrade Addons", &["sophisticatedbackpacks"], NO),
            ("sophisticatedbackpacks-1.21.1-3.26.27.2292.jar", "sophisticatedbackpacks", "Sophisticated Backpacks", NO, &["net.p3pp3rf1y.sophisticatedbackpacks.client.KeybindHandler"]),
            ("AsyncParticles-21.1.4.14-1.21.1.jar", "asyncparticles", "AsyncParticles", NO, NO),
            ("screenshot_viewer-1.3.4-neoforge-mc1.21.1.jar", "screenshot_viewer", "Screenshot Viewer", NO, NO),
        ];
        let (root, c) = read(
            "soph",
            &jars,
            ("crash-2026-12-17_19.25.57-client.txt", include_str!("crashdetect_fixtures/tnp-1217-soph-crash.txt")),
            include_str!("crashdetect_fixtures/tnp-injection-other-class-latest.log"),
            include_str!("crashdetect_fixtures/tnp-injection-other-class-debug.log"),
        );
        let card = card_with(&ENV, &root, &c);
        let Verdict::Sure { suspect } = &card.verdict else { panic!("{:?} from {:?}", card.verdict, c.suspects) };
        assert_eq!(suspect.m.mod_id, "soph_upgrade_addons");
        assert!(check(&card, Check::NamesOne).yes);
        assert!(check(&card, Check::FirstToFail).yes);
        let guess = check(&card, Check::LoaderGuess);
        assert!(!guess.yes && guess.text.contains("Sophisticated Backpacks"), "{guess:?}");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// The Polymorph+ / Hephaestus jars, with Hephaestus' two add-ons.
    const POLYMORPH: [Jar<'static>; 10] = [
        ("polymorph_plus-neoforge-1.6.0-1.21.1.jar", "polymorph_plus", "Polymorph+", NO, NO),
        ("hephaestus-neoforge-1.21.1-1.0.21.jar", "hephaestus", "Hephaestus Forge", NO, &["com.titammods.block.TableBlockEntity"]),
        ("hephaestus_tools-neoforge-1.21.1-1.0.14.jar", "hephaestus_tools", "Hephaestus Tools", &["hephaestus"], NO),
        ("hephaestus_sg-neoforge-1.21.1-1.0.1.jar", "hephaestus_sg", "Hephaestus: Silent Gear", &["hephaestus"], NO),
        ("create-1.21.1-6.0.10.jar", "create", "Create", NO, NO),
        ("cc-tweaked-1.21.1-forge-1.120.2.jar", "computercraft", "CC: Tweaked", NO, NO),
        ("snowyspirit-1.21.1-3.2.2-neoforge.jar", "snowyspirit", "Snowy Spirit", NO, NO),
        ("rechiseledcreate-1.1.1-neoforge-mc1.21.jar", "rechiseledcreate", "Rechiseled: Create", NO, NO),
        ("wormhole-1.1.18-neoforge-mc1.21.jar", "wormhole", "Wormhole (Portals)", NO, NO),
        ("oritech-neoforge-1.21.1-1.2.14.jar", "oritech", "Oritech", NO, NO),
    ];

    fn assert_polymorph_pair(card: &Card) {
        let Verdict::Narrowed { candidates, .. } = &card.verdict else { panic!("{:?}", card.verdict) };
        assert_eq!(names_of(&card.verdict), ["polymorph_plus", "hephaestus"]);
        assert_eq!(candidates[1].pair_of.as_deref(), Some("polymorph_plus-neoforge-1.6.0-1.21.1.jar"));
        let mut add_ons: Vec<&str> = candidates[1].add_ons.iter().map(|a| a.mod_id.as_str()).collect();
        add_ons.sort();
        assert_eq!(add_ons, ["hephaestus_sg", "hephaestus_tools"], "they go with Hephaestus");
        assert_eq!(card.stage, Stage::Mods);
        assert!(card.knock_ons.failed.len() >= 4, "{:?}", card.knock_ons);
        assert_eq!(card.knock_ons.because_of.as_ref().map(|m| m.mod_id.as_str()), Some("polymorph_plus"));
        assert!(!card.knock_ons.failed.iter().any(|m| m.mod_id.starts_with("hephaestus")));
    }

    /// 19:28:56 (19:31:33 is the same error in the same step): Polymorph+'s
    /// change to Hephaestus found nothing to attach to, and a dozen mods
    /// failed after it. Polymorph+ was made for another Hephaestus: the pair.
    #[test]
    fn a_mixin_made_for_another_version_of_another_mod_is_a_pair() {
        let (root, c) = read(
            "cascade",
            &POLYMORPH,
            ("crash-2026-12-17_19.28.56-client.txt", include_str!("crashdetect_fixtures/tnp-registry-cascade-crash.txt")),
            include_str!("crashdetect_fixtures/tnp-registry-cascade-latest.log"),
            include_str!("crashdetect_fixtures/tnp-polymorph-hephaestus-debug.log"),
        );
        let card = card_with(&ENV, &root, &c);
        assert_polymorph_pair(&card);
        let ex = card.excerpt.as_ref().unwrap();
        let first = ex.lines.iter().find(|l| l.first_error).unwrap();
        assert_eq!(first.number, 2, "{ex:?}");
        assert!(ex.lines.iter().any(|l| l.names_mod && l.text.contains("polymorph")), "the lead's own line: {ex:?}");
        assert!(check(&card, Check::NamesOne).text.contains("was made for another version of it"));
        let _ = std::fs::remove_dir_all(&root);
    }

    /// 19:34:29: the report's own error is Architectury's ("Mod 'architectury'
    /// is not available!"), a knock-on of the same failed change.
    #[test]
    fn a_knock_on_report_error_still_reads_the_pair() {
        let mut jars = POLYMORPH.to_vec();
        jars.push(("architectury-13.0.12-neoforge.jar", "architectury", "Architectury", NO, NO));
        let (root, c) = read(
            "architectury",
            &jars,
            ("crash-2026-12-17_19.34.29-client.txt", include_str!("crashdetect_fixtures/tnp-1217-architectury-crash.txt")),
            include_str!("crashdetect_fixtures/tnp-registry-cascade-latest.log"),
            include_str!("crashdetect_fixtures/tnp-polymorph-hephaestus-debug.log"),
        );
        let card = card_with(&ENV, &root, &c);
        assert_polymorph_pair(&card);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A jar with nothing of its own but a nested jar that is mod `id`, as
    /// Kotlin for Forge's `-all` jar is.
    fn container(p: &Path, id: &str, name: &str, ver: &str) {
        let inner = p.with_extension("inner");
        jar(&inner, id, name, ver, NO, NO);
        let bytes = std::fs::read(&inner).unwrap();
        std::fs::remove_file(&inner).unwrap();
        let mut z = zip::ZipWriter::new(std::fs::File::create(p).unwrap());
        z.start_file::<_, ()>(format!("META-INF/jarjar/{id}-{ver}.jar"), Default::default()).unwrap();
        z.write_all(&bytes).unwrap();
        z.finish().unwrap();
    }

    fn gone(dir: &Path, files: &[&str]) {
        for f in files {
            std::fs::remove_file(dir.join(f)).unwrap();
        }
    }

    fn turn_off(dir: &Path, files: &[&str]) {
        for f in files {
            std::fs::rename(dir.join(f), dir.join(format!("{f}.disabled"))).unwrap();
        }
    }

    /// 19:16:35, read after Kotlin for Forge went back to 5.12.0 (its `-all`
    /// jar, whose mod id is only in a nested jar): still the pair.
    #[test]
    fn a_refused_version_stays_a_pair_after_the_other_mod_is_rolled_back() {
        let jars: [Jar; 2] = [
            ("villagerguardgunners-1.21.1-neoforge-1.13-neoforge.jar", "villagerguardgunners", "Villager Guard Gunners", &["kotlinforforge"], NO),
            ("kotlinforforge-5.13.0-all.jar", "kotlinforforge", "Kotlin for Forge", NO, NO),
        ];
        let report = include_str!("crashdetect_fixtures/tnp-1217-fml-crash.txt");
        let (root, c) = read_later("fml-back", &jars, ("crash-2026-12-17_19.16.35-fml.txt", report), "", "", &|dir| {
            gone(dir, &["kotlinforforge-5.13.0-all.jar"]);
            container(&dir.join("kotlinforforge-5.12.0-all.jar"), "kotlinforforge", "Kotlin for Forge", "5.12.0");
        });
        let card = card_with(&ENV, &root, &c);
        assert_eq!(card.verdict.sureness(), Sureness::Narrowed, "{:?}", card.verdict);
        assert_eq!(card.verdict.candidates()[1].m.file_name, "kotlinforforge-5.12.0-all.jar");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// 19:34:29, read after the three Hephaestus jars were deleted, with
    /// debug.log from a later start (or none): Polymorph+'s change to it
    /// still names it, so still the pair, Hephaestus shown as removed.
    #[test]
    fn a_pair_stays_a_pair_after_its_other_mod_is_deleted() {
        let mut jars = POLYMORPH.to_vec();
        jars.push(("architectury-13.0.12-neoforge.jar", "architectury", "Architectury", NO, NO));
        let heph = ["hephaestus-neoforge-1.21.1-1.0.21.jar", "hephaestus_tools-neoforge-1.21.1-1.0.14.jar", "hephaestus_sg-neoforge-1.21.1-1.0.1.jar"];
        for debug in [include_str!("crashdetect_fixtures/tnp-polymorph-hephaestus-debug.log"), ""] {
            let (root, c) = read_later(
                "architectury-gone",
                &jars,
                ("crash-2026-12-17_19.34.29-client.txt", include_str!("crashdetect_fixtures/tnp-1217-architectury-crash.txt")),
                include_str!("crashdetect_fixtures/tnp-registry-cascade-latest.log"),
                debug,
                &|dir| gone(dir, &heph),
            );
            let card = card_with(&ENV, &root, &c);
            let Verdict::Narrowed { candidates, .. } = &card.verdict else { panic!("debug {}: {:?} from {:?}", debug.len(), card.verdict, c.suspects) };
            assert_eq!(names_of(&card.verdict), ["polymorph_plus", "hephaestus"]);
            assert_eq!((candidates[1].m.now, candidates[1].m.name.as_str()), (ModNow::Gone, "Hephaestus Forge"));
            assert_eq!(candidates[0].m.now, ModNow::On);
            let _ = std::fs::remove_dir_all(&root);
        }
    }

    /// The same with Hephaestus turned off since: the pair, Hephaestus off.
    #[test]
    fn a_pair_stays_a_pair_after_its_other_mod_is_turned_off() {
        let mut jars = POLYMORPH.to_vec();
        jars.push(("architectury-13.0.12-neoforge.jar", "architectury", "Architectury", NO, NO));
        let (root, c) = read_later(
            "architectury-off",
            &jars,
            ("crash-2026-12-17_19.34.29-client.txt", include_str!("crashdetect_fixtures/tnp-1217-architectury-crash.txt")),
            include_str!("crashdetect_fixtures/tnp-registry-cascade-latest.log"),
            include_str!("crashdetect_fixtures/tnp-polymorph-hephaestus-debug.log"),
            &|dir| turn_off(dir, &["hephaestus-neoforge-1.21.1-1.0.21.jar"]),
        );
        let card = card_with(&ENV, &root, &c);
        let Verdict::Narrowed { candidates, .. } = &card.verdict else { panic!("{:?} from {:?}", card.verdict, c.suspects) };
        assert_eq!(names_of(&card.verdict), ["polymorph_plus", "hephaestus"]);
        assert_eq!(candidates[1].m.now, ModNow::Off);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// 19:25:57, read after Soph Upgrade Addons was deleted: still sure of
    /// it (the report names it), shown as removed.
    #[test]
    fn a_sure_mod_deleted_since_is_still_named() {
        let jars: [Jar; 4] = [
            ("SophUpgradeAddons-1.21.1-0.9.2.1.jar", "soph_upgrade_addons", "Soph Upgrade Addons", &["sophisticatedbackpacks"], NO),
            ("sophisticatedbackpacks-1.21.1-3.26.27.2292.jar", "sophisticatedbackpacks", "Sophisticated Backpacks", NO, &["net.p3pp3rf1y.sophisticatedbackpacks.client.KeybindHandler"]),
            ("AsyncParticles-21.1.4.14-1.21.1.jar", "asyncparticles", "AsyncParticles", NO, NO),
            ("screenshot_viewer-1.3.4-neoforge-mc1.21.1.jar", "screenshot_viewer", "Screenshot Viewer", NO, NO),
        ];
        let (root, c) = read_later(
            "soph-gone",
            &jars,
            ("crash-2026-12-17_19.25.57-client.txt", include_str!("crashdetect_fixtures/tnp-1217-soph-crash.txt")),
            include_str!("crashdetect_fixtures/tnp-injection-other-class-latest.log"),
            include_str!("crashdetect_fixtures/tnp-injection-other-class-debug.log"),
            &|dir| {
                // Removed through Hopper, a day later: History keeps it.
                let soph = "SophUpgradeAddons-1.21.1-0.9.2.1.jar";
                let kept = dir.parent().unwrap().join("backup/removed");
                std::fs::create_dir_all(&kept).unwrap();
                std::fs::rename(dir.join(soph), kept.join(soph)).unwrap();
                let at = modified_secs(&dir.join("sophisticatedbackpacks-1.21.1-3.26.27.2292.jar")).unwrap() + 86_400;
                std::fs::write(kept.join(format!("{soph}.when")), at.to_string()).unwrap();
            },
        );
        let card = card_with(&ENV, &root, &c);
        let Verdict::Sure { suspect } = &card.verdict else { panic!("{:?} from {:?}", card.verdict, c.suspects) };
        assert_eq!((suspect.m.mod_id.as_str(), suspect.m.name.as_str(), suspect.m.now), ("soph_upgrade_addons", "Soph Upgrade Addons", ModNow::Gone));
        assert!(suspect.m.gone_since.is_some(), "History says when");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// The card's own fix for a client-only mod is removing it: the card
    /// still names it then, as the list row does. No mod list in the report,
    /// only its class.
    #[test]
    fn a_removed_client_only_mod_is_still_named() {
        let root = std::env::temp_dir().join(format!("hopper-verdict-clientgone-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for d in ["crash-reports", "logs", "mods", "backup/removed"] {
            std::fs::create_dir_all(root.join(d)).unwrap();
        }
        let report = "---- Minecraft Crash Report ----\nDescription: Exception in server tick loop\n\n\
java.lang.RuntimeException: Attempted to load class com/example/fancyhud/client/HudScreen for invalid dist DEDICATED_SERVER\n\
\tat MC-BOOTSTRAP/net.neoforged.fml.loading.RuntimeDistCleaner.processClassWithFlags(RuntimeDistCleaner.java:57) ~[loader-4.0.45.jar%23107!/:4.0] {}\n\
\tat java.base/java.lang.Thread.run(Thread.java:1583) [?:?] {}\n";
        std::fs::write(root.join("crash-reports/crash-2026-10-31_12.00.03-server.txt"), report).unwrap();
        std::fs::write(root.join("logs/latest.log"), "[12:00:03] [Server thread/ERROR] [minecraft/MinecraftServer]: This crash report has been saved to: crash-reports/crash-2026-10-31_12.00.03-server.txt\n").unwrap();
        let file = "FancyHud-2.1.jar";
        jar(&root.join("mods").join(file), "fancyhud", "Fancy HUD", "2.1", &[], &["com.example.fancyhud.client.HudScreen"]);
        let before = crate::crashdetect::server_with(&ENV, &root).unwrap();
        assert!(before.suspects[0].client_only);
        let at = modified_secs(&before.source).unwrap() + 60;
        std::fs::rename(root.join("mods").join(file), root.join("backup/removed").join(file)).unwrap();
        std::fs::write(root.join("backup/removed").join(format!("{file}.when")), at.to_string()).unwrap();
        let c = crate::crashdetect::server_with(&ENV, &root).unwrap();
        assert!(c.suspects.first().is_some_and(|s| s.client_only && s.file_name == file), "{:?}", c.suspects);
        let card = card_with(&ENV, &root, &c);
        let Verdict::Sure { suspect } = &card.verdict else { panic!("{:?}", card.verdict) };
        assert_eq!((suspect.m.name.as_str(), suspect.m.now, suspect.m.gone_since), ("Fancy HUD", ModNow::Gone, Some(at)));
        let _ = std::fs::remove_dir_all(&root);
    }

    /// 19:21:42, read after one of its two mods was turned off: still the
    /// two, never sure of the other one.
    #[test]
    fn turning_off_one_of_two_never_makes_the_other_sure() {
        let jars: [Jar; 6] = [
            ("reanimal-neoforge-0.7.2-1.21.1.jar", "reanimal", "Re:Animal", NO, NO),
            ("SophUpgradeAddons-1.21.1-0.9.2.1.jar", "soph_upgrade_addons", "Soph Upgrade Addons", &["sophisticatedbackpacks"], NO),
            ("SubtleEffects-neoforge-1.21.1-1.15.3.jar", "subtle_effects", "Subtle Effects", NO, NO),
            ("sophisticatedbackpacks-1.21.1-3.26.27.2292.jar", "sophisticatedbackpacks", "Sophisticated Backpacks", NO, NO),
            ("findme-3.3.5-neoforge.jar", "findme", "FindMe", NO, NO),
            ("AsyncParticles-21.1.4.14-1.21.1.jar", "asyncparticles", "AsyncParticles", NO, NO),
        ];
        for off in ["AsyncParticles-21.1.4.14-1.21.1.jar", "reanimal-neoforge-0.7.2-1.21.1.jar"] {
            let (root, c) = read_later(
                "rewrite-off",
                &jars,
                ("crash-2026-12-17_19.21.42-client.txt", include_str!("crashdetect_fixtures/tnp-injection-rewrite-crash.txt")),
                include_str!("crashdetect_fixtures/tnp-injection-rewrite-latest.log"),
                "",
                &|dir| turn_off(dir, &[off]),
            );
            let card = card_with(&ENV, &root, &c);
            assert_eq!(card.verdict.sureness(), Sureness::Narrowed, "{off} off: {:?} from {:?}", card.verdict, c.suspects);
            let got = names_of(&card.verdict);
            assert!(got.contains(&"reanimal".to_string()) && got.contains(&"asyncparticles".to_string()), "{off} off: {got:?}");
            let now: Vec<ModNow> = card.verdict.candidates().iter().filter(|cd| cd.m.file_name.starts_with(&off[..5])).map(|cd| cd.m.now).collect();
            assert_eq!(now, [ModNow::Off], "{off}");
            let _ = std::fs::remove_dir_all(&root);
        }
    }

    /// Polymorph+ carries `polymorph` inside: the mods that need polymorph
    /// go with it, and those that need them; a mod whose need another jar
    /// still meets stays.
    #[test]
    fn mods_that_need_a_mod_go_with_it_through_ids_it_carries() {
        let dir = std::env::temp_dir().join(format!("hopper-verdict-needed-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // polymorph_plus.jar: its own id, and polymorph in a nested jar.
        let inner = dir.join("inner.tmp");
        jar(&inner, "polymorph", "Polymorph", "1.0", NO, NO);
        let bytes = std::fs::read(&inner).unwrap();
        std::fs::remove_file(&inner).unwrap();
        let mut z = zip::ZipWriter::new(std::fs::File::create(dir.join("polymorph_plus.jar")).unwrap());
        z.start_file::<_, ()>("META-INF/neoforge.mods.toml", Default::default()).unwrap();
        write!(z, "modLoader=\"javafml\"\n[[mods]]\nmodId=\"polymorph_plus\"\nversion=\"1.6.0\"\ndisplayName=\"Polymorph+\"\n").unwrap();
        z.start_file::<_, ()>("META-INF/jarjar/polymorph.jar", Default::default()).unwrap();
        z.write_all(&bytes).unwrap();
        z.finish().unwrap();
        jar(&dir.join("ars_polymorphia.jar"), "ars_polymorphia", "Ars Polymorphia", "1.0", &["polymorph"], NO);
        jar(&dir.join("polymorphic_occultism.jar"), "polymorphic_occultism", "Polymorphic Occultism", "1.0", &["polymorph"], NO);
        jar(&dir.join("on_top.jar"), "on_top", "On Top", "1.0", &["ars_polymorphia"], NO);
        jar(&dir.join("lib.jar"), "lib", "Lib", "1.0", NO, NO);
        jar(&dir.join("lib_too.jar"), "lib_two", "Lib Two", "1.0", NO, NO);
        jar(&dir.join("needs_lib.jar"), "needs_lib", "Needs Lib", "1.0", &["lib"], NO);
        let mut on: Vec<String> = std::fs::read_dir(&dir).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        on.sort();
        let facts = &crate::modjar::Plain;
        let mut got = needed_by(facts, &dir, &on, &["polymorph_plus.jar".into()]);
        got.sort();
        assert_eq!(got, ["ars_polymorphia.jar", "on_top.jar", "polymorphic_occultism.jar"]);
        assert!(needed_by(facts, &dir, &on, &["lib_too.jar".into()]).is_empty(), "nothing needs it");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_card_serializes_for_hopper_server() {
        let v = Verdict::Narrowed { candidates: Vec::new(), act_on: None };
        let j = serde_json::to_value(&v).unwrap();
        assert_eq!(j["case"], "narrowed");
        assert_eq!(serde_json::to_value(Stage::Menu).unwrap(), "menu");
        let back: Verdict = serde_json::from_value(j).unwrap();
        assert_eq!(back, v);
    }

    /// A mod read a private field of the game's while a mod added today was
    /// saving every structure: the added one is offered, but the thrower
    /// still leads and is the one whose error "came first".
    #[test]
    fn a_new_caller_does_not_lead_over_a_private_field_read() {
        let jars: [Jar; 3] = [
            ("mostructures-1.6.0.jar", "mostructures", "Mo' Structures", NO, NO),
            ("meridian-1.0.5.jar", "meridian", "Meridian", NO, NO),
            ("fastevents-neoforge-26.12.5.jar", "fastevents", "Fast Events", NO, NO),
        ];
        let report = include_str!("crashdetect_fixtures/private-access-report.txt");
        let (root, c) = read("private", &jars, ("crash-2026-12-30_09.01.06-server.txt", report), include_str!("crashdetect_fixtures/private-access-latest.log"), "");
        let written = modified_secs(&c.source).unwrap();
        std::fs::write(root.join(crate::crashdetect::GOOD_RUN_FILE), (written - 3600).to_string()).unwrap();
        let added_at = written - 600;
        let env = Env {
            added: &|_| [("meridian-1.0.5.jar".into(), added_at), ("fastevents-neoforge-26.12.5.jar".into(), added_at)].into_iter().collect(),
            ..ENV
        };
        let card = card_with(&env, &root, &c);
        let Verdict::Narrowed { candidates, act_on } = &card.verdict else { panic!("{:?}", card.verdict) };
        assert_eq!(names_of(&card.verdict), ["mostructures", "meridian"], "{candidates:?}");
        assert_eq!(act_on.as_deref(), Some("meridian-1.0.5.jar"));
        let _ = std::fs::remove_dir_all(&root);
    }

    /// When an unchanged mixin (FerriteCore) is the top frame of a Narrowed
    /// crash, a caller mod in the same trace that *did* change since the last
    /// good start (OBE) is promoted into the verdict's candidates with `act_on`
    /// instead of being buried under "Were only running nearby".
    #[test]
    fn changed_caller_under_unchanged_mixin_is_promoted() {
        let jars: [Jar; 2] = [
            ("ferritecore-7.0.3-neoforge.jar", "ferritecore", "FerriteCore", NO, NO),
            ("obe-1.21.1-neoforge-1.3.3.jar", "obe", "Optimized Block Entities", NO, NO),
        ];
        let report = "\
---- Minecraft Crash Report ----
Time: 2026-12-21 20:45:14
Description: Encountered exception while building chunk meshes

java.lang.NullPointerException: Cannot invoke \"java.util.Collection.isEmpty()\" because \"coll\" is null
\tat java.base/java.util.List.copyOf(List.java:1191) ~[?:?] {}
\tat TRANSFORMER/ferritecore@7.0.3/malte0811.ferritecore.impl.ModelSidesImpl.minimizeCulled(ModelSidesImpl.java:37) ~[ferritecore-7.0.3-neoforge.jar%231041!/:?] {re:mixin,re:classloading}
\tat TRANSFORMER/minecraft@1.21.1/net.minecraft.client.resources.model.SimpleBakedModel.handler$gfe000$ferritecore$minimizeFaceLists(SimpleBakedModel.java:1034) ~[client.jar!/:?] {}
\tat TRANSFORMER/minecraft@1.21.1/net.minecraft.client.resources.model.SimpleBakedModel.<init>(SimpleBakedModel.java:70) ~[client.jar!/:?] {}
\tat TRANSFORMER/obe@1.3.3/fr.madu59.obe.client.model.BlockEntityStateModel.generateModel(BlockEntityStateModel.java:101) ~[obe-1.21.1-neoforge-1.3.3.jar%231247!/:?] {re:classloading,re:mixin}
";
        let (root, c) = read("obe-mixin", &jars, ("crash-2026-12-21_20.45.14-client.txt", report), "", "");
        let written = modified_secs(&root.join("crash-reports/crash-2026-12-21_20.45.14-client.txt")).unwrap();
        // Last good start was 1 hour before the crash; OBE was added/updated 10 minutes before.
        std::fs::write(root.join(crate::crashdetect::GOOD_RUN_FILE), (written - 3600).to_string()).unwrap();
        let added_at = written - 600;
        let obe_env = Env {
            added: &|_| [("obe-1.21.1-neoforge-1.3.3.jar".into(), added_at)].into_iter().collect(),
            ..ENV
        };

        let card = card_with(&obe_env, &root, &c);
        match &card.verdict {
            Verdict::Narrowed { candidates, act_on } => {
                assert_eq!(act_on.as_deref(), Some("obe-1.21.1-neoforge-1.3.3.jar"), "suspects={:?} changes={:?} cands={:?}", c.suspects, card.changes, candidates);
                assert_eq!(candidates[0].m.file_name, "obe-1.21.1-neoforge-1.3.3.jar");
                assert!(candidates[0].changed.is_some());
            }
            other => panic!("expected Narrowed with OBE promoted, got {other:?}"),
        }
        assert!(card.knock_ons.nearby.is_empty(), "OBE must not be in nearby: {:?}", card.knock_ons.nearby);
        let _ = std::fs::remove_dir_all(&root);
    }
}

#[cfg(test)]
mod notice_tests {
    use super::*;

    /// A notice names a mod only when the card is sure of it.
    #[test]
    fn a_notice_names_a_mod_only_when_sure() {
        let card = |verdict: serde_json::Value| -> Card {
            serde_json::from_value(serde_json::json!({
                "verdict": verdict, "stage": "mods", "server": true, "changes": { "since": null, "entries": [] },
                "excerpt": null, "evidence": [], "knock_ons": { "because_of": null, "failed": [], "nearby": [] },
                "report": "r.txt", "log_file": null
            }))
            .unwrap()
        };
        let mod_a = serde_json::json!({ "file_name": "a.jar", "mod_id": "a", "name": "A", "version": "1", "certainty": null, "why": "", "pair_of": null, "add_ons": [], "changed": null, "needed_by": [] });
        let name = |_: &str| "A".to_string();
        let c = Crash { server: true, ..Default::default() };
        let likely = crash_notice(&card(serde_json::json!({ "case": "narrowed", "candidates": [mod_a], "act_on": null })), &c, &name);
        assert_eq!((likely.line.as_str(), likely.file, likely.rollback), ("Most likely A, but Hopper isn't sure.", None, None));
        let sure = crash_notice(&card(serde_json::json!({ "case": "sure", "suspect": mod_a })), &c, &name);
        assert_eq!((sure.line.as_str(), sure.file.as_deref()), ("A stopped the server.", Some("a.jar")));
    }
}
