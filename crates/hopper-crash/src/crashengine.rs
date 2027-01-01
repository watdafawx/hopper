//! Weighs the evidence for each mod a crash points at, the way a person
//! reads a crash: what the loader and the older rules in
//! [`crate::crashdetect`] found are hints with a weight, and general rules
//! add or take weight from the facts in the report and the log. No rule
//! names a mod or a message of one mod. See `design/crash-detection.md`.
//!
//! Every rule leaves a [`Fact`] on the mod it weighs, in plain words: the
//! card's "Why" list. The certainty comes from the total and the gap to
//! the runner-up, not from one rule.

use crate::crashdetect::{Certainty, Fact, Suspect};
use crate::pattern::{re, Regex};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

/// What an older rule's certainty is worth.
const CERTAIN: i32 = 100;
const LIKELY: i32 = 40;
const POSSIBLE: i32 = 10;

/// Rule names (also the facts' `rule`).
pub const HINT: &str = "hint";
pub const IN_MESSAGE: &str = "in_message";
pub const PATH_IN_MESSAGE: &str = "path_in_message";
pub const TOO_EARLY: &str = "too_early";
pub const WINDOW: &str = "window";
pub const WRAPPER: &str = "wrapper";
pub const ENVIRONMENT: &str = "environment";
pub const CHANGED: &str = "changed";
pub const FRAME: &str = "frame";
pub const ELSEWHERE: &str = "elsewhere";
pub const REFERENCES: &str = "references";
pub const MISMATCH: &str = "mismatch";
pub const KNOCK_ON: &str = "knock_on";
pub const RACE: &str = "race";

/// What the older rules say of a mod whose mixin failed in the log.
const MIXIN_ELSEWHERE: &str = "Its changes to the game's code (a mixin) failed to apply.";

/// What the engine reads, besides the suspects found so far.
pub struct Input<'a> {
    /// The crash report.
    pub text: &'a str,
    /// The game log up to the crash (may be empty).
    pub log: &'a str,
    /// The instance (or server) folder.
    pub root: &'a Path,
    /// The jars in its mods folder.
    pub mods: &'a [String],
    /// What the jars say about themselves.
    pub facts: &'a dyn crate::modfacts::ModFacts,
    /// History, as [`HistorySet`]s (any order).
    pub history: &'a [HistorySet],
    /// When each jar was added (file name -> seconds), as the instance noted.
    pub added: &'a std::collections::HashMap<String, i64>,
    /// When it crashed.
    pub before: i64,
}

/// One History entry, as the rules read it: when it was made and the
/// files it set aside.
#[derive(Clone, Debug, Default)]
pub struct HistorySet {
    pub when: i64,
    pub files: Vec<HistoryFile>,
}

/// One file History set aside.
#[derive(Clone, Debug, Default)]
pub struct HistoryFile {
    /// The kept copy.
    pub path: PathBuf,
    pub name: String,
    /// Where it goes back to, relative to the instance ("mods/x.jar").
    pub restore_to: String,
    /// The file of the same project in the instance now.
    pub now: Option<String>,
    /// Its name for people.
    pub title: String,
    /// What happened to it, as History says (judged against the folder now).
    pub change: HistoryChange,
}

/// What a History entry did to its file (hopper-core's `backups::Change`,
/// as far as the crash card's "since it last worked" list needs it).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HistoryChange {
    Added,
    Updated,
    RolledBack,
    Removed,
    TurnedOn,
    TurnedOff,
    /// Anything else (a config edit, a switch to another file, unknown).
    #[default]
    Other,
}

/// One frame of the report's trace, as the rules see it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Frame {
    pub class: String,
    pub method: String,
    /// The mod whose code it is (its module), empty for the game, the
    /// loader and Java.
    pub module: String,
    /// The mod whose mixin runs here, and how (`wrapOperation`, `handler`…).
    pub mixin: Option<(String, String)>,
}

impl Frame {
    /// The mod the frame belongs to: its mixin's, else its module's.
    pub fn owner(&self) -> &str {
        match &self.mixin {
            Some((m, _)) => m,
            None => &self.module,
        }
    }

    /// A mixin that only wraps or redirects a call of the game's: every
    /// call goes through it, so it's on the way, not the cause.
    fn wraps(&self) -> bool {
        self.mixin.as_ref().is_some_and(|(_, how)| {
            matches!(how.as_str(), "wrapOperation" | "wrapWithCondition" | "wrapMethod" | "redirect") || how.starts_with("modify")
        })
    }
}

static FRAME_RE: LazyLock<Regex> = LazyLock::new(|| re(r"^\s*at\s+(?:[\w.@+-]+/)*([\w$]+(?:\.[\w$]+)+?)\.([\w$<>]+)\("));
static MIXIN_HOW: LazyLock<Regex> = LazyLock::new(|| {
    re(r"\.(handler|redirect|modify\w*|wrapOperation|wrapWithCondition|wrapMethod|localvar|constant)\$\w+\$([a-z][\w-]*)\$")
});

/// The frames of a trace, throw first.
pub fn frames(lines: &[&str]) -> Vec<Frame> {
    lines
        .iter()
        .filter_map(|l| {
            let m = FRAME_RE.captures(l)?;
            let module = crate::crashtrace::frame_mod(l).map(|(id, _)| id).unwrap_or_default();
            let mixin = MIXIN_HOW.captures(l).map(|x| (x[2].to_string(), x[1].to_string()));
            Some(Frame { class: m[1].to_string(), method: m[2].to_string(), module, mixin })
        })
        .collect()
}

/// The report's own trace: the frames under its error.
fn report_frames(text: &str) -> (Option<String>, Vec<Frame>) {
    let error = crate::crashtrace::report_error(text);
    let lines = match &error {
        Some(e) => crate::crashtrace::frames_after(text, e),
        None => Vec::new(),
    };
    let lines = if lines.is_empty() {
        // The first trace in the report.
        let all: Vec<&str> = text.lines().collect();
        match all.iter().position(|l| l.trim_start().starts_with("at ")) {
            Some(i) => all[i..].iter().take_while(|l| l.trim_start().starts_with("at ")).copied().collect(),
            None => Vec::new(),
        }
    } else {
        lines
    };
    (error, frames(&lines))
}

/// The error messages a crash report gives: its error, each "Caused by"
/// and the loader's "Failure message", before the report's details.
pub fn messages(text: &str) -> Vec<String> {
    let head = text.split("-- System Details --").next().unwrap_or(text);
    let mut out: Vec<String> = Vec::new();
    if let Some(e) = crate::crashtrace::report_error(head) {
        out.push(e);
    }
    for l in head.lines() {
        let t = l.trim();
        let msg = t
            .strip_prefix("Caused by: ")
            .or_else(|| t.strip_prefix("Caused by ").and_then(|r| r.split_once(": ").map(|(_, m)| m)))
            .or_else(|| t.strip_prefix("Failure message:"))
            .or_else(|| t.strip_prefix("Exception message:"));
        if let Some(m) = msg {
            let m = m.trim().to_string();
            if !m.is_empty() && !out.contains(&m) {
                out.push(m);
            }
        }
    }
    out
}

/// Ids written as `namespace:path` (`mythsandlegends:graveyard`), with
/// the whole id.
static NAMESPACED: LazyLock<Regex> = LazyLock::new(|| re(r"(?:^|[^\w.:/-])([a-z][a-z0-9_-]{1,63}):([a-z0-9_][a-z0-9_./-]*)(?:[^A-Za-z0-9]|$)"));
/// Namespaces that are the game's or shared by everyone.
const SHARED_NS: [&str; 10] = ["minecraft", "neoforge", "forge", "fabric", "c", "java", "realms", "brigadier", "http", "https"];

/// The mod-made ids an error message names, in order.
pub fn namespaced_ids(msg: &str) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    for m in NAMESPACED.captures_iter(msg) {
        let ns = m[1].to_string();
        if SHARED_NS.contains(&ns.as_str()) || out.iter().any(|(n, _)| *n == ns) {
            continue;
        }
        out.push((ns.clone(), format!("{ns}:{}", m[2].trim_end_matches(['.', '/']))));
    }
    out
}

/// A mod's folder or file named in a message: `libraries-integratedscripting\…`,
/// `config/somemod/…`.
static PATH_ID: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)(?:libraries-|[\\/]config[\\/]|^config[\\/])([a-z][a-z0-9_-]{2,63})"));

/// Messages that say something was asked for before the game had made it.
static TOO_EARLY_RE: LazyLock<Regex> = LazyLock::new(|| {
    re(concat!(
        r"(?i)No model for layer|not (?:yet )?(?:been )?initiali[sz]ed|before (?:it was|it's|the game was) (?:loaded|ready|initiali[sz]ed)",
        r"|Registry is already frozen|too early|Can't access registr|Tags? (?:\S+ )?(?:were|was) not bound|not bound yet",
        r"|accessed before|called before",
    ))
});

/// The game's frames where it starts up: the chain below them is the
/// game being made.
fn is_startup(f: &Frame) -> bool {
    (f.method == "<init>"
        && matches!(f.class.rsplit('.').next(), Some("Minecraft" | "MinecraftServer" | "DedicatedServer" | "IntegratedServer")))
        || (f.method == "main" && f.class.ends_with(".Main"))
}

/// The report says the game's first load of its resources hadn't finished:
/// its "Last reload" block reads "Reload reason: initial" and "Finished: No".
fn first_load_unfinished(text: &str) -> bool {
    let Some(i) = text.find("-- Last reload --") else { return false };
    let rest = &text[i + "-- Last reload --".len()..];
    let block = rest.split("\n-- ").next().unwrap_or(rest);
    block.contains("Reload reason: initial") && block.contains("Finished: No")
}

/// The game reacting to its window changing size.
fn is_resize(f: &Frame) -> bool {
    (f.class.ends_with(".Window") && f.method == "onFramebufferResize") || (f.class.ends_with(".Minecraft") && f.method == "resizeDisplay")
}

/// A call that changes the game window (size, full screen, monitor).
fn changes_window(f: &Frame) -> bool {
    (f.class.ends_with(".Window") && (f.method.starts_with("set") || f.method == "toggleFullScreen" || f.method == "updateDisplay"))
        || f.method.starts_with("glfwSet")
}

/// What made the window change size, when that set off the crash.
#[derive(Clone, Debug, PartialEq)]
pub enum Resize {
    /// A mod's code changed the window (its id).
    ByMod(String),
    /// No mod's code did: the player, Windows or the screen did, and a mod
    /// that only passes window events on carried it.
    Outside,
}

/// The crash came from the game window changing size while the game was
/// still starting or loading, and the error says something was asked for
/// before the game had made it. Who changed the window, if a mod did.
pub fn resized_too_early(text: &str) -> Option<Resize> {
    if !messages(text).iter().any(|m| TOO_EARLY_RE.is_match(m)) {
        return None;
    }
    let (_, frames) = report_frames(text);
    let r = frames.iter().position(is_resize)?;
    if !first_load_unfinished(text) && !frames.iter().any(is_startup) {
        return None;
    }
    // Below the resize: the call that changed the window, then the mod that
    // made that call. A mixin that only wraps the game's call is on the way.
    let below = &frames[r + 1..];
    let by = below.iter().position(changes_window).and_then(|w| {
        below[w + 1..].iter().find(|f| is_mod(f.owner()) && !f.wraps()).map(|f| f.owner().to_string())
    });
    Some(by.map_or(Resize::Outside, Resize::ByMod))
}

/// A frame as the "Why" list shows it: `ISTER.<init>` reads "ISTER, while it was made".
fn frame_label(f: &Frame) -> String {
    match f.method.as_str() {
        "<init>" => format!("{}, while it was made", short(&f.class)),
        "<clinit>" => format!("{}, while it loaded", short(&f.class)),
        m => format!("{}.{m}", short(&f.class)),
    }
}

/// A mod (not the game, not a library that runs others' code).
fn is_mod(id: &str) -> bool {
    !id.is_empty() && !crate::crashdetect::NOT_MODS.contains(&id) && !crate::crashtrace::is_pass_through(id)
}

/// A candidate while it's weighed.
struct Cand {
    s: Suspect,
    score: i32,
    facts: Vec<Fact>,
    /// Facts from the general rules (not the older hint).
    new: bool,
}

impl Cand {
    fn fact(&mut self, rule: &str, weight: i32, text: String) {
        self.score += weight;
        if rule != HINT && rule != FRAME {
            self.new = true;
        }
        self.facts.push(Fact { rule: rule.into(), weight, text });
    }

    fn is(&self, id: &str) -> bool {
        !id.is_empty() && self.s.mod_id.eq_ignore_ascii_case(id)
    }
}

fn base(c: Certainty) -> i32 {
    match c {
        Certainty::Certain => CERTAIN,
        Certainty::Likely => LIKELY,
        Certainty::Possible => POSSIBLE,
    }
}

/// The certainty a score earns, given the next one down.
pub fn certainty(score: i32, runner_up: i32) -> Certainty {
    if score >= 90 {
        Certainty::Certain
    } else if score >= LIKELY && score * 2 >= runner_up * 3 {
        Certainty::Likely
    } else {
        Certainty::Possible
    }
}

/// Re-weighs `suspects` (from the older rules) with the general rules,
/// adds mods only the evidence names, and orders them, most likely first.
/// `ids` gives each jar's mod ids; `index` the jars' contents, asked only
/// when a rule needs it.
pub fn weigh(
    inp: &Input,
    suspects: &mut Vec<Suspect>,
    ids: &impl Fn(&str) -> Vec<String>,
    index: &mut dyn FnMut() -> std::rc::Rc<crate::modindex::ModIndex>,
) {
    let mut cands: Vec<Cand> = suspects
        .drain(..)
        .map(|s| {
            let score = base(s.certainty);
            let facts = if s.why.is_empty() { Vec::new() } else { vec![Fact { rule: HINT.into(), weight: score, text: s.why.clone() }] };
            Cand { s, score, facts, new: false }
        })
        .collect();
    let (error, frames) = report_frames(inp.text);
    let msgs = messages(inp.text);
    // The mod whose own code threw: the first mod frame that isn't a mixin
    // or a library.
    let thrower = frames.iter().position(|f| f.mixin.is_none() && is_mod(&f.module));
    let thrower_id = thrower.map(|i| frames[i].module.clone()).unwrap_or_default();
    let any_frame = |id: &str| frames.iter().any(|f| f.owner().eq_ignore_ascii_case(id));

    // Where each mod is in the trace (for the "Why" list).
    for c in cands.iter_mut().filter(|c| !c.s.mod_id.is_empty()) {
        if let Some((i, f)) = frames.iter().enumerate().find(|(_, f)| f.owner().eq_ignore_ascii_case(&c.s.mod_id)) {
            let how = match &f.mixin {
                Some((_, how)) => format!(" (its {how} mixin in {})", short(&f.class)),
                None => String::new(),
            };
            let at = match i {
                0 => "where the error was thrown".to_string(),
                1 => "1 frame below the throw".to_string(),
                n => format!("{n} frames below the throw"),
            };
            c.fact(FRAME, 0, format!("In the error's trace {at}: {}{how}.", frame_label(f)));
        }
    }

    // A mod's name for people: the one its jar gives itself, else its id.
    let name = |id: &str| -> String {
        inp.mods
            .iter()
            .find(|m| ids(m).iter().any(|i| i.eq_ignore_ascii_case(id)))
            .map(|m| inp.facts.own_ids(&inp.root.join("mods").join(m)).1)
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| id.to_string())
    };
    // The jar a mod id or namespace means.
    let jar_for = |ns: &str, index: &mut dyn FnMut() -> std::rc::Rc<crate::modindex::ModIndex>| -> Option<(String, String)> {
        let by_id = inp.mods.iter().find(|m| m.ends_with(".jar") && ids(m).iter().any(|i| i.eq_ignore_ascii_case(ns)));
        if let Some(f) = by_id {
            return Some((f.clone(), ns.to_string()));
        }
        let idx = index();
        let f = idx.jar_of_namespace(ns)?.to_string();
        let id = ids(&f).into_iter().next().unwrap_or_else(|| ns.to_string());
        Some((f, id))
    };
    let find = |cands: &mut Vec<Cand>, file: &str, id: &str| -> usize {
        if let Some(i) = cands.iter().position(|c| c.s.file_name == file || c.is(id)) {
            return i;
        }
        cands.push(Cand {
            s: Suspect {
                file_name: file.to_string(),
                mod_id: id.to_string(),
                certainty: Certainty::Possible,
                why: String::new(),
                needs: Vec::new(),
                changed: None,
                client_only: false,
                facts: Vec::new(),
                ..Default::default()
            },
            score: 0,
            facts: Vec::new(),
            new: false,
        });
        cands.len() - 1
    };

    // A mod's id in the error message: it is what the game couldn't use.
    let mut named_outside: Vec<String> = Vec::new();
    let mut seen_ns: Vec<String> = Vec::new();
    for m in &msgs {
        for (ns, full) in namespaced_ids(m) {
            if seen_ns.contains(&ns) {
                continue;
            }
            seen_ns.push(ns.clone());
            let Some((file, id)) = jar_for(&ns, index) else { continue };
            let i = find(&mut cands, &file, &id);
            let c = &mut cands[i];
            if c.is(&thrower_id) {
                c.fact(IN_MESSAGE, 10, format!("The error names {full}, which is its own."));
            } else if any_frame(&id) {
                c.fact(IN_MESSAGE, 35, format!("The error names {full}, which comes from it."));
            } else {
                let extra = if thrower.is_none() { 15 } else { 0 };
                c.fact(IN_MESSAGE, 35 + extra, format!("The error names {full}, which comes from it, though none of its code was running: the game couldn't use something it adds."));
                named_outside.push(id);
            }
        }
        // A mod's folder in the message.
        for p in PATH_ID.captures_iter(m) {
            let id = p[1].to_ascii_lowercase();
            if !is_mod(&id) {
                continue;
            }
            let Some(file) = inp.mods.iter().find(|f| f.ends_with(".jar") && ids(f).iter().any(|i| i.eq_ignore_ascii_case(&id))) else { continue };
            let i = find(&mut cands, file, &id);
            if !cands[i].facts.iter().any(|f| f.rule == PATH_IN_MESSAGE) {
                cands[i].fact(PATH_IN_MESSAGE, 25, format!("The error is about one of its files ({}).", cut(&p[0], 60)));
            }
        }
    }
    // An unbound value with no mod's code running: the namespace's mod is
    // what the game couldn't find, and an addon whose files name the id may
    // be made for another version of it. (While the loader undoes the
    // registries after an earlier failure, nothing is bound: not this.)
    if thrower.is_none()
        && !inp.text.contains(crate::crashdetect::UNDO_FRAME)
        && let Some((ns, full)) = msgs.iter().find_map(|m| unbound_id(m))
        && let Some((ofile, oid)) = jar_for(&ns, index)
    {
        let dir = inp.root.join("mods");
        let path = full.split_once(':').map_or(full.as_str(), |(_, p)| p);
        let has = jar_has_id(&dir.join(&ofile), &ns, path);
        let oname = name(&oid);
        let over = shown_version(inp.facts, &dir, &ofile);
        let ofull = if over.is_empty() { oname.clone() } else { format!("{oname} {over}") };
        let refs = referencers(inp.facts, &dir, inp.mods, &ns, &full, Some(&ofile));
        for f in &refs {
            let id = ids(f).into_iter().next().unwrap_or_else(|| f.trim_end_matches(".jar").to_string());
            let rname = name(&id);
            let i = find(&mut cands, f, &id);
            if has {
                cands[i].fact(REFERENCES, 15, format!("Its files name {full} too: it uses that part of {oname}."));
            } else {
                cands[i].fact(
                    REFERENCES,
                    45,
                    format!("Its files name {full}, which {ofull} doesn't have: {rname} and {oname} are made for different versions of each other."),
                );
                cands[i].s.steps = vec![
                    format!("Update {rname} to the version made for {ofull}, or change {oname} to the version {rname} was made for."),
                    format!("Or turn off {rname}. {oname} can stay."),
                ];
            }
        }
        if !has && !refs.is_empty() {
            let i = find(&mut cands, &ofile, &oid);
            cands[i].fact(REFERENCES, -15, format!("{ofull} doesn't have {full}; another mod asks it for that."));
        }
    }

    // Something asked for too early: the mod whose code made that step run
    // early (below the one that asked, above the game's startup) did it.
    let mut early_found: Option<String> = None;
    if let (Some(t), Some(e)) = (thrower, &error)
        && msgs.iter().any(|m| TOO_EARLY_RE.is_match(m))
    {
        let start = frames.iter().position(is_startup);
        let dispatch = frames.iter().enumerate().skip(t + 1).find(|(_, f)| crate::crashtrace::is_dispatch_frame(&format!("at {}.{}(", f.class, f.method)) || f.class.contains(".bus.")).map(|(i, _)| i);
        if let (Some(s), Some(d)) = (start, dispatch)
            && d < s
        {
            // The lowest mod with its own code (or an injected handler) between
            // the dispatch and the startup frame started it.
            let early = frames[d..s]
                .iter()
                .rev()
                .find(|f| {
                    let id = f.owner();
                    is_mod(id) && !id.eq_ignore_ascii_case(&thrower_id) && (f.mixin.is_none() || !f.wraps())
                })
                .map(|f| f.owner().to_string());
            if let Some(id) = early
                && let Some(file) = inp.mods.iter().find(|f| f.ends_with(".jar") && ids(f).iter().any(|i| i.eq_ignore_ascii_case(&id))).cloned()
            {
                let what = cut(e.split_once(": ").map_or(e.as_str(), |(_, m)| m), 80);
                let i = find(&mut cands, &file, &id);
                let (thrower_name, early_name) = (name(&thrower_id), name(&id));
                cands[i].fact(
                    TOO_EARLY,
                    45,
                    format!("{thrower_name} asked for something before the game had made it (\"{what}\"). The code of {early_name} ran while the game was still starting and set off that step early."),
                );
                early_found = Some(id.clone());
                if let Some(tc) = cands.iter_mut().find(|c| c.is(&thrower_id)) {
                    tc.fact(TOO_EARLY, -20, format!("Its code asked too early, but only because {early_name} set off that step while the game was still starting."));
                }
            }
        }
    }

    // The window changed size while the game was still loading and no mod's
    // code changed it: the mod that asked too early is the one to report,
    // and a mod that only passed the window's event on didn't cause it.
    if early_found.is_none()
        && thrower.is_some()
        && resized_too_early(inp.text) == Some(Resize::Outside)
        && let Some(r) = frames.iter().position(is_resize)
    {
        if let Some(tc) = cands.iter_mut().find(|c| c.is(&thrower_id)) {
            tc.fact(TOO_EARLY, 15, "Its code asked for something the game hadn't made yet, because the game window changed size before loading had finished.".into());
        }
        for c in cands.iter_mut().filter(|c| !c.is(&thrower_id)) {
            let mine: Vec<usize> = frames.iter().enumerate().filter(|(_, f)| f.owner().eq_ignore_ascii_case(&c.s.mod_id)).map(|(i, _)| i).collect();
            if !mine.is_empty() && mine.iter().all(|i| *i > r) {
                c.fact(WINDOW, 0, "Its code only passed the window's new size on to the game; it didn't change the size.".into());
            }
        }
    }

    // Once the cause is a mod the message names that wasn't running, or the
    // mod that set a step off too early, the mods whose only part in the
    // trace is wrapping one of the game's calls were only on the way.
    let found = named_outside.first().cloned().or_else(|| early_found.clone());
    if let Some(cause) = &found {
        for c in cands.iter_mut().filter(|c| !c.is(cause)) {
            let mine: Vec<&Frame> = frames.iter().filter(|f| f.owner().eq_ignore_ascii_case(&c.s.mod_id)).collect();
            if !mine.is_empty() && mine.iter().all(|f| f.wraps()) && c.score >= LIKELY && c.score < CERTAIN {
                let drop = 3 - c.score;
                c.fact(
                    WRAPPER,
                    drop,
                    format!("It only wraps a step of the game (a mixin), so every call goes through it; {} is what the error comes from, not its code.", name(cause)),
                );
            }
        }
    }

    // A mixin that failed to apply somewhere else in the log, with nothing
    // of that mod in this error, is a side note when the error itself
    // points at another mod.
    let direct = cands.iter().any(|c| {
        c.score >= LIKELY && (any_frame(&c.s.mod_id) || c.facts.iter().any(|f| f.rule == IN_MESSAGE || f.rule == TOO_EARLY))
    });
    if direct {
        for c in cands.iter_mut() {
            if c.score == LIKELY && c.s.why == MIXIN_ELSEWHERE && !any_frame(&c.s.mod_id) {
                c.fact(ELSEWHERE, -20, "Its change to the game's code (a mixin) failed to apply, but none of its code is in this error: it may misbehave, but it isn't what the error shows.".into());
            }
        }
    }

    // The computer, not a mod: a file another program holds, a full disk,
    // in the report's error or in what a mod failed with before it.
    let env_all = crate::crashsigs::environment(inp.text);
    for c in cands.iter_mut().filter(|c| c.score > 20) {
        if let Some(why) = env_all.or_else(|| crate::crashsigs::environment(&c.s.why)) {
            let drop = 20 - c.score;
            c.fact(ENVIRONMENT, drop, format!("It's only where it showed: {why}"));
        }
    }

    // Mods added or updated since the last game that worked.
    if let Some(good) = crate::crashdetect::good_run_before(inp.root, inp.before) {
        let added = inp.added;
        let sets: Vec<&HistorySet> = inp.history.iter().filter(|s| s.when > good).collect();
        for c in cands.iter_mut().filter(|c| c.score >= POSSIBLE) {
            let bare = c.s.file_name.trim_end_matches(".disabled");
            if added.get(bare).is_some_and(|t| *t > good) {
                c.fact(CHANGED, 15, "It was added after your last game that worked.".into());
            } else if sets.iter().any(|s| {
                s.files.iter().any(|f| {
                    f.restore_to.starts_with("mods/") && inp.facts.own_ids(&f.path).0.iter().any(|i| i.eq_ignore_ascii_case(&c.s.mod_id))
                })
            }) {
                c.fact(CHANGED, 15, "It was updated after your last game that worked.".into());
            }
        }
    }

    // Order and certainty. Ties keep the older rules' order.
    cands.sort_by(|a, b| b.score.cmp(&a.score));
    let scores: Vec<i32> = cands.iter().map(|c| c.score).collect();
    for (i, c) in cands.iter_mut().enumerate() {
        let next = scores.get(i + 1).copied().unwrap_or(0);
        let mut got = certainty(c.score, next);
        // The older rules' word stands where no general rule weighed in.
        if !c.new {
            got = c.s.certainty;
        }
        c.s.certainty = got;
        if c.new {
            c.s.why = why(&c.facts, &c.s.why);
        }
        let mut facts = std::mem::take(&mut c.facts);
        facts.sort_by(|a, b| b.weight.abs().cmp(&a.weight.abs()));
        c.s.facts = facts;
    }
    // The card shows the most certain first.
    cands.sort_by_key(|c| c.s.certainty);
    suspects.extend(cands.into_iter().map(|c| c.s));
}

/// The card's sentence: the strongest general rule's facts first, then
/// what the older rule said when it still holds.
fn why(facts: &[Fact], old: &str) -> String {
    let mut new: Vec<&Fact> = facts.iter().filter(|f| f.rule != HINT && f.rule != FRAME).collect();
    new.sort_by(|a, b| b.weight.abs().cmp(&a.weight.abs()));
    let lowered = new.first().is_some_and(|f| f.weight < 0);
    // The loader's own word (or a known error explained) stays the
    // sentence when the rules only agreed with it.
    let certain = facts.iter().any(|f| f.rule == HINT && f.weight >= 90);
    if certain && !new.iter().any(|f| f.weight < 0) && !old.is_empty() {
        return old.to_string();
    }
    let mut out: Vec<String> = new.iter().take(2).map(|f| f.text.clone()).collect();
    if !lowered && !old.is_empty() && new.first().is_some_and(|f| f.weight < 40) {
        out.push(old.to_string());
    }
    out.join(" ")
}

/// `twilightforest.client.ISTER` → `ISTER`.
fn short(class: &str) -> &str {
    class.rsplit('.').next().unwrap_or(class)
}

fn cut(s: &str, n: usize) -> String {
    if s.chars().count() <= n { s.to_string() } else { format!("{}…", s.chars().take(n).collect::<String>()) }
}

/// A part of some code an error says isn't there: a method, field or
/// class one mod calls in another and doesn't find.
#[derive(Clone, Debug, PartialEq)]
pub struct MissingPart {
    /// The class it should be in (`me.x.item.NodeUpgradeItem`).
    pub class: String,
    /// For people: "a constructor of NodeUpgradeItem".
    pub what: String,
}

static NO_SUCH: LazyLock<Regex> = LazyLock::new(|| {
    re(r"(NoSuchMethodError|NoSuchFieldError|NoClassDefFoundError|ClassNotFoundException|AbstractMethodError|IncompatibleClassChangeError):?\s+(.+)")
});
static OF_INTERFACE: LazyLock<Regex> = LazyLock::new(|| re(r"of (?:interface|abstract class|class) ([\w.$]+)"));
static FOUND_CLASS: LazyLock<Regex> = LazyLock::new(|| re(r"(?:Found (?:interface|class)|requested interface) ([\w.$]+)"));

/// What an error like `NoSuchMethodError: 'void a.b.C.<init>(int)'` says
/// is missing, when it names the class.
pub fn missing_part(msg: &str) -> Option<MissingPart> {
    let m = NO_SUCH.captures(msg)?;
    let rest = m[2].trim().trim_matches(['\'', '"']);
    let short = |c: &str| c.rsplit('.').next().unwrap_or(c).replace('$', ".");
    match &m[1] {
        "NoSuchMethodError" | "NoSuchFieldError" => {
            // `void a.b.C.m(x.Y, int)`, `a.b.C.m(I)V`, `int a.b.C.F`.
            let sig = rest.split('(').next().unwrap_or(rest);
            let full = sig.split_whitespace().last()?;
            let (class, member) = full.rsplit_once('.')?;
            if !class.contains('.') {
                return None;
            }
            let what = match member {
                "<init>" => format!("a constructor of {}", short(class)),
                _ if &m[1] == "NoSuchFieldError" => format!("the field {}.{member}", short(class)),
                _ => format!("the method {}.{member}", short(class)),
            };
            Some(MissingPart { class: class.to_string(), what })
        }
        "NoClassDefFoundError" | "ClassNotFoundException" => {
            let class = rest.split_whitespace().next()?.replace('/', ".");
            class.contains('.').then(|| MissingPart { what: format!("the class {}", short(&class)), class })
        }
        _ => {
            let class = OF_INTERFACE.captures(rest).or_else(|| FOUND_CLASS.captures(rest))?[1].trim_end_matches('.').to_string();
            Some(MissingPart { what: format!("a part of {} that changed", short(&class)), class })
        }
    }
}

/// Each missing part an error in `text` names, with the mod whose code
/// asked for it (the first mod frame under the error).
pub fn mismatches(text: &str) -> Vec<(MissingPart, String)> {
    let lines: Vec<&str> = text.lines().collect();
    let mut out: Vec<(MissingPart, String)> = Vec::new();
    for (i, l) in lines.iter().enumerate() {
        if !l.contains("Error") && !l.contains("Exception") {
            continue;
        }
        // A class that doesn't implement a changed interface is explained by
        // the older rules (its own class is what's missing a part).
        if l.contains("AbstractMethodError") || l.contains("IncompatibleClassChangeError") {
            continue;
        }
        let Some(part) = missing_part(l) else { continue };
        let caller = lines[i + 1..]
            .iter()
            .take(40)
            .take_while(|n| n.trim_start().starts_with("at ") || n.trim().is_empty() || n.trim_start().starts_with("..."))
            .filter_map(|n| crate::crashtrace::frame_mod(n).map(|(id, _)| id))
            .find(|id| is_mod(id));
        if let Some(c) = caller
            && !out.iter().any(|(p, o)| p.class == part.class && *o == c)
        {
            out.push((part, c));
        }
    }
    out
}

/// A mixin that looked for a part of the class it changes and didn't find
/// it: `@Shadow field projectorID was not located in the target class
/// x.y.WebUrlVideoSource`, or an `@Inject` with no target method. The
/// class's own mod changed (or is another version than the mixin was made
/// for); the mixin's mod is the one that doesn't fit.
#[derive(Clone, Debug, PartialEq)]
pub struct MixinMiss {
    /// The mod whose mixin it is.
    pub mod_id: String,
    /// The class it changes (`net.mehvahdjukaar.vista.client.video_source.WebUrlVideoSource`).
    pub class: String,
    /// The part it looked for (`projectorID`, `tick`).
    pub member: String,
}

/// `@Shadow field projectorID was not located in the target class a.b.C`
/// (also `@Shadow method`).
static SHADOW_MISS: LazyLock<Regex> =
    LazyLock::new(|| re(r"@Shadow (?:field|method) ([\w$<>]+) was not located in the target class ([\w.$/]+)"));
/// `@Inject annotation on onTick could not find any targets matching 'tick' in a.b.C`.
static INJECT_MISS: LazyLock<Regex> = LazyLock::new(|| {
    re(r"@(?:Inject|Redirect|ModifyVariable|ModifyArg|ModifyArgs|ModifyConstant|WrapOperation|WrapWithCondition|ModifyExpressionValue|ModifyReturnValue) annotation on [\w$]+ could not find any targets matching '([^']+)' in (?:the target class )?([\w.$/]+)")
});
/// An `@Inject` whose method takes other arguments than the mixin was made
/// for. The class is only on the "apply failed" line; FATAL, as a mixin that
/// may fail says so with a warning and the game goes on.
static BAD_DESCRIPTOR: LazyLock<Regex> = LazyLock::new(|| {
    re(r"/FATAL\].*Mixin apply for mod ([\w.-]+) failed \S+ from mod \S+ -> ([\w.$]+): \S*InvalidInjectionException:? Invalid descriptor")
});
/// The mixin's mod, on the line or just above: `… from mod vista_advanced_player`.
static FROM_MOD: LazyLock<Regex> = LazyLock::new(|| re(r"(?:from mod|Mixin apply for mod) ([\w.-]+)"));

/// Each mixin in `text` that didn't find a part of the class it changes,
/// once per mod, class and part.
pub fn mixin_misses(text: &str) -> Vec<MixinMiss> {
    let lines: Vec<&str> = text.lines().collect();
    let mut out: Vec<MixinMiss> = Vec::new();
    for (i, l) in lines.iter().enumerate() {
        if let Some(m) = BAD_DESCRIPTOR.captures(l) {
            let miss = MixinMiss { mod_id: m[1].to_string(), class: m[2].to_string(), member: String::new() };
            if is_mod(&miss.mod_id) && !out.contains(&miss) {
                out.push(miss);
            }
            continue;
        }
        let (member, class) = if let Some(m) = SHADOW_MISS.captures(l) {
            (m[1].to_string(), m[2].to_string())
        } else if let Some(m) = INJECT_MISS.captures(l) {
            // `Lnet/x/Y;tick()V` → `tick`.
            let t = m[1].split('(').next().unwrap_or(&m[1]);
            let t = t.rsplit([';', '.']).next().unwrap_or(t);
            (t.to_string(), m[2].to_string())
        } else {
            continue;
        };
        let class = class.trim_end_matches('.').replace('/', ".");
        // The mod: on this line (the log's FATAL line, Mixin's own
        // `[PREINJECT … -> x.mixins.json:AMixin from mod x …]`), else the
        // `MixinApplyError: Mixin [… from mod x]` a few lines above.
        let Some(mod_id) = std::iter::once(*l)
            .chain(lines[i.saturating_sub(8)..i].iter().rev().copied())
            .find_map(|l| FROM_MOD.captures(l).map(|m| m[1].to_string()))
        else {
            continue;
        };
        if !is_mod(&mod_id) || member.is_empty() {
            continue;
        }
        let miss = MixinMiss { mod_id, class, member };
        if !out.contains(&miss) {
            out.push(miss);
        }
    }
    out
}

static REDIRECT_CLASH: LazyLock<Regex> = LazyLock::new(|| {
    re(r"@Redirect conflict\. Skipping ([\w.-]+\.json:[\w$.]+) from mod ([\w.-]+)->.*?already redirected by [\w.-]+\.json:[\w$.]+ from mod ([\w.-]+)->")
});

/// Two mods that change the same call, where only one can: `(the mod left
/// out, the mod that got there first)`. Mixin only warns when it skips one,
/// so it counts only when that mixin then stops the game for being skipped.
pub fn redirect_clashes(text: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for m in text.lines().filter_map(|l| REDIRECT_CLASH.captures(l)) {
        let failed = format!("in {} from mod {} failed injection check", &m[1], &m[2]);
        let pair = (m[2].to_string(), m[3].to_string());
        if pair.0 != pair.1 && text.contains(&failed) && !out.contains(&pair) {
            out.push(pair);
        }
    }
    out
}

/// A change that found nothing to attach to, naming its mixin:
/// `Critical injection failure: Redirector x in a.mixins.json:client.BMixin from mod a failed injection check, (0/1) succeeded. Scanned 0 target(s).`
static INJECT_NOTHING: LazyLock<Regex> = LazyLock::new(|| {
    re(r"Critical injection failure: .*? in ([\w.-]+\.json):([\w$.]+) from mod ([\w.-]+) .*?Scanned 0 target")
});
/// Mixin's note of which class a mixin goes into (`debug.log` only):
/// `Mixing client.BMixin from a.mixins.json into net.x.B`.
static MIXING_INTO: LazyLock<Regex> = LazyLock::new(|| re(r"Mixing ([\w$.]+) from ([\w.-]+\.json) into ([\w.$]+)\s*$"));

/// Each change in `text` that found nothing to attach to, with the class it
/// went into from `debug` (Mixin names the class only there). The part it
/// looked for isn't named, so `member` is empty. A mixin into the game's
/// own class gives a class no mod jar has, and is dropped by the caller.
pub fn injection_misses(text: &str, debug: &str) -> Vec<MixinMiss> {
    let mut out: Vec<MixinMiss> = Vec::new();
    for c in text.lines().filter_map(|l| INJECT_NOTHING.captures(l)) {
        let (config, mixin, mod_id) = (&c[1], &c[2], c[3].to_string());
        if !is_mod(&mod_id) {
            continue;
        }
        // The last note before the failure is the one that failed.
        let Some(class) = debug.lines().rev().filter(|l| l.contains(mixin)).find_map(|l| {
            let m = MIXING_INTO.captures(l)?;
            (&m[1] == mixin && &m[2] == config).then(|| m[3].to_string())
        }) else {
            continue;
        };
        let miss = MixinMiss { mod_id, class, member: String::new() };
        if !out.contains(&miss) {
            out.push(miss);
        }
    }
    out
}

/// Each change in `text` that found nothing to attach to: (its mod, its
/// mixin, as `hephaestus.MixinCastingBlockEntity`), for when `debug.log`
/// can't say which class it went into.
pub fn injection_mixins(text: &str) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    for c in text.lines().filter_map(|l| INJECT_NOTHING.captures(l)) {
        let m = (c[3].to_string(), c[2].to_string());
        if is_mod(&m.0) && !out.contains(&m) {
            out.push(m);
        }
    }
    out
}

/// The jars a crash report's own mod list names, as they were at the crash
/// (`hephaestus-neoforge-1.21.1-1.0.21.jar |Hephaestus Forge |hephaestus
/// |1.0.21 |…`). The game and its loader are left out.
pub fn report_mods(text: &str) -> Vec<crate::modfacts::Listed> {
    let mut out: Vec<crate::modfacts::Listed> = Vec::new();
    let Some(at) = text.find("Mod List:") else { return out };
    for l in text[at..].lines().skip(1) {
        let cols: Vec<&str> = l.split('|').map(str::trim).collect();
        if cols.len() < 4 {
            // The list ends at the first line that isn't a row.
            if out.is_empty() {
                continue;
            }
            break;
        }
        let (file, name, id, version) = (cols[0], cols[1], cols[2], cols[3]);
        if !file.to_ascii_lowercase().ends_with(".jar") || !is_mod(id) || ["neoforge", "forge", "fml", "minecraft"].contains(&id) {
            continue;
        }
        out.push(crate::modfacts::Listed { file: file.to_string(), name: name.to_string(), id: id.to_string(), version: version.to_string(), kept: None });
    }
    out
}

/// The mod a crash report lists with `id`, and its version, from the
/// report's own mod list (`vista-1.21.1-5.6.8-neoforge.jar |Vista |vista
/// |1.21.1-5.6.8 |…`) or a frame of its code (`TRANSFORMER/vista@1.21.1-5.6.8/`).
pub fn version_in_report(text: &str, id: &str) -> Option<String> {
    for l in text.lines() {
        let cols: Vec<&str> = l.split('|').map(str::trim).collect();
        if cols.len() >= 4 && cols[2].eq_ignore_ascii_case(id) && !cols[3].is_empty() {
            return Some(cols[3].to_string());
        }
    }
    let at = format!("/{id}@");
    text.lines().find_map(|l| {
        let rest = &l[l.find(&at)? + at.len()..];
        let v = rest.split('/').next()?;
        (!v.is_empty()).then(|| v.to_string())
    })
}

/// A jar's version for people: the one its metadata gives, unless the
/// file name has one other version (a jar whose metadata wasn't updated
/// for its release says the older one inside).
pub fn shown_version(facts: &dyn crate::modfacts::ModFacts, mods_dir: &Path, file: &str) -> String {
    let own = facts.own_version(&mods_dir.join(file));
    let named = crate::modjar::versions_in(file);
    match named.as_slice() {
        [v] if own.is_empty() || !file.contains(own.as_str()) => v.clone(),
        _ => own,
    }
}

/// The game or loader a class belongs to, when it's theirs.
fn platform_of(class: &str) -> Option<&'static str> {
    [
        ("net.minecraft.", "Minecraft"),
        ("com.mojang.", "Minecraft"),
        ("net.neoforged.", "NeoForge"),
        ("net.minecraftforge.", "Forge"),
        ("net.fabricmc.loader.", "Fabric Loader"),
    ]
    .into_iter()
    .find(|(p, _)| class.starts_with(p))
    .map(|(_, n)| n)
}

/// What a mismatch between two mods means for people: the reason, the
/// steps, and the other mod. `caller` is the jar whose code asked,
/// `owner` the jar the class should be in (`None`: the game's or the
/// loader's, or no installed jar has its package).
pub fn explain_mismatch(facts: &dyn crate::modfacts::ModFacts, mods_dir: &Path, part: &MissingPart, caller: &str, owner: Option<&str>) -> Option<(String, Vec<String>, Option<crate::crashdetect::Partner>)> {
    let name_of = |f: &str| {
        let n = facts.own_ids(&mods_dir.join(f)).1;
        if n.is_empty() { f.trim_end_matches(".disabled").trim_end_matches(".jar").to_string() } else { n }
    };
    let cname = name_of(caller);
    let cver = shown_version(facts, mods_dir, caller);
    let cfull = if cver.is_empty() { cname.clone() } else { format!("{cname} {cver}") };
    let Some(owner) = owner.filter(|o| *o != caller) else {
        let p = platform_of(&part.class)?;
        let why = format!("{cfull} was made for a different version of {p}: it calls {}, which this {p} doesn't have.", part.what);
        let steps = vec![format!("Get the version of {cname} made for the {p} version you run."), format!("Or turn off {cname} until there is one.")];
        return Some((why, steps, None));
    };
    let oname = name_of(owner);
    let over = shown_version(facts, mods_dir, owner);
    let ofull = if over.is_empty() { oname.clone() } else { format!("{oname} {over}") };
    let have = if over.is_empty() { String::new() } else { format!(" (you have {over})") };
    let why = format!("{cfull} was made for a different version of {oname}{have}: it calls {}, which {ofull} doesn't have.", part.what);
    let owner_ids = facts.own_ids(&mods_dir.join(owner)).0;
    let range = owner_ids.iter().find_map(|id| facts.range_for(&mods_dir.join(caller), id));
    let mut steps = Vec::new();
    match &range {
        Some(r) if !over.is_empty() && crate::modjar::accepts(r, &over) == Some(false) => {
            steps.push(format!("Change {oname} to a version {cname} asks for ({r}), or update {cname} to one made for {ofull}."));
        }
        Some(r) => {
            steps.push(format!("Update {cname}: it says it works with {oname} {r}, but this version of it doesn't work with {ofull}."));
            steps.push(format!("Or change {oname} back to the version you had before, if you updated it lately."));
        }
        None => {
            steps.push(format!("Update {cname} to a version made for {ofull}."));
            steps.push(format!("Or change {oname} back to the version {cname} was made for ({cname} doesn't say which; the one you had before is a good start)."));
        }
    }
    steps.push(format!("Or turn off {cname} until there's a fix. {oname} can stay."));
    let partner = crate::crashdetect::Partner { file_name: owner.to_string(), name: oname, version: over };
    Some((why, steps, Some(partner)))
}

/// `Trying to access unbound value: ResourceKey[minecraft:block / chipped:spruce_torch]`:
/// (namespace, the whole id).
static UNBOUND: LazyLock<Regex> = LazyLock::new(|| re(r"unbound value:?\s*'?ResourceKey\[[\w:./-]+ / ([a-z0-9_.-]+):([a-z0-9_./-]+)\]"));

pub fn unbound_id(msg: &str) -> Option<(String, String)> {
    let m = UNBOUND.captures(msg)?;
    Some((m[1].to_string(), format!("{}:{}", &m[1], &m[2])))
}

/// Whether a jar has a file for `ns:path` under `assets/<ns>/` or
/// `data/<ns>/` (a block state, model, loot table…): the mod adds it.
pub fn jar_has_id(jar: &Path, ns: &str, path: &str) -> bool {
    let Ok(f) = std::fs::File::open(jar) else { return false };
    let Ok(z) = zip::ZipArchive::new(f) else { return false };
    let last = path.rsplit('/').next().unwrap_or(path);
    let file = format!("/{last}.json");
    z.file_names().any(|n| (n.starts_with(&format!("assets/{ns}/")) || n.starts_with(&format!("data/{ns}/"))) && n.ends_with(&file))
}

type MentionKey = (std::path::PathBuf, u64, Option<std::time::SystemTime>, String);
static MENTIONS: LazyLock<std::sync::Mutex<std::collections::HashMap<MentionKey, bool>>> = LazyLock::new(Default::default);

/// Whether any data, asset or class file in the jar has `needle` in it.
/// Remembered per jar (size and time) and needle.
pub fn jar_mentions(jar: &Path, needle: &str) -> bool {
    use std::io::Read;
    let Ok(meta) = std::fs::metadata(jar) else { return false };
    let key = (jar.to_path_buf(), meta.len(), meta.modified().ok(), needle.to_string());
    if let Some(v) = MENTIONS.lock().unwrap_or_else(|e| e.into_inner()).get(&key) {
        return *v;
    }
    let found = (|| {
        let mut z = zip::ZipArchive::new(std::fs::File::open(jar).ok()?).ok()?;
        let nb = needle.as_bytes();
        for i in 0..z.len() {
            let mut e = z.by_index(i).ok()?;
            let n = e.name().to_string();
            if !(n.ends_with(".json") || n.ends_with(".class") || n.ends_with(".toml")) || e.size() > 4 << 20 {
                continue;
            }
            let mut buf = Vec::with_capacity(e.size() as usize);
            if e.read_to_end(&mut buf).is_ok() && buf.windows(nb.len()).any(|w| w == nb) {
                return Some(true);
            }
        }
        Some(false)
    })()
    .unwrap_or(false);
    MENTIONS.lock().unwrap_or_else(|e| e.into_inner()).insert(key, found);
    found
}

/// The other jars that name `ns:path` (`full`), for an unbound value with
/// no mod in the trace: those whose name or needs point at the namespace's
/// mod (an addon of it), and that have the id in their files. Most packs
/// have only a few such addons, so only those are opened.
pub fn referencers(facts: &dyn crate::modfacts::ModFacts, mods_dir: &Path, mods: &[String], ns: &str, full: &str, owner: Option<&str>) -> Vec<String> {
    let path = full.split_once(':').map_or(full, |(_, p)| p);
    mods.iter()
        .filter(|f| f.ends_with(".jar") && Some(f.as_str()) != owner)
        .filter(|f| {
            let p = mods_dir.join(f);
            f.to_ascii_lowercase().contains(ns) || facts.range_for(&p, ns).is_some() || facts.wants(&p).iter().any(|w| w == ns)
        })
        .take(40)
        .filter(|f| {
            let p = mods_dir.join(f);
            jar_mentions(&p, full) || jar_mentions(&p, path)
        })
        .cloned()
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_changed_method_is_a_miss_only_when_it_stops_the_game() {
        let line = |level: &str| format!("[29Dec2026 22:48:30.233] [Render thread/{level}] [mixin/]: Mixin apply for mod silicium failed silicium.mixins.json:compat.azurelibassets.AzResourceCacheMixin from mod silicium -> mod.azure.azurelib.common.cache.AzResourceCache: org.spongepowered.asm.mixin.injection.throwables.InvalidInjectionException Invalid descriptor on silicium.mixins.json:compat.azurelibassets.AzResourceCacheMixin from mod silicium->@Inject::silicium$listOnly()V! Expected ()V");
        let want = MixinMiss { mod_id: "silicium".into(), class: "mod.azure.azurelib.common.cache.AzResourceCache".into(), member: String::new() };
        assert_eq!(mixin_misses(&line("FATAL")), [want]);
        assert!(mixin_misses(&line("WARN")).is_empty());
    }

    #[test]
    fn a_mixin_s_missing_part_and_its_mod() {
        // The report's cause chain: the mod is two lines above.
        let report = "Caused by: org.spongepowered.asm.mixin.throwables.MixinApplyError: Mixin [vista_advanced_player.mixins.json:WebUrlVideoSourceMixin from mod vista_advanced_player] from phase [DEFAULT] in config [vista_advanced_player.mixins.json] FAILED during APPLY\n\
\tat x.y(Z.java:1)\n\
Caused by: org.spongepowered.asm.mixin.transformer.throwables.InvalidMixinException: @Shadow field projectorID was not located in the target class net.mehvahdjukaar.vista.client.video_source.WebUrlVideoSource. No refMap loaded.\n";
        let want = MixinMiss {
            mod_id: "vista_advanced_player".into(),
            class: "net.mehvahdjukaar.vista.client.video_source.WebUrlVideoSource".into(),
            member: "projectorID".into(),
        };
        assert_eq!(mixin_misses(report), [want.clone()]);
        // The log's one line has both.
        let log = "[06:31:57] [Render thread/FATAL] [mixin/]: Mixin apply for mod vista_advanced_player failed vista_advanced_player.mixins.json:WebUrlVideoSourceMixin from mod vista_advanced_player -> net.mehvahdjukaar.vista.client.video_source.WebUrlVideoSource: org.spongepowered.asm.mixin.transformer.throwables.InvalidMixinException @Shadow field projectorID was not located in the target class net.mehvahdjukaar.vista.client.video_source.WebUrlVideoSource. No refMap loaded.\n";
        assert_eq!(mixin_misses(log), [want]);
        // An @Inject with no target method.
        let inject = "InvalidInjectionException: Critical injection failure: @Inject annotation on onTick could not find any targets matching 'Lcom/x/Y;tick()V' in com.x.Y. Using refmap fancymod.refmap.json [PREINJECT Applicator Phase -> fancymod.mixins.json:EntityMixin from mod fancymod -> Prepare Injections]\n";
        assert_eq!(mixin_misses(inject), [MixinMiss { mod_id: "fancymod".into(), class: "com.x.Y".into(), member: "tick".into() }]);
        // Version from the report's own mod list, else a frame.
        assert_eq!(version_in_report("\t\tvista-1.21.1-5.6.8-neoforge.jar  |Vista  |vista  |1.21.1-5.6.8  |Manifest: NOSIGNATURE\n", "vista").as_deref(), Some("1.21.1-5.6.8"));
        assert_eq!(version_in_report("\tat TRANSFORMER/vista@1.21.1-5.6.5/net.x.Y.z(Y.java:1)\n", "vista").as_deref(), Some("1.21.1-5.6.5"));
    }

    #[test]
    fn namespaced_ids_skip_the_game_and_times() {
        let m = "Trying to access unbound value 'ResourceKey[minecraft:worldgen/structure / mythsandlegends:graveyard]' at 18:38:11";
        assert_eq!(namespaced_ids(m), [("mythsandlegends".to_string(), "mythsandlegends:graveyard".to_string())]);
        assert_eq!(namespaced_ids("No model for layer twilightforest:knightmetal_shield#main")[0].1, "twilightforest:knightmetal_shield");
        assert!(namespaced_ids("see https://github.com/x and Mixin [x.mixins.json:camera.ChunkMapMixin").is_empty());
    }

    #[test]
    fn missing_parts_name_their_class() {
        let p = missing_part("java.lang.NoSuchMethodError: 'void me.x.item.NodeUpgradeItem.<init>(net.minecraft.world.item.Item$Properties, int)'").unwrap();
        assert_eq!((p.class.as_str(), p.what.as_str()), ("me.x.item.NodeUpgradeItem", "a constructor of NodeUpgradeItem"));
        let p = missing_part("java.lang.NoSuchMethodError: com.a.B$C.go(I)V").unwrap();
        assert_eq!((p.class.as_str(), p.what.as_str()), ("com.a.B$C", "the method B.C.go"));
        let p = missing_part("java.lang.NoSuchFieldError: 'int com.a.Config.SIZE'").unwrap();
        assert_eq!(p.what, "the field Config.SIZE");
        assert!(missing_part("java.lang.NoSuchFieldError: SIZE").is_none());
        assert_eq!(missing_part("java.lang.NoClassDefFoundError: com/a/b/Thing").unwrap().class, "com.a.b.Thing");
        let p = missing_part("java.lang.AbstractMethodError: Receiver class x.Y does not define or inherit an implementation of the resolved method 'abstract void go()' of interface com.lib.api.Hook.").unwrap();
        assert_eq!(p.class, "com.lib.api.Hook");
    }

    #[test]
    fn mismatches_find_the_mod_that_called() {
        let log = "java.lang.NoSuchMethodError: 'void me.x.item.NodeUpgradeItem.<init>(int)'\n\tat TRANSFORMER/addon@2.0.1/com.addon.compat.X$Upgrade.<init>(X.java:36)\n\tat TRANSFORMER/neoforge@21.1/net.neoforged.Y.z(Y.java:1)\n";
        let m = mismatches(log);
        assert_eq!(m.len(), 1);
        assert_eq!((m[0].0.class.as_str(), m[0].1.as_str()), ("me.x.item.NodeUpgradeItem", "addon"));
    }

    fn jar(p: &Path, toml: &str, files: &[(&str, &str)]) {
        use std::io::Write;
        let mut z = zip::ZipWriter::new(std::fs::File::create(p).unwrap());
        z.start_file::<_, ()>("META-INF/neoforge.mods.toml", Default::default()).unwrap();
        z.write_all(toml.as_bytes()).unwrap();
        for (n, body) in files {
            z.start_file::<_, ()>(*n, Default::default()).unwrap();
            z.write_all(body.as_bytes()).unwrap();
        }
        z.finish().unwrap();
    }

    fn toml(id: &str, version: &str, deps: &[(&str, &str)]) -> String {
        let mut t = format!("modLoader=\"javafml\"\nloaderVersion=\"[1,)\"\nlicense=\"x\"\n[[mods]]\nmodId=\"{id}\"\nversion=\"{version}\"\ndisplayName=\"{id} mod\"\n");
        for (d, r) in deps {
            t.push_str(&format!("[[dependencies.{id}]]\nmodId=\"{d}\"\ntype=\"required\"\nversionRange=\"{r}\"\nside=\"BOTH\"\n"));
        }
        t
    }

    #[test]
    fn mismatch_names_both_mods_and_the_range() {
        let dir = std::env::temp_dir().join(format!("hopper-mismatch-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        jar(&dir.join("addon-2.0.jar"), &toml("addon", "2.0", &[("lib", "[1.17,1.18)")]), &[]);
        jar(&dir.join("lib-1.18.0.jar"), &toml("lib", "1.18.0", &[]), &[]);
        let part = MissingPart { class: "me.lib.Item".into(), what: "a constructor of Item".into() };
        let (why, steps, partner) = explain_mismatch(&crate::modjar::Plain, &dir, &part, "addon-2.0.jar", Some("lib-1.18.0.jar")).unwrap();
        assert_eq!(why, "addon mod 2.0 was made for a different version of lib mod (you have 1.18.0): it calls a constructor of Item, which lib mod 1.18.0 doesn't have.");
        assert!(steps[0].contains("[1.17,1.18)"), "{steps:?}");
        assert_eq!(partner.unwrap().version, "1.18.0");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn unbound_ids_and_their_referencers() {
        assert_eq!(
            unbound_id("java.lang.NullPointerException: Trying to access unbound value: ResourceKey[minecraft:block / chipped:spruce_torch]"),
            Some(("chipped".to_string(), "chipped:spruce_torch".to_string()))
        );
        let dir = std::env::temp_dir().join(format!("hopper-unbound-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        jar(&dir.join("chipped-4.0.jar"), &toml("chipped", "4.0", &[]), &[("assets/chipped/blockstates/oak_torch.json", "{}")]);
        jar(&dir.join("addon_chipped-2.0.jar"), &toml("addon_chipped", "2.0", &[]), &[("data/addon_chipped/recipes/torch.json", "{\"block\":\"chipped:spruce_torch\"}")]);
        jar(&dir.join("other-1.0.jar"), &toml("other", "1.0", &[("chipped", "[4,)")]), &[("data/other/x.json", "{}")]);
        let mods: Vec<String> = ["chipped-4.0.jar", "addon_chipped-2.0.jar", "other-1.0.jar"].map(String::from).to_vec();
        assert!(!jar_has_id(&dir.join("chipped-4.0.jar"), "chipped", "spruce_torch"));
        assert!(jar_has_id(&dir.join("chipped-4.0.jar"), "chipped", "oak_torch"));
        assert_eq!(referencers(&crate::modjar::Plain, &dir, &mods, "chipped", "chipped:spruce_torch", Some("chipped-4.0.jar")), ["addon_chipped-2.0.jar"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn certainty_needs_a_gap() {
        assert_eq!(certainty(100, 100), Certainty::Certain);
        assert_eq!(certainty(55, 30), Certainty::Likely);
        assert_eq!(certainty(50, 40), Certainty::Possible);
        assert_eq!(certainty(30, 0), Certainty::Possible);
    }

    #[test]
    fn frames_know_their_mod_and_mixins() {
        let f = frames(&[
            "\tat TRANSFORMER/twilightforest@4.8/twilightforest.client.ISTER.<init>(ISTER.java:106) ~[tf.jar%231!/:?]",
            "\tat TRANSFORMER/minecraft@1.21.1/net.minecraft.server.MinecraftServer.wrapOperation$zhe000$biolith$prependSurfaceRules(MinecraftServer.java:3708) ~[server.jar%231!/:?]",
            "\tat java.base/java.lang.Thread.run(Thread.java:1583) [?:?] {}",
        ]);
        assert_eq!((f[0].module.as_str(), f[0].method.as_str()), ("twilightforest", "<init>"));
        assert_eq!(f[1].owner(), "biolith");
        assert!(f[1].wraps());
        assert_eq!(f[2].class, "java.lang.Thread");
    }

    // The top of a trace where a screen event asks for a model layer while
    // the window changes size.
    const RESIZE_TOP: &str = "Description: Unexpected error\n\njava.lang.IllegalArgumentException: No model for layer twilightforest:knightmetal_shield#main\n\
\tat TRANSFORMER/minecraft@1.21.1/net.minecraft.client.model.geom.EntityModelSet.bakeLayer(EntityModelSet.java:17)\n\
\tat TRANSFORMER/twilightforest@4.8.3345/twilightforest.client.ISTER.<init>(ISTER.java:106)\n\
\tat TRANSFORMER/twilightforest@4.8.3345/twilightforest.client.event.ClientGameEvents.handleGameBootup(ClientGameEvents.java:120)\n\
\tat MC-BOOTSTRAP/net.neoforged.bus/net.neoforged.bus.EventBus.post(EventBus.java:328)\n\
\tat TRANSFORMER/minecraft@1.21.1/net.minecraft.client.gui.screens.Screen.resize(Screen.java:446)\n\
\tat TRANSFORMER/minecraft@1.21.1/net.minecraft.client.Minecraft.resizeDisplay(Minecraft.java:1326)\n\
\tat TRANSFORMER/minecraft@1.21.1/com.mojang.blaze3d.platform.Window.onFramebufferResize(Window.java:251)\n";

    #[test]
    fn a_window_resized_while_loading_says_who_resized_it() {
        // Ixeris only replays the window's event: nobody's code changed the window.
        let outside = format!(
            "{RESIZE_TOP}\tat MC-BOOTSTRAP/me.decce.ixeris.core.threading.RenderThreadDispatcher.replayQueue(RenderThreadDispatcher.java:32)\n\
\tat TRANSFORMER/minecraft@1.21.1/net.minecraft.client.Minecraft.handler$ean000$ixeris$replayQueue(Minecraft.java:4059)\n\
\tat TRANSFORMER/minecraft@1.21.1/net.minecraft.client.Minecraft.runTick(Minecraft.java:1224)\n\n\
-- Last reload --\nDetails:\n\tReload number: 1\n\tReload reason: initial\n\tFinished: No\n-- System Details --\n"
        );
        assert_eq!(resized_too_early(&outside), Some(Resize::Outside));
        // Loading had finished: not this.
        assert_eq!(resized_too_early(&outside.replace("Finished: No", "Finished: Yes")), None);

        // A mod switches the window mode while the game is made.
        let by_mod = format!(
            "{RESIZE_TOP}\tat MC-BOOTSTRAP/org.lwjgl.glfw@3.3.3+5/org.lwjgl.glfw.GLFW.glfwSetWindowMonitor(GLFW.java:3017)\n\
\tat TRANSFORMER/minecraft@1.21.1/com.mojang.blaze3d.platform.Window.redirect$ngb000$sodiumextras$redirect$glfwSetWindowMonitor(Window.java:5543)\n\
\tat TRANSFORMER/minecraft@1.21.1/com.mojang.blaze3d.platform.Window.setWindowed(Window.java:365)\n\
\tat TRANSFORMER/darkwindowbar@1.0.0/toni.darkwindowbar.DarkWindowBar.setDarkWindowBar(DarkWindowBar.java:58)\n\
\tat TRANSFORMER/minecraft@1.21.1/net.minecraft.client.Minecraft.<init>(Minecraft.java:636)\n"
        );
        assert_eq!(resized_too_early(&by_mod), Some(Resize::ByMod("darkwindowbar".into())));
    }
}
