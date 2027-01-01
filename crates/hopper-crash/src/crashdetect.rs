//! Which mods a game crash involves, read from what Minecraft, the mod
//! loader and Java write themselves: the crash report, `logs/latest.log`
//! and Java's own crash file (`hs_err_pid*.log`). See
//! `design/crash-detection.md`.
//!
//! The signals:
//! - NeoForge's "Mod loading issue for: <id>" blocks (with the mod's file
//!   and the loader's own failure message): certain;
//! - the exception's stack frames, which NeoForge and Forge print with the
//!   mod and its jar (`at TRANSFORMER/<id>@<ver>/… ~[<jar>%23…]`): the first
//!   mod frame is likely, the mods that led to it possible;
//! - Mixin's "Mixin apply for mod <id> failed" lines: likely;
//! - Fabric and Quilt: the loader's "Mod 'Name' (id) … requires …" lines
//!   (certain); stack frames carry no jar there, so a frame's class is
//!   matched to the jar that has its package (see [`PackageIndex`]), and a
//!   mixin's injected method names its mod (`handler$…$modid$…`);
//! - missing dependencies the loader names, to install;
//! - `OutOfMemoryError` and a Java crash file: a note, no mod.

use crate::pattern::{re, Regex};
use serde::Serialize;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

pub use crate::crashcard::{Certainty, Changed, Crash, CrashKind, Fact, Partner, Stopped, Suspect, Switch};
pub use crate::crashverdict::{Candidate, Card, ChangeEntry, ChangeKind, Changes, Check, Evidence, Excerpt, KnockOns, LogLine, ModNow, ModRef, Stage, Sureness, Verdict, card_with, changes_since, crash_texts, CrashNotice, crash_notice, verdict_line};

/// What the rules get from the app for a folder: what its jars say, its
/// History, when its mods were added, and the config settings that work
/// around a crash. The rules ask only once a crash needs them.
pub struct Env<'a> {
    pub facts: &'a dyn crate::modfacts::ModFacts,
    /// The folder's History.
    pub history: &'a dyn Fn(&Path) -> Vec<crate::crashengine::HistorySet>,
    /// When each jar was added (file name -> seconds), as the instance noted.
    pub added: &'a dyn Fn(&Path) -> std::collections::HashMap<String, i64>,
    /// For (folder, report, log, suspects, server): the settings that work
    /// around the crash as the crash had them, and those changed since.
    pub switches: &'a dyn Fn(&Path, &str, &str, &[Suspect], bool) -> (Vec<Switch>, Vec<Switch>),
    /// Whether a mod's older copy (or History's note for it) is still kept.
    pub kept: &'a dyn Fn(&Path) -> bool,
}

impl Env<'_> {
    /// The same, asking `facts` for what the jars say (a [`crate::modfacts::Memo`] of `self.facts`).
    pub(crate) fn with_facts<'b>(&'b self, facts: &'b dyn crate::modfacts::ModFacts) -> Env<'b> {
        Env { facts, history: self.history, added: self.added, switches: self.switches, kept: self.kept }
    }
}

/// Kept beside the instance until the next game that ends normally.
pub const FILE: &str = ".hopper-crash.json";

/// When games here last worked (seconds since the epoch), beside the
/// instance: a line per run, oldest first. A game's line is when it ended
/// without a crash. A server's is when it started, once it said "Done (",
/// then when that run ended (`open` until then).
pub const GOOD_RUN_FILE: &str = ".hopper-good-run";

/// One line of [`GOOD_RUN_FILE`].
#[derive(Clone, Copy, PartialEq)]
struct GoodRun {
    at: i64,
    /// A server's run: when it ended (`i64::MAX` while it runs). A crash up to
    /// then is this run's own, so what led to it changed before `at`.
    until: Option<i64>,
}

/// Notes that a game here just ended normally: what's added or updated after
/// it is new since the last game that worked.
pub fn mark_good_run(root: &Path) {
    let mut runs = good_runs(root);
    runs.push(GoodRun { at: crate::time::now(), until: None });
    save_good_runs(root, &runs);
}

/// Notes that the server's start at `started` worked, whatever happens when
/// it closes. Once per start: a restarted Hopper reads the console again.
pub fn mark_good_start(root: &Path, started: i64) {
    let mut runs = good_runs(root);
    if runs.iter().any(|r| r.at == started && r.until.is_some()) {
        return;
    }
    runs.push(GoodRun { at: started, until: Some(i64::MAX) });
    save_good_runs(root, &runs);
}

/// Notes that the server's run that began at `started` has ended (nothing to
/// note when it never finished starting).
pub fn good_start_ended(root: &Path, started: i64) {
    let mut runs = good_runs(root);
    let Some(r) = runs.iter_mut().find(|r| r.at == started && r.until == Some(i64::MAX)) else { return };
    r.until = Some(crate::time::now());
    save_good_runs(root, &runs);
}

/// Keeps the last [`GOOD_RUNS_KEPT`], so an older crash still finds the good
/// start before it.
fn save_good_runs(root: &Path, runs: &[GoodRun]) {
    let from = runs.len().saturating_sub(GOOD_RUNS_KEPT);
    let text: Vec<String> = runs[from..]
        .iter()
        .map(|r| match r.until {
            None => r.at.to_string(),
            Some(i64::MAX) => format!("{} open", r.at),
            Some(t) => format!("{} {t}", r.at),
        })
        .collect();
    let _ = fs::write(root.join(GOOD_RUN_FILE), text.join("\n"));
}

/// Whether the run that began at `started` (seconds since the epoch) got as
/// far as the title screen. A game that hung, was closed while loading or
/// failed without a crash report didn't work, though nothing names a crash.
/// A game where a mod failed to load still gets as far as the sounds, and
/// says it's in a "broken mod state": that start didn't work either.
pub fn reached_title(root: &Path, started: i64) -> bool {
    let log = root.join("logs").join("latest.log");
    let this_run = fs::metadata(&log)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .is_some_and(|t| t.as_secs() as i64 >= started);
    let Ok(file) = fs::File::open(&log) else { return false };
    if !this_run {
        return false;
    }
    let mut title = false;
    for line in std::io::BufRead::split(std::io::BufReader::new(file), b'\n').map_while(Result::ok) {
        let l = String::from_utf8_lossy(&line);
        if l.contains("to a broken mod state") {
            return false;
        }
        // The second is for a PC with no sound device.
        title |= l.contains("Sound engine started") || l.contains("textures/atlas/blocks.png-atlas");
    }
    title
}

/// How many good starts [`GOOD_RUN_FILE`] remembers.
const GOOD_RUNS_KEPT: usize = 20;

/// Every good start noted, oldest first (a file from before the list has one).
fn good_runs(root: &Path) -> Vec<GoodRun> {
    let line = |l: &str| {
        let mut w = l.split_whitespace();
        let at = w.next()?.parse().ok()?;
        let until = w.next().map(|t| t.parse().unwrap_or(i64::MAX));
        Some(GoodRun { at, until })
    };
    fs::read_to_string(root.join(GOOD_RUN_FILE)).unwrap_or_default().lines().filter_map(line).collect()
}

/// The last good start before `t` (a crash's time), not counting the run
/// that crashed.
pub fn good_run_before(root: &Path, t: i64) -> Option<i64> {
    good_runs(root).into_iter().filter(|g| g.at > 0 && g.at < t && g.until.is_none_or(|u| u < t)).map(|g| g.at).max()
}

/// Where "what changed" starts for a crash at `before`: the last good
/// start before it, or two weeks back when Hopper never saw one.
pub fn changes_from(root: &Path, before: i64) -> i64 {
    good_run_before(root, before).unwrap_or(before - RECENT)
}

/// The quiet line under a crash card whose report only has a follow-up
/// error, saying where the cause shown came from. `None` when the report
/// isn't one, or nothing better than it was found (its advice says so).
pub fn follow_up_note(c: &Crash) -> Option<String> {
    if !c.follow_up || c.suspects.is_empty() {
        return None;
    }
    let what = if c.server { "server" } else { "game" };
    let first = format!("This report only has a follow-up error, from when the loader undid the {what}'s registries.");
    Some(match &c.log_file {
        Some(f) => format!("{first} The cause above comes from the log of that start ({f})."),
        None => format!("{first} The cause above comes from the log of that start."),
    })
}

/// `-- Mod loading issue for: somemod --` (NeoForge), `-- MOD somemod --`
/// (Forge's list of mods that failed).
static LOADING_ISSUE: LazyLock<Regex> =
    LazyLock::new(|| re(r"^-- (?:Mod loading issue for: ([\w.-]+)|MOD ([\w.-]+)) --"));
/// `Mod file: /G:/…/mods/somemod-1.0.jar`
static MOD_FILE: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)^\s*Mod file:\s*.*?([^\\/]+\.jar)\s*$"));
/// `at TRANSFORMER/somemod@1.0/com.x.Y.z(Y.java:1) ~[somemod-1.0.jar%23123!/:1.0]`
static FRAME: LazyLock<Regex> =
    LazyLock::new(|| re(r"^\s*at\s+(?:[\w-]+/)?(?:([\w.-]+)@[^/\s]+/)?\S+\(.*?\)\s*~?\[([^\]%!]+?\.jar)"));
/// NeoForge's list under `ModLoadingException: Loading errors encountered:`
/// `- Mystical Agriculture Plus (mysticalagricultureplus) encountered an error while dispatching the …Event event`
static LOADING_ERROR: LazyLock<Regex> =
    LazyLock::new(|| re(r"^\s*-\s+.+?\s\(([a-z][\w.-]*)\)\s+encountered an error\b(?:.*?\b(\w+?)(?:Event)? event)?"));

/// Mixin's own message.
static MIXIN_FAILED: LazyLock<Regex> = LazyLock::new(|| re(r"Mixin apply for mod ([\w.-]+) failed"));
/// A change that found nothing to attach to (an `InjectionError`, in the
/// cause chain under the loader's line for whichever mod was loading):
/// `Critical injection failure: Callback method x in a.mixins.json:AMixin from mod a failed injection check, (0/1) succeeded. Scanned 0 target(s).`
static MIXIN_INJECT: LazyLock<Regex> = LazyLock::new(|| {
    re(r"Critical injection failure: .*? in [\w.-]+\.json:[\w$.]+ from mod ([\w.-]+) .*?(?:Scanned 0 target|could not find any targets)")
});
/// [`MIXIN_INJECT`]'s mixin and mod: `in a.mixins.json:client.BMixin from mod a`.
static INJECT_IN: LazyLock<Regex> = LazyLock::new(|| {
    re(r"Critical injection failure: .*? in [\w.-]+\.json:([\w$.]+) from mod ([\w.-]+) .*?(?:Scanned 0 target|could not find any targets)")
});
/// A mod that cancels or rewrites other mods' mixins says so under its own
/// log name: `[asyncparticles-member-canceller/]: Cancelled mixin method a.B;c by …`.
static MIXIN_CANCELLER: LazyLock<Regex> =
    LazyLock::new(|| re(r"\[([a-z][\w.]*)-(?:member-canceller|class-adjuster)/\]: (Cancelled mixin(?: method)? \S+)"));
/// The error a failed mixin throws, in the crash's cause chain:
/// `MixinApplyError: Mixin [x.mixins.json:AMixin from mod x] from phase [DEFAULT] in config [x.mixins.json] FAILED during APPLY`
static MIXIN_ERROR: LazyLock<Regex> =
    LazyLock::new(|| re(r"Mixin \[[^\]]*? from mod ([\w.-]+)\] from phase \[\w+\] in config \[[^\]]+\] FAILED during \w+"));
/// A mixin whose own code points at something that isn't there, found while
/// the game loads the class it changes:
/// `MixinPreProcessorException: Attach error for x.mixins.json:AMixin from mod x during activity: […]`
/// (with `ClassNotFoundException` below it).
static MIXIN_ATTACH: LazyLock<Regex> =
    LazyLock::new(|| re(r"Attach error for [\w.-]+\.json:[\w.$]+ from mod ([\w.-]+)"));
/// What a mod gets when mixin only logged that its change failed to apply.
const MIXIN_WARNED_WHY: &str = "Its changes to the game's code (a mixin) failed to apply.";
/// What a mod gets whose mixin uses a part that isn't there.
const MIXIN_ATTACH_WHY: &str = "Its change to another mod (a mixin) uses a part that isn't there: the mod that has it is missing or is a different version.";
/// What a mod whose mixin threw gets.
pub(crate) const MIXIN_ERROR_WHY: &str = "Its change to the code of the game or another mod (a mixin) didn't fit, so the game stopped. It was likely made for a different version of the mod it changes.";
/// A mixin that couldn't fit because another mod's mixin had already
/// rewritten the same method: `cannot inject into net/x/Y::m()V merged by
/// com.other.mixin.YMixin with priority 1000`.
static MERGED_BY: LazyLock<Regex> = LazyLock::new(|| re(r"cannot inject into \S+ merged by ([\w.$]+) with priority"));
/// What a mod whose mixin clashed with another mod's gets.
const MIXIN_CLASH_WHY: &str = "Its change to the game's code (a mixin) couldn't fit: another mod had already changed the same part. The two don't work together, so one of them has to go.";
/// What a mod gets whose mixin only wraps the game's step the error came
/// from ([`walk`]).
const HANDED_ON_WHY: &str = "Its change to the game's code (a mixin) only wraps this step of the game. The error came from inside the game's own step, after its code had passed it on, so it's unlikely the cause.";
/// What a mod gets whose code had another error earlier in the same game,
/// not the one in the report ([`analyze`]).
const EARLIER_ERROR_WHY: &str = "Its code had an error earlier in this game (it's in the game log), not the one that stopped the game. That earlier error may have left something half done.";

/// Config events the game sends after it has loaded: a server sending its
/// config as you join (`Reloading`), or the game closing (`Unloading`). A
/// mod that fails one of these didn't stop the game from loading.
fn after_loading_event(line: &str) -> bool {
    line.contains("ModConfigEvent$Reloading") || line.contains("ModConfigEvent$Unloading")
}

/// Mod ids that are the game or the loader, not a mod someone installed.
pub(crate) const NOT_MODS: [&str; 7] = ["minecraft", "neoforge", "forge", "fml", "fml_loader", "fabricloader", "java"];

/// Whether an id a crash says is missing is the game, its loader or Java:
/// that is set in the loader settings, not installed from a mod site.
pub fn is_loader_id(id: &str) -> bool {
    NOT_MODS.contains(&id) || id == "quilt_loader"
}

/// Where a mod id a crash says is missing stands now, in the mods folder.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum NeedStatus {
    /// An enabled jar provides it: it was installed since the crash.
    Installed,
    /// The game, the loader or Java.
    Loader,
    /// Nothing provides it yet: it can be installed.
    Missing,
}

/// [`NeedStatus`] of mod id `id` in `mods`. Only jars named like the id are
/// opened (a pack has hundreds), then asked what they provide, so a mod
/// whose jar is named otherwise still counts as missing here, as on desktop.
pub fn need_status(mods: &Path, id: &str) -> NeedStatus {
    if is_loader_id(id) {
        return NeedStatus::Loader;
    }
    let loose = |s: &str| s.to_lowercase().replace(['_', '-'], "");
    let want = loose(id);
    let have = fs::read_dir(mods).into_iter().flatten().flatten().any(|e| {
        let n = e.file_name().to_string_lossy().into_owned();
        n.ends_with(".jar") && loose(&n).contains(&want) && crate::modjar::provides(&e.path()).iter().any(|p| p == id)
    });
    if have { NeedStatus::Installed } else { NeedStatus::Missing }
}

/// [`need_status`] for every mod id the crash's suspects say is missing.
pub fn need_statuses(mods: &Path, c: &Crash) -> std::collections::BTreeMap<String, NeedStatus> {
    let mut out = std::collections::BTreeMap::new();
    for (id, _) in c.suspects.iter().flat_map(|s| s.needs.iter()) {
        if !out.contains_key(id) {
            out.insert(id.clone(), need_status(mods, id));
        }
    }
    out
}

/// One finding in a crash text, before it's matched to the instance.
#[derive(Clone, Debug, PartialEq)]
pub struct Raw {
    pub mod_id: String,
    pub jar: String,
    pub certainty: Certainty,
    pub why: String,
    /// A frame's class, when the frame names no jar (Fabric): matched to a
    /// jar by its package.
    pub class: String,
    /// (missing mod id, versions).
    pub needs: Vec<(String, String)>,
}

/// The findings in a crash report or log, most certain first, one per mod.
pub fn signals(text: &str) -> Vec<Raw> {
    let mut out: Vec<Raw> = Vec::new();
    let lines: Vec<&str> = text.lines().collect();

    // NeoForge's loading issues: the mod, its file and the loader's reason.
    for (i, l) in lines.iter().enumerate() {
        let Some(m) = LOADING_ISSUE.captures(l.trim_start()) else { continue };
        let Some(id) = m.get(1).or(m.get(2)).map(|g| g.as_str().to_string()) else { continue };
        let mut jar = String::new();
        let mut why = String::new();
        for (k, l) in lines.iter().enumerate().skip(i + 1).take(30) {
            let t = l.trim();
            if t.starts_with("-- ") {
                break;
            }
            if let Some(f) = MOD_FILE.captures(l) {
                jar = f[1].to_string();
            } else if let Some(msg) = t.strip_prefix("Failure message:") {
                why = msg.trim().to_string();
                // The message goes on in deeper-indented lines.
                for more in lines.iter().skip(k + 1).take(4) {
                    let m = more.trim();
                    if m.is_empty() || m.contains(':') && !more.starts_with("\t\t") {
                        break;
                    }
                    // Each line is its own sentence.
                    if !why.ends_with(['.', '!', ':']) {
                        why.push('.');
                    }
                    why.push(' ');
                    why.push_str(m);
                }
            }
        }
        add(
            &mut out,
            Raw {
                mod_id: id,
                jar,
                certainty: Certainty::Certain,
                needs: needs_in(&why),
                why: if why.is_empty() {
                    "The loader couldn't load it.".into()
                } else {
                    format!("The loader couldn't load it: {why}")
                },
                class: String::new(),
            },
        );
    }

    // NeoForge's list of mods whose own event handlers threw: the loader
    // names them, so the stack below is only how the event got there.
    let mut named = String::new();
    for (i, l) in lines.iter().enumerate() {
        let Some(m) = LOADING_ERROR.captures(l) else { continue };
        if after_loading_event(l) {
            continue;
        }
        let id = m[1].to_string();
        let error = lines
            .get(i + 1)
            .map(|n| n.trim())
            .filter(|n| !n.is_empty() && !n.starts_with("at ") && !n.starts_with("- "))
            .map(|n| cut(n.strip_prefix("java.lang.").unwrap_or(n), 200))
            .unwrap_or_default();
        let during = m.get(2).map(|e| format!(" while the game ran its {} step", e.as_str())).unwrap_or_default();
        // A known error, in its own mod's handler: said plainly. (A library
        // named here gets a second look at the log's trace, in `analyze`.)
        let known = Some(&error).filter(|_| !crate::crashtrace::is_pass_through(&id)).and_then(|e| crate::crashtrace::explain(e));
        let why = if let Some(k) = known {
            k
        } else if error.is_empty() {
            format!("The loader says it failed{during}.")
        } else {
            format!("The loader says it failed{during}: {error}")
        };
        if named.is_empty() {
            named = id.clone();
        }
        add(&mut out, Raw { mod_id: id, jar: String::new(), certainty: Certainty::Certain, why, class: String::new(), needs: Vec::new() });
    }

    // A mixin that threw while the game changed a class: that is the
    // crash. The mods in the stack only loaded the class it changes.
    // The loader names the mod whose step loaded the class, so the mixin's
    // mod is the one the rest of the stack is explained by.
    let mut mixin_named = false;
    let merged_by = lines.iter().find_map(|l| MERGED_BY.captures(l)).map(|m| m[1].to_string());
    for l in &lines {
        let (m, attach) = match (MIXIN_ERROR.captures(l), MIXIN_ATTACH.captures(l)) {
            (Some(m), _) => (m, false),
            (None, Some(m)) => (m, true),
            (None, None) => continue,
        };
        let id = m[1].to_string();
        if !mixin_named {
            named = id.clone();
            mixin_named = true;
        }
        let why = if attach {
            MIXIN_ATTACH_WHY
        } else if merged_by.is_some() {
            MIXIN_CLASH_WHY
        } else {
            MIXIN_ERROR_WHY
        };
        add(&mut out, Raw { mod_id: id, jar: String::new(), certainty: Certainty::Certain, why: why.into(), class: String::new(), needs: Vec::new() });
    }
    // The mod whose mixin got to the method first is the other half of the
    // clash: often the one just added. Its jar is found by the class's package.
    if let Some(class) = &merged_by
        && let Some(culprit) = mixin_culprit(&lines)
    {
        let why = format!("Its change to the game's code (a mixin) changed the same part first, so {culprit}'s change couldn't fit. The two don't work together.");
        out.push(Raw { mod_id: String::new(), jar: String::new(), certainty: Certainty::Likely, why, class: class.clone(), needs: Vec::new() });
    }

    // The exception's own trace: the first stack ([`in_trace`]).
    if let Some(start) = lines.iter().position(|l| FRAME.is_match(l)) {
        let frames: Vec<&str> = lines[start..].iter().take_while(|l| in_trace(l)).copied().collect();
        walk(&frames, &named, mixin_named, true, &mut out);
    }

    // Mixin's failures.
    for l in &lines {
        if let Some(m) = MIXIN_FAILED.captures(l) {
            add(
                &mut out,
                Raw {
                    mod_id: m[1].to_string(),
                    jar: String::new(),
                    certainty: Certainty::Likely,
                    why: MIXIN_WARNED_WHY.into(),
                    class: String::new(),
                    needs: Vec::new(),
                },
            );
        }
    }
    // The loader's and Java's own messages with a known cause.
    let mut known = Vec::new();
    crate::crashsigs::mod_signals(&lines, &mut known);
    let error = crate::crashtrace::report_error(text);
    if let Some(owner) = error.as_deref().and_then(crate::crashsigs::missing_owner) {
        known.push(owner);
    }
    for r in known {
        if r.class.is_empty() {
            add(&mut out, r);
        } else {
            out.push(r);
        }
    }
    // A mod and the code it works with that don't fit (an event fired
    // wrong, a type or method that changed), and what the player was doing.
    if let Some(error) = &error {
        let frames = crate::crashtrace::frames_after(text, error);
        crate::crashsigs::mismatch_signals(error, &frames, &mut out);
        if let Some(a) = crate::crashtrace::player_action(&frames) {
            for r in out.iter_mut().filter(|r| r.why == "The error happened in its code.") {
                r.why = format!("The error happened in its code{}.", a.phrase());
            }
        }
    }
    fabric_signals(&lines, &mut out);
    // The watchdog's own stack is only the watchdog: where the server was
    // stuck is in the thread dump.
    if !after_stop(text) && lines.iter().take(60).any(|l| l.trim() == "Description: Watching Server") {
        stuck_tick(&lines, &mut out);
    }
    blame_the_mixin(&mut out, text);
    out.sort_by_key(|r| r.certainty);
    out
}

/// The mods in one stack trace, from the throw down. The first mod's code
/// is where it happened (likely) unless the loader already named a mod;
/// the mods further down only led there (possible). A library that runs
/// other mods' code ([`crate::crashtrace::is_pass_through`]) doesn't take
/// the blame from a mod further down: the error only passed through it.
/// It is the likely one only when no other mod is in the trace.
/// `need_jar`: only frames that print their jar count (a mod's mixins
/// always do). A log's own copy of the crash's error passes false: its
/// first copy prints no jars.
fn walk(frames: &[&str], named: &str, mixin_named: bool, need_jar: bool, out: &mut Vec<Raw>) {
    // With a mod already named by the loader, the mods in the stack
    // only set the event off.
    let mut first = named.is_empty();
    let mut first_name = named.to_string();
    // Libraries met before the first mod: placed once it is known.
    let mut held: Vec<Raw> = Vec::new();
    // Mods that wrap a step of the game's here (a mixin redirect or
    // wrapper): every call of that step runs through them, so they are on
    // the way to the error, not its cause.
    let wrappers: Vec<String> = frames.iter().filter_map(|l| MIXIN_METHOD.captures(l).map(|m| m[1].to_string())).collect();
    // The last frame found to only hand the game's step on (see below).
    let mut handed_on: Option<usize> = None;
    for (i, l) in frames.iter().enumerate() {
        // A mod's change to the game's own code (a mixin) runs in the
        // game's frames: `Minecraft.handler$jip000$omegaconfig$onReturn`.
        let (id, jar, mixin) = if let Some(mx) = MIXIN_METHOD.captures(l) {
            (mx[1].to_string(), String::new(), true)
        } else if let Some((id, jar)) = crate::crashtrace::frame_mod(l).filter(|(_, jar)| !need_jar || !jar.is_empty()) {
            (id, jar, false)
        } else {
            continue;
        };
        if NOT_MODS.contains(&id.as_str()) || is_loader_jar(&jar) {
            continue;
        }
        // Fast Events replaces the loader's event bus: passing an event on
        // to the mod that failed is no part in the failure.
        if !first && jar.starts_with("fastevents-") {
            continue;
        }
        if out.iter().chain(&held).any(|r| if mixin { r.mod_id == id } else { same(r, &id, &jar) }) {
            continue;
        }
        // A wrapper (`wrapOperation`) right under the call of the step it
        // wraps (`mixinextras$bridge$…`, or another wrapper doing the same):
        // its code had already handed the game's own step on, and the error
        // came from inside that step. A frame timer around the whole frame
        // is on every drawing error's trace like this.
        let wraps = l.contains(".wrapOperation$") || l.contains(".wrapMethod$");
        if mixin && wraps && first && named.is_empty() && i > 0 && (frames[i - 1].contains(".mixinextras$bridge$") || handed_on == Some(i - 1)) {
            handed_on = Some(i);
            add(out, Raw { mod_id: id, jar, certainty: Certainty::Possible, why: HANDED_ON_WHY.into(), class: String::new(), needs: Vec::new() });
            continue;
        }
        let what = if mixin { "Its change to the game's code (a mixin)" } else { "Its code" };
        if first && crate::crashtrace::is_pass_through(&id) {
            held.push(Raw { mod_id: id, jar, certainty: Certainty::Possible, why: what.into(), class: String::new(), needs: Vec::new() });
            continue;
        }
        let name = if id.is_empty() { jar.clone() } else { id.clone() };
        let (certainty, why) = if first {
            first_name = name.clone();
            let why = if mixin { "Its change to the game's code (a mixin) was running when it crashed." } else { "The error happened in its code." };
            (Certainty::Likely, why.to_string())
        } else {
            let why = if named.is_empty() && wrappers.iter().any(|w| w.eq_ignore_ascii_case(&id)) {
                format!("It wraps this step of the game (a mixin), so the call went through its code on the way to {first_name}, where the error happened. Involved, but unlikely the cause.")
            } else if named.is_empty() {
                format!("{what} called {first_name}, where the error happened.")
            } else if mixin_named {
                format!("{what} was running when {named}'s change failed.")
            } else if mixin {
                format!("{what} was in the step where {named} failed.")
            } else {
                format!("{what} set off the step where {named} failed.")
            };
            (Certainty::Possible, why)
        };
        add(out, Raw { mod_id: id, jar, certainty, why, class: String::new(), needs: Vec::new() });
        if first {
            for mut h in held.drain(..) {
                h.why = format!("A library: the error passed through its code, but {name} called it there and is more likely the cause.");
                add(out, h);
            }
        }
        first = false;
    }
    // Only libraries: the first is where it happened.
    let mut held = held.into_iter();
    if let Some(mut h) = held.next() {
        let lib = if h.mod_id.is_empty() { h.jar.clone() } else { h.mod_id.clone() };
        h.certainty = Certainty::Likely;
        h.why = "The error happened in its code.".into();
        add(out, h);
        for mut h in held {
            h.why = format!("{} called {lib}, where the error happened.", h.why);
            add(out, h);
        }
    }
}

/// When the crash report's trace names no mod of its own, or the loader
/// names a library that only passed an event on, the game log's full trace
/// of the same error says whose code threw: the first mod inside the
/// library's frames. It is certain when the loader named the library in
/// its place; the library drops to possible. `log` is the game log; `debug`
/// reads `debug.log`, asked only when the game log has no such trace.
fn blame_inside(raws: &mut Vec<Raw>, text: &str, log: &str, debug: &dyn Fn() -> Option<String>) {
    let Some(error) = crate::crashtrace::report_error(text) else { return };
    let lines: Vec<&str> = text.lines().collect();
    let named = lines.iter().filter(|l| !after_loading_event(l)).find_map(|l| LOADING_ERROR.captures(l).map(|m| m[1].to_string()));
    let dispatcher = named.as_deref().is_some_and(crate::crashtrace::is_pass_through);
    // The report's trace already names a mod that isn't a library.
    let own = lines.iter().position(|l| FRAME.is_match(l)).is_some_and(|start| {
        lines[start..].iter().take_while(|l| !l.trim().is_empty()).any(|l| {
            let id = MIXIN_METHOD
                .captures(l)
                .map(|m| m[1].to_string())
                .or_else(|| crate::crashtrace::frame_mod(l).filter(|(_, jar)| !is_loader_jar(jar)).map(|(id, jar)| if id.is_empty() { jar } else { id }));
            id.is_some_and(|id| !NOT_MODS.contains(&id.as_str()) && !crate::crashtrace::is_pass_through(&id))
        })
    });
    if !dispatcher && (named.is_some() || own) {
        return;
    }
    let own_trace = |log: &str| crate::crashtrace::trace_of(log, &error).map(|b| b.iter().map(|l| l.to_string()).collect::<Vec<_>>());
    let Some(block) = own_trace(log).or_else(|| debug().and_then(|d| own_trace(&d))) else { return };
    let block: Vec<&str> = block.iter().map(String::as_str).collect();
    let mut found = Vec::new();
    walk(&block, "", false, false, &mut found);
    let Some(culprit) = found
        .iter()
        .find(|r| r.certainty == Certainty::Likely && !crate::crashtrace::is_pass_through(&r.mod_id))
        .map(|r| if r.mod_id.is_empty() { r.jar.clone() } else { r.mod_id.clone() })
    else {
        return;
    };
    for mut r in found {
        if r.certainty == Certainty::Likely {
            r.certainty = if dispatcher { Certainty::Certain } else { Certainty::Likely };
            r.why = crate::crashtrace::explain(&error).unwrap_or_else(|| match &named {
                Some(n) => format!("The loader names {n} for this, but the error happened in this mod's code, which {n} was running."),
                None => "The error happened in its code (the game log has the full trace).".into(),
            });
        }
        add(raws, r);
    }
    if let Some(n) = named.filter(|_| dispatcher) {
        for r in raws.iter_mut().filter(|r| r.mod_id.eq_ignore_ascii_case(&n)) {
            r.certainty = Certainty::Possible;
            r.why = format!("The loader names it, but it only passed the game's event on: the error came from {culprit} when it ran.");
        }
        // The rest of the report's mods were in the step where that mod failed.
        for r in raws.iter_mut().filter(|r| !r.mod_id.eq_ignore_ascii_case(&n)) {
            r.why = r.why.replace(&format!(" {n} failed"), &format!(" {culprit} failed"));
        }
    }
}

/// Whether the game log's first trace (the one [`signals`] reads) is of
/// another error than the report's, while the report has a trace of its
/// own: an earlier error of the same game, which the game went on after.
fn earlier_log_error(text: &str, log: &str) -> bool {
    let Some(error) = crate::crashtrace::report_error(text) else { return false };
    if !text.lines().any(|l| FRAME.is_match(l)) {
        return false;
    }
    let lines: Vec<&str> = log.lines().collect();
    let Some(start) = lines.iter().position(|l| FRAME.is_match(l)) else { return false };
    let above = lines[..start].iter().rev().find(|l| {
        let t = l.trim_start();
        !t.starts_with("at ") && !t.starts_with("...")
    });
    above.is_some_and(|l| l.trim() != error.trim())
}

/// Whether a line still belongs to the stack trace it follows: a report's
/// ends at a blank line or its details, a log's at the next log line
/// (`[15Dec2026 17:18:52.320] [Render thread/WARN] …`). Game logs have
/// almost no blank lines, so without that the "first" trace ran on through
/// every later error of the game.
fn in_trace(l: &str) -> bool {
    !l.trim().is_empty() && !l.starts_with("A detailed") && !l.starts_with('[')
}

/// Whether a reason is [`walk`]'s for the first mod in a trace.
fn is_trace_why(why: &str) -> bool {
    why.starts_with("The error happened in its code") || why == "Its change to the game's code (a mixin) was running when it crashed."
}

/// The mod whose mixin failed to apply, if one did.
fn mixin_culprit(lines: &[&str]) -> Option<String> {
    lines
        .iter()
        .find_map(|l| MIXIN_ERROR.captures(l))
        .or_else(|| lines.iter().find_map(|l| MIXIN_ATTACH.captures(l)))
        .or_else(|| lines.iter().find_map(|l| MIXIN_FAILED.captures(l)))
        .map(|m| m[1].to_string())
}

/// The mods the loader names whose failure was only a mixin error
/// (`MixinTransformerError`): the game was loading a class for their setup
/// step when another mod's change to that class failed.
fn mixin_victims(lines: &[&str]) -> Vec<String> {
    let mut out = Vec::new();
    for (i, l) in lines.iter().enumerate() {
        if let Some(m) = LOADING_ISSUE.captures(l.trim_start()) {
            let Some(id) = m.get(1).or(m.get(2)) else { continue };
            let block = lines[i + 1..].iter().take_while(|l| !l.trim_start().starts_with("-- "));
            if block.take(400).any(|l| l.contains("MixinTransformerError")) {
                out.push(id.as_str().to_string());
            }
        } else if let Some(m) = LOADING_ERROR.captures(l)
            && lines.get(i + 1).is_some_and(|n| n.contains("MixinTransformerError"))
        {
            out.push(m[1].to_string());
        }
    }
    out
}

/// (mod the loader names, mod whose change found nothing to attach to):
/// `Failed to create mod instance. ModID: x` with a `MixinTransformerError`
/// right under it and the failed injection in its "Caused by" chain.
fn injection_victims(lines: &[&str]) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for (i, l) in lines.iter().enumerate() {
        let Some(c) = LOAD_FAILED.captures(l) else { continue };
        let Some(id) = (1..=4).find_map(|g| c.get(g)).map(|g| g.as_str().to_string()) else { continue };
        if !lines.get(i + 1).is_some_and(|n| n.contains("MixinTransformerError")) {
            continue;
        }
        // Up to the next log entry (they start with a time in brackets).
        let owner = lines[i + 1..].iter().take(400).take_while(|n| !n.starts_with('[')).find_map(|n| MIXIN_INJECT.captures(n)).map(|m| m[1].to_string());
        if let Some(owner) = owner {
            out.push((id, owner));
        }
    }
    out
}

/// The class a mixin's name says it changes, to compare mixins of two mods:
/// `client.ParticleEngineMixin`, `MixinParticleEngine` and
/// `a.b.ParticleEngineMixin;m;(…)V` all give `particleengine`.
fn mixin_stem(name: &str) -> String {
    let name = name.split(';').next().unwrap_or(name);
    let last = name.rsplit(['.', ':']).next().unwrap_or(name);
    let last = last.split('$').next().unwrap_or(last);
    let last = last.strip_prefix("Mixin").unwrap_or(last);
    let last = last.strip_suffix("Mixin").unwrap_or(last);
    last.trim_matches('_').to_ascii_lowercase()
}

/// A mod that cancels other mods' mixins, when a mixin of another mod found
/// nothing to attach to: what it rewrote isn't there for the others. Only
/// a cancelled mixin for the same class counts (by name): a rewrite of
/// another class doesn't explain it.
fn blame_cancellers(raws: &mut Vec<Raw>, text: &str, owns: Owns) {
    let failed: Vec<(String, String)> =
        text.lines().filter_map(|l| INJECT_IN.captures(l)).map(|m| (m[2].to_string(), mixin_stem(&m[1]))).filter(|(_, s)| !s.is_empty()).collect();
    if failed.is_empty() {
        return;
    }
    for l in text.lines() {
        let Some(c) = MIXIN_CANCELLER.captures(l) else { continue };
        let id = c[1].to_string();
        let cancelled = c[2].rsplit(' ').next().unwrap_or(&c[2]);
        let Some((owner, _)) = failed.iter().find(|(o, s)| !id.eq_ignore_ascii_case(o) && *s == mixin_stem(cancelled)) else { continue };
        if owns(&id).is_none() || raws.iter().any(|r| r.mod_id.eq_ignore_ascii_case(&id)) {
            continue;
        }
        let what = cut(c[2].split(';').next().unwrap_or(&c[2]), 120);
        let why = format!(
            "It cancels or rewrites other mods' changes to the game's code (\"{what}\") and {owner}'s change to the same code found nothing to attach to. That is what a rewrite leaves behind, and it can happen after either mod updates."
        );
        add(raws, Raw { mod_id: id, jar: String::new(), certainty: Certainty::Likely, why, class: String::new(), needs: Vec::new() });
    }
}

/// A mixin that failed is the crash, even when the loader names another
/// mod: that mod only asked for the class the mixin changes. It drops to
/// possible so it isn't turned off for nothing.
fn blame_the_mixin(raws: &mut [Raw], text: &str) {
    let lines: Vec<&str> = text.lines().collect();
    // A mod whose load the loader names, with another mod's injection
    // failing under it: that mod only had the class loaded for it.
    for (victim, owner) in injection_victims(&lines) {
        for r in raws.iter_mut().filter(|r| r.certainty < Certainty::Possible && r.mod_id.eq_ignore_ascii_case(&victim) && !r.mod_id.eq_ignore_ascii_case(&owner)) {
            r.certainty = Certainty::Possible;
            r.why = format!(
                "The loader names it, but it didn't fail itself: the game was loading a part it needs when {owner}'s change to that part (a mixin) found nothing to attach to."
            );
        }
        // Mods after it said they came after it failing: it was the owner's change.
        let (from, to) = (format!(" {victim} had already failed"), format!(" {owner}'s change to the game's code had already failed"));
        let (from2, to2) = (format!("from {victim} failing first"), format!("from {owner}'s change failing first"));
        for r in raws.iter_mut() {
            r.why = r.why.replace(&from, &to).replace(&from2, &to2);
        }
    }
    let Some(culprit) = mixin_culprit(&lines) else { return };
    let victims = mixin_victims(&lines);
    for r in raws.iter_mut() {
        if r.certainty < Certainty::Possible
            && !r.mod_id.eq_ignore_ascii_case(&culprit)
            && victims.iter().any(|v| r.mod_id.eq_ignore_ascii_case(v))
        {
            r.certainty = Certainty::Possible;
            r.why = format!(
                "The loader names it, but it didn't fail itself: the game was loading a part it needs when {culprit}'s change to that part (a mixin) failed."
            );
        }
    }
}

/// `- Mod 'Sodium Extra' (sodium-extra) 0.5.1 requires version 0.5.0 of mod 'Sodium' (sodium), …`
static FABRIC_MOD: LazyLock<Regex> =
    LazyLock::new(|| re(r"Mod '[^']+' \(([\w.-]+)\) \S+ (requires|is incompatible with|conflicts with|breaks) (.+)$"));
/// `mod 'Sodium' (sodium)` inside such a line.
static FABRIC_OTHER: LazyLock<Regex> = LazyLock::new(|| re(r"mod '[^']+' \(([\w.-]+)\)"));
/// A frame with no jar: `at com.x.Y.z(Y.java:1)` (any module prefix). A
/// lambda's frame (`com.x.Y$$Lambda/0x…`) counts as its class's.
static PLAIN_FRAME: LazyLock<Regex> = LazyLock::new(|| {
    re(r"^\s*at\s+(?:[\w.@-]+/)*([\w$]+(?:\.[\w$]+)+?)(?:\$\$Lambda[\w$]*(?:/0x[0-9a-fA-F]+)?)?\.[\w$<>]+\(")
});
/// A mixin's injected method: `handler$zza000$sodium$onRender`.
pub(crate) static MIXIN_METHOD: LazyLock<Regex> = LazyLock::new(|| {
    re(r"\.(?:handler|redirect|modify\w*|wrapOperation|wrapWithCondition|wrapMethod|localvar|constant)\$\w+\$([a-z][\w-]*)\$")
});

/// Classes that are the game, the loaders or common libraries, including
/// mod libraries that only pass other mods' work on (see
/// [`crate::crashtrace::is_pass_through`]).
const LIBRARY_PACKAGES: [&str; 25] = [
    "java.", "javax.", "jdk.", "sun.", "com.sun.", "net.minecraft.", "com.mojang.", "net.fabricmc.",
    "org.quiltmc.", "net.neoforged.", "net.minecraftforge.", "cpw.mods.", "org.spongepowered.", "com.google.",
    "org.apache.", "io.netty.", "it.unimi.", "org.lwjgl.", "dev.architectury.", "net.blay09.mods.balm.",
    "thedarkcolour.kotlinforforge.", "me.shedaniel.clothconfig2.", "me.shedaniel.autoconfig.", "com.llamalad7.mixinextras.",
    "org.embeddedt.modernfix.",
];

/// Fabric and Quilt: the loader's refusals, and the exception's frames,
/// which name no jar there.
fn fabric_signals(lines: &[&str], out: &mut Vec<Raw>) {
    for l in lines {
        let Some(m) = FABRIC_MOD.captures(l) else { continue };
        let rest = m[3].trim_end_matches(['!', '.']).to_string();
        let missing = rest.contains("which is missing");
        let needs = match (missing, FABRIC_OTHER.captures(&rest)) {
            (true, Some(o)) => {
                let versions = rest.split(" of mod ").next().unwrap_or("").trim_start_matches("version ").trim();
                vec![(o[1].to_string(), if versions.starts_with("any") { String::new() } else { versions.to_string() })]
            }
            _ => Vec::new(),
        };
        add(
            out,
            Raw {
                mod_id: m[1].to_string(),
                jar: String::new(),
                certainty: Certainty::Certain,
                why: format!("The loader refused it: it {} {}.", &m[2], strip_names(&rest)),
                class: String::new(),
                needs,
            },
        );
    }
    // The first stack, if its frames name no jar.
    let Some(start) = lines.iter().position(|l| PLAIN_FRAME.is_match(l)) else { return };
    // NeoForge/Forge: handled with the jar names or modules ([`walk`]). Their
    // logs often print frames without a jar, but still in a module.
    let neo = |l: &str| FRAME.is_match(l) || l.contains("at TRANSFORMER/") || l.contains("at MC-BOOTSTRAP/");
    if neo(lines[start]) {
        return;
    }
    // A mod already named as the cause makes these frames only the way there.
    let mut first = out.iter().all(|r| r.certainty == Certainty::Possible);
    for l in lines[start..].iter().take_while(|l| in_trace(l)) {
        if let Some(m) = MIXIN_METHOD.captures(l) {
            add(
                out,
                Raw {
                    mod_id: m[1].to_string(),
                    jar: String::new(),
                    certainty: if first { Certainty::Likely } else { Certainty::Possible },
                    why: "Its change to the game's code (a mixin) was running when it crashed.".into(),
                    class: String::new(),
                    needs: Vec::new(),
                },
            );
            first = false;
            continue;
        }
        let Some(m) = PLAIN_FRAME.captures(l) else { continue };
        let class = m[1].to_string();
        if LIBRARY_PACKAGES.iter().any(|p| class.starts_with(p)) {
            continue;
        }
        out.push(Raw {
            mod_id: String::new(),
            jar: String::new(),
            certainty: if first { Certainty::Likely } else { Certainty::Possible },
            why: if first {
                "The error happened in its code.".into()
            } else {
                "Its code was in the chain that led to the error.".into()
            },
            class,
            needs: Vec::new(),
        });
        first = false;
    }
}

/// A mod this many others need counts as a library.
pub const LIBRARY_MIN: usize = 3;

/// A library (a mod at least [`LIBRARY_MIN`] others need,
/// like Architectury or Cloth Config) is rarely the cause just because the
/// error passed through its code: it does work for the mods that call it.
/// Such a suspect drops to possible, and the first other mod in the chain
/// becomes the likely one. What the loader itself names stays certain.
///
/// A mod whose own id the error names (`twilightforest:knightmetal_shield`
/// from Twilight Forest's code) isn't doing work for another mod there, however
/// many add-ons need it: `named` holds the namespaces the error names.
fn demote_libraries(suspects: &mut [Suspect], dependents: &std::collections::HashMap<String, usize>, ids: &impl Fn(&str) -> Vec<String>, named: &[String]) {
    let own_ids = |s: &Suspect| -> Vec<String> {
        let mut own = ids(&s.file_name);
        if !s.mod_id.is_empty() {
            own.push(s.mod_id.clone());
        }
        own
    };
    let users = |s: &Suspect| -> usize { own_ids(s).iter().map(|i| dependents.get(i).copied().unwrap_or(0)).max().unwrap_or(0) };
    let pass_through = |s: &Suspect| crate::crashtrace::is_pass_through(&s.mod_id) || ids(&s.file_name).iter().any(|i| crate::crashtrace::is_pass_through(i));
    let its_own = |s: &Suspect| own_ids(s).iter().any(|i| named.iter().any(|n| n.eq_ignore_ascii_case(i)));
    let is_library = |s: &Suspect| (users(s) >= LIBRARY_MIN || pass_through(s)) && !its_own(s);
    let mut library: Option<String> = None;
    for s in suspects.iter_mut().filter(|s| s.certainty == Certainty::Likely) {
        let n = users(s);
        if is_library(s) {
            s.certainty = Certainty::Possible;
            s.why = if n >= LIBRARY_MIN {
                format!("A library {n} of your mods use: the error happened in its code, but the mod that used it is more often the cause.")
            } else {
                "A library: the error happened in its code, but the mod that used it is more often the cause.".into()
            };
            library.get_or_insert_with(|| if s.mod_id.is_empty() { s.file_name.clone() } else { s.mod_id.clone() });
        }
    }
    let Some(lib) = library else { return };
    if suspects.iter().any(|s| s.certainty <= Certainty::Likely) {
        return;
    }
    // The first mod in the chain that isn't a library (nor a side note:
    // its code didn't call the library).
    if let Some(s) = suspects.iter_mut().find(|s| s.certainty == Certainty::Possible && !is_library(s) && !side_note(s)) {
        s.certainty = Certainty::Likely;
        s.why = format!("Its code called {lib}, where the error happened: more likely the cause than the library.");
    }
    suspects.sort_by_key(|s| s.certainty);
}

/// "mod 'Sodium' (sodium)" read as "Sodium".
fn strip_names(s: &str) -> String {
    FABRIC_OTHER
        .replace_all(s, |c: &regex::Captures| {
            let whole = &c[0];
            whole.split('\'').nth(1).unwrap_or(whole).to_string()
        })
        .into_owned()
}

/// NeoForge's "Mod x requires y 1.0 or above … Currently, y is not
/// installed": (y, "1.0 or above").
fn needs_in(why: &str) -> Vec<(String, String)> {
    static NEEDS: LazyLock<Regex> =
        LazyLock::new(|| re(r"Mod [\w.-]+ requires ([\w.-]+) (.+?)\.?\s+Currently, ([\w.-]+) is not installed"));
    NEEDS
        .captures_iter(why)
        .filter(|c| c[1] == c[3])
        .map(|c| (c[1].to_string(), c[2].trim().to_string()))
        .collect()
}

/// Which jar has each class package, from the jars' file lists: a package
/// in more than one jar (a shaded library) belongs to none. A jar turned
/// off is asked only when no jar that's on has the package. Kept in
/// [`crate::modindex`]'s cache beside the instance.
#[derive(Default)]
pub struct PackageIndex(crate::modindex::ModIndex);

impl PackageIndex {
    /// The file list of each jar in `dir` named in `mods` (read again only
    /// for jars that changed since the last crash).
    pub fn build(dir: &Path, mods: &[String]) -> Self {
        Self(crate::modindex::ModIndex::load_dir(dir.parent().unwrap_or(dir), dir, mods))
    }

    /// The jar a class (`com.x.Y$Z`) is in.
    pub fn jar_of(&self, class: &str) -> Option<&str> {
        self.0.jar_of_class(class)
    }
}

fn same(r: &Raw, id: &str, jar: &str) -> bool {
    (!id.is_empty() && r.mod_id.eq_ignore_ascii_case(id)) || (!jar.is_empty() && r.jar.eq_ignore_ascii_case(jar))
}

/// Adds `r`, or fills in what an earlier finding for the same mod lacked
/// (keeping the more certain one).
fn add(out: &mut Vec<Raw>, r: Raw) {
    match out.iter_mut().find(|e| same(e, &r.mod_id, &r.jar)) {
        Some(e) => {
            for n in r.needs {
                // The report and the log word one range two ways.
                if !e.needs.iter().any(|(id, _)| *id == n.0) {
                    e.needs.push(n);
                }
            }
            if e.jar.is_empty() {
                e.jar = r.jar;
            }
            if e.mod_id.is_empty() {
                e.mod_id = r.mod_id;
            }
            if r.certainty < e.certainty {
                e.certainty = r.certainty;
                e.why = r.why;
            }
        }
        None => out.push(r),
    }
}

/// The game's and the loader's own jars.
fn is_loader_jar(jar: &str) -> bool {
    let j = jar.to_ascii_lowercase();
    ["client-", "server-", "neoforge-", "forge-", "fmlcore", "fmlloader", "javafmllanguage", "lowcodelanguage",
        "mclanguage", "bus-", "eventbus", "securejarhandler", "bootstraplauncher", "modlauncher", "mixin-"]
        .iter()
        .any(|p| j.starts_with(p))
}

/// The report's "Description:" and the error line under it.
pub fn headline(text: &str) -> String {
    if text.contains(LOAD_REPORT_NOTE) {
        return "A mod failed to load".into();
    }
    let mut lines = text.lines().map(str::trim);
    let Some(desc) = lines.find_map(|l| l.strip_prefix("Description:")) else {
        return String::new();
    };
    let mut err = lines.find(|l| !l.is_empty()).unwrap_or_default();
    // NeoForge's "Loading errors encountered:" says what only in its list:
    // the first error under it.
    if err.ends_with("encountered:") {
        let mut rest = lines.take_while(|l| !l.starts_with("at "));
        if let Some(e) = rest.find(|l| !l.is_empty() && !l.starts_with("- ")) {
            err = e;
        }
    }
    let err = err.strip_prefix("java.lang.").unwrap_or(err);
    if err.is_empty() { desc.trim().to_string() } else { format!("{} · {}", desc.trim(), cut(err, 200)) }
}

fn cut(s: &str, n: usize) -> String {
    if s.chars().count() <= n {
        s.to_string()
    } else {
        format!("{}…", s.chars().take(n).collect::<String>())
    }
}

fn modified_secs(p: &Path) -> Option<i64> {
    let t = fs::metadata(p).ok()?.modified().ok()?;
    Some(t.duration_since(std::time::UNIX_EPOCH).ok()?.as_secs() as i64)
}

/// The tail of a file (up to `max` bytes), as text.
fn tail(p: &Path, max: u64) -> String {
    crate::logs::tail(p, max)
}

/// Whether the game in `root` that started at `started` crashed, and what
/// its crash names. `mods` are the jars in the mods folder (file names) and
/// `ids` gives each jar's own mod ids, to match what the crash says.
pub fn detect_with(env: &Env, root: &Path, started: i64, mods: &[String], ids: impl Fn(&str) -> Vec<String>) -> Option<Crash> {
    save_load_failure(env, root, started, mods, &ids);
    let mut report = crate::logs::crash_reports(root)
        .into_iter()
        .find(|p| modified_secs(p).is_some_and(|t| t >= started));
    // The newest report can be a follow-up of the start's real crash (its
    // error came while the loader undid the registries): the cause is the
    // report beside it that names the failing mod, and that's the one to show.
    if let Some(r) = report.clone()
        && tail(&r, 2 << 20).contains(UNDO_FRAME)
        && let Some(e) = explaining_report(root, &r)
    {
        report = Some(e);
    }
    let native = fs::read_dir(root)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.file_name().is_some_and(|n| n.to_string_lossy().starts_with("hs_err_pid")))
        .find(|p| modified_secs(p).is_some_and(|t| t >= started));
    if report.is_none() && native.is_none() {
        return None;
    }
    let now = crate::time::now();
    let text = report.as_deref().map(|p| tail(p, 2 << 20)).unwrap_or_default();
    let log_path = root.join("logs").join("latest.log");
    let log = before_crash(&tail(&log_path, 2 << 20)).to_string();
    let loading = loading_lines(&log_path);
    // Backups made after this crash (by a fix) aren't what changed before it.
    let before = report.as_deref().and_then(modified_secs).unwrap_or(now);
    let (mut suspects, stopped) = analyze(env, root, &text, &log, &loading, before, mods, &ids);
    let native_text = native.as_deref().map(|n| tail(n, 64 << 10)).unwrap_or_default();
    let mut advice = crate::crashsigs::advice(&text, &log, &native_text, false);
    if crate::crashsigs::driver_crash(&native_text).is_some() {
        shaders_as_a_factor(&mut suspects, mods, &ids);
    }
    pack_trigger(root, &text, before, &mut suspects, &mut advice);
    let out_of_memory = text.contains("OutOfMemoryError") || log.contains("java.lang.OutOfMemoryError");
    let kind = if !suspects.is_empty() {
        CrashKind::Mods
    } else if out_of_memory {
        CrashKind::Memory
    } else if native.is_some() && report.is_none() {
        CrashKind::Native
    } else {
        CrashKind::Unknown
    };
    let source = report.clone().or(native.clone()).unwrap_or_default();
    let headline = match (&report, &native) {
        (Some(_), _) => headline(&text),
        (None, Some(n)) => native_line(&tail(n, 64 << 10)),
        _ => String::new(),
    };
    let (switches, switched_off) = (env.switches)(root, &text, &log, &suspects, false);
    // The report's own time, as the crash list shows it (Java's crash
    // file has none Hopper trusts: when it was found).
    let when = report.as_deref().and_then(modified_secs).unwrap_or(now);
    let failed_name = issue_name(&text);
    Some(Crash { when, source, headline, kind, suspects, turned_off: Vec::new(), stopped, switches, switched_off, server: false, lingered: 0, advice, failed_name, ..Default::default() })
}

/// A saved crash read again from its report with today's rules (which mods
/// count as libraries, which frames name a mod), so an older card doesn't
/// keep an old guess. `None` when its report is gone or isn't a crash
/// report, or nothing changed.
pub fn reread_with(env: &Env, root: &Path, saved: &Crash, mods: &[String], ids: impl Fn(&str) -> Vec<String>) -> Option<Crash> {
    let is_report = saved.source.extension().is_some_and(|e| e == "txt") && saved.source.is_file();
    // A card that named nothing is read again too: today's rules may name a
    // mod (a loop the report couldn't show).
    if !is_report || !matches!(saved.kind, CrashKind::Mods | CrashKind::Unknown) {
        return None;
    }
    // The game log still from the same run (written within minutes of the
    // report) says whether loading had already failed.
    let log_path = root.join("logs").join("latest.log");
    let same_run = match (modified_secs(&saved.source), modified_secs(&log_path)) {
        (Some(a), Some(b)) => (a - b).abs() < 300,
        _ => false,
    };
    let loading = if same_run { loading_lines(&log_path) } else { String::new() };
    // It also has the error's full trace, as when the crash was first read.
    let log = if same_run { before_crash(&tail(&log_path, 2 << 20)).to_string() } else { String::new() };
    let before = modified_secs(&saved.source).unwrap_or(saved.when);
    let text = tail(&saved.source, 2 << 20);
    let (mut suspects, stopped) = analyze(env, root, &text, &log, &loading, before, mods, &ids);
    let mut advice = crate::crashsigs::advice(&text, &log, "", saved.server);
    if !saved.server {
        pack_trigger(root, &text, before, &mut suspects, &mut advice);
    }
    let (switches, switched_off) = (env.switches)(root, &text, &log, &suspects, saved.server);
    // A change already put back (its older copy left backups for the mods
    // folder) stays on the card, to say so.
    for s in suspects.iter_mut().filter(|s| s.changed.is_none()) {
        let kept = saved.suspects.iter().find(|o| o.file_name == s.file_name).and_then(|o| o.changed.clone());
        if let Some(ch) = kept
            && !(env.kept)(&ch.backup)
            && ch.backup.file_name().is_some_and(|n| root.join("mods").join(n).exists())
        {
            s.changed = Some(ch);
        }
    }
    if suspects.is_empty()
        || (suspects == saved.suspects
            && stopped == saved.stopped
            && switches == saved.switches
            && switched_off == saved.switched_off
            && (advice.is_empty() || advice == saved.advice))
    {
        return None;
    }
    let advice = if advice.is_empty() { saved.advice.clone() } else { advice };
    Some(Crash { kind: CrashKind::Mods, suspects, stopped, switches, switched_off, advice, ..saved.clone() })
}

/// What a crash report names, for a report Hopper didn't see the game
/// write (the game ran from another launcher, or Hopper was closed).
/// The game log counts only when it is from the same run.
pub fn from_report_with(env: &Env, root: &Path, report: &Path, mods: &[String], ids: impl Fn(&str) -> Vec<String>) -> Option<Crash> {
    from_report_as(env, root, report, mods, &ids, false)
}

/// [`from_report`] for a game or (`server`) a dedicated server. The log is
/// the one of the report's own start, found by time: latest.log, or an
/// older one the next start packed away. A report whose error only followed
/// from an earlier one names the cause only there.
fn from_report_as(env: &Env, root: &Path, report: &Path, mods: &[String], ids: &impl Fn(&str) -> Vec<String>, server: bool) -> Option<Crash> {
    let written = modified_secs(report)?;
    let text = tail(report, 2 << 20);
    if headline(&text).is_empty() {
        return None;
    }
    let run = crate::runlog::for_report(root, written);
    let (log, loading) = match &run {
        Some(r) => {
            let end = r.text.floor_char_boundary(r.text.len().saturating_sub(2 << 20));
            (before_crash(&r.text[end..]).to_string(), loading_lines_text(&r.text))
        }
        None => (String::new(), String::new()),
    };
    let (mut suspects, stopped) = analyze(env, root, &text, &log, &loading, written, mods, ids);
    let kind = if !suspects.is_empty() {
        CrashKind::Mods
    } else if text.contains("OutOfMemoryError") {
        CrashKind::Memory
    } else {
        CrashKind::Unknown
    };
    let mut advice = crate::crashsigs::advice(&text, &log, "", server);
    if !server {
        pack_trigger(root, &text, written, &mut suspects, &mut advice);
    }
    let (switches, switched_off) = (env.switches)(root, &text, &log, &suspects, server);
    let log_file = run.filter(|r| !r.is_latest() && !log.is_empty()).map(|r| r.rel);
    let follow_up = text.contains(UNDO_FRAME);
    Some(Crash {
        when: written,
        source: report.to_path_buf(),
        headline: headline(&text),
        kind,
        suspects,
        stopped,
        switches,
        switched_off,
        server,
        advice,
        log_file,
        follow_up,
        failed_name: issue_name(&text),
        ..Default::default()
    })
}

/// What crash help makes of the newest crash in an instance or server
/// folder, with everything it weighed, as text (for `hopper
/// --crash-explain <folder>`: checking a new crash against the rules).
pub fn explain_with(env: &Env, root: &Path) -> String {
    let dir = root.join("mods");
    let c = if root.join("server.properties").is_file() {
        server_with(env, root)
    } else {
        let mods: Vec<String> = fs::read_dir(&dir)
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.ends_with(".jar") || n.ends_with(".jar.disabled"))
            .collect();
        crate::logs::crash_reports(root)
            .into_iter()
            .next()
            .and_then(|r| from_report_with(env, root, &r, &mods, |f| env.facts.own_ids(&dir.join(f)).0))
    };
    let Some(c) = c else { return format!("No crash found in {}.
", root.display()) };
    let mut out = format!("{}
{}
", c.source.display(), c.headline);
    if !c.advice.is_empty() {
        out.push_str(&format!("Advice: {}
", c.advice));
    }
    for s in &c.suspects {
        out.push_str(&format!("
{} {} [{}]
  {}
", s.certainty.label(), s.mod_id, s.file_name, s.why));
        for f in &s.facts {
            out.push_str(&format!("    {:+4} {:<16} {}
", f.weight, f.rule, f.text));
        }
    }
    out
}

/// What the game or server logs as it writes its crash report. After it
/// comes the shutdown, where mods can fail too (a config that won't
/// unload): those errors follow from the crash, so the scan stops here.
pub const CRASH_SAVED: [&str; 3] = ["Preparing crash report with UUID", "This crash report has been saved to", "Crash report saved to"];

/// A log up to the line where the crash report is written.
pub fn before_crash(log: &str) -> &str {
    match CRASH_SAVED.iter().filter_map(|m| log.find(m)).min() {
        Some(i) => &log[..log[..i].rfind('\n').map_or(0, |n| n + 1)],
        None => log,
    }
}

/// A resource pack the player turned on just before a crash while the game
/// drew blocks (crashpacks.rs), from the log of the report's start and of the
/// start before it. The report itself never names a pack.
fn pack_trigger(root: &Path, text: &str, written: i64, suspects: &mut [Suspect], advice: &mut String) {
    if !advice.is_empty() || !crate::crashpacks::drawing(text) {
        return;
    }
    let Some(run) = crate::runlog::for_report(root, written) else { return };
    let prev = crate::runlog::previous(root, &run.rel);
    if let Some(t) = crate::crashpacks::find(text, before_crash(&run.text), prev.as_ref().map(|p| p.text.as_str())) {
        crate::crashpacks::apply(&t, suspects, advice);
    }
}

/// When the graphics driver crashed Java, an installed shader mod is a
/// factor: shaders work the driver hardest.
fn shaders_as_a_factor(suspects: &mut Vec<Suspect>, mods: &[String], ids: &impl Fn(&str) -> Vec<String>) {
    for f in mods.iter().filter(|f| f.ends_with(".jar")) {
        let own = ids(f);
        let Some(id) = own.iter().find(|i| crate::crashsigs::SHADER_MODS.contains(&i.as_str())) else { continue };
        if suspects.iter().any(|s| &s.file_name == f) {
            continue;
        }
        suspects.push(Suspect {
            file_name: f.clone(),
            mod_id: id.clone(),
            certainty: Certainty::Possible,
            why: "Shaders work the graphics driver hardest. If a new driver doesn't help, try once with shaders off.".into(),
            needs: Vec::new(),
            changed: None,
            client_only: false,
            facts: Vec::new(),
            ..Default::default()
        });
    }
}

/// The reason a client-only mod on a dedicated server gets.
pub const CLIENT_ONLY_WHY: &str =
    "It's a client-only mod: it uses parts of the game that only exist on players' computers, not on a server. Remove it from the server (players keep it). If Hopper syncs this server, mark it Never sync so it isn't copied back.";

/// A dedicated server's last start, if it crashed: its newest crash report
/// (`crash-reports/crash-…-server.txt` or `-fml.txt`) or Java crash file
/// (`hs_err_pid*.log`), when it's from the run `logs/latest.log` holds (the
/// log names it, or ended within a minute of it). A server that ran on, or
/// started again since, hasn't crashed.
pub fn server_with(env: &Env, root: &Path) -> Option<Crash> {
    let log_path = root.join("logs").join("latest.log");
    let log_end = modified_secs(&log_path)?;
    let log = tail(&log_path, 2 << 20);
    let this_run = |p: &Path| {
        p.file_name().is_some_and(|n| log.contains(&*n.to_string_lossy())) || modified_secs(p).is_some_and(|t| t + 60 >= log_end)
    };
    let mut report = crate::logs::crash_reports(root)
        .into_iter()
        .find(|p| p.extension().is_some_and(|e| e == "txt") && !crate::stuckfile::is_stuck(p))
        .filter(|p| this_run(p));
    // A watchdog report written after the server had already stopped (Java
    // hung on threads that never ended) isn't the crash: the report before
    // it, from the same run, is. A server that stopped normally and then
    // hung didn't crash.
    let mut lingered = 0;
    let mut log_names_report = true;
    if let Some(w) = report.clone()
        && after_stop(&tail(&w, 2 << 20))
    {
        report = None;
        if let Some((p, secs)) = crash_before_watchdog(root, &w) {
            log_names_report = p.file_name().is_some_and(|n| log.contains(&*n.to_string_lossy()));
            report = Some(p);
            lingered = secs;
        }
    }
    // The newest report can be a follow-up of the start's real crash (its
    // error came while the loader undid the registries): the cause is the
    // report beside it that names the failing mod, and that's the one to show.
    if lingered == 0
        && let Some(r) = report.clone()
        && tail(&r, 2 << 20).contains(UNDO_FRAME)
        && let Some(e) = explaining_report(root, &r)
    {
        report = Some(e);
    }
    let native = fs::read_dir(root)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.file_name().is_some_and(|n| n.to_string_lossy().starts_with("hs_err_pid")))
        .filter_map(|p| Some((modified_secs(&p)?, p)))
        .max_by_key(|(t, _)| *t)
        .map(|(_, p)| p)
        .filter(|p| this_run(p));
    if report.is_none() && native.is_none() {
        // No crash report: a server that couldn't open its port stops
        // without one.
        let advice = crate::crashsigs::port_in_use(&log)?;
        return Some(Crash {
            when: log_end,
            source: log_path,
            headline: "The server couldn't start: its port is in use".into(),
            server: true,
            advice,
            ..Default::default()
        });
    }
    // Each jar's own mod ids, read once (matching asks many times).
    let dir = root.join("mods");
    let mods: Vec<String> = fs::read_dir(&dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.ends_with(".jar") || n.ends_with(".jar.disabled"))
        .collect();
    let own: std::collections::HashMap<String, Vec<String>> =
        mods.iter().map(|m| (m.clone(), env.facts.own_ids(&dir.join(m)).0)).collect();
    let ids = |f: &str| own.get(f).cloned().unwrap_or_default();
    let text = report.as_deref().map(|p| tail(p, 2 << 20)).unwrap_or_default();
    // latest.log may be a later start's (the server was started again after
    // the watchdog): then it says nothing about this crash.
    let log = if log_names_report { before_crash(&log) } else { "" };
    let loading = if log_names_report { loading_lines(&log_path) } else { String::new() };
    let when = report.as_deref().or(native.as_deref()).and_then(modified_secs).unwrap_or(log_end);
    let (mut suspects, stopped) = analyze(env, root, &text, log, &loading, when, &mods, &ids);
    client_only(env, root, &text, log, when, &mut suspects, &mods, &ids);
    for s in &mut suspects {
        s.why = s
            .why
            .replace("while the game was loading", "while the server was loading")
            .replace("the game ran its", "the server ran its")
            .replace("The game got stuck in a loop", "The server got stuck in a loop");
    }
    let kind = if !suspects.is_empty() {
        CrashKind::Mods
    } else if text.contains("OutOfMemoryError") || log.contains("java.lang.OutOfMemoryError") {
        CrashKind::Memory
    } else if native.is_some() && report.is_none() {
        CrashKind::Native
    } else {
        CrashKind::Unknown
    };
    let headline = match (&report, &native) {
        (Some(_), _) => headline(&text),
        (None, Some(n)) => native_line(&tail(n, 64 << 10)),
        _ => String::new(),
    };
    let (switches, switched_off) = (env.switches)(root, &text, log, &suspects, true);
    let advice = crate::crashsigs::advice(&text, log, &native.as_deref().map(|n| tail(n, 64 << 10)).unwrap_or_default(), true);
    let source = report.or(native).unwrap_or_default();
    let failed_name = issue_name(&text);
    Some(Crash { when, source, headline, kind, suspects, turned_off: Vec::new(), stopped, switches, switched_off, server: true, lingered, advice, failed_name, ..Default::default() })
}

/// Any crash report of a dedicated server, read like [`server`] reads the
/// last one: the newest one of the current run gets the full reading (with
/// its log); an older one is read from the report alone (its log is gone).
pub fn server_report_with(env: &Env, root: &Path, report: &Path) -> Option<Crash> {
    if crate::stuckfile::is_stuck(report) {
        return crate::stuckfile::read(report, true);
    }
    // Only the newest report can be the last start's (the full reading
    // costs more: it reads the whole log).
    let newest = crate::logs::crash_reports(root).into_iter().find(|p| p.extension().is_some_and(|e| e == "txt") && !crate::stuckfile::is_stuck(p));
    if newest.as_deref() == Some(report)
        && let Some(c) = server_with(env, root)
        && c.source == report
    {
        return Some(c);
    }
    report_only(env, root, report)
}

/// Any crash report of a game (an instance), read with the log of its own
/// start when that is still there. For the lists of reports; the crash
/// Hopper saw the game end with has its own reading ([`detect`]).
pub fn game_report_with(env: &Env, root: &Path, report: &Path) -> Option<Crash> {
    if crate::stuckfile::is_stuck(report) {
        return crate::stuckfile::read(report, false);
    }
    let dir = root.join("mods");
    // One listing of the mods folder, and each jar asked once (see [`crate::modfacts::Memo`]).
    let memo = crate::modfacts::Memo::new(env.facts).listing(&dir);
    let env = &env.with_facts(&memo);
    let mods: Vec<String> = fs::read_dir(&dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.ends_with(".jar") || n.ends_with(".jar.disabled"))
        .collect();
    from_report_as(env, root, report, &mods, &|f: &str| env.facts.own_ids(&dir.join(f)).0, false)
}

/// A server's report read from the report and its start's log, when that
/// log is still there.
fn report_only(env: &Env, root: &Path, report: &Path) -> Option<Crash> {
    let dir = root.join("mods");
    let memo = crate::modfacts::Memo::new(env.facts).listing(&dir);
    let env = &env.with_facts(&memo);
    let mods: Vec<String> = fs::read_dir(&dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.ends_with(".jar") || n.ends_with(".jar.disabled"))
        .collect();
    let mut c = from_report_as(env, root, report, &mods, &|f: &str| env.facts.own_ids(&dir.join(f)).0, true)?;
    for s in &mut c.suspects {
        s.why = s.why.replace("while the game was loading", "while the server was loading").replace("the game ran its", "the server ran its");
    }
    Some(c)
}

/// The mods a crash card offers to turn off: the Certain and Likely ones,
/// never one that only followed from another (knock-on) or a client-only
/// mod (that one goes, it isn't turned off).
pub fn to_turn_off(c: &Crash) -> Vec<&Suspect> {
    c.suspects.iter().filter(|s| s.certainty <= Certainty::Likely && !s.client_only && !s.knock_on && !s.timing).collect()
}

/// A stuck start's headline ("X looks stuck while loading mods (no progress
/// for 4 min, CPU idle: 0.02 of a core)") as the plain sentence the card
/// shows: how long it was quiet, without CPU figures.
pub fn stuck_line(headline: &str, what: &str) -> String {
    let quiet = headline.split(" for ").nth(1).and_then(|rest| {
        let mut w = rest.split_whitespace();
        let n: u64 = w.next()?.parse().ok()?;
        let unit = w.next()?.trim_end_matches([',', ':', ')']);
        match unit {
            "min" | "minute" | "minutes" => Some(if n == 1 { "1 minute".to_string() } else { format!("{n} minutes") }),
            "s" | "sec" | "second" | "seconds" => Some(if n == 1 { "1 second".to_string() } else { format!("{n} seconds") }),
            _ => None,
        }
    });
    match quiet {
        Some(q) => format!("Nothing new was written for {q}, so the {what} is probably stuck."),
        None => format!("The {what} stopped writing to its log, so it is probably stuck."),
    }
}

/// The mod the card names as the likely cause: the first suspect (they come
/// most likely first) that isn't a knock-on, a mod that only read another
/// mod's value or a [`side_note`]. Whatever it is sure of is shown beside
/// it, so a guess is named as one. Views name [`lead`], which puts the mod
/// that stopped loading first.
pub fn lead_suspect(c: &Crash) -> Option<&Suspect> {
    c.suspects.iter().find(|s| !s.knock_on && !only_read(s) && !side_note(s))
}

/// The one mod every view of a crash names first: the list row, the card's
/// headline, its main button and the "stopped loading" banner. The mod that
/// stopped loading when the crash followed from that, else
/// [`lead_suspect`].
pub fn lead(c: &Crash) -> Option<&Suspect> {
    c.stopped
        .as_ref()
        .and_then(|st| c.suspects.iter().find(|s| s.file_name == st.file_name && !s.knock_on && !only_read(s)))
        .or_else(|| lead_suspect(c))
}

/// Whether suspect `s` is the mod that stopped loading.
pub fn is_stopped(c: &Crash, s: &Suspect) -> bool {
    c.stopped.as_ref().is_some_and(|st| st.file_name == s.file_name)
}

/// The update the lead's crash followed, when rolling it back is the fix:
/// the lead's own update, or the mod its error names (Mekanism Magic
/// stopping over a Forbidden & Arcanus update). Not an add-on made for an
/// older version of the mod it changes (Vista): turning the add-on off
/// comes first there, and undoing the update only may help.
pub fn lead_rollback(c: &Crash) -> Option<&Changed> {
    lead(c).and_then(|s| s.changed.as_ref().filter(|ch| ch.file_name == s.file_name || s.partner.is_none()))
}

/// The card's one-click button: "Turn off Create". A guess says "this mod"
/// (the card shows the name beside it, with how unsure Hopper is), and so
/// does a name too long for a button; several mods say how many.
pub fn turn_off_label(name: &str, certainty: Certainty, count: usize) -> String {
    match count {
        0 => "Turn off".to_string(),
        1 if certainty == Certainty::Possible || name.chars().count() > 28 => "Turn off this mod".to_string(),
        1 => format!("Turn off {name}"),
        n => format!("Turn off {n} mods"),
    }
}

/// The card's first line, in plain words, about [`lead`] (`name` is its
/// name): "X failed to load." when it stopped loading, else "X crashed the
/// game.".
pub fn plain_headline(c: &Crash, name: Option<&str>) -> String {
    let what = if c.server { "server" } else { "game" };
    if c.stuck {
        return format!("The {what} stopped responding while starting.");
    }
    match (lead(c), name) {
        (Some(s), Some(n)) if s.certainty != Certainty::Possible => {
            if is_stopped(c, s) { format!("{n} failed to load.") } else { format!("{n} crashed the {what}.") }
        }
        _ => format!("The {what} crashed, and Hopper is not sure which mod caused it."),
    }
}

/// The sentence under the headline: for a lead whose own update broke it
/// against the mod it needs, "It was updated today and no longer works with
/// your Farmer's Delight."; else `None` (the card shows the lead's reason).
pub fn plain_explain(c: &Crash) -> Option<String> {
    let s = lead(c)?;
    let ch = s.changed.as_ref().filter(|ch| ch.file_name == s.file_name)?;
    let p = s.partner.as_ref()?;
    let when = crate::time::relative_secs(ch.when).to_lowercase();
    Some(format!("It was updated {when} and no longer works with your {}.", p.name))
}

/// The list row's short context beside its time, "after updating Large
/// Meals", when the lead's own update broke it.
pub fn row_context(c: &Crash) -> Option<String> {
    lead_rollback(c).filter(|ch| !ch.name.is_empty()).map(|ch| format!("after updating {}", ch.name))
}

/// The card's details, the same in both apps: a short timeline, the other
/// mods that only failed because the lead did, and the game's own error.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Story {
    pub timeline: Vec<Moment>,
    /// Jars that failed only because the lead did (they need no fix).
    pub others: Vec<String>,
    /// The key error line, as the game wrote it.
    pub error: String,
}

/// One line of [`Story::timeline`]: a short time ("Today", "16:55",
/// "Before") and a plain sentence.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Moment {
    pub when: String,
    pub text: String,
}

/// [`Story`] for crash `c` of the game or server in `root`. `name` gives a
/// jar's name for people.
pub fn story(root: &Path, c: &Crash, name: &dyn Fn(&str) -> String) -> Story {
    let what = if c.server { "server" } else { "game" };
    let Some(l) = lead(c) else {
        return Story { error: c.headline.split_once(" · ").map_or(c.headline.as_str(), |(_, e)| e).to_string(), ..Default::default() };
    };
    let stopped = is_stopped(c, l);
    let mut timeline = Vec::new();
    let ch = l.changed.as_ref();
    if let Some(ch) = ch {
        let v = if ch.from.is_empty() || ch.to.is_empty() { ".".to_string() } else { format!(", {} → {}.", ch.from, ch.to) };
        let day = crate::time::exact(ch.when).split(" · ").next().unwrap_or_default().to_string();
        timeline.push(Moment { when: day, text: format!("{} was updated{v}", ch.name) });
    }
    let at = crate::time::clock(c.when).get(..5).unwrap_or_default().to_string();
    let lname = name(&l.file_name);
    let text = if stopped {
        format!("{lname} failed while the {what} was loading, so the {what} stopped.")
    } else if l.certainty == Certainty::Possible {
        format!("The {what} crashed.")
    } else {
        format!("{lname} crashed the {what}.")
    };
    timeline.push(Moment { when: at, text });
    if let Some(ch) = ch
        && good_run_before(root, c.when).is_some_and(|t| t < ch.when)
    {
        timeline.push(Moment { when: "Before".into(), text: "The last start before the update worked.".into() });
    }
    let partner = l.partner.as_ref().map(|p| p.file_name.as_str()).filter(|_| stopped);
    let others = c
        .suspects
        .iter()
        .filter(|s| s.file_name != l.file_name && (s.knock_on || only_read(s) || Some(s.file_name.as_str()) == partner))
        .map(|s| s.file_name.clone())
        .collect();
    let error = match &c.stopped {
        Some(st) if stopped && !st.error.is_empty() => st.error.clone(),
        _ => c.headline.split_once(" · ").map_or(c.headline.as_str(), |(_, e)| e).to_string(),
    };
    Story { timeline, others, error }
}

/// Drops the files in `c.turned_off` that are switched on again, whoever did
/// it (History's Undo, the Undo toast, the Mods table switch, the card).
/// Only the card's own "Turn back on" used to clear them, so the card and the
/// banner stayed in their "turned off" state for a mod that was back on.
/// True when something was dropped.
pub fn forget_turned_back_on(c: &mut Crash, is_on: impl Fn(&str) -> bool) -> bool {
    let before = c.turned_off.len();
    c.turned_off.retain(|f| !is_on(f.trim_end_matches(".disabled")));
    c.turned_off.len() != before
}

/// What the card's one-click "Turn off" acts on: [`to_turn_off`], and when
/// nothing is that sure, the best guess (the first Possible mod that isn't a
/// knock-on, a timing problem, a client-only mod, one that only read
/// another mod's value or a [`side_note`]). The card words that button
/// "Turn off this mod", so a guess is never passed off as a finding.
pub fn turn_off_offer(c: &Crash) -> Vec<&Suspect> {
    // Rolling back the update is the fix: turning off is the second choice,
    // for that mod alone.
    if lead_rollback(c).is_some() {
        return lead(c).filter(|s| !s.client_only && !s.timing).into_iter().collect();
    }
    let sure = to_turn_off(c);
    if !sure.is_empty() {
        return sure;
    }
    c.suspects
        .iter()
        .find(|s| s.certainty == Certainty::Possible && !s.client_only && !s.knock_on && !s.timing && !only_read(s) && !side_note(s))
        .into_iter()
        .collect()
}

/// One line for a crash, naming [`lead`] first: "Mystical Agriculture Plus
/// failed to load", "A and B failed to load", "A and 2 more failed to
/// load", "likely X", else a plain title ([`plain_title`]). `name` gives a
/// jar's name for people.
pub fn verdict(c: &Crash, name: &dyn Fn(&Suspect) -> String) -> String {
    if c.stuck {
        if c.kind == CrashKind::Memory {
            return "Stuck start: out of memory".into();
        }
        // A stuck start isn't a crash: say so first.
        let likely: Vec<String> = c.suspects.iter().filter(|s| s.certainty <= Certainty::Likely && !s.knock_on).map(|s| name(s)).collect();
        // More than three is too many to name, as on the card.
        return if likely.is_empty() || likely.len() > 3 { "Stuck start".into() } else { format!("Stuck start: likely {}", likely.join(", ")) };
    }
    // The lead first, so the row names the mod the card does.
    let lead = lead(c).filter(|s| s.certainty != Certainty::Possible);
    let first = |v: &mut Vec<&Suspect>| {
        if let Some(l) = lead
            && let Some(i) = v.iter().position(|s| s.file_name == l.file_name)
        {
            let s = v.remove(i);
            v.insert(0, s);
        }
    };
    // "A", "A and B", "A and 2 more".
    let list = |v: &[&Suspect]| -> String {
        match v {
            [] => String::new(),
            [a] => name(a),
            [a, b] => format!("{} and {}", name(a), name(b)),
            [a, rest @ ..] => format!("{} and {} more", name(a), rest.len()),
        }
    };
    let mut certain: Vec<&Suspect> = c.suspects.iter().filter(|s| s.certainty == Certainty::Certain && !s.knock_on).collect();
    first(&mut certain);
    // A likely lead that stopped loading (its update broke it).
    if let Some(l) = lead.filter(|l| l.certainty == Certainty::Likely && is_stopped(c, l)) {
        let mut v = vec![l];
        v.extend(certain.iter().copied().filter(|s| s.file_name != l.file_name));
        return format!("likely {} failed to load", list(&v));
    }
    match certain.as_slice() {
        [s] if s.client_only => format!("{} is client-only", name(s)),
        [] => {
            let mut likely: Vec<&Suspect> = c.suspects.iter().filter(|s| s.certainty == Certainty::Likely && !s.knock_on).collect();
            first(&mut likely);
            if !likely.is_empty() {
                format!("likely {}", list(&likely))
            } else if !c.advice.is_empty() {
                c.advice.split_inclusive(['.', ':']).next().unwrap_or(&c.advice).trim_end_matches([':', ' ']).to_string()
            } else {
                plain_title(c)
            }
        }
        [s] if !s.turn_on.is_empty() => format!("{} is turned off", name(s)),
        [s] if s.partner.is_some() => {
            let p = s.partner.as_ref().map(|p| p.name.clone()).unwrap_or_default();
            format!("{} doesn't match {p}", name(s))
        }
        v => format!("{} failed to load", list(v)),
    }
}

/// A crash's title when no mod in the folder is named: the mod the
/// report's first loading issue names ("Large Meals failed to load"), "A
/// mod failed to load" for the loader's own "Mod loading failures have
/// occurred" without one, else the report's headline. Never the loader's
/// bare description.
pub fn plain_title(c: &Crash) -> String {
    if !c.failed_name.is_empty() {
        return format!("{} failed to load", c.failed_name);
    }
    let desc = c.headline.split(" · ").next().unwrap_or_default();
    if LOADER_DESCRIPTIONS.iter().any(|d| desc.starts_with(d)) { "A mod failed to load".into() } else { c.headline.clone() }
}

/// The loader's own crash descriptions, which name no mod.
const LOADER_DESCRIPTIONS: [&str; 2] = ["Mod loading failures have occurred", "Mod loading has failed"];

/// The display name the report's first loading issue gives the mod that
/// failed (`Failure message: Large Meals (largemeals) has failed to load
/// correctly` → "Large Meals"). Empty when there is none.
pub fn issue_name(text: &str) -> String {
    let mut lines = text.lines();
    while let Some(l) = lines.next() {
        if !LOADING_ISSUE.is_match(l.trim_start()) {
            continue;
        }
        for l in lines.by_ref().take(30) {
            let t = l.trim();
            if t.starts_with("-- ") {
                break;
            }
            if let Some(m) = t.strip_prefix("Failure message:")
                && let Some((display, _)) = m.trim().split_once(" (")
                && !display.is_empty()
            {
                return display.to_string();
            }
        }
    }
    String::new()
}

/// Whether a crash report is Minecraft's watchdog firing after the server
/// had already stopped: its thread dump has no "Server thread" (the server's
/// main loop ended), or a mod counted the stop (AllTheLeaks' "Server
/// Stopped: 1"). Java kept running on threads that never ended, and the
/// watchdog took the time since the last tick for a hung tick.
pub fn after_stop(text: &str) -> bool {
    let watchdog = text.lines().take(60).any(|l| l.trim() == "Description: Watching Server");
    watchdog && (!text.contains("\n\"Server thread\"") || text.lines().any(|l| l.trim() == "Server Stopped: 1"))
}

/// How long (seconds) the watchdog waits for a tick: `max-tick-time` in
/// `server.properties` (milliseconds, 60 s by default).
fn max_tick_secs(root: &Path) -> i64 {
    fs::read_to_string(root.join("server.properties"))
        .ok()
        .and_then(|t| t.lines().find_map(|l| l.trim().strip_prefix("max-tick-time=")?.trim().parse::<i64>().ok()))
        .filter(|ms| *ms > 0)
        .map_or(60, |ms| ms / 1000)
}

/// The crash report the server wrote before the watchdog report `watchdog`
/// in the same run (within the watchdog's wait, plus a few minutes for the
/// shutdown), and the seconds between them.
fn crash_before_watchdog(root: &Path, watchdog: &Path) -> Option<(PathBuf, i64)> {
    let w = modified_secs(watchdog)?;
    let window = max_tick_secs(root) + 300;
    let reports = crate::logs::crash_reports(root);
    let at = reports.iter().position(|p| p == watchdog)?;
    let prev = reports[at + 1..].iter().find(|p| p.extension().is_some_and(|e| e == "txt") && !crate::stuckfile::is_stuck(p))?;
    let t = modified_secs(prev)?;
    (t <= w && w - t <= window).then(|| (prev.clone(), w - t))
}

/// The report written within a few minutes of follow-up report `r` that
/// names a mod (read from the report alone), nearest first: the start's
/// real crash, when `r` only followed from it.
fn explaining_report(root: &Path, r: &Path) -> Option<PathBuf> {
    let at = modified_secs(r)?;
    let mut near: Vec<(i64, PathBuf)> = crate::logs::crash_reports(root)
        .into_iter()
        .filter(|p| p != r && p.extension().is_some_and(|e| e == "txt"))
        .filter_map(|p| Some(((modified_secs(&p)? - at).abs(), p)))
        .filter(|(d, _)| *d <= crate::crashgroup::WINDOW_SECS)
        .collect();
    near.sort();
    // By the report's own text: read with the current log, every report
    // beside it would look explained.
    near.into_iter()
        .map(|(_, p)| p)
        .find(|p| !crate::crashgroup::is_follow_up_text(&tail(p, 2 << 20)) && tail(p, 2 << 20).contains("Mod loading"))
}

/// A watchdog report from a server that hung while running: the mods in its
/// "Server thread" dump, where the tick was stuck. The innermost mod is
/// likely, the mods that called it possible.
fn stuck_tick(lines: &[&str], out: &mut Vec<Raw>) {
    let Some(start) = lines.iter().position(|l| l.starts_with("\"Server thread\"")) else { return };
    let mut first_name = String::new();
    for l in lines[start + 1..].iter().take_while(|l| !l.trim().is_empty()) {
        let t = l.trim();
        if !t.starts_with("at ") {
            continue;
        }
        let id = match MIXIN_METHOD.captures(t) {
            Some(m) => m[1].to_string(),
            None => match DUMP_FRAME.captures(t) {
                Some(m) => m[1].to_string(),
                None => continue,
            },
        };
        if NOT_MODS.contains(&id.as_str()) || id.starts_with("java.") || id.starts_with("jdk.") || out.iter().any(|r| r.mod_id == id) {
            continue;
        }
        let (certainty, why) = if first_name.is_empty() {
            first_name = id.clone();
            (Certainty::Likely, "The server was stuck in its code when the watchdog stopped it.".to_string())
        } else {
            (Certainty::Possible, format!("Its code called {first_name}, where the server was stuck."))
        };
        out.push(Raw { mod_id: id, jar: String::new(), certainty, why, class: String::new(), needs: Vec::new() });
    }
}

/// A thread dump's frame: `at TRANSFORMER/somemod@1.0/com.x.Y.z(Y.java:1)`.
static DUMP_FRAME: LazyLock<Regex> = LazyLock::new(|| re(r"^at\s+(?:[\w-]+/)?([\w.-]+)@[^/\s]+/\S+\("));

/// Client-only mods on a dedicated server, from what they leave in the
/// crash report and the log's last lines before it (a client class loaded
/// on the server, a client mixin that failed, a client class missing; see
/// `crashscan`): certain, and they go from the server rather than off.
#[allow(clippy::too_many_arguments)]
fn client_only(env: &Env, root: &Path, text: &str, log: &str, before: i64, suspects: &mut Vec<Suspect>, mods: &[String], ids: &impl Fn(&str) -> Vec<String>) {
    let mut last: Vec<&str> = log.lines().rev().take(800).collect();
    last.reverse();
    let last = last.join("\n");
    let hits: Vec<_> = [text, last.as_str()].into_iter().flat_map(|t| crate::crashscan::hits(t).0).filter(|h| h.reason.contains("client")).collect();
    let server_dist = headline(text).contains("for invalid dist DEDICATED_SERVER");
    if hits.is_empty() && !server_dist {
        return;
    }
    // A mod removed since the crash (this card's own fix) is still the one.
    let gone = gone_mods(env, root, mods, text, before);
    let present = mods;
    let all: Vec<String> = mods.iter().cloned().chain(gone.keys().cloned()).collect();
    let mods = all.as_slice();
    let listed_ids = |f: &str| gone.get(f).map(|l| vec![l.id.clone()]).unwrap_or_else(|| ids(f));
    let ids = &listed_ids;
    let mut files: Vec<String> = Vec::new();
    let mut index: Option<PackageIndex> = None;
    {
        for h in hits {
            // A mod's own client class (`com/x/client/XScreen`) names its
            // jar by the package; the game's own client classes don't.
            let class = h.class.replace('/', ".");
            let r = Raw { mod_id: h.mod_id, jar: h.file_name, certainty: Certainty::Certain, why: String::new(), class: String::new(), needs: Vec::new() };
            let by_package = || {
                if class.is_empty() || LIBRARY_PACKAGES.iter().any(|p| class.starts_with(p)) {
                    return None;
                }
                let idx = index.get_or_insert_with(|| PackageIndex::build(&root.join("mods"), present));
                idx.jar_of(&class).map(str::to_string).or_else(|| {
                    let entry = format!("{}.class", class.replace('.', "/"));
                    gone.values().find(|l| l.kept.as_deref().is_some_and(|p| jar_has(p, &entry))).map(|l| l.file.clone())
                })
            };
            if let Some(f) = match_jar(&r, mods, ids).or_else(by_package)
                && !files.contains(&f)
            {
                files.push(f);
            }
        }
    }
    // The report's own error is a client class on the server: the mod
    // whose code asked for it (the first in its trace) is the one.
    if files.is_empty() && server_dist {
        files.extend(suspects.iter().find(|s| s.certainty == Certainty::Likely).map(|s| s.file_name.clone()));
    }
    for f in files {
        match suspects.iter_mut().find(|s| s.file_name == f) {
            Some(s) => {
                s.certainty = Certainty::Certain;
                s.client_only = true;
                s.why = CLIENT_ONLY_WHY.into();
            }
            None => suspects.push(Suspect {
                mod_id: ids(&f).into_iter().next().unwrap_or_default(),
                file_name: f,
                certainty: Certainty::Certain,
                why: CLIENT_ONLY_WHY.into(),
                needs: Vec::new(),
                changed: None,
                client_only: true,
                facts: Vec::new(),
                ..Default::default()
            }),
        }
    }
    suspects.sort_by_key(|s| s.certainty);
}

/// Whether `report` was written after the crash `saved` came from, so the
/// saved card is out of date.
pub fn is_newer(report: &Path, saved: &Crash) -> bool {
    if report == saved.source {
        return false;
    }
    let old = modified_secs(&saved.source).unwrap_or(saved.when);
    modified_secs(report).is_some_and(|t| t > old)
}

fn analyze(
    env: &Env,
    root: &Path,
    text: &str,
    log: &str,
    loading: &str,
    before: i64,
    mods: &[String],
    ids: &impl Fn(&str) -> Vec<String>,
) -> (Vec<Suspect>, Option<Stopped>) {
    // For a half-loaded start, what went wrong after loading had already
    // failed isn't why it failed.
    let log = if text.contains(LOAD_REPORT_NOTE) { up_to_broken(log) } else { log };
    // The jars are asked the same things thousands of times: each answer is worked out once.
    let memo = crate::modfacts::Memo::new(env.facts).listing(&root.join("mods"));
    // Mods the report lists that are gone from the folder since still
    // count, as the report names them: deleting one later never makes an
    // old crash look surer.
    let gone = gone_mods(&env.with_facts(&memo), root, mods, text, before);
    let with_gone = crate::modfacts::WithGone::new(&memo, &root.join("mods"), &gone);
    let env = &env.with_facts(&with_gone);
    let all: Vec<String> = mods.iter().cloned().chain(gone.keys().cloned()).collect();
    let mods = all.as_slice();
    let listed_ids = |f: &str| gone.get(f).map(|l| vec![l.id.clone()]).unwrap_or_else(|| ids(f));
    let ids = &crate::modfacts::once(&listed_ids);
    // World data that asks for a turned-off mod's things: the screen the
    // player clicked, and everything else in the trace, had no part in it.
    if let Some(s) = missing_from_off_mod(env.facts, root, text, log, mods, ids) {
        return (vec![s], None);
    }
    let (facts, history, added) = (env.facts, &(env.history)(root), &(env.added)(root));
    let mut raws = signals(text);
    crate::crashsigs::report_signals(text, &mut raws);
    // The report's own loader list names the mod that failed first: the
    // crash is that failure itself, not a knock-on effect of it.
    // A failed mixin in the report is the crash itself too.
    let direct = mixin_culprit(&text.lines().collect::<Vec<_>>()).is_some()
        || loading_failures(loading)
            .1
            .first()
            .is_some_and(|(f, _)| raws.iter().any(|r| r.certainty == Certainty::Certain && same(r, &f.mod_id, &f.jar)));
    let loading = if direct { "" } else { loading };
    // A loop's report names no mod, and the log's first trace is just some
    // earlier error: the loop's own reading below takes the log instead.
    let looped = crate::crashloop::truncated(text).filter(|_| !log.is_empty());
    if looped.is_none() {
        // The report names a mixin that stopped the game: a mixin the log
        // only warned about (the game went on) is another mod's side note.
        let report_mixin = mixin_culprit(&text.lines().collect::<Vec<_>>());
        let earlier = earlier_log_error(text, log);
        for mut r in signals(log).into_iter().filter(|r| r.certainty != Certainty::Possible) {
            if let Some(c) = &report_mixin
                && r.certainty == Certainty::Likely
                && r.why == MIXIN_WARNED_WHY
                && !r.mod_id.eq_ignore_ascii_case(c)
            {
                r.certainty = Certainty::Possible;
                r.why = format!("One of its changes to the game's code (a mixin) didn't fit earlier, but the game went on. {c}'s mixin is what stopped it.");
            } else if earlier && r.certainty == Certainty::Likely && is_trace_why(&r.why) {
                // Its code is in another error's trace, not the crash's.
                r.certainty = Certainty::Possible;
                r.why = EARLIER_ERROR_WHY.into();
            }
            add(&mut raws, r);
        }
    }
    // The full trace, when the report's is thin: latest.log, then debug.log
    // (only when latest.log is from the same run: `log` is empty otherwise).
    let debug = || {
        let p = root.join("logs").join("debug.log");
        let same_run = modified_secs(&p).is_some_and(|t| (t - before).abs() < 300);
        same_run.then(|| before_crash(&tail(&p, 8 << 20)).to_string())
    };
    if !log.is_empty() {
        blame_inside(&mut raws, text, log, &debug);
    }
    // The game looped in a library until it ran out of stack: the report
    // can't name a mod, but the errors just before it on the same thread can.
    let mut loop_mods: Vec<String> = Vec::new();
    if let Some(l) = &looped
        && let Some(f) = crate::crashloop::initiator(l, log).or_else(|| debug().and_then(|d| crate::crashloop::initiator(l, &d)))
    {
        for r in crate::crashloop::raws(l, &f) {
            loop_mods.push(r.mod_id.clone());
            add(&mut raws, r);
        }
    }
    // The mod whose code threw a known error is told what it means.
    if let Some(known) = crate::crashtrace::report_error(text).and_then(|e| crate::crashtrace::explain(&e)) {
        for r in raws.iter_mut().filter(|r| r.certainty == Certainty::Likely && r.why.starts_with("The error happened in its code") && !r.why.contains("game log")) {
            r.why = known.clone();
        }
    }
    // Which installed jars have a mod id: one, several or none.
    // A jar turned off since the crash still counts when no turned-on one has the id.
    let owns = |ns: &str| {
        let count = |end: &str| mods.iter().filter(|f| f.ends_with(end) && ids(f).iter().any(|i| i.eq_ignore_ascii_case(ns))).count();
        let n = match count(".jar") {
            0 => count(".jar.disabled"),
            n => n,
        };
        (n > 0).then_some(n == 1)
    };
    // A long log is read from its tail, so what failed while loading is only
    // in the kept loading lines: a mixin that failed there is a cause too.
    for r in signals(loading).into_iter().filter(|r| r.certainty == Certainty::Certain && [MIXIN_ERROR_WHY, MIXIN_ATTACH_WHY, MIXIN_CLASH_WHY].contains(&r.why.as_str())) {
        add(&mut raws, r);
    }
    knock_on_by(&mut raws, loading, &owns);
    // The log's loader list names the mod again as certain: the report's
    // failed mixin still explains it.
    blame_the_mixin(&mut raws, text);
    blame_the_mixin(&mut raws, log);
    // A long log's early part is only in the kept loading lines.
    blame_the_mixin(&mut raws, loading);
    blame_cancellers(&mut raws, log, &owns);
    // Frames that name no jar (Fabric): the jar that has the class's package.
    if raws.iter().any(|r| !r.class.is_empty()) {
        let idx = PackageIndex::build(&root.join("mods"), mods);
        let mut resolved: Vec<Raw> = Vec::new();
        for mut r in std::mem::take(&mut raws) {
            if !r.class.is_empty() {
                match idx.jar_of(&r.class) {
                    Some(j) => r.jar = j.to_string(),
                    None => continue,
                }
            }
            add(&mut resolved, r);
        }
        raws = resolved;
    }
    raws.sort_by_key(|r| r.certainty);
    let mut suspects: Vec<Suspect> = Vec::new();
    for r in raws {
        let Some(file) = match_jar(&r, mods, ids) else { continue };
        if suspects.iter().any(|s| s.file_name == file) {
            continue;
        }
        suspects.push(Suspect { file_name: file, mod_id: r.mod_id, certainty: r.certainty, why: r.why, needs: r.needs, changed: None, client_only: false, facts: Vec::new(), ..Default::default() });
    }
    let named: Vec<String> = crate::crashengine::messages(text).iter().flat_map(|m| crate::crashengine::namespaced_ids(m)).map(|(ns, _)| ns).collect();
    demote_libraries(&mut suspects, &facts.dependents(&root.join("mods")), ids, &named);
    // A loop's mods added lately: the change that likely brought it.
    if !loop_mods.is_empty() {
        let now = crate::time::now();
        for s in suspects.iter_mut().filter(|s| loop_mods.iter().any(|m| m.eq_ignore_ascii_case(&s.mod_id))) {
            if let Some(note) = added.get(s.file_name.trim_end_matches(".disabled")).and_then(|t| crate::crashloop::added_note(*t, now)) {
                s.why = format!("{} {note}", s.why);
            }
        }
    }
    // The general rules weigh what was found and what the crash names.
    // (`HOPPER_CRASH_ENGINE=off` keeps the older rules' answer alone, to
    // compare.)
    let engine = std::env::var("HOPPER_CRASH_ENGINE").map_or(true, |v| v != "off");
    let mut index: Option<std::rc::Rc<crate::modindex::ModIndex>> = None;
    let mut get = || index.get_or_insert_with(|| std::rc::Rc::new(crate::modindex::ModIndex::load(root, mods))).clone();
    if engine {
        let input = crate::crashengine::Input { text, log, root, mods, facts, history, added, before };
        crate::crashengine::weigh(&input, &mut suspects, ids, &mut get);
    }
    // Once loading had failed, or the report's error came while the loader
    // undid the registries, what the report alone names only followed.
    // (A load failure the rules put down to the computer, a file another
    // program held, isn't a cause the rest follows from.)
    let (_, all_failed, _) = loading_failures_by(loading, &owns);
    let failed: Vec<&(Raw, String)> = all_failed
        .iter()
        .filter(|(f, _)| suspects.iter().any(|s| s.mod_id.eq_ignore_ascii_case(&f.mod_id) && s.certainty <= Certainty::Likely))
        .collect();
    if engine && (!failed.is_empty() || text.contains(UNDO_FRAME)) {
        // The first mod the loader names may only have been loading when
        // another mod's change failed: that change is what came first.
        let victims = injection_victims(&loading.lines().collect::<Vec<_>>());
        let first = all_failed
            .first()
            .and_then(|(f, _)| victims.iter().find(|(v, _)| v.eq_ignore_ascii_case(&f.mod_id)))
            .map(|(_, owner)| (format!("{owner}'s change to the game's code had already failed"), owner.clone()))
            .or_else(|| failed.first().map(|(r, _)| (format!("{} had already failed to load", r.mod_id), r.mod_id.clone())));
        for s in suspects.iter_mut().filter(|s| !s.client_only && !all_failed.iter().any(|(f, _)| f.mod_id.eq_ignore_ascii_case(&s.mod_id))) {
            // The report's own loader list or a known error can still be
            // sure of a mod; and a side note (Possible) stays one.
            if s.certainty == Certainty::Certain || (s.certainty == Certainty::Possible && !is_knock_on_why(&s.why) && first.is_none()) {
                continue;
            }
            s.certainty = Certainty::Possible;
            s.knock_on = true;
            s.steps.clear();
            let text = match &first {
                Some((what, f)) => format!("Knock-on: the report's error came after {what}. Ignore it; fix {f} first."),
                None => "Knock-on: the report's error came while the loader was undoing the registries after an earlier error. Ignore it; the first error in the log is the cause.".to_string(),
            };
            if !is_knock_on_why(&s.why) {
                s.why = text.clone();
            }
            s.facts.insert(0, Fact { rule: crate::crashengine::KNOCK_ON.into(), weight: -50, text });
        }
    }
    for s in suspects.iter_mut() {
        s.knock_on |= is_knock_on_why(&s.why);
    }
    // One mod calling a part of another that isn't there: name both, with
    // their versions and what to change.
    if engine {
        let dir = root.join("mods");
        let found: Vec<(crate::crashengine::MissingPart, String)> = [loading, text, log]
            .iter()
            .flat_map(|t| crate::crashengine::mismatches(t))
            .fold(Vec::new(), |mut v, x| {
                if !v.iter().any(|(p, c): &(crate::crashengine::MissingPart, String)| p.class == x.0.class && *c == x.1) {
                    v.push(x);
                }
                v
            });
        for (part, caller) in found {
            let Some(s) = suspects.iter_mut().find(|s| s.mod_id.eq_ignore_ascii_case(&caller) && s.partner.is_none() && !s.knock_on) else { continue };
            let idx = get();
            // A missing class of a mod this one needs, gone with its whole
            // package: that mod moved it.
            let owner = idx.jar_of_class(&part.class).or_else(|| {
                let b = idx.jar_of_package_root(&part.class).filter(|_| part.what.starts_with("the class "))?;
                let needs = facts.requires(&dir.join(&s.file_name));
                ids(b).iter().any(|i| needs.contains(i)).then_some(b)
            });
            let owner = owner.map(str::to_string);
            let Some((why, steps, partner)) = crate::crashengine::explain_mismatch(facts, &dir, &part, &s.file_name, owner.as_deref()) else { continue };
            s.facts.insert(0, Fact { rule: crate::crashengine::MISMATCH.into(), weight: 0, text: why.clone() });
            s.why = why;
            s.steps = steps;
            s.partner = partner;
        }
    }
    if engine {
        tab_mismatch(facts, text, &mut suspects, &root.join("mods"), mods, ids);
        loading_race(facts, text, &mut suspects, &root.join("mods"), mods, ids);
    }
    // What the loader names may say which other mod it wanted: if that one
    // changed lately, the change is the likely trigger.
    let sets: Vec<crate::crashengine::HistorySet> = history.iter().filter(|s| s.when <= before).cloned().collect();
    for s in suspects.iter_mut().filter(|s| s.certainty == Certainty::Certain) {
        s.changed = what_changed(facts, root, s, mods, &sets);
        // History knows which version the other mod was: say it.
        if let (Some(ch), Some(p)) = (&s.changed, &s.partner)
            && ch.file_name == p.file_name
            && !ch.from.is_empty()
        {
            let back = format!("Or change {} back ", p.name);
            if let Some(step) = s.steps.iter_mut().find(|t| t.starts_with(&back)) {
                *step = format!("Or undo the {} update in History (back to {}).", p.name, ch.from);
            }
        }
    }
    // A mixin that didn't find a part of another mod's class: that mod
    // changed, or is another version than the mixin was made for.
    if engine {
        // A change that found nothing to attach to: the class it went into
        // is only in debug.log.
        let nothing = [text, log, loading].iter().any(|t| t.contains("Scanned 0 target"));
        let debug_text = if nothing { debug().unwrap_or_default() } else { String::new() };
        let injected = [text, log, loading].iter().flat_map(|t| crate::crashengine::injection_misses(t, &debug_text)).collect::<Vec<_>>();
        for miss in [text, log].iter().flat_map(|t| crate::crashengine::mixin_misses(t)).chain(injected).fold(Vec::new(), |mut v, m| {
            if !v.contains(&m) {
                v.push(m);
            }
            v
        }) {
            let idx = get();
            let Some(owner) = idx.jar_of_class(&miss.class).map(str::to_string) else { continue };
            mixin_target(facts, root, text, before, &miss, &owner, &mut suspects, &sets);
        }
        // No debug.log of that start (or the class's jar is gone since):
        // a mixin made for another mod is named by it
        // (`polymorph-compatibility.mixins.json:hephaestus.MixinCastingBlockEntity`).
        for (mod_id, mixin) in [text, log, loading].iter().flat_map(|t| crate::crashengine::injection_mixins(t)) {
            let placed = suspects.iter().any(|s| s.mod_id.eq_ignore_ascii_case(&mod_id) && !s.knock_on && s.partner.is_some());
            if placed {
                continue;
            }
            if let Some(owner) = mixin_named_mod(&mixin, &mod_id, mods, ids) {
                let miss = crate::crashengine::MixinMiss { mod_id, class: String::new(), member: String::new() };
                mixin_target(facts, root, text, before, &miss, &owner, &mut suspects, &sets);
            }
        }
        for (loser, winner) in crate::crashengine::redirect_clashes(&format!("{text}\n{log}")) {
            redirect_clash(facts, root, &loser, &winner, &mut suspects, mods, ids);
        }
    }
    // The mod reading an unbound value was updated lately and its owner
    // wasn't: the update is the likely cause, not the owner.
    let swapped = updated_reader(facts, root, before, &mut suspects, &sets).or_else(|| early_reader(facts, root, loading, &mut suspects));
    let dir = root.join("mods");
    // "Mods that need it go too" only where some mod does.
    let dependents = facts.dependents(&dir);
    let needed = |s: &Suspect| ids(&s.file_name).iter().chain([&s.mod_id]).any(|i| dependents.get(i).is_some_and(|n| *n > 0));
    // The mod that owns an unbound value: say what to do about it.
    for s in suspects.iter_mut().filter(|s| s.why.starts_with(UNBOUND_OWNER_WHY) && s.steps.is_empty()) {
        let name = jar_name_with(facts, &dir, &s.file_name);
        s.steps = vec![
            format!("Update {name}: a broken version, or one that doesn't match your other mods, usually causes this."),
            turn_off_step(&name, needed(s)),
        ];
    }
    let stopped = stopped(root, loading, &suspects, mods, ids, &owns, swapped.as_ref());
    for s in suspects.iter_mut().filter(|s| s.steps.is_empty()) {
        let need = needed(s);
        s.steps = default_steps(s, &jar_name_with(facts, &dir, &s.file_name), need);
    }
    (suspects, stopped)
}

static MISSING_KEY: LazyLock<Regex> = LazyLock::new(|| re(r"Unknown registry key in ResourceKey\[minecraft:root / [a-z0-9_.:/-]+\]: ([a-z0-9_.-]+):([a-z0-9_./-]+)"));

/// A world that can't load because its data names things from one mod that
/// is turned off: that mod, and the turned-off mods it needs.
fn missing_from_off_mod(facts: &dyn crate::modfacts::ModFacts, root: &Path, text: &str, log: &str, mods: &[String], ids: &impl Fn(&str) -> Vec<String>) -> Option<Suspect> {
    if !text.contains("Failed to load registries") {
        return None;
    }
    // Only the errors that stopped it: other "unknown key" lines are harmless.
    let block = &log[log.rfind("Registry loading errors:")?..];
    let block: String = block.lines().enumerate().take_while(|(i, l)| *i == 0 || !l.starts_with('[')).map(|(_, l)| format!("{l}\n")).collect();
    let mut keys = MISSING_KEY.captures_iter(&block);
    let first = keys.next()?;
    let (ns, what) = (first[1].to_string(), format!("{}:{}", &first[1], &first[2]));
    if keys.any(|k| k[1] != ns) || NOT_MODS.contains(&ns.as_str()) {
        return None;
    }
    // Off at the crash, by the report's own mod list: the card keeps its
    // answer once the button has turned the mod back on.
    let listed = crate::crashengine::report_mods(text);
    let having = |id: &str, end: &str| mods.iter().filter(|f| f.ends_with(end) && ids(f).iter().any(|i| i.eq_ignore_ascii_case(id))).cloned().collect::<Vec<_>>();
    let off = |id: &str| {
        if listed.iter().any(|l| l.id.eq_ignore_ascii_case(id)) {
            return None;
        }
        match (having(id, ".jar").as_slice(), having(id, ".jar.disabled").as_slice()) {
            ([], [f]) => Some(f.clone()),
            ([f], []) if !listed.is_empty() => Some(f.clone()),
            _ => None,
        }
    };
    let dir = root.join("mods");
    let mut files = vec![off(&ns)?];
    let mut i = 0;
    while i < files.len() {
        for id in facts.requires(&dir.join(&files[i])) {
            if let Some(f) = off(&id)
                && !files.contains(&f)
            {
                files.push(f);
            }
        }
        i += 1;
    }
    Some(Suspect {
        file_name: files[0].clone(),
        mod_id: ns,
        certainty: Certainty::Certain,
        why: format!("The pack's world data asks for {what}, which comes from this mod, and the mod is turned off."),
        // The card's button is the whole fix.
        turn_on: files.iter().map(|f| f.trim_end_matches(".disabled").to_string()).collect(),
        ..Default::default()
    })
}

/// The mods `report` lists that are gone from the folder since (see
/// [`crate::modfacts::gone`]), each with History's kept copy when it has one,
/// and the ones History removed after `after` (not every report lists its
/// mods).
pub(crate) fn gone_mods(env: &Env, root: &Path, present: &[String], report: &str, after: i64) -> std::collections::HashMap<String, crate::modfacts::Listed> {
    let mut listed = crate::crashengine::report_mods(report);
    let mut removed: Vec<crate::modfacts::Listed> = Vec::new();
    let mut kept: Vec<(String, PathBuf)> = Vec::new();
    for set in (env.history)(root) {
        for f in set.files {
            let file = f.name.trim_end_matches(".hopper-ref").trim_end_matches(".disabled").to_string();
            // The copy, or the note History keeps instead of it (`.hopper-ref`).
            let note = PathBuf::from(format!("{}.hopper-ref", f.path.display()));
            let copy = if f.path.is_file() { Some(f.path) } else { note.is_file().then_some(note) };
            if let Some(c) = &copy {
                kept.push((file.clone(), c.clone()));
            }
            if set.when > after && matches!(f.change, crate::crashengine::HistoryChange::Removed) && f.restore_to.starts_with("mods/") && file.ends_with(".jar") {
                let jar = copy.as_ref().filter(|p| p.extension().is_some_and(|e| e == "jar"));
                let (ids, name) = jar.map(|p| env.facts.own_ids(p)).unwrap_or_default();
                let version = jar.map(|p| env.facts.own_version(p)).unwrap_or_default();
                let name = if name.is_empty() { f.title } else { name };
                removed.push(crate::modfacts::Listed { file, name, id: ids.into_iter().next().unwrap_or_default(), version, kept: None });
            }
        }
    }
    for r in removed {
        if !listed.iter().any(|l| l.file == r.file) {
            listed.push(r);
        }
    }
    let mut gone = crate::modfacts::gone(env.facts, &root.join("mods"), present, listed);
    for (file, path) in kept {
        if let Some(l) = gone.get_mut(&file)
            && l.kept.is_none()
        {
            l.kept = Some(path);
        }
    }
    gone
}

/// Whether the jar at `path` has the file `entry`.
fn jar_has(path: &Path, entry: &str) -> bool {
    fs::File::open(path).ok().and_then(|f| zip::ZipArchive::new(f).ok()).is_some_and(|mut z| z.by_name(entry).is_ok())
}

/// The one jar whose mod id a mixin's package names (`hephaestus` in
/// `hephaestus.MixinCastingBlockEntity`), other than the mixin's own mod.
fn mixin_named_mod(mixin: &str, own: &str, mods: &[String], ids: &impl Fn(&str) -> Vec<String>) -> Option<String> {
    let mut parts: Vec<&str> = mixin.split('.').collect();
    parts.pop();
    for p in parts.iter().rev().filter(|p| p.len() >= 3 && !p.eq_ignore_ascii_case(own) && !NOT_MODS.contains(p)) {
        let mut jars = mods.iter().filter(|f| ids(f).iter().any(|i| i.eq_ignore_ascii_case(p)));
        if let (Some(j), None) = (jars.next(), jars.next()) {
            return Some(j.clone());
        }
    }
    None
}

/// How far back History counts for "what changed" when Hopper never saw
/// a good start (else [`changes_from`]), and how far back older crash
/// reports count.
const RECENT: i64 = 14 * 86_400;

/// Facts left by [`mixin_target`].
pub const MIXIN_TARGET: &str = "mixin_target";

/// Mod A's mixin looked for a part of mod B's class that isn't there
/// (`@Shadow field projectorID was not located in the target class` of
/// Vista's): A was made for another version of B. B did nothing wrong,
/// even though its code was running. The card says which, and what to do:
/// - the same miss in an earlier report, with B at another version: A
///   doesn't work with any B tried, so turn A off (no rollback offer);
/// - else B changed lately (a History entry): say so, turn A off first,
///   and undoing B's change second (it may help: A may be older still);
/// - else: A was made for another version of B; turn it off.
fn mixin_target(facts: &dyn crate::modfacts::ModFacts, root: &Path, text: &str, before: i64, miss: &crate::crashengine::MixinMiss, owner: &str, suspects: &mut Vec<Suspect>, sets: &[crate::crashengine::HistorySet]) {
    let Some(a) = suspects.iter().position(|s| s.mod_id.eq_ignore_ascii_case(&miss.mod_id) && !s.knock_on) else { return };
    if suspects[a].file_name == owner {
        return;
    }
    let dir = root.join("mods");
    let caller = jar_name_with(facts, &dir, &suspects[a].file_name);
    let oname = jar_name_with(facts, &dir, owner);
    let owner_ids = facts.own_ids(&dir.join(owner)).0;
    let report_ver = |t: &str| owner_ids.iter().find_map(|id| crate::crashengine::version_in_report(t, id)).map(|v| crate::modjar::version_of(&v));
    let now_ver = report_ver(text).unwrap_or_else(|| crate::crashengine::shown_version(facts, &dir, owner));
    let member = &miss.member;
    // A change that found nothing to attach to doesn't say what it looked for.
    let unnamed = member.is_empty();
    // The versions of B this mixin already failed on: earlier reports with
    // the same miss (the crash list groups these as "×2").
    let mut tried: Vec<String> = Vec::new();
    let mut earlier: Vec<(i64, PathBuf)> = crate::logs::crash_reports(root)
        .into_iter()
        .filter_map(|p| Some((modified_secs(&p)?, p)))
        .filter(|(t, _)| *t < before - 1 && *t > before - RECENT)
        .collect();
    earlier.sort();
    for (_, p) in earlier.iter().rev().take(20).rev() {
        let Ok(t) = fs::read_to_string(p) else { continue };
        if !t.contains(member.as_str()) || !crate::crashengine::mixin_misses(&t).contains(miss) {
            continue;
        }
        if let Some(v) = report_ver(&t)
            && !tried.contains(&v)
        {
            tried.push(v);
        }
    }
    tried.retain(|v| *v != now_ver);
    let repeated = !tried.is_empty() && !now_ver.is_empty();
    // B's latest change in History, since the last good start.
    let since = changes_from(root, before);
    let changed = if repeated {
        None
    } else {
        sets.iter().filter(|s| s.when > since).find_map(|set| {
            let f = set.files.iter().find(|f| {
                f.restore_to.starts_with("mods/")
                    && f.name.to_ascii_lowercase().trim_end_matches(".disabled").ends_with(".jar")
                    && f.name.trim_end_matches(".disabled") != owner
                    && (f.now.as_deref() == Some(owner)
                        || f.title.eq_ignore_ascii_case(&oname)
                        || facts.own_ids(&f.path).0.iter().any(|i| owner_ids.contains(i)))
            })?;
            let from = crate::modjar::version_of(f.name.trim_end_matches(".disabled"));
            (from != now_ver).then(|| Changed { file_name: owner.to_string(), name: oname.clone(), from, to: now_ver.clone(), when: set.when, backup: f.path.clone() })
        })
    };
    let ofull = if now_ver.is_empty() { oname.clone() } else { format!("{oname} {now_ver}") };
    let (why, steps, look, b_why) = if repeated {
        let mut all = tried.clone();
        all.push(now_ver.clone());
        let list = match all.as_slice() {
            [x, y] => format!("{x} and {y}"),
            [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
            [] => String::new(),
        };
        let neither = if all.len() == 2 { format!("neither {oname} {} nor {} has", all[0], all[1]) } else { format!("none of {oname} {list} has") };
        (
            format!("{caller} doesn't work with this {oname} (tried {list}). Turn it off until it's updated."),
            vec![format!("Turn off {caller} until it's updated. {oname} can stay.")],
            format!("It looks for {member} in {oname}, which {neither}."),
            format!("{caller} changes its code, but {neither} the part it looks for ({member}). Nothing is wrong with {oname} itself."),
        )
    } else if let Some(ch) = &changed {
        let when = crate::time::relative_secs(ch.when).to_lowercase();
        let versions = if ch.from.is_empty() || ch.to.is_empty() { String::new() } else { format!(" ({} → {})", ch.from, ch.to) };
        let back = if ch.from.is_empty() { "the version you had before".to_string() } else { ch.from.clone() };
        (
            format!("{oname} was updated {when}{versions}. {caller} was made for an older {oname}."),
            vec![
                format!("Turn off {caller} and play. {oname} can stay."),
                format!("Or undo the {oname} update (back to {back}). This may help, if {caller} was made for that version."),
            ],
            if unnamed { format!("Its change to {oname} doesn't fit: this {oname} no longer has the code it was made for.") } else { format!("It looks for {member} in {oname}, which this {oname} no longer has.") },
            if unnamed { format!("Changed by an update: {ofull} no longer has the code {caller} changes. Nothing is wrong with {oname} itself.") } else { format!("Changed by an update: {ofull} doesn't have {member}, which {caller} looks for. Nothing is wrong with {oname} itself.") },
        )
    } else {
        (
            if unnamed { format!("{caller} was made for a different version of {oname} (you have {now_ver}): its change to {oname} doesn't fit.") } else { format!("{caller} was made for a different version of {oname} (you have {now_ver}): it looks for {member} in {oname}, which this {oname} doesn't have.") },
            vec![
                format!("Turn off {caller} until there's a version made for {ofull}. {oname} can stay."),
                format!("Or update {caller}, if a newer version is out."),
                format!("Or try an older {oname}: {caller} may have been made for one."),
            ],
            if unnamed { format!("Its change to {oname} doesn't fit: this {oname} doesn't have the code it was made for.") } else { format!("It looks for {member} in {oname}, which this {oname} doesn't have.") },
            if unnamed { format!("{caller} changes its code in a way that doesn't fit. Nothing is wrong with {oname} itself.") } else { format!("{caller} changes its code and didn't find {member} there. Nothing is wrong with {oname} itself.") },
        )
    };
    // A mixin only applies when the game first uses the class: in the
    // world, minutes after the game started fine.
    let in_world = text.contains("-- Affected level --");
    let s = &mut suspects[a];
    s.why = why;
    s.steps = steps;
    s.changed = changed;
    s.partner = Some(Partner { file_name: owner.to_string(), name: oname.clone(), version: now_ver.clone() });
    s.facts.insert(0, Fact { rule: crate::crashengine::MISMATCH.into(), weight: 0, text: look });
    if in_world {
        s.facts.push(Fact {
            rule: crate::crashengine::MISMATCH.into(),
            weight: 0,
            text: format!("The game started fine: a change like this only fails when the game first uses that part of {oname}, here in the world."),
        });
    }
    if let Some(b) = suspects.iter_mut().find(|s| s.file_name == owner) {
        b.certainty = Certainty::Possible;
        b.changed = None;
        b.steps.clear();
        b.why = b_why.clone();
        b.facts.retain(|f| f.rule != crate::crashengine::HINT);
        b.facts.insert(0, Fact { rule: MIXIN_TARGET.into(), weight: 0, text: b_why });
    }
}

/// A mod that puts its items beside another mod's item, which that mod's
/// version doesn't list in the tab: the two don't match (an add-on made for
/// an older version of its base mod), so both are named.
fn tab_mismatch(facts: &dyn crate::modfacts::ModFacts, text: &str, suspects: &mut [Suspect], dir: &Path, mods: &[String], ids: &impl Fn(&str) -> Vec<String>) {
    let Some(error) = crate::crashtrace::report_error(text) else { return };
    let Some(item) = crate::crashtrace::tab_item(&error) else { return };
    let Some((ns, _)) = item.split_once(':') else { return };
    let Some(other) = mods.iter().find(|m| m.ends_with(".jar") && ids(m).iter().any(|i| i == ns)) else { return };
    // The one that threw, and only where the item is another mod's.
    let Some(s) = suspects.iter_mut().find(|s| s.certainty == Certainty::Certain && !s.knock_on && s.file_name != *other && s.why.contains(item)) else { return };
    let (name, oname) = (jar_name_with(facts, dir, &s.file_name), jar_name_with(facts, dir, other));
    let version = facts.own_version(&dir.join(other));
    let ofull = format!("{oname} {version}").trim_end().to_string();
    s.why = format!("{name} puts its items in a creative tab next to {item}, which {ofull} doesn't list there, so the two don't match. A setting in {oname} can also take it out of the tab.");
    s.steps = vec![
        format!("Turn off {name}. {oname} can stay."),
        format!("Or change {oname} back to an older version: {name} may have been made for one."),
    ];
    s.partner = Some(Partner { file_name: other.clone(), name: oname, version });
    s.facts.insert(0, Fact { rule: crate::crashengine::MISMATCH.into(), weight: 0, text: s.why.clone() });
}

/// Both mods of a [`crate::crashengine::redirect_clashes`] pair, each with a
/// way out: the one left out is the card's lead, the other its partner.
fn redirect_clash(facts: &dyn crate::modfacts::ModFacts, root: &Path, loser: &str, winner: &str, suspects: &mut Vec<Suspect>, mods: &[String], ids: &impl Fn(&str) -> Vec<String>) {
    let jar = |id: &str| mods.iter().find(|m| m.ends_with(".jar") && ids(m).iter().any(|i| i.eq_ignore_ascii_case(id))).cloned();
    let (Some(a), Some(b)) = (jar(loser), jar(winner)) else { return };
    let dir = root.join("mods");
    let (aname, bname) = (jar_name_with(facts, &dir, &a), jar_name_with(facts, &dir, &b));
    let why = format!("{aname} and {bname} change the same part of the game's code, and only one can. {bname} got there first, and {aname} can't work without its change.");
    // Whoever only ran into the failure isn't the cause.
    for s in suspects.iter_mut().filter(|s| s.file_name != a && s.file_name != b) {
        s.certainty = Certainty::Possible;
    }
    suspects.retain(|s| s.file_name != a && s.file_name != b);
    suspects.insert(0, Suspect {
        file_name: a,
        mod_id: loser.to_string(),
        certainty: Certainty::Certain,
        why: why.clone(),
        steps: vec![format!("Turn off {aname} or {bname}: they can't both be on.")],
        partner: Some(Partner { file_name: b.clone(), name: bname.clone(), version: String::new() }),
        facts: vec![Fact { rule: crate::crashengine::MISMATCH.into(), weight: 0, text: why }],
        ..Default::default()
    });
    let other = format!("It changes the same code as {aname}. Nothing is wrong with {bname} on its own.");
    suspects.push(Suspect {
        file_name: b,
        mod_id: winner.to_string(),
        certainty: Certainty::Possible,
        why: other.clone(),
        facts: vec![Fact { rule: MIXIN_TARGET.into(), weight: 0, text: other }],
        ..Default::default()
    });
}

const LOAD_REPORT_NOTE: &str = "// Written by Hopper from the game's log.";

/// `log` as far as the loader's first word that loading had failed.
fn up_to_broken(log: &str) -> &str {
    match log.find("to a broken mod state") {
        Some(i) => &log[..log[i..].find('\n').map_or(log.len(), |n| i + n + 1)],
        None => log,
    }
}

/// How [`save_load_failure`] names its reports.
pub const LOAD_REPORT_SUFFIX: &str = "-hopper-loading.txt";

/// A mod failed to load, and the game carried on half-loaded: it never
/// reaches a working title screen and writes no crash report, so Hopper
/// writes one from the log. Only when the loader itself says so, the game
/// has gone on past it, and the log names the cause for certain.
pub fn save_load_failure(env: &Env, root: &Path, started: i64, mods: &[String], ids: &impl Fn(&str) -> Vec<String>) -> Option<PathBuf> {
    if crate::logs::crash_reports(root).iter().any(|p| modified_secs(p).is_some_and(|t| t >= started)) {
        return None;
    }
    let log_path = root.join("logs").join("latest.log");
    let at = modified_secs(&log_path)?;
    if at < started {
        return None;
    }
    let log = tail(&log_path, 8 << 20);
    let lines: Vec<&str> = log.lines().collect();
    let broken = lines.iter().position(|l| l.contains("to a broken mod state"))?;
    // Sounds starting after it: the game went on, so no report is coming.
    if !lines[broken..].iter().any(|l| l.contains("Sound engine started")) {
        return None;
    }
    let first = lines[..broken].iter().position(|l| LOAD_ERROR.is_match(l))?;
    let body = &lines[first..broken.min(first + 400)];
    // Only the warnings that led to this: a clash whose loser then failed.
    let clashes = lines[..first].iter().filter(|l| l.contains("@Redirect conflict. Skipping") && !crate::crashengine::redirect_clashes(&format!("{l}\n{}", body.join("\n"))).is_empty());
    let error = body.iter().chain(clashes).copied().collect::<Vec<_>>().join("\n");
    let text = format!("---- Minecraft Crash Report ----\n{LOAD_REPORT_NOTE}\n\nTime: {}\nDescription: A mod failed to load\n\n{error}\n", crate::time::exact_full(at));
    let (suspects, _) = analyze(env, root, &text, &log, &loading_lines(&log_path), at, mods, ids);
    if !suspects.iter().any(|s| s.certainty == Certainty::Certain) {
        return None;
    }
    let stamp = crate::time::iso_from_secs(at + crate::time::utc_offset_secs()).replace(".000Z", "").replace('T', "_").replace(':', ".");
    let path = root.join("crash-reports").join(format!("crash-{stamp}{LOAD_REPORT_SUFFIX}"));
    fs::create_dir_all(path.parent()?).ok()?;
    fs::write(&path, text).ok()?;
    // Dated as its log, so the card finds that start's log, also once rotated.
    let when = std::time::UNIX_EPOCH + std::time::Duration::from_secs(at as u64);
    fs::File::options().write(true).open(&path).and_then(|f| f.set_modified(when)).ok()?;
    Some(path)
}

/// Mods start in parallel, and some mod's setup code reads a shared list
/// another mod's setup changes at the same moment (a
/// `ConcurrentModificationException`). The loader then names whichever mod
/// was loading, but the code that threw is in the mod right above that
/// mod's own frames. So the first mod in the stack that isn't the named one
/// is the likely cause (a timing problem inside it, often gone on the next
/// start), and the named mods only were loading at that moment.
/// An error thrown in the named mod's own code is left alone.
fn loading_race(facts: &dyn crate::modfacts::ModFacts, text: &str, suspects: &mut Vec<Suspect>, dir: &Path, mods: &[String], ids: &impl Fn(&str) -> Vec<String>) {
    let lines: Vec<&str> = text.lines().collect();
    // (loader-named mod id, mod id or jar of the code that threw)
    let mut pairs: Vec<(String, String, String)> = Vec::new();
    for (i, l) in lines.iter().enumerate() {
        let Some(m) = LOADING_ISSUE.captures(l.trim_start()) else { continue };
        let Some(named) = m.get(1).or(m.get(2)).map(|g| g.as_str().to_string()) else { continue };
        let block: Vec<&str> = lines[i + 1..].iter().take_while(|l| !l.trim_start().starts_with("-- ")).take(120).copied().collect();
        let concurrent = block.iter().any(|l| l.contains("ConcurrentModificationException") || l.contains("validateIterator"));
        if !concurrent {
            continue;
        }
        // The first frame of a mod's code (the JDK's, Guava's and the loader's
        // have no mod id or are the loader's jar).
        let owner = block
            .iter()
            .filter(|l| l.trim_start().starts_with("at "))
            .filter_map(|l| crate::crashtrace::frame_mod(l))
            .find(|(id, jar)| !NOT_MODS.contains(&id.as_str()) && !is_loader_jar(jar));
        let Some((id, jar)) = owner else { continue };
        if id.eq_ignore_ascii_case(&named) {
            continue;
        }
        pairs.push((named, id, jar));
    }
    let find = |suspects: &[Suspect], id: &str, jar: &str| {
        suspects.iter().position(|s| (!id.is_empty() && s.mod_id.eq_ignore_ascii_case(id)) || (!jar.is_empty() && s.file_name.trim_end_matches(".disabled") == jar))
    };
    let mut done: Vec<usize> = Vec::new();
    for (named, id, jar) in &pairs {
        // The report's own trace may stop above the mod's frames, so the mod
        // isn't a suspect yet: it's found by its jar like any other.
        let b = match find(suspects, id, jar) {
            Some(b) => b,
            None => {
                let r = Raw { mod_id: id.clone(), jar: jar.clone(), certainty: Certainty::Possible, why: String::new(), class: String::new(), needs: Vec::new() };
                let Some(file) = match_jar(&r, mods, ids) else { continue };
                suspects.push(Suspect { file_name: file, mod_id: id.clone(), ..Default::default() });
                suspects.len() - 1
            }
        };
        if suspects[b].mod_id.eq_ignore_ascii_case(named) || done.contains(&b) {
            continue;
        }
        done.push(b);
        // Everyone the loader named for the same cause.
        let victims: Vec<usize> = pairs
            .iter()
            .filter(|(_, i2, j2)| find(suspects, i2, j2) == Some(b))
            .filter_map(|(n, _, _)| suspects.iter().position(|s| s.mod_id.eq_ignore_ascii_case(n)))
            .filter(|v| *v != b)
            .collect();
        if victims.is_empty() {
            continue;
        }
        let lib = jar_name_with(facts, dir, &suspects[b].file_name);
        let version = crate::crashengine::shown_version(facts, dir, &suspects[b].file_name);
        let names: Vec<String> = victims.iter().map(|v| jar_name_with(facts, dir, &suspects[*v].file_name)).collect();
        let list = match names.as_slice() {
            [a] => a.clone(),
            [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
            [] => String::new(),
        };
        let why = format!("It threw the error while {list} was loading: it read a list while another mod changed it at the same moment. A timing problem inside {lib}, so the mod named can be a different one each time.");
        let installed = if version.is_empty() { String::new() } else { format!(" ({version} installed)") };
        let s = &mut suspects[b];
        if s.certainty > Certainty::Likely {
            s.certainty = Certainty::Likely;
        }
        s.timing = true;
        s.facts.insert(0, Fact { rule: crate::crashengine::RACE.into(), weight: 40, text: why.clone() });
        s.why = why;
        s.steps = vec![
            format!("Start again: this is a timing problem inside {lib} and often goes away."),
            format!("If it keeps happening, update {lib}{installed} or ask its author."),
        ];
        for (k, v) in victims.iter().enumerate() {
            let text = if k == 0 {
                format!("The loader names it because it was loading when {lib} failed. The error came from {lib}'s code, not its own.")
            } else {
                format!("It was loading at the same time, and {lib} failed there too. The error came from {lib}'s code, not its own.")
            };
            let s = &mut suspects[*v];
            s.certainty = Certainty::Possible;
            s.changed = None;
            s.why = text.clone();
            s.facts.insert(0, Fact { rule: crate::crashengine::RACE.into(), weight: -40, text });
            s.steps = vec![format!("Nothing to do for this one: the error came from {lib}. Start again, and follow the steps for {lib} if it keeps happening.")];
        }
    }
    suspects.sort_by_key(|s| s.certainty);
}

/// What to do about a suspect when no rule said something more exact.
/// "Or turn off X and start again", with what else goes when other mods
/// need it (`needed`).
fn turn_off_step(name: &str, needed: bool) -> String {
    if needed { format!("Or turn off {name} and start again (mods that need it go too).") } else { format!("Or turn off {name} and start again.") }
}

fn default_steps(s: &Suspect, name: &str, needed: bool) -> Vec<String> {
    if s.knock_on {
        return vec!["Nothing to do for this one: it only followed from the failure above. Fix that first.".into()];
    }
    if s.client_only {
        return Vec::new();
    }
    if !s.needs.is_empty() {
        let list: Vec<String> = s.needs.iter().map(|(id, v)| if v.is_empty() { id.clone() } else { format!("{id} {v}") }).collect();
        return vec![format!("Add what {name} needs: {}.", list.join(", ")), format!("Or turn off {name}.")];
    }
    match s.certainty {
        Certainty::Certain | Certainty::Likely => vec![
            format!("Update {name}: a newer version may fix this."),
            turn_off_step(name, needed),
        ],
        Certainty::Possible => Vec::new(),
    }
}

/// [`jar_name`] from the given jar facts.
pub fn jar_name_with(facts: &dyn crate::modfacts::ModFacts, mods_dir: &Path, file: &str) -> String {
    let bare = file.trim_end_matches(".disabled");
    let (_, name) = facts.own_ids(&mods_dir.join(file));
    if name.is_empty() { bare.trim_end_matches(".jar").to_string() } else { name }
}

/// `Skipping Mod Construction task for mod x because a dependency threw an exception.`
static SKIPPED: LazyLock<Regex> =
    LazyLock::new(|| re(r"Skipping .+? task for mod ([\w.-]+) because a dependency threw an exception"));

/// The first mod the loader says failed, as a story for the card, with
/// the mods skipped because of it. Those lines are only in `debug.log`
/// (of the same run as `latest.log`).
/// `swapped`: (owner, reader) of an unbound value whose reader's update is
/// the cause ([`updated_reader`], [`early_reader`]): the reader is the one
/// that stopped it.
fn stopped(
    root: &Path,
    loading: &str,
    suspects: &[Suspect],
    mods: &[String],
    ids: &impl Fn(&str) -> Vec<String>,
    owns: Owns,
    swapped: Option<&(String, String)>,
) -> Option<Stopped> {
    let (_, failed, _) = loading_failures_by(loading, owns);
    let (raw, error) = failed.into_iter().next()?;
    let s = match swapped {
        Some((owner, reader)) if owner.eq_ignore_ascii_case(&raw.mod_id) => suspects.iter().find(|s| s.mod_id.eq_ignore_ascii_case(reader))?,
        _ => suspects.iter().find(|s| s.certainty == Certainty::Certain && s.mod_id.eq_ignore_ascii_case(&raw.mod_id))?,
    };
    let logs = root.join("logs");
    let same_run = match (modified_secs(&logs.join("debug.log")), modified_secs(&logs.join("latest.log"))) {
        (Some(a), Some(b)) => (a - b).abs() < 300,
        _ => false,
    };
    let mut skipped: Vec<String> = Vec::new();
    if same_run {
        for id in skipped_ids(&logs.join("debug.log")) {
            let r = Raw { mod_id: id, jar: String::new(), certainty: Certainty::Possible, why: String::new(), class: String::new(), needs: Vec::new() };
            if let Some(f) = match_jar(&r, mods, ids)
                && f != s.file_name
                && !skipped.contains(&f)
            {
                skipped.push(f);
            }
        }
    }
    Some(Stopped { file_name: s.file_name.clone(), mod_id: s.mod_id.clone(), error, skipped })
}

/// The mod ids `debug.log` says were skipped because a mod they need
/// failed (the whole file, up to 256 MB, line by line).
fn skipped_ids(p: &Path) -> Vec<String> {
    use std::io::{BufRead, Read};
    let Ok(f) = fs::File::open(p) else { return Vec::new() };
    let mut r = std::io::BufReader::new(f.take(256 << 20));
    let (mut out, mut buf) = (Vec::new(), Vec::new());
    while r.read_until(b'\n', &mut buf).is_ok_and(|n| n > 0) {
        // Cheap check before the regex: most lines aren't these.
        if buf.windows(9).any(|w| w == b"Skipping ") {
            let l = String::from_utf8_lossy(&buf);
            if let Some(c) = SKIPPED.captures(&l) {
                let id = c[1].to_string();
                if !out.contains(&id) {
                    out.push(id);
                }
            }
        }
        buf.clear();
    }
    out
}

/// The loader's own words that loading had already failed when the game
/// went on (and then crashed somewhere else).
static BROKEN: LazyLock<Regex> = LazyLock::new(|| {
    re(r"Failed to wait for future .+?, \d+ errors? found|Cowardly refusing to send event \S+ to a broken mod state")
});
/// The loader naming the mod that failed while loading (NeoForge, Forge).
/// Where the log starts saying what broke.
static LOAD_ERROR: LazyLock<Regex> =
    LazyLock::new(|| re(r"/(?:ERROR|FATAL)\].*(?:encountered an error|Failed to wait for future|Failed to create mod instance|Caught exception during event)"));
/// The loader naming the mod that failed while loading (NeoForge, Forge).
static LOAD_FAILED: LazyLock<Regex> = LazyLock::new(|| {
    re(concat!(
        r"Failed to create mod instance\. ModID: ([\w.-]+)",
        r"|Caught exception during event \S+ dispatch for modid ([\w.-]+)",
        r"|Failed to register automatic subscribers\. ModID: ([\w.-]+)",
        r"|Failed to apply mixin\. Mixin Class: \S+, ModID: ([\w.-]+)",
    ))
});
/// `java.lang.IllegalStateException: message`, or `Caused by: …`.
static EXCEPTION: LazyLock<Regex> =
    LazyLock::new(|| re(r"^\s*(?:Caused by: )?(?:[\w$]+\.)+[\w$]*(?:Exception|Error|Throwable)[\w$]*: (.+)$"));

/// What [`loading_lines`] looks for.
const LOADING_MARKS: [&str; 6] = [
    "Failed to wait for future",
    "to a broken mod state",
    "Failed to create mod instance",
    "dispatch for modid",
    "Failed to register automatic subscribers",
    "Failed to apply mixin. Mixin Class",
];

/// The lines of a whole game log that say loading failed, each with the
/// error under it. They come early in a long log, before the last 2 MB
/// the rest of the scan reads, so the whole file (up to 64 MB) is read
/// line by line and only these are kept.
pub fn loading_lines(p: &Path) -> String {
    use std::io::Read;
    let Ok(f) = fs::File::open(p) else { return String::new() };
    loading_lines_in(std::io::BufReader::new(f.take(64 << 20)))
}

/// [`loading_lines`] of a log already read.
pub fn loading_lines_text(text: &str) -> String {
    loading_lines_in(text.as_bytes())
}

fn loading_lines_in(mut r: impl std::io::BufRead) -> String {
    let (mut out, mut buf, mut keep) = (String::new(), Vec::new(), 0usize);
    while r.read_until(b'\n', &mut buf).is_ok_and(|n| n > 0) {
        let l = String::from_utf8_lossy(&buf);
        if CRASH_SAVED.iter().any(|m| l.contains(m)) {
            break;
        }
        if LOADING_MARKS.iter().any(|m| l.contains(m)) {
            keep = 60;
        } else if l.starts_with('[') {
            // The next log entry: the error under the mark has ended.
            keep = 0;
        }
        if keep > 0 {
            out.push_str(l.trim_end_matches(['\r', '\n']));
            out.push('\n');
            keep -= 1;
        }
        buf.clear();
    }
    out
}

/// Whether loading had already failed, and the mods the loader says
/// failed, each with its error as the reason.
fn loading_failures(text: &str) -> (bool, Vec<(Raw, String)>) {
    let (broken, out, _) = loading_failures_all(text);
    (broken, out)
}

/// What the loader does once registering has failed: it puts the game's
/// registries back as they were before mods added to them. Errors thrown
/// while it does that (a mod's block or item not there any more) only
/// follow from the first failure.
pub(crate) const UNDO_FRAME: &str = "RegistryManager.revertToVanilla";

/// Errors that say something wasn't registered: after another mod failed
/// in the same step, these are what that failure leaves behind.
static NOT_REGISTERED: LazyLock<Regex> =
    LazyLock::new(|| re(r"(?i)unbound value|has no item|not (?:yet )?registered|called too early|not bound|Registry Object not present"));

/// The same, with the failures that only followed from an earlier one:
/// thrown while the loader undid the registries ([`UNDO_FRAME`]). Those
/// are (mod, its error) and never the cause. A later failure whose error
/// only says something wasn't registered drops to likely.
fn loading_failures_all(text: &str) -> (bool, Vec<(Raw, String)>, Vec<(Raw, String)>) {
    loading_failures_by(text, &|_| None)
}

/// Which installed mod has this id: `Some(true)` when one jar does,
/// `Some(false)` when several do, `None` when none. Used to tell who owns
/// a namespace the loader's error names.
pub(crate) type Owns<'a> = &'a dyn Fn(&str) -> Option<bool>;

/// How the reason starts for the mod an unbound value belongs to, and for
/// the mod that was only reading it ([`loading_failures_by`]).
const UNBOUND_OWNER_WHY: &str = "The error is about";
pub const UNBOUND_READER_WHY: &str = "It was reading";

/// Whether the loader named this mod only because it read another mod's
/// unbound value: not a knock-on, not the cause.
pub fn only_read(s: &Suspect) -> bool {
    s.certainty == Certainty::Possible && s.why.starts_with(UNBOUND_READER_WHY)
}

/// Whether this mod is only a side note to the error: it only wrapped the
/// game's step the error came from, or only had another error earlier in
/// the game. Listed, but not a guess worth turning it off for.
pub fn side_note(s: &Suspect) -> bool {
    s.certainty == Certainty::Possible && (s.why == HANDED_ON_WHY || s.why == EARLIER_ERROR_WHY)
}

/// The value (`ns:path`) and its mod's id in a reader's reason
/// ([`loading_failures_by`]).
fn unbound_read_of(why: &str) -> Option<(&str, &str)> {
    let rest = why.strip_prefix(UNBOUND_READER_WHY)?.trim_start();
    let (full, rest) = rest.split_once(" when it failed. That belongs to ")?;
    let (ns, _) = rest.split_once(',')?;
    Some((full, ns))
}

/// The jar `file`'s own older copy in History (one of `sets`, newest
/// first wins), when its version differs: the mod itself was updated.
fn own_change(facts: &dyn crate::modfacts::ModFacts, dir: &Path, file: &str, sets: &[&crate::crashengine::HistorySet]) -> Option<Changed> {
    let path = dir.join(file);
    let (ids, name) = facts.own_ids(&path);
    if ids.is_empty() {
        return None;
    }
    let to = facts.own_version(&path);
    let mut newest: Vec<&&crate::crashengine::HistorySet> = sets.iter().collect();
    newest.sort_by_key(|s| std::cmp::Reverse(s.when));
    newest.into_iter().find_map(|set| {
        let f = set.files.iter().find(|f| {
            f.restore_to.starts_with("mods/")
                && f.name.to_ascii_lowercase().trim_end_matches(".disabled").ends_with(".jar")
                && facts.own_ids(&f.path).0.iter().any(|i| ids.contains(i))
        })?;
        let from = facts.own_version(&f.path);
        (from.is_empty() || from != to).then(|| Changed {
            file_name: file.to_string(),
            name: if name.is_empty() { ids[0].clone() } else { name.clone() },
            from,
            to: to.clone(),
            when: set.when,
            backup: f.path.clone(),
        })
    })
}

/// "Trying to access unbound value" names a value of mod B that mod A read.
/// Usually B is broken (it never registered its own value). But when A
/// needs B, was updated lately (History has its older copy) and B wasn't,
/// the new A reads something this B doesn't have: A's update is the likely
/// cause (Likely: the evidence is indirect), with B as its partner and the
/// rollback as the fix; B drops to Possible. Returns (B's id, A's id) when
/// it swapped them. Nothing changes without such an update.
fn updated_reader(facts: &dyn crate::modfacts::ModFacts, root: &Path, before: i64, suspects: &mut Vec<Suspect>, sets: &[crate::crashengine::HistorySet]) -> Option<(String, String)> {
    let dir = root.join("mods");
    let ri = suspects.iter().position(only_read)?;
    let (full, ns) = unbound_read_of(&suspects[ri].why).map(|(f, n)| (f.to_string(), n.to_string()))?;
    let oi = suspects.iter().position(|s| s.mod_id.eq_ignore_ascii_case(&ns) && s.why.starts_with(UNBOUND_OWNER_WHY))?;
    let from = changes_from(root, before);
    let recent: Vec<&crate::crashengine::HistorySet> = sets.iter().filter(|s| s.when > from).collect();
    let needs = facts.wants(&dir.join(&suspects[ri].file_name)).iter().any(|i| i.eq_ignore_ascii_case(&ns));
    if !needs || own_change(facts, &dir, &suspects[oi].file_name, &recent).is_some() {
        return None;
    }
    let change = own_change(facts, &dir, &suspects[ri].file_name, &recent)?;
    let reader_id = suspects[ri].mod_id.clone();
    let oname = jar_name_with(facts, &dir, &suspects[oi].file_name);
    let rname = jar_name_with(facts, &dir, &suspects[ri].file_name);
    let when = crate::time::relative_secs(change.when).to_lowercase();
    let versions = if change.from.is_empty() || change.to.is_empty() { String::new() } else { format!(" ({} → {})", change.from, change.to) };
    let back = if change.from.is_empty() { "the version you had before".to_string() } else { change.from.clone() };
    let partner = Partner {
        file_name: suspects[oi].file_name.clone(),
        name: oname.clone(),
        version: crate::crashengine::shown_version(facts, &dir, &suspects[oi].file_name),
    };
    let r = &mut suspects[ri];
    r.certainty = Certainty::Likely;
    r.why = format!("It was updated {when}{versions} and no longer works with your {oname}: it reads {full}, which this {oname} doesn't have.");
    r.facts.insert(0, Fact { rule: crate::crashengine::MISMATCH.into(), weight: 0, text: format!("{oname} didn't change, and {rname} needs it: the update is what changed.") });
    r.steps = vec![
        format!("Roll {rname} back to {back}: the crash started with this update."),
        format!("Or turn off {rname} until it's updated for your {oname}."),
    ];
    r.partner = Some(partner);
    r.changed = Some(change);
    let o = &mut suspects[oi];
    o.certainty = Certainty::Possible;
    o.changed = None;
    o.steps.clear();
    o.why = format!("The value {full} is its own, but it didn't change lately. {rname} was updated and reads it, so that update is the likely cause.");
    o.facts.retain(|f| f.rule != crate::crashengine::HINT);
    after_the_reader(suspects, &ns, &reader_id);
    Some((ns, reader_id))
}

/// "Trying to access unbound value" of mod B, read by mod A, as the very
/// first failure of the game's Register step, while B has that value in its
/// files and reported no problem of its own: A asked for it before B's turn
/// to register (a mod made for another version of B, or one that doesn't
/// wait for B). B isn't broken, and A's error stopped the step, so the mods
/// after it failed too. A becomes the likely cause, B possible. Returns (B's
/// id, A's id) when it swapped them.
fn early_reader(facts: &dyn crate::modfacts::ModFacts, root: &Path, loading: &str, suspects: &mut Vec<Suspect>) -> Option<(String, String)> {
    let dir = root.join("mods");
    let ri = suspects.iter().position(only_read)?;
    let (full, ns) = unbound_read_of(&suspects[ri].why).map(|(f, n)| (f.to_string(), n.to_string()))?;
    let oi = suspects.iter().position(|s| s.mod_id.eq_ignore_ascii_case(&ns) && s.why.starts_with(UNBOUND_OWNER_WHY) && s.certainty < Certainty::Possible)?;
    let reader_id = suspects[ri].mod_id.clone();
    // The loader's failures in order: the reader's comes first, in the
    // Register step, and the owner has none of its own.
    let failed: Vec<(&str, String)> = loading
        .lines()
        .filter(|l| !after_loading_event(l))
        .filter_map(|l| LOAD_FAILED.captures(l).and_then(|c| (1..=4).find_map(|g| c.get(g)).map(|g| (l, g.as_str().to_string()))))
        .collect();
    let (first_line, first) = failed.first()?;
    if !first.eq_ignore_ascii_case(&reader_id) || !first_line.contains("RegisterEvent") || failed.iter().any(|(_, id)| id.eq_ignore_ascii_case(&ns)) {
        return None;
    }
    let path = full.split_once(':').map_or(full.as_str(), |(_, p)| p);
    if !crate::crashengine::jar_has_id(&dir.join(&suspects[oi].file_name), &ns, path) {
        return None;
    }
    let oname = jar_name_with(facts, &dir, &suspects[oi].file_name);
    let rname = jar_name_with(facts, &dir, &suspects[ri].file_name);
    let r = &mut suspects[ri];
    r.certainty = Certainty::Likely;
    r.why = format!(
        "It asked for {full} while the game was still setting up its content, before {oname} had added it. {oname} has it and reported no problem of its own. This mod's error stopped that step, so the mods after it failed too."
    );
    r.facts.insert(0, Fact { rule: crate::crashengine::MISMATCH.into(), weight: 0, text: format!("The first mod to fail while loading; {oname} has {full} in its files.") });
    r.steps = vec![
        format!("Update {rname}: a newer version may fix this."),
        format!("Or turn off {rname} and start again. {oname} can stay."),
    ];
    let o = &mut suspects[oi];
    o.certainty = Certainty::Possible;
    o.steps.clear();
    o.why = format!("The value {full} is its own and it has it, but {rname} asked for it before {oname}'s turn to add it.");
    o.facts.retain(|f| f.rule != crate::crashengine::HINT);
    // Later mods that read the owner's values failed after the reader did,
    // not because the owner never added them.
    for s in suspects.iter_mut().filter(|s| s.mod_id != reader_id && only_read(s)) {
        let Some((other, _)) = unbound_read_of(&s.why).filter(|(_, n)| n.eq_ignore_ascii_case(&ns)) else { continue };
        s.why = format!("{KNOCK_ON_SAME_STEP} {reader_id} had already failed in the same step. It was reading {other}, which {oname} hadn't added yet.");
    }
    after_the_reader(suspects, &ns, &reader_id);
    Some((ns, reader_id))
}

/// Later failures said they came after the owner `ns` of an unbound value;
/// they came after its reader.
fn after_the_reader(suspects: &mut [Suspect], ns: &str, reader_id: &str) {
    for (from, to) in [
        (format!(" {ns} had already failed"), format!(" {reader_id} had already failed")),
        (format!("fix {ns} first"), format!("fix {reader_id} first")),
        (format!("from {ns} failing first"), format!("from {reader_id} failing first")),
    ] {
        for s in suspects.iter_mut() {
            s.why = s.why.replace(&from, &to);
            for f in &mut s.facts {
                f.text = f.text.replace(&from, &to);
            }
        }
    }
    // The reader before the failures that followed it.
    suspects.sort_by_key(|s| (s.certainty, is_knock_on_why(&s.why)));
}

/// [`loading_failures_all`], knowing which mods are installed (`owns`).
/// `Trying to access unbound value: ResourceKey[<registry> / <ns>:<path>]`
/// names a value mod `<ns>` declared but never registered. The loader
/// blames whichever mod's event was running when something read it (often
/// one that just walks a registry), so the namespace's mod is the cause
/// and the one the loader named only read it.
fn loading_failures_by(text: &str, owns: Owns) -> (bool, Vec<(Raw, String)>, Vec<(Raw, String)>) {
    let lines: Vec<&str> = text.lines().collect();
    let broken = lines.iter().any(|l| BROKEN.is_match(l));
    let mut out: Vec<(Raw, String)> = Vec::new();
    let mut undo: Vec<(Raw, String)> = Vec::new();
    let mut first_step: Option<String> = None;
    for (i, l) in lines.iter().enumerate() {
        let Some(c) = LOAD_FAILED.captures(l) else { continue };
        if after_loading_event(l) {
            continue;
        }
        let Some(id) = (1..=4).find_map(|g| c.get(g)).map(|g| g.as_str().to_string()) else { continue };
        if NOT_MODS.contains(&id.as_str()) {
            continue;
        }
        // The error under it; the deepest "Caused by" is nearest the cause.
        let mut msg = String::new();
        let mut undoing = false;
        let mut null = false;
        for (k, n) in lines.iter().enumerate().skip(i + 1).take(60) {
            if n.starts_with('[') {
                break;
            }
            undoing |= n.contains(UNDO_FRAME);
            if let Some(m) = EXCEPTION.captures(n)
                && (k == i + 1 || n.trim_start().starts_with("Caused by:"))
            {
                msg = m[1].trim().to_string();
                null = n.contains("NullPointerException");
            }
        }
        // The step it failed in (`RegisterEvent`), the same as the first
        // failure's: a part that step should have made was missing (null).
        let this_step = l.split_once("during event ").and_then(|(_, r)| r.split(['@', ' ']).next()).map(str::to_string);
        let same_step = this_step.is_some() && this_step == first_step;
        if out.is_empty() {
            first_step = this_step;
        }
        if out.iter().any(|(r, _)| r.mod_id == id) || undo.iter().any(|(r, _)| r.mod_id == id) {
            continue;
        }
        if undoing {
            undo.push((Raw { mod_id: id, jar: String::new(), certainty: Certainty::Possible, why: String::new(), class: String::new(), needs: Vec::new() }, msg));
            continue;
        }
        // Another mod's own failure came first in this step: its registrations
        // stopped the rest, so a value that is missing now isn't its owner's
        // doing (it follows from that failure, below).
        let broken_before = out.iter().any(|(r, _)| r.certainty == Certainty::Certain && !r.why.starts_with(UNBOUND_OWNER_WHY));
        if let Some((ns, full)) = crate::crashengine::unbound_id(&msg)
            && !ns.eq_ignore_ascii_case(&id)
            && !NOT_MODS.contains(&ns.as_str())
            && !broken_before
            && let Some(single) = owns(&ns)
        {
            if !out.iter().any(|(r, _)| r.mod_id.eq_ignore_ascii_case(&ns)) {
                let why = format!(
                    "{UNBOUND_OWNER_WHY} {full}, which is its own: it set it up but never registered it, so the game failed when {id} read it. A broken version, or one that doesn't match your other mods, usually causes this."
                );
                let certainty = if single { Certainty::Certain } else { Certainty::Likely };
                out.push((Raw { mod_id: ns.clone(), jar: String::new(), certainty, why, class: String::new(), needs: Vec::new() }, msg.clone()));
            }
            let why = format!("{UNBOUND_READER_WHY} {full} when it failed. That belongs to {ns}, which never registered it; the loader names whichever mod was running.");
            out.push((Raw { mod_id: id, jar: String::new(), certainty: Certainty::Possible, why, class: String::new(), needs: Vec::new() }, msg));
            continue;
        }
        let after = out.first().map(|(r, _)| r.mod_id.clone());
        let (certainty, why) = match &after {
            Some(first) if NOT_REGISTERED.is_match(&msg) => (
                Certainty::Likely,
                format!("{KNOCK_ON_SAME_STEP} {first} had already failed in the same step, and its error only says something wasn't there: \"{}\". That can follow from {first} failing first.", cut(&msg, 300)),
            ),
            Some(first) if null && same_step => (
                Certainty::Likely,
                format!("{KNOCK_ON_SAME_STEP} {first} had already failed in the same step, and its error only says something it needed was missing (\"NullPointerException: {}\"). That can follow from {first} failing first.", cut(&msg, 300)),
            ),
            _ if msg.is_empty() => (Certainty::Certain, "It failed while the game was loading, so the rest couldn't finish loading.".to_string()),
            _ => (Certainty::Certain, format!("It failed while the game was loading: \"{}\"", cut(&msg, 300))),
        };
        out.push((Raw { mod_id: id, jar: String::new(), certainty, why, class: String::new(), needs: Vec::new() }, msg));
    }
    (broken, out, undo)
}

/// When a mod had already failed to load, the game can go on a little and
/// crash somewhere else: that crash report's error is a knock-on effect.
/// The mod that failed becomes certain, and what the report's trace names
/// drops to possible. If the log only says loading was broken, the trace
/// still drops to possible (the cause is earlier in the log).
/// Tests use it without which mods are installed; everything else goes
/// through [`knock_on_by`].
#[cfg(test)]
fn knock_on(raws: &mut Vec<Raw>, loading: &str) {
    knock_on_by(raws, loading, &|_| None);
}

/// [`knock_on`], knowing which mods are installed ([`Owns`]).
fn knock_on_by(raws: &mut Vec<Raw>, loading: &str, owns: Owns) {
    let (broken, failed, undo) = loading_failures_by(loading, owns);
    let failed: Vec<Raw> = failed.into_iter().map(|(r, _)| r).collect();
    if failed.is_empty() && !broken {
        return;
    }
    let why = match failed.first() {
        Some(f) => format!("{KNOCK_ON_WHY} {} had already failed to load, so this error most likely follows from that one.", f.mod_id),
        None => format!("{KNOCK_ON_EARLIER} so this error most likely follows from an earlier one in the game log."),
    };
    for r in raws.iter_mut().filter(|r| r.certainty != Certainty::Certain && !failed.iter().any(|f| same(f, &r.mod_id, &r.jar))) {
        r.certainty = Certainty::Possible;
        r.why = why.clone();
    }
    // Failures while the loader undid the registries: knock-on too, even
    // when the loader called them failures of their own.
    if let Some(first) = failed.first() {
        for (mut u, msg) in undo {
            raws.retain(|r| !same(r, &u.mod_id, &u.jar));
            u.why = if msg.is_empty() {
                format!("{KNOCK_ON_UNDO} {} had failed, so this follows from that one.", first.mod_id)
            } else {
                format!("{KNOCK_ON_UNDO} {} had failed, so this follows from that one: \"{}\"", first.mod_id, cut(&msg, 200))
            };
            add(raws, u);
        }
    }
    for f in failed {
        // A later failure that only says something wasn't there is less
        // sure than the log's own line for it says, and a mod that only
        // read another's unbound value is less sure still.
        if f.certainty != Certainty::Certain
            && let Some(e) = raws.iter_mut().find(|e| same(e, &f.mod_id, &f.jar))
        {
            // The loader's own list names the reader too: it still only read.
            e.certainty = if f.why.starts_with(UNBOUND_READER_WHY) { Certainty::Possible } else { Certainty::Likely };
            e.why = f.why;
            continue;
        }
        add(raws, f);
    }
    raws.sort_by_key(|r| r.certainty);
}

/// How the knock-on reasons start ([`knock_on`]), so a suspect can say it
/// is one.
const KNOCK_ON_WHY: &str = "It crashed after";
const KNOCK_ON_EARLIER: &str = "Loading had already failed before this crash,";
const KNOCK_ON_UNDO: &str = "It failed while the loader was putting the registries back after";
/// A later failure in the same loading step that only says something
/// wasn't there: it follows from the first one, so it needs no fix.
const KNOCK_ON_SAME_STEP: &str = "It failed while the game was loading, after";

/// Whether a reason says the error only followed from another failure.
fn is_knock_on_why(why: &str) -> bool {
    [KNOCK_ON_WHY, KNOCK_ON_EARLIER, KNOCK_ON_UNDO, KNOCK_ON_SAME_STEP].iter().any(|p| why.starts_with(p))
}

/// Text as plain words, to match names however a mod writes them:
/// "Forbidden & Arcanus", "Forbidden Arcanus" and "forbidden_arcanus" all
/// read " forbidden arcanus ".
fn words(s: &str) -> String {
    let lower = s.to_lowercase();
    let plain: String = lower.chars().map(|c| if c.is_alphanumeric() || c == '.' { c } else { ' ' }).collect();
    let kept: Vec<&str> = plain
        .split_whitespace()
        .map(|w| w.trim_matches('.'))
        .filter(|w| !w.is_empty() && *w != "and" && *w != "the")
        .collect();
    format!(" {} ", kept.join(" "))
}

/// Whether `text` names `name` (a display name or a mod id) as whole
/// words. A one-word name counts only written with a capital, as a name
/// ("requires Create 6.0", not "failed to create").
fn mentions(text: &str, name: &str) -> bool {
    let n = words(name);
    let bare = n.trim();
    if bare.chars().count() < 4 {
        return false;
    }
    if bare.contains(' ') {
        return words(text).contains(&n);
    }
    text.split(|c: char| !c.is_alphanumeric())
        .any(|w| w.eq_ignore_ascii_case(bare) && w.chars().next().is_some_and(char::is_uppercase))
}

/// Another installed mod that `s`'s reason names (by display name or mod
/// id) and that Hopper set an older copy of aside in `.hopper-backups`
/// (it was updated or replaced), newest copy first.
fn what_changed(facts: &dyn crate::modfacts::ModFacts, root: &Path, s: &Suspect, mods: &[String], sets: &[crate::crashengine::HistorySet]) -> Option<Changed> {
    if sets.is_empty() || s.why.is_empty() {
        return None;
    }
    let why = &s.why;
    let dir = root.join("mods");
    for m in mods.iter().filter(|m| m.to_ascii_lowercase().ends_with(".jar") && **m != s.file_name) {
        let (ids, name) = facts.own_ids(&dir.join(m));
        let named = mentions(why, &name) || ids.iter().any(|i| !NOT_MODS.contains(&i.as_str()) && mentions(why, i));
        if !named || ids.is_empty() {
            continue;
        }
        let to = facts.own_version(&dir.join(m));
        for set in sets {
            for f in set.files.iter().filter(|f| f.restore_to.starts_with("mods/") && f.name.to_ascii_lowercase().ends_with(".jar")) {
                // History may keep only a note of the old file: it says which
                // file replaced it.
                let replaced = f.now.as_deref() == Some(m.as_str());
                if !replaced && !facts.own_ids(&f.path).0.iter().any(|i| ids.contains(i)) {
                    continue;
                }
                let mut from = facts.own_version(&f.path);
                if from.is_empty() && replaced {
                    from = crate::modjar::version_of(&f.name);
                }
                if !from.is_empty() && from == to {
                    continue; // the same version: not a change
                }
                return Some(Changed {
                    file_name: m.clone(),
                    name: if name.is_empty() { ids[0].clone() } else { name },
                    from,
                    to,
                    when: set.when,
                    backup: f.path.clone(),
                });
            }
        }
    }
    None
}

/// A Java crash file's "Problematic frame" line.
fn native_line(text: &str) -> String {
    let mut lines = text.lines();
    lines
        .find(|l| l.contains("Problematic frame"))
        .and_then(|_| lines.next())
        .map(|l| format!("Java crashed in {}", l.trim_start_matches('#').trim()))
        .unwrap_or_else(|| "Java itself crashed".into())
}

/// The jar in the mods folder a finding means: by file name, else by the
/// mod ids the jars say they are.
fn match_jar(r: &Raw, mods: &[String], ids: &impl Fn(&str) -> Vec<String>) -> Option<String> {
    if !r.jar.is_empty() {
        let want = r.jar.to_ascii_lowercase();
        if let Some(m) = mods.iter().find(|m| {
            let m = m.to_ascii_lowercase();
            m == want || m.strip_suffix(".disabled") == Some(want.as_str())
        }) {
            return Some(m.clone());
        }
    }
    if r.mod_id.is_empty() || NOT_MODS.contains(&r.mod_id.as_str()) {
        return None;
    }
    mods.iter()
        .find(|m| ids(m).iter().any(|i| i.eq_ignore_ascii_case(&r.mod_id)))
        .cloned()
}

/// Watches running games, every few seconds: a crash report written while
/// the game is still open (NeoForge keeps its error screen up until it's
/// closed), and mixin failures the log reports while you play.
#[derive(Default)]
pub struct LiveWatch {
    /// Per running game (by folder): (start, crash report already told,
    /// log bytes read, mods already warned about).
    games: std::collections::HashMap<PathBuf, LiveGame>,
}

#[derive(Default)]
struct LiveGame {
    started: i64,
    reported: Option<PathBuf>,
    log_read: u64,
    broken: bool,
    looked: bool,
    load_due: bool,
    warned: Vec<String>,
}

/// What one look at a running game found.
#[derive(Default)]
pub struct LiveNews {
    /// A crash report the game wrote while still open.
    pub crash: Option<Crash>,
    /// Mods whose mixins failed to apply, new since the last look.
    pub warnings: Vec<Suspect>,
}

impl LiveWatch {
    /// Forgets games that ended.
    pub fn retain(&mut self, running: &[PathBuf]) {
        self.games.retain(|k, _| running.contains(k));
    }

    /// Whether this game's crash was already told while it ran.
    pub fn reported(&self, root: &Path) -> Option<&Path> {
        self.games.get(root)?.reported.as_deref()
    }

    /// One look at the game in `root`, which started at `started`.
    pub fn look(&mut self, env: &Env, root: &Path, started: i64, mods: &[String], ids: impl Fn(&str) -> Vec<String>) -> LiveNews {
        let g = self.games.entry(root.to_path_buf()).or_default();
        if g.started != started {
            *g = LiveGame { started, ..Default::default() };
        }
        let mut news = LiveNews::default();
        // A half-loaded game writes no report: looked for until it's told or
        // shows it isn't one.
        if std::mem::take(&mut g.load_due) {
            save_load_failure(env, root, started, mods, &ids);
        }
        // A crash report while it's open.
        let newest = crate::logs::crash_reports(root)
            .into_iter()
            .find(|p| modified_secs(p).is_some_and(|t| t >= started));
        if let Some(p) = newest
            && g.reported.as_ref() != Some(&p)
        {
            g.reported = Some(p);
            news.crash = detect_with(env, root, started, mods, &ids);
        }
        // New log lines: mixin failures.
        let log = root.join("logs").join("latest.log");
        // Until the game replaces it, the log is still the last run's.
        let this_run = modified_secs(&log).is_some_and(|t| t >= started);
        let len = if this_run { fs::metadata(&log).map_or(0, |m| m.len()) } else { 0 };
        if len < g.log_read {
            g.log_read = 0; // a new log
        }
        if len > g.log_read {
            let text = read_from(&log, g.log_read, 1 << 20);
            g.log_read = len;
            g.broken |= text.contains("to a broken mod state");
            // Once the game has gone on past the failure, one look for its
            // cause: nothing more will turn up in the same log.
            if g.broken && !g.looked && text.contains("Sound engine started") {
                g.looked = true;
                g.load_due = true;
            }
            for r in mixin_failures(&text) {
                let Some(file) = match_jar(&r, mods, &ids) else { continue };
                if g.warned.contains(&file) {
                    continue;
                }
                g.warned.push(file.clone());
                news.warnings.push(Suspect {
                    file_name: file,
                    mod_id: r.mod_id,
                    certainty: Certainty::Possible,
                    why: "Its changes to the game's code (a mixin) failed to apply while you played. It may misbehave or crash later.".into(),
                    needs: Vec::new(),
                    changed: None,
                    client_only: false,
                    facts: Vec::new(),
                    ..Default::default()
                });
            }
        }
        news
    }
}

/// The mods whose mixins really failed to apply in a stretch of log: Mixin's
/// own "Mixin apply for mod x failed", "… FAILED during APPLY" and "Attach
/// error … from mod x" lines. Not what only looks like one: "Reference map
/// 'x.refmap.json' … could not be read" (most mods print it, harmless),
/// "@Mixin target … was not found" (a mixin for a mod that isn't
/// installed, skipped on purpose), or a mod's mixin that is only a frame in
/// a crash's trace printed to the log.
fn mixin_failures(text: &str) -> Vec<Raw> {
    let mut out: Vec<Raw> = Vec::new();
    for l in text.lines() {
        let id = MIXIN_FAILED
            .captures(l)
            .or_else(|| MIXIN_ERROR.captures(l))
            .or_else(|| MIXIN_ATTACH.captures(l))
            .map(|m| m[1].to_string());
        if let Some(id) = id
            && !out.iter().any(|r| r.mod_id == id)
        {
            out.push(Raw { mod_id: id, jar: String::new(), certainty: Certainty::Possible, why: MIXIN_WARNED_WHY.into(), class: String::new(), needs: Vec::new() });
        }
    }
    out
}

/// Up to `max` bytes of `p` from `from` (the newest ones when there are
/// more), as text starting at a line.
fn read_from(p: &Path, from: u64, max: u64) -> String {
    use std::io::{Read, Seek, SeekFrom};
    let Ok(mut f) = fs::File::open(p) else { return String::new() };
    let len = f.metadata().map_or(0, |m| m.len());
    let start = from.max(len.saturating_sub(max));
    let _ = f.seek(SeekFrom::Start(start));
    let mut buf = Vec::new();
    let _ = f.read_to_end(&mut buf);
    let text = String::from_utf8_lossy(&buf).into_owned();
    if start > from {
        // Cut mid-line: drop the partial first line.
        text.split_once('\n').map(|(_, r)| r.to_string()).unwrap_or_default()
    } else {
        text
    }
}

pub fn load(root: &Path) -> Option<Crash> {
    serde_json::from_slice(&fs::read(root.join(FILE)).ok()?).ok()
}

pub fn save(root: &Path, c: &Crash) {
    if let Ok(b) = serde_json::to_vec_pretty(c) {
        let _ = fs::write(root.join(FILE), b);
    }
}

pub fn clear(root: &Path) {
    let _ = fs::remove_file(root.join(FILE));
}

#[cfg(test)]
mod tests {
    use super::*;

    /// TNP Limitless 8, 2026-12-29 23:18, cut down: two mods redirect the
    /// same call, the one left out can't work without it, and the game goes
    /// on half-loaded with no crash report.
    #[test]
    fn a_half_loaded_game_gets_a_report_only_when_the_cause_is_certain() {
        let mixin = "ae2craftingcore.mixins.json:CraftingCpuLogicMixin from mod ae2craftingcore";
        let clash = format!("[29Dec2026 23:20:15.633] [Render thread/WARN] [mixin/]: @Redirect conflict. Skipping {mixin}->@Redirect::x$busy()Z with priority 1000, already redirected by crafting_tracker.mixins.json:PriorityMixin from mod crafting_tracker->@Redirect::y$busy()Z with priority 1000\n");
        let broke = format!("[29Dec2026 23:20:15.636] [Render thread/ERROR] [net.neoforged.fml.DeferredWorkQueue/]: Mod 'other' encountered an error in a deferred task:\norg.spongepowered.asm.mixin.transformer.throwables.MixinTransformerError: An unexpected critical error was encountered\nCaused by: org.spongepowered.asm.mixin.injection.throwables.InjectionError: Critical injection failure: Redirector x$busy()Z in {mixin} failed injection check, (0/1) succeeded. Scanned 1 target(s).\n");
        let on = "[29Dec2026 23:20:20.495] [Render thread/ERROR] [net.neoforged.fml.ModLoader/]: Cowardly refusing to send event A to a broken mod state\n[29Dec2026 23:20:27.290] [Render thread/INFO] [x/]: Sound engine started\n";
        let root = std::env::temp_dir().join(format!("hopper-halfload-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        for d in ["logs", "mods"] {
            fs::create_dir_all(root.join(d)).unwrap();
        }
        let dir = root.join("mods");
        fake_jar(&dir.join("core.jar"), "ae2craftingcore", "Crafting Core", "1.0");
        fake_jar(&dir.join("tracker.jar"), "crafting_tracker", "Crafting Tracker", "1.0");
        let mods = vec!["core.jar".to_string(), "tracker.jar".to_string()];
        let ids = |f: &str| crate::modjar::own_ids(&dir.join(f)).0;
        let log = root.join("logs").join("latest.log");
        let started = crate::runlog::first_time(&clash).unwrap() - 60;
        // Still loading: no sounds yet, so a crash report may still come.
        fs::write(&log, format!("{clash}{broke}")).unwrap();
        assert!(save_load_failure(&TEST, &root, started, &mods, &ids).is_none());
        // Nothing names a cause: silence.
        fs::write(&log, format!("{}{on}", broke.replace(mixin, "it"))).unwrap();
        assert!(save_load_failure(&TEST, &root, started, &mods, &ids).is_none());
        fs::write(&log, format!("{clash}{broke}{on}")).unwrap();
        let c = detect_with(&TEST, &root, started, &mods, ids).unwrap();
        assert_eq!(c.headline, "A mod failed to load");
        let s = &c.suspects[0];
        assert_eq!((s.mod_id.as_str(), s.certainty), ("ae2craftingcore", Certainty::Certain), "{:?}", c.suspects);
        assert_eq!(s.partner.as_ref().map(|p| p.name.as_str()), Some("Crafting Tracker"));
        // What goes wrong after loading had failed isn't why it failed.
        fake_jar(&dir.join("late.jar"), "latefx", "Late Effects", "1.0");
        let late = "[29Dec2026 23:20:31.000] [Render thread/INFO] [x/]: Caught error loading resourcepacks\norg.spongepowered.asm.mixin.transformer.throwables.MixinTransformerError: An unexpected critical error was encountered\nCaused by: org.spongepowered.asm.mixin.injection.throwables.InjectionError: Critical injection failure: Callback method z()V in latefx.mixins.json:M from mod latefx failed injection check, (0/1) succeeded. Scanned 1 target(s).\n";
        fs::write(&log, format!("{clash}{broke}{on}{late}")).unwrap();
        let mut with_late = mods.clone();
        with_late.push("late.jar".into());
        let c = detect_with(&TEST, &root, started, &with_late, ids).unwrap();
        assert!(c.suspects.iter().all(|s| s.mod_id != "latefx"), "{:?}", c.suspects);
        // Written once.
        assert!(save_load_failure(&TEST, &root, started, &mods, &ids).is_none());
        assert_eq!(crate::logs::crash_reports(&root).len(), 1);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn the_live_watch_skips_the_log_the_last_run_left_behind() {
        let root = std::env::temp_dir().join(format!("hopper-stalelog-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        for d in ["logs", "mods"] {
            fs::create_dir_all(root.join(d)).unwrap();
        }
        fake_jar(&root.join("mods/core.jar"), "ae2craftingcore", "Crafting Core", "1.0");
        let mods = vec!["core.jar".to_string()];
        let ids = |f: &str| crate::modjar::own_ids(&root.join("mods").join(f)).0;
        let half = "[29Dec2026 23:20:15.636] [Render thread/ERROR] [net.neoforged.fml.DeferredWorkQueue/]: Mod 'other' encountered an error in a deferred task:\norg.spongepowered.asm.mixin.transformer.throwables.MixinTransformerError: An unexpected critical error was encountered\nCaused by: org.spongepowered.asm.mixin.injection.throwables.InjectionError: Critical injection failure: Redirector x$busy()Z in ae2craftingcore.mixins.json:M from mod ae2craftingcore failed injection check, (0/1) succeeded. Scanned 1 target(s).\n[29Dec2026 23:20:20.495] [Render thread/ERROR] [net.neoforged.fml.ModLoader/]: Cowardly refusing to send event A to a broken mod state\n[29Dec2026 23:20:27.290] [Render thread/INFO] [x/]: Sound engine started\n";
        let log = root.join("logs").join("latest.log");
        let started = crate::time::now() - 60;
        // The run before was stuck the same way, and the game hasn't
        // replaced its log yet.
        fs::write(&log, half).unwrap();
        let old = std::time::UNIX_EPOCH + std::time::Duration::from_secs(started as u64 - 100);
        fs::File::options().write(true).open(&log).unwrap().set_modified(old).unwrap();
        let mut watch = LiveWatch::default();
        assert!(watch.look(&TEST, &root, started, &mods, ids).crash.is_none());
        // The game starts its own log, which then runs into the same failure.
        fs::write(&log, "[29Dec2026 23:19:00.000] [main/INFO] [x/]: starting\n").unwrap();
        assert!(watch.look(&TEST, &root, started, &mods, ids).crash.is_none());
        fs::write(&log, half).unwrap();
        let first = watch.look(&TEST, &root, started, &mods, ids).crash;
        let c = first.or_else(|| watch.look(&TEST, &root, started, &mods, ids).crash);
        assert_eq!(c.expect("told while it runs").headline, "A mod failed to load");
        let _ = fs::remove_dir_all(&root);
    }

    /// TNP Limitless 8, 2026-12-29 23:33, cut down: an add-on asks for a
    /// class its required mod has since moved, so no jar has that package.
    #[test]
    fn a_class_a_needed_mod_moved_names_both_mods() {
        let root = std::env::temp_dir().join(format!("hopper-moved-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        for d in ["crash-reports", "logs", "mods"] {
            fs::create_dir_all(root.join(d)).unwrap();
        }
        let dir = root.join("mods");
        let jar = |file: &str, id: &str, name: &str, needs: &str, class: &str| {
            let mut z = zip::ZipWriter::new(fs::File::create(dir.join(file)).unwrap());
            z.start_file::<_, ()>("META-INF/neoforge.mods.toml", Default::default()).unwrap();
            std::io::Write::write_all(&mut z, format!("modLoader=\"javafml\"\n[[mods]]\nmodId=\"{id}\"\nversion=\"1.0\"\ndisplayName=\"{name}\"\n{needs}").as_bytes()).unwrap();
            z.start_file::<_, ()>(class, Default::default()).unwrap();
            z.finish().unwrap();
        };
        jar("zoo.jar", "zoo", "Zoo", "", "com/x/zoo/common/crab/Crab.class");
        jar("pens.jar", "pens", "Pens", "[[dependencies.pens]]\nmodId=\"zoo\"\nmandatory=true\nversionRange=\"[1.0,2.0)\"\n", "com/y/pens/Client.class");
        let report = "---- Minecraft Crash Report ----\nTime: x\nDescription: Mod loading error has occurred\n\n\
            java.lang.Exception: Mod Loading has failed\n\tat x\n\n-- MOD pens --\nDetails:\n\
            Caused by: java.lang.NoClassDefFoundError: com/x/zoo/world/entity/crab/Crab\n\
            \tat TRANSFORMER/pens@1.0/com.y.pens.Client.init(Client.java:18)\n";
        let mods = vec!["pens.jar".to_string(), "zoo.jar".to_string()];
        let ids = |f: &str| crate::modjar::own_ids(&dir.join(f)).0;
        let path = root.join("crash-reports/crash-2026-12-29_23.34.51-client.txt");
        fs::write(&path, report).unwrap();
        let c = from_report(&root, &path, &mods, ids).unwrap();
        let s = c.suspects.iter().find(|s| s.mod_id == "pens").unwrap();
        assert_eq!(s.partner.as_ref().map(|p| p.name.as_str()), Some("Zoo"), "{:?}", c.suspects);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn a_server_s_good_start_is_the_one_before_the_run_that_crashed() {
        let root = std::env::temp_dir().join(format!("hopper-goodrun-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let now = crate::time::now();
        // An older Hopper's file: one time a line.
        fs::write(root.join(GOOD_RUN_FILE), (now - 9000).to_string()).unwrap();
        mark_good_start(&root, now - 600);
        // Read again by a restarted Hopper: still one start.
        mark_good_start(&root, now - 600);
        assert_eq!(good_runs(&root).len(), 2);
        // It crashed while up: what changed before that start led to it.
        assert_eq!(good_run_before(&root, now - 10), Some(now - 9000));
        good_start_ended(&root, now - 600);
        assert_eq!(good_run_before(&root, now - 10), Some(now - 9000));
        // The next start hangs: the one before it worked.
        assert_eq!(good_run_before(&root, now + 600), Some(now - 600));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn world_data_asking_for_a_turned_off_mod_names_it_and_what_it_needs() {
        let root = std::env::temp_dir().join(format!("hopper-offdata-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        for d in ["crash-reports", "logs", "mods"] {
            fs::create_dir_all(root.join(d)).unwrap();
        }
        let dir = root.join("mods");
        fake_jar(&dir.join("lib.jar.disabled"), "azurelib", "AzureLib", "3.2");
        let mut z = zip::ZipWriter::new(fs::File::create(dir.join("books.jar.disabled")).unwrap());
        z.start_file::<_, ()>("META-INF/neoforge.mods.toml", Default::default()).unwrap();
        std::io::Write::write_all(&mut z, b"modLoader=\"javafml\"\n[[mods]]\nmodId=\"books\"\nversion=\"1.0\"\ndisplayName=\"Books\"\n[[dependencies.books]]\nmodId=\"azurelib\"\ntype=\"required\"\nversionRange=\"[3.0,)\"\n").unwrap();
        z.finish().unwrap();
        fake_jar(&dir.join("screen.jar"), "screen", "Difficulty Screen", "1.0");
        let mods: Vec<String> = ["lib.jar.disabled", "books.jar.disabled", "screen.jar"].map(String::from).to_vec();
        let ids = |f: &str| crate::modjar::own_ids(&dir.join(f)).0;
        let log = "[30Dec2026 02:00:00.000] [x/]: Failed to decode json: Unknown registry key in ResourceKey[minecraft:root / minecraft:item]: othermod:ore\n[30Dec2026 02:41:35.269] [Render thread/ERROR] [net.minecraft.resources.RegistryDataLoader/]: Registry loading errors:\n> Errors in registry x:orb:\nCaused by: java.lang.IllegalStateException: Unknown registry key in ResourceKey[minecraft:root / minecraft:item]: books:abyssal_orb\n[30Dec2026 02:41:35.300] [x/]: done\n";
        fs::write(root.join("logs/latest.log"), log).unwrap();
        let report = "---- Minecraft Crash Report ----\nTime: x\nDescription: mouseClicked event handler\n\njava.lang.IllegalStateException: Failed to load registries due to above errors\n\tat TRANSFORMER/screen@1.0/a.Screen.click(Screen.java:1)\n";
        let path = root.join("crash-reports/crash-2026-12-30_02.41.35-client.txt");
        fs::write(&path, report).unwrap();
        let c = detect_with(&TEST, &root, 0, &mods, ids).unwrap();
        assert_eq!(c.suspects.len(), 1, "{:?}", c.suspects);
        let s = &c.suspects[0];
        assert_eq!((s.mod_id.as_str(), s.certainty), ("books", Certainty::Certain));
        assert_eq!(s.turn_on, ["books.jar", "lib.jar"]);
        assert!(s.steps.is_empty(), "{:?}", s.steps);
        assert_eq!(verdict(&c, &|_| "Books".to_string()), "Books is turned off");
        // Turned back on since: the report's mod list still says they weren't loaded.
        for n in ["lib", "books"] {
            fs::rename(dir.join(format!("{n}.jar.disabled")), dir.join(format!("{n}.jar"))).unwrap();
        }
        fs::write(&path, format!("{report}\n\tMod List: \n\t\tscreen.jar |Difficulty Screen |screen |1.0 |Manifest: NOSIGNATURE\n")).unwrap();
        let mods: Vec<String> = ["lib.jar", "books.jar", "screen.jar"].map(String::from).to_vec();
        let ids = |f: &str| crate::modjar::own_ids(&dir.join(f)).0;
        let c = detect_with(&TEST, &root, 0, &mods, ids).unwrap();
        assert_eq!((c.suspects[0].mod_id.as_str(), c.suspects[0].turn_on.len()), ("books", 2), "{:?}", c.suspects);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn only_a_start_that_reached_the_title_screen_worked() {
        let root = std::env::temp_dir().join(format!("hopper-title-{}", std::process::id()));
        fs::create_dir_all(root.join("logs")).unwrap();
        let log = root.join("logs").join("latest.log");
        let now = crate::time::now();
        fs::write(&log, "[modloading-worker-0/INFO]: Registered gift\n").unwrap();
        assert!(!reached_title(&root, now - 60));
        fs::write(&log, "[Render thread/INFO]: Sound engine started\n").unwrap();
        assert!(reached_title(&root, now - 60));
        fs::write(&log, "[x]: Cowardly refusing to send event A to a broken mod state\n[Render thread/INFO]: Sound engine started\n").unwrap();
        assert!(!reached_title(&root, now - 60));
        fs::write(&log, "[Render thread/INFO]: Sound engine started\n").unwrap();
        // The log of an earlier run says nothing about this one.
        assert!(!reached_title(&root, now + 60));
        let _ = fs::remove_dir_all(root);
    }
    use std::collections::HashMap;

    // What the app keeps (History, added dates, config suggestions) is
    // empty here: tests that need it live with the app glue in hopper-core
    // (crashapp.rs), or pass their own Env.
    fn no_history(_: &Path) -> Vec<crate::crashengine::HistorySet> {
        Vec::new()
    }
    fn no_dates(_: &Path) -> HashMap<String, i64> {
        HashMap::new()
    }
    fn no_switches(_: &Path, _: &str, _: &str, _: &[Suspect], _: bool) -> (Vec<Switch>, Vec<Switch>) {
        Default::default()
    }
    fn kept(p: &Path) -> bool {
        p.exists()
    }
    pub(super) const TEST: Env<'static> =
        Env { facts: &crate::modjar::Plain, history: &no_history, added: &no_dates, switches: &no_switches, kept: &kept };

    fn detect(root: &Path, started: i64, mods: &[String], ids: impl Fn(&str) -> Vec<String>) -> Option<Crash> {
        detect_with(&TEST, root, started, mods, ids)
    }
    fn reread(root: &Path, saved: &Crash, mods: &[String], ids: impl Fn(&str) -> Vec<String>) -> Option<Crash> {
        reread_with(&TEST, root, saved, mods, ids)
    }
    fn from_report(root: &Path, report: &Path, mods: &[String], ids: impl Fn(&str) -> Vec<String>) -> Option<Crash> {
        from_report_with(&TEST, root, report, mods, ids)
    }
    fn server(root: &Path) -> Option<Crash> {
        server_with(&TEST, root)
    }
    fn server_report(root: &Path, report: &Path) -> Option<Crash> {
        server_report_with(&TEST, root, report)
    }
    fn jar_name(mods_dir: &Path, file: &str) -> String {
        jar_name_with(&crate::modjar::Plain, mods_dir, file)
    }

    #[test]
    fn verdict_names_every_sure_mod_and_skips_knock_ons() {
        let name = |s: &Suspect| s.mod_id.to_uppercase();
        let mut c = Crash { suspects: vec![sus("a.jar", "a", Certainty::Certain), sus("b.jar", "b", Certainty::Certain), sus("c.jar", "c", Certainty::Certain)], ..Default::default() };
        assert_eq!(verdict(&c, &name), "A and 2 more failed to load");
        // The mod that stopped loading comes first, like on the card.
        c.stopped = Some(Stopped { file_name: "c.jar".into(), mod_id: "c".into(), ..Default::default() });
        assert_eq!(verdict(&c, &name), "C and 2 more failed to load");
        c.stopped = None;
        c.suspects[2].knock_on = true;
        assert_eq!(verdict(&c, &name), "A and B failed to load");
        c.suspects[2].knock_on = false;
        c.suspects[1].knock_on = true;
        c.suspects[2].certainty = Certainty::Likely;
        assert_eq!(verdict(&c, &name), "A failed to load");
        assert_eq!(to_turn_off(&c).iter().map(|s| s.mod_id.as_str()).collect::<Vec<_>>(), ["a", "c"]);
        c.suspects[0].partner = Some(Partner { file_name: "l.jar".into(), name: "Lib".into(), version: "1.0".into() });
        assert_eq!(verdict(&c, &name), "A doesn't match Lib");
    }

    #[test]
    fn a_mod_switched_back_on_is_forgotten_as_turned_off() {
        let mut c = Crash { turned_off: vec!["a.jar".into(), "b.jar".into()], ..Default::default() };
        // Nothing is on again: nothing changes.
        assert!(!forget_turned_back_on(&mut c, |_| false));
        assert_eq!(c.turned_off.len(), 2);
        // b.jar back on (Undo, toast or the Mods table): only a.jar stays.
        assert!(forget_turned_back_on(&mut c, |f| f == "b.jar"));
        assert_eq!(c.turned_off, ["a.jar"]);
        assert!(forget_turned_back_on(&mut c, |f| f == "a.jar"));
        assert!(c.turned_off.is_empty());
    }

    #[test]
    fn certainty_words_are_plain_and_the_meter_matches() {
        let all = [Certainty::Certain, Certainty::Likely, Certainty::Possible];
        assert_eq!(all.map(|c| c.word()), ["Sure", "Probably", "Maybe"]);
        assert_eq!(all.map(|c| c.dots()), [3, 2, 1]);
    }

    #[test]
    fn the_stuck_sentence_names_the_quiet_time_and_no_cpu_figures() {
        let l = stuck_line("TNP looks stuck while loading mods (no progress for 4 min, CPU idle: 1.00 of a core)", "game");
        assert_eq!(l, "Nothing new was written for 4 minutes, so the game is probably stuck.");
        assert!(!l.contains("core"));
        let l = stuck_line("Audit looks stuck (no new log line for 1 minute: 1.00 of a core)", "server");
        assert_eq!(l, "Nothing new was written for 1 minute, so the server is probably stuck.");
        assert_eq!(stuck_line("looks stuck", "game"), "The game stopped writing to its log, so it is probably stuck.");
    }

    #[test]
    fn the_button_names_the_mod_unless_it_is_a_guess_or_the_name_is_long() {
        assert_eq!(turn_off_label("Audit Mod", Certainty::Certain, 1), "Turn off Audit Mod");
        assert_eq!(turn_off_label("Audit Mod", Certainty::Likely, 1), "Turn off Audit Mod");
        assert_eq!(turn_off_label("Audit Mod", Certainty::Possible, 1), "Turn off this mod");
        assert_eq!(turn_off_label("Extremely Long Mod Name: Ultimate Reborn Edition Remastered", Certainty::Certain, 1), "Turn off this mod");
        assert_eq!(turn_off_label("A", Certainty::Certain, 3), "Turn off 3 mods");
        assert_eq!(turn_off_label("A", Certainty::Certain, 0), "Turn off");
    }

    #[test]
    fn the_headline_is_plain_and_does_not_claim_a_guess() {
        let mut c = Crash { suspects: vec![sus("a.jar", "a", Certainty::Certain)], ..Default::default() };
        assert_eq!(plain_headline(&c, Some("Audit Mod")), "Audit Mod crashed the game.");
        c.stopped = Some(Stopped { file_name: "a.jar".into(), mod_id: "a".into(), ..Default::default() });
        assert_eq!(plain_headline(&c, Some("Audit Mod")), "Audit Mod failed to load.");
        c.stopped = None;
        c.suspects[0].certainty = Certainty::Possible;
        assert_eq!(plain_headline(&c, Some("Audit Mod")), "The game crashed, and Hopper is not sure which mod caused it.");
        c.stuck = true;
        assert_eq!(plain_headline(&c, Some("Audit Mod")), "The game stopped responding while starting.");
        // The first suspect that is only a knock-on is not the lead.
        let mut k = sus("k.jar", "k", Certainty::Possible);
        k.knock_on = true;
        let c = Crash { suspects: vec![k, sus("b.jar", "b", Certainty::Likely)], ..Default::default() };
        assert_eq!(lead_suspect(&c).map(|s| s.mod_id.as_str()), Some("b"));
    }

    #[test]
    fn the_one_click_offer_is_the_sure_mods_else_the_best_guess() {
        let mut c = Crash { suspects: vec![sus("a.jar", "a", Certainty::Possible), sus("b.jar", "b", Certainty::Possible)], ..Default::default() };
        // Only guesses: the first one, and only that.
        assert_eq!(turn_off_offer(&c).iter().map(|s| s.mod_id.as_str()).collect::<Vec<_>>(), ["a"]);
        // A guess that is a knock-on or only read a value is skipped.
        c.suspects[0].knock_on = true;
        assert_eq!(turn_off_offer(&c).iter().map(|s| s.mod_id.as_str()).collect::<Vec<_>>(), ["b"]);
        c.suspects[1].timing = true;
        assert!(turn_off_offer(&c).is_empty());
        // Anything Likely or better wins over a guess.
        c.suspects.push(sus("c.jar", "c", Certainty::Likely));
        c.suspects[0].knock_on = false;
        assert_eq!(turn_off_offer(&c).iter().map(|s| s.mod_id.as_str()).collect::<Vec<_>>(), ["c"]);
    }

    #[test]
    fn later_failures_that_only_miss_something_are_likely_and_undo_ones_knock_on() {
        let log = "[x] [ERROR]: Caught exception during event RegisterEvent@1 dispatch for modid first\njava.lang.NoSuchMethodError: 'void a.B.<init>()'\n\tat TRANSFORMER/first@1/f.X.y(X.java:1)\n\
[x] [ERROR]: Caught exception during event RegisterEvent@2 dispatch for modid second\njava.lang.IllegalStateException: Block x has no item\n\tat TRANSFORMER/second@1/s.X.y(X.java:1)\n\
[x] [ERROR]: Caught exception during event RegisterEvent@3 dispatch for modid third\njava.lang.NullPointerException: Trying to access unbound value: ResourceKey[minecraft:item / third:x]\n\tat TRANSFORMER/neoforge@21/net.neoforged.neoforge.registries.RegistryManager.revertToVanilla(RegistryManager.java:116)\n";
        let (_, failed, undo) = loading_failures_all(log);
        assert_eq!(failed.iter().map(|(r, _)| (r.mod_id.as_str(), r.certainty)).collect::<Vec<_>>(), [("first", Certainty::Certain), ("second", Certainty::Likely)]);
        assert_eq!(undo.iter().map(|(r, _)| r.mod_id.as_str()).collect::<Vec<_>>(), ["third"]);
        let mut raws = Vec::new();
        knock_on(&mut raws, log);
        let third = raws.iter().find(|r| r.mod_id == "third").unwrap();
        assert!(is_knock_on_why(&third.why) && third.certainty == Certainty::Possible, "{third:?}");
    }

    fn sus(file: &str, id: &str, c: Certainty) -> Suspect {
        Suspect { file_name: file.into(), mod_id: id.into(), certainty: c, why: String::new(), needs: Vec::new(), changed: None, client_only: false, facts: Vec::new(), ..Default::default() }
    }

    #[test]
    fn a_library_is_not_the_likely_cause() {
        let deps: std::collections::HashMap<String, usize> = [("architectury".to_string(), 40)].into();
        let ids = |f: &str| if f.starts_with("arch") { vec!["architectury".to_string()] } else { vec![] };
        // The library first in the chain, a mod that called it next.
        let mut s = vec![sus("architectury.jar", "architectury", Certainty::Likely), sus("caller.jar", "caller", Certainty::Possible)];
        demote_libraries(&mut s, &deps, &ids, &[]);
        assert_eq!((s[0].file_name.as_str(), s[0].certainty), ("caller.jar", Certainty::Likely));
        assert_eq!(s[1].certainty, Certainty::Possible);
        assert!(s[0].why.contains("architectury"));
        // Only the library: nothing is called likely.
        let mut s = vec![sus("architectury.jar", "architectury", Certainty::Likely)];
        demote_libraries(&mut s, &deps, &ids, &[]);
        assert_eq!(s[0].certainty, Certainty::Possible);
        // What the loader names stays certain, library or not.
        let mut s = vec![sus("architectury.jar", "architectury", Certainty::Certain)];
        demote_libraries(&mut s, &deps, &ids, &[]);
        assert_eq!(s[0].certainty, Certainty::Certain);
    }

    #[test]
    fn a_mod_with_add_ons_failing_on_its_own_content_is_not_a_library() {
        // Twilight Forest: four add-ons need it, and the error names its own model layer.
        let deps: std::collections::HashMap<String, usize> = [("twilightforest".to_string(), 4)].into();
        let ids = |f: &str| if f.starts_with("twilight") { vec!["twilightforest".to_string()] } else { vec![] };
        let mut s = vec![sus("twilightforest.jar", "twilightforest", Certainty::Likely), sus("caller.jar", "caller", Certainty::Possible)];
        demote_libraries(&mut s, &deps, &ids, &["twilightforest".to_string()]);
        assert_eq!((s[0].mod_id.as_str(), s[0].certainty), ("twilightforest", Certainty::Likely));
        assert_eq!(s[1].certainty, Certainty::Possible);
        assert!(s[0].why.is_empty(), "no library sentence: {}", s[0].why);
    }

    #[test]
    fn the_loader_s_named_mod_beats_the_stack() {
        let report = "Description: Exception in server tick loop\n\n\
net.neoforged.fml.ModLoadingException: Loading errors encountered:\n\
\t- Mystical Agriculture Plus (mysticalagricultureplus) encountered an error while dispatching the net.neoforged.neoforge.event.BuildCreativeModeTabContentsEvent event\n\
\t  java.lang.IllegalArgumentException: Itemstack 1 mysticalagricultureplus:fe_seeds does not exist in tab's list\n\n\
\tat MC-BOOTSTRAP/fml_loader@4.0.45/net.neoforged.fml.ModContainer.acceptEvent(ModContainer.java:181) ~[loader-4.0.45.jar%23107!/:4.0] {re:mixin}\n\
\tat TRANSFORMER/minecraft@1.21.1/net.minecraft.world.item.CreativeModeTabs.tryRebuildTabContents(CreativeModeTabs.java:2177) ~[client-1.21.1-20240808.144430-srg.jar%231295!/:?] {}\n\
\tat TRANSFORMER/computercraft@1.120.2/dan200.computercraft.shared.CommonHooks.onServerStarted(CommonHooks.java:97) ~[cc-tweaked-1.21.1-forge-1.120.2.jar%231486!/:1.120.2] {re:classloading}\n\
\tat java.base/java.lang.Thread.run(Thread.java:1583) [?:?] {}\n";
        let s = signals(report);
        assert_eq!((s[0].mod_id.as_str(), s[0].certainty), ("mysticalagricultureplus", Certainty::Certain));
        assert!(!s.iter().any(|r| r.mod_id == "fml_loader"));
        assert_eq!(
            headline(report),
            "Exception in server tick loop · IllegalArgumentException: Itemstack 1 mysticalagricultureplus:fe_seeds does not exist in tab's list"
        );
        // A known error, said plainly, with what to do.
        assert!(s[0].why.contains("creative tab next to mysticalagricultureplus:fe_seeds"), "{}", s[0].why);
        let cc = s.iter().find(|r| r.mod_id == "computercraft").unwrap();
        assert_eq!(cc.certainty, Certainty::Possible);
        assert!(cc.why.contains("mysticalagricultureplus failed"), "{}", cc.why);
    }

    /// The newest crash of the instance in `HOPPER_CRASH_ROOT`, read again
    /// (read only: nothing is saved).
    #[test]
    #[ignore]
    fn detect_live() {
        let Ok(root) = std::env::var("HOPPER_CRASH_ROOT") else { return };
        let root = PathBuf::from(root);
        let dir = root.join("mods");
        let mods: Vec<String> = fs::read_dir(&dir)
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.ends_with(".jar") || n.ends_with(".jar.disabled"))
            .collect();
        let c = detect(&root, 0, &mods, |f| crate::modjar::own_ids(&dir.join(f)).0).expect("a crash");
        println!("headline: {}", c.headline);
        for s in &c.suspects {
            println!("{:?} {} ({}): {}", s.certainty, s.file_name, s.mod_id, s.why);
            if let Some(ch) = &s.changed {
                println!("   changed: {} {} -> {} at {} (old copy {})", ch.name, ch.from, ch.to, ch.when, ch.backup.display());
            }
        }
        if let Some(st) = &c.stopped {
            println!("stopped: {} | error: {} | skipped: {:?}", st.file_name, st.error, st.skipped);
        }
    }

    /// The last crash of the server in `HOPPER_SERVER_ROOT` (read only).
    /// `cargo test server_live -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn server_live() {
        let Ok(root) = std::env::var("HOPPER_SERVER_ROOT") else { return };
        let Some(c) = server(Path::new(&root)) else {
            println!("no crash");
            return;
        };
        println!("headline: {}
source: {}", c.headline, c.source.display());
        for s in &c.suspects {
            println!("{:?} {} ({}){}: {}", s.certainty, s.file_name, s.mod_id, if s.client_only { " client-only" } else { "" }, s.why);
            if let Some(ch) = &s.changed {
                println!("   changed: {} {} -> {}", ch.name, ch.from, ch.to);
            }
        }
        println!("lingered: {:?}", c.lingered_note());
        if let Some(st) = &c.stopped {
            println!("stopped: {} | error: {} | skipped: {:?}", st.file_name, st.error, st.skipped);
        }
    }

    /// The saved crash of the instance in `HOPPER_CRASH_ROOT` read again
    /// (read only: printed, not saved).
    #[test]
    #[ignore]
    fn reread_live() {
        let Ok(root) = std::env::var("HOPPER_CRASH_ROOT") else { return };
        let root = PathBuf::from(root);
        let dir = root.join("mods");
        let mods: Vec<String> = fs::read_dir(&dir)
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.ends_with(".jar") || n.ends_with(".jar.disabled"))
            .collect();
        let saved = load(&root).expect("a saved crash");
        println!("saved: {:?}", saved.suspects.iter().map(|s| (s.certainty, s.file_name.clone())).collect::<Vec<_>>());
        match reread(&root, &saved, &mods, |f| crate::modjar::own_ids(&dir.join(f)).0) {
            Some(c) => println!(
                "reread: {:?}",
                c.suspects.iter().map(|s| (s.certainty, s.file_name.clone(), s.changed.as_ref().map(|ch| (ch.from.clone(), ch.to.clone())))).collect::<Vec<_>>()
            ),
            None => println!("reread: unchanged"),
        }
    }

    /// How many mods in `HOPPER_DEPS_DIR` need each of a few libraries (read only).
    #[test]
    #[ignore]
    fn dependents_live() {
        let Ok(dir) = std::env::var("HOPPER_DEPS_DIR") else { return };
        let d = crate::modfacts::ModFacts::dependents(&crate::modjar::Plain, Path::new(&dir));
        for id in ["architectury", "cloth_config", "geckolib", "sable", "create"] {
            println!("{id}: {}", d.get(id).copied().unwrap_or(0));
        }
    }

    const LOADING: &str = "---- Minecraft Crash Report ----
Description: Mod loading failures have occurred; consult the issue messages for more details

net.neoforged.neoforge.logging.CrashReportExtender$ModLoadingCrashException: Mod loading has failed

-- Mod loading issue for: mobflowutilities --
Details:
\tMod file: /G:/Games/Instances/Pack/mods/mobflowutilities-3.1.10.10-mc-1.21.1.jar
\tFailure message: Mod mobflowutilities requires neoforge 21.1.259 or above
\t\tCurrently, neoforge is 21.1.256
\t\t
\tMod version: 3.1.10.10-mc-1.21.1

-- System Details --
";

    const TRACE: &str = "Description: Unexpected error

java.lang.IllegalStateException: There is no recipe category registered
\tat TRANSFORMER/jei@19.64.0.454/mezz.jei.A.get(A.java:39) ~[jei-1.21.1-neoforge-19.64.0.454.jar%231834!/:19.64.0.454] {re:classloading}
\tat TRANSFORMER/jei@19.64.0.454/mezz.jei.B.hide(B.java:360) ~[jei-1.21.1-neoforge-19.64.0.454.jar%231834!/:19.64.0.454] {re:classloading}
\tat TRANSFORMER/irons_nouveau@0.17.22/dev.x.Plugin.tick(Plugin.java:37) ~[irons-nouveau-0.17.22-mc1.21.1-neoforge.jar%231817!/:?] {re:classloading}
\tat MC-BOOTSTRAP/net.neoforged.bus/net.neoforged.bus.EventBus.post(EventBus.java:360) ~[bus-8.0.5.jar%23110!/:?] {}
\tat TRANSFORMER/neoforge@21.1.256/net.neoforged.neoforge.client.ClientHooks.tick(ClientHooks.java:1077) ~[neoforge-21.1.256-universal.jar%231276!/:?] {re:mixin}
\tat TRANSFORMER/minecraft@1.21.1/net.minecraft.client.Minecraft.tick(Minecraft.java:1915) ~[client-1.21.1-srg.jar%231275!/:?] {re:mixin}
\tat java.base/java.lang.Thread.run(Thread.java:1583) [?:?] {}


A detailed walkthrough of the error
-- Head --
\tat TRANSFORMER/other@1/x.Y.z(Y.java:1) ~[other-1.jar%231!/:?] {}
";

    #[test]
    fn loader_issues_are_certain_with_the_reason() {
        let s = signals(LOADING);
        assert_eq!(s.len(), 1);
        assert_eq!(s[0].mod_id, "mobflowutilities");
        assert_eq!(s[0].jar, "mobflowutilities-3.1.10.10-mc-1.21.1.jar");
        assert_eq!(s[0].certainty, Certainty::Certain);
        assert!(s[0].why.contains("requires neoforge 21.1.259 or above. Currently, neoforge is 21.1.256"), "{}", s[0].why);
        assert!(headline(LOADING).starts_with("Mod loading failures have occurred"));
    }

    #[test]
    fn the_first_mod_in_the_trace_is_likely_the_rest_possible() {
        let s = signals(TRACE);
        let ids: Vec<(&str, Certainty)> = s.iter().map(|r| (r.mod_id.as_str(), r.certainty)).collect();
        assert_eq!(ids, [("jei", Certainty::Likely), ("irons_nouveau", Certainty::Possible)], "loader, game and later stacks skipped");
        assert!(s[1].why.contains("jei"));
        assert_eq!(headline(TRACE), "Unexpected error · IllegalStateException: There is no recipe category registered");
    }

    #[test]
    fn mixin_failures_and_matching_to_jars() {
        let log = "[12:00:00] [main/ERROR] [mixin/]: Mixin apply for mod coolmod failed coolmod.mixins.json:AMixin from mod coolmod -> net.minecraft.X";
        let s = signals(log);
        assert_eq!((s[0].mod_id.as_str(), s[0].certainty), ("coolmod", Certainty::Likely));
        let mods = vec!["CoolMod-2.0.jar".to_string(), "jei-1.21.1-neoforge-19.64.0.454.jar.disabled".to_string()];
        let ids = |f: &str| if f.starts_with("CoolMod") { vec!["coolmod".to_string()] } else { Vec::new() };
        assert_eq!(match_jar(&s[0], &mods, &ids).as_deref(), Some("CoolMod-2.0.jar"));
        let jei = &signals(TRACE)[0];
        assert_eq!(match_jar(jei, &mods, &ids).as_deref(), Some("jei-1.21.1-neoforge-19.64.0.454.jar.disabled"));
    }

    #[test]
    fn a_missing_mod_worded_twice_is_needed_once() {
        let t = "Mod coolmod requires balm 21.0.0 or above\nCurrently, balm is not installed\n\tMod ID: 'balm', Requested by: 'coolmod', Expected range: '[21.0.0,)', Actual version: '[MISSING]'\n";
        let t = format!("-- Mod loading issue for: coolmod --\nDetails:\n\tMod file: /x/mods/coolmod-1.0.jar\n\tFailure message: {t}");
        let s = signals(&t);
        assert_eq!(s.iter().map(|r| r.needs.len()).sum::<usize>(), 1, "{:?}", s.iter().map(|r| &r.needs).collect::<Vec<_>>());
    }

    #[test]
    fn neoforge_missing_dependency_is_offered() {
        let t = "-- Mod loading issue for: coolmod --\nDetails:\n\tMod file: /x/mods/coolmod-1.0.jar\n\tFailure message: Mod coolmod requires balm 21.0.0 or above\n\t\tCurrently, balm is not installed\n\t\t\n\tMod version: 1.0\n";
        let s = signals(t);
        assert_eq!(s[0].needs, [("balm".to_string(), "21.0.0 or above".to_string())]);
    }

    #[test]
    fn fabric_refusals_and_missing_mods() {
        let log = "Incompatible mods found!\n - Mod 'Sodium Extra' (sodium-extra) 0.5.1 requires version 0.5.0 of mod 'Sodium' (sodium), but only the wrong version is present: 0.4.10!\n - Mod 'Cool Mod' (coolmod) 1.0 requires any version of mod 'Cloth Config API' (cloth-config), which is missing!\n";
        let s = signals(log);
        let ids: Vec<&str> = s.iter().map(|r| r.mod_id.as_str()).collect();
        assert_eq!(ids, ["sodium-extra", "coolmod"]);
        assert!(s.iter().all(|r| r.certainty == Certainty::Certain));
        assert!(s[0].why.contains("version 0.5.0 of Sodium"), "{}", s[0].why);
        assert!(s[0].needs.is_empty(), "wrong version, not missing");
        assert_eq!(s[1].needs, [("cloth-config".to_string(), String::new())]);
    }

    #[test]
    fn fabric_frames_go_through_packages_and_mixin_names() {
        let t = "Description: Rendering overlay\n\njava.lang.NullPointerException: oops\n\tat com.cool.render.Thing.draw(Thing.java:10)\n\tat net.minecraft.class_310.handler$zza000$sodium$onRender(class_310.java:1)\n\tat com.other.lib.Util.call(Util.java:3)\n\tat net.minecraft.class_310.method_1523(class_310.java:2)\n";
        let s = signals(t);
        assert_eq!(s[0].class, "com.cool.render.Thing");
        assert_eq!(s[0].certainty, Certainty::Likely);
        assert_eq!((s[1].mod_id.as_str(), s[1].certainty), ("sodium", Certainty::Possible));
        assert_eq!(s[2].class, "com.other.lib.Util");

        // Packages to jars, from real zip file lists.
        let dir = std::env::temp_dir().join(format!("hopper-pkgidx-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let jar = |name: &str, classes: &[&str]| {
            use std::io::Write;
            let mut z = zip::ZipWriter::new(fs::File::create(dir.join(name)).unwrap());
            for c in classes {
                z.start_file(*c, zip::write::SimpleFileOptions::default()).unwrap();
                z.write_all(b"x").unwrap();
            }
            z.finish().unwrap();
        };
        jar("cool-1.0.jar", &["com/cool/render/Thing.class", "shaded/lib/A.class"]);
        jar("other-2.0.jar", &["com/other/lib/Util.class", "shaded/lib/B.class"]);
        let mods = vec!["cool-1.0.jar".to_string(), "other-2.0.jar".to_string()];
        let idx = PackageIndex::build(&dir, &mods);
        assert_eq!(idx.jar_of("com.cool.render.Thing"), Some("cool-1.0.jar"));
        assert_eq!(idx.jar_of("com.other.lib.Util$Inner"), Some("other-2.0.jar"));
        assert_eq!(idx.jar_of("shaded.lib.A"), None, "a package in two jars is no one's");
        // A jar turned off counts only where no jar that's on has the package.
        jar("cool-0.9.jar.disabled", &["com/cool/render/Thing.class"]);
        jar("portals-1.0.jar.disabled", &["com/portals/mixin/ChunkMixin.class"]);
        let mut with_off = mods.clone();
        with_off.extend(["cool-0.9.jar.disabled".to_string(), "portals-1.0.jar.disabled".to_string()]);
        let idx = PackageIndex::build(&dir, &with_off);
        assert_eq!(idx.jar_of("com.cool.render.Thing"), Some("cool-1.0.jar"), "the old copy kept off doesn't hide it");
        assert_eq!(idx.jar_of("com.portals.mixin.ChunkMixin"), Some("portals-1.0.jar.disabled"));

        // And through detect.
        fs::create_dir_all(dir.join("root/crash-reports")).unwrap();
        fs::create_dir_all(dir.join("root/logs")).unwrap();
        fs::create_dir_all(dir.join("root/mods")).unwrap();
        for m in &mods {
            fs::copy(dir.join(m), dir.join("root/mods").join(m)).unwrap();
        }
        fs::write(dir.join("root/logs/latest.log"), "").unwrap();
        fs::write(dir.join("root/crash-reports/crash-x-client.txt"), t).unwrap();
        let c = detect(&dir.join("root"), crate::time::now() - 5, &mods, |_| Vec::new()).unwrap();
        let files: Vec<&str> = c.suspects.iter().map(|s| s.file_name.as_str()).collect();
        assert_eq!(files, ["cool-1.0.jar", "other-2.0.jar"]);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn live_watch_tells_a_crash_once_and_new_mixin_failures() {
        let root = std::env::temp_dir().join(format!("hopper-live-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("crash-reports")).unwrap();
        fs::create_dir_all(root.join("logs")).unwrap();
        let mods = vec!["coolmod-1.0.jar".to_string(), "mobflowutilities-3.1.10.10-mc-1.21.1.jar".to_string()];
        let ids = |f: &str| if f.starts_with("coolmod") { vec!["coolmod".to_string()] } else { Vec::new() };
        let started = crate::time::now() - 5;
        let mut w = LiveWatch::default();
        fs::write(root.join("logs/latest.log"), "[main/INFO]: starting
").unwrap();
        let n = w.look(&TEST, &root, started, &mods, ids);
        assert!(n.crash.is_none() && n.warnings.is_empty());
        // A mixin failure appears.
        let mut log = fs::read_to_string(root.join("logs/latest.log")).unwrap();
        log.push_str("[main/ERROR] [mixin/]: Mixin apply for mod coolmod failed coolmod.mixins.json:A
");
        fs::write(root.join("logs/latest.log"), &log).unwrap();
        let n = w.look(&TEST, &root, started, &mods, ids);
        assert_eq!(n.warnings.len(), 1);
        assert_eq!(n.warnings[0].file_name, "coolmod-1.0.jar");
        // Not again.
        log.push_str("[main/ERROR] [mixin/]: Mixin apply for mod coolmod failed coolmod.mixins.json:B
");
        fs::write(root.join("logs/latest.log"), &log).unwrap();
        assert!(w.look(&TEST, &root, started, &mods, ids).warnings.is_empty());
        // A crash report while it's open: told once.
        fs::write(root.join("crash-reports/crash-now-fml.txt"), LOADING).unwrap();
        let n = w.look(&TEST, &root, started, &mods, ids);
        assert_eq!(n.crash.unwrap().suspects[0].file_name, mods[1]);
        assert!(w.look(&TEST, &root, started, &mods, ids).crash.is_none());
        assert!(w.reported(&root).is_some());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn a_game_only_trace_names_no_mod() {
        let t = "Description: Rendering screen\n\njava.lang.NullPointerException\n\tat TRANSFORMER/minecraft@1.21.1/net.minecraft.client.X.y(X.java:1) ~[client-1.21.1-srg.jar%231!/:?] {}\n";
        assert!(signals(t).is_empty());
    }

    /// A player's crash, 2026-12-15, cut down: "Pose stack not empty" from
    /// the game's own end-of-frame check. The only mod frame is Dynamic
    /// Surroundings' frame timer, a `wrapOperation` around the whole frame,
    /// right under the call of the step it wraps.
    const POSE_STACK: &str = include_str!("crashdetect_fixtures/posestack-wrapper-crash.txt");
    /// A game log shaped like NeoForge's (the player's own wasn't kept):
    /// another mod's drawing error some minutes earlier, then the crash.
    const POSE_STACK_LOG: &str = include_str!("crashdetect_fixtures/posestack-earlier-error-latest.log");

    #[test]
    fn a_wrapper_that_handed_the_step_on_is_not_where_it_crashed() {
        let s = signals(POSE_STACK);
        assert_eq!(s.len(), 1, "{s:?}");
        assert_eq!((s[0].mod_id.as_str(), s[0].certainty, s[0].why.as_str()), ("dsurround", Certainty::Possible, HANDED_ON_WHY));
        // Its own code threw (no game step under it yet): it's where it happened.
        let own = POSE_STACK
            .lines()
            .filter(|l| !l.contains("Renderer.") && !l.contains("mixinextras$bridge$"))
            .collect::<Vec<_>>()
            .join("\n");
        let s = signals(&own);
        assert_eq!((s[0].mod_id.as_str(), s[0].certainty), ("dsurround", Certainty::Likely));
        // Two wrappers around the same step: neither is where it happened.
        let wrap = POSE_STACK.lines().find(|l| l.contains("wrapOperation$")).unwrap();
        let outer = wrap.replace("$dsurround$timeFrame", "$othermod$wrapRender");
        let two = POSE_STACK.replace(wrap, &format!("{wrap}\n{outer}"));
        assert!(signals(&two).iter().all(|r| r.certainty == Certainty::Possible && r.why == HANDED_ON_WHY));
    }

    #[test]
    fn a_pose_stack_crash_names_no_mod_and_says_why() {
        let root = std::env::temp_dir().join(format!("hopper-posestack-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        for d in ["crash-reports", "logs", "mods"] {
            fs::create_dir_all(root.join(d)).unwrap();
        }
        fake_jar(&root.join("mods/dynamicsurroundings-1.0.jar"), "dsurround", "Dynamic Surroundings", "1.0");
        fake_jar(&root.join("mods/coolmod-1.0.jar"), "coolmod", "Cool Mod", "1.0");
        let mods = vec!["coolmod-1.0.jar".to_string(), "dynamicsurroundings-1.0.jar".to_string()];
        let dir = root.join("mods");
        let ids = |f: &str| crate::modjar::own_ids(&dir.join(f)).0;
        let report = root.join("crash-reports/crash-2026-12-15_15.51.01-client.txt");
        fs::write(&report, POSE_STACK).unwrap();

        // The report alone: the frame timer is only on the way, nothing to
        // turn off, and the advice says what the check means.
        let c = from_report(&root, &report, &mods, ids).unwrap();
        assert!(c.suspects.iter().all(|s| s.certainty == Certainty::Possible), "{:?}", c.suspects);
        assert!(turn_off_offer(&c).is_empty());
        // Nor named as the best guess: the card has no mod to name.
        assert!(lead(&c).is_none(), "{:?}", lead(&c));
        assert_eq!(plain_headline(&c, Some("Dynamic Surroundings")), "The game crashed, and Hopper is not sure which mod caused it.");
        assert!(c.advice.contains("didn't finish it"), "{}", c.advice);

        // Another mod's error earlier in the log is a side note, not the
        // crash's own error: listed, worded as what it is, and not offered
        // to turn off.
        fs::write(root.join("logs/latest.log"), POSE_STACK_LOG).unwrap();
        let c = from_report(&root, &report, &mods, ids).unwrap();
        let cool = c.suspects.iter().find(|s| s.mod_id == "coolmod").expect("coolmod listed");
        assert_eq!((cool.certainty, cool.why.as_str()), (Certainty::Possible, EARLIER_ERROR_WHY));
        assert!(turn_off_offer(&c).is_empty());
        assert!(lead(&c).is_none(), "{:?}", lead(&c));

        // The log's first trace is the crash's own error: it still counts.
        let same = POSE_STACK_LOG.replace("java.lang.NullPointerException: Cannot invoke \"Object.hashCode()\" because \"key\" is null", "java.lang.IllegalStateException: Pose stack not empty");
        fs::write(root.join("logs/latest.log"), same).unwrap();
        let c = from_report(&root, &report, &mods, ids).unwrap();
        let cool = c.suspects.iter().find(|s| s.mod_id == "coolmod").expect("coolmod listed");
        assert_eq!(cool.certainty, Certainty::Likely);
        // Nothing needs it: no "mods that need it go too".
        assert_eq!(cool.steps.last().map(String::as_str), Some("Or turn off Cool Mod and start again."));
        let _ = fs::remove_dir_all(&root);
    }

    /// A player's pack (2026-12-10): the first mod to fail while loading read
    /// another mod's block before that mod had added it; every later failure
    /// and the crash itself (a config read too early) follow from it.
    const EARLY_READER_LOG: &str = include_str!("crashdetect_fixtures/loading-early-reader-latest.log");
    const EARLY_READER_REPORT: &str = include_str!("crashdetect_fixtures/loading-early-reader-crash.txt");

    #[test]
    fn the_first_mod_to_fail_reading_another_mods_value_is_the_cause() {
        let mods = [
            ("large_meals-1.0.jar", "large_meals", "Large Meals"),
            ("farmersdelight-1.0.jar", "farmersdelight", "Farmer's Delight"),
            ("supplementaries-1.0.jar", "supplementaries", "Supplementaries"),
            ("glitchcore-1.0.jar", "glitchcore", "GlitchCore"),
            ("minecolonies-1.0.jar", "minecolonies", "MineColonies"),
            ("hexerei-1.0.jar", "hexerei", "Hexerei"),
            ("chefsdelight-1.0.jar", "chefsdelight", "Chef's Delight"),
        ];
        let root = server_root("earlyreader", &mods, ("crash-2026-12-10_16.55.05-client.txt", EARLY_READER_REPORT), EARLY_READER_LOG);
        let files: Vec<String> = mods.iter().map(|m| m.0.to_string()).collect();
        let dir = root.join("mods");
        let ids = |f: &str| crate::modjar::own_ids(&dir.join(f)).0;
        let report = root.join("crash-reports/crash-2026-12-10_16.55.05-client.txt");
        let by = |c: &Crash, id: &str| c.suspects.iter().find(|s| s.mod_id == id).cloned().unwrap_or_else(|| panic!("{id} not listed: {:?}", c.suspects));

        // Without the block in Farmer's Delight's files, nothing says the
        // reader came too early: the owner stays the cause.
        let c = from_report(&root, &report, &files, ids).unwrap();
        assert!(by(&c, "farmersdelight").certainty < Certainty::Possible, "{:?}", c.suspects);

        // Farmer's Delight has the block: the mod that asked for it first is
        // the likely cause, and the failures after it are knock-ons of it.
        let fd = dir.join("farmersdelight-1.0.jar");
        {
            use std::io::Write;
            let mut z = zip::ZipWriter::new(fs::File::create(&fd).unwrap());
            z.start_file::<_, ()>("META-INF/neoforge.mods.toml", Default::default()).unwrap();
            write!(z, "modLoader=\"javafml\"\n[[mods]]\nmodId=\"farmersdelight\"\nversion=\"1.0\"\ndisplayName=\"Farmer's Delight\"\n").unwrap();
            z.start_file::<_, ()>("assets/farmersdelight/blockstates/shepherds_pie_block.json", Default::default()).unwrap();
            write!(z, "{{}}").unwrap();
            z.finish().unwrap();
        }
        let c = from_report(&root, &report, &files, ids).unwrap();
        let lm = by(&c, "large_meals");
        assert_eq!(lm.certainty, Certainty::Likely, "{:?}", c.suspects);
        assert!(lm.why.contains("before Farmer's Delight had added it"), "{}", lm.why);
        assert_eq!(lm.steps.last().map(String::as_str), Some("Or turn off Large Meals and start again. Farmer's Delight can stay."));
        assert_eq!(by(&c, "farmersdelight").certainty, Certainty::Possible);
        assert_eq!(c.suspects[0].mod_id, "large_meals", "{:?}", c.suspects);
        for id in ["glitchcore", "minecolonies"] {
            let s = by(&c, id);
            assert!(s.why.starts_with(KNOCK_ON_SAME_STEP) && s.why.contains("large_meals had already failed"), "{id}: {:?} {}", s.certainty, s.why);
        }
        assert!(by(&c, "supplementaries").why.contains("large_meals"), "{}", by(&c, "supplementaries").why);
        // Another reader of Farmer's Delight's values no longer says it never
        // added them.
        let chef = by(&c, "chefsdelight");
        assert!(chef.why.starts_with(KNOCK_ON_SAME_STEP) && !chef.why.contains("never registered"), "{}", chef.why);
        assert_eq!(turn_off_offer(&c).first().map(|s| s.mod_id.as_str()), Some("large_meals"));
        let _ = fs::remove_dir_all(&root);
    }

    /// The same pack's own log (2026-12-15) opens with NeoForge's update
    /// check failing: a trace with no mod in it.
    const VERSION_CHECK_LOG: &str = include_str!("crashdetect_fixtures/posestack-version-check-latest.log");

    #[test]
    fn a_logs_first_trace_ends_at_the_next_log_line() {
        // The log has no blank line: the update check's trace must not run on
        // into a mod's error minutes later and name that mod.
        let log = format!("{VERSION_CHECK_LOG}{POSE_STACK_LOG}");
        assert!(!log.contains("\n\n"));
        assert!(signals(&log).is_empty(), "{:?}", signals(&log));
        // A report's trace still runs to its blank line.
        assert_eq!(signals(POSE_STACK).len(), 1);
    }

    #[test]
    fn detects_a_crash_written_after_the_start() {
        let root = std::env::temp_dir().join(format!("hopper-crashdetect-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("crash-reports")).unwrap();
        fs::create_dir_all(root.join("logs")).unwrap();
        fs::write(root.join("logs/latest.log"), "done\n").unwrap();
        let mods = vec!["mobflowutilities-3.1.10.10-mc-1.21.1.jar".to_string()];
        let started = crate::time::now() - 5;
        assert!(detect(&root, started, &mods, |_| Vec::new()).is_none(), "no report: no crash");
        fs::write(root.join("crash-reports/crash-2026-10-22_12.00.00-fml.txt"), LOADING).unwrap();
        let c = detect(&root, started, &mods, |_| Vec::new()).unwrap();
        assert_eq!(c.kind, CrashKind::Mods);
        assert_eq!(c.suspects[0].file_name, mods[0]);
        assert!(detect(&root, crate::time::now() + 60, &mods, |_| Vec::new()).is_none(), "older report: not this game's");
        save(&root, &c);
        assert_eq!(load(&root), Some(c));
        clear(&root);
        assert!(load(&root).is_none());
        let _ = fs::remove_dir_all(&root);
    }

    /// TNP Limitless 8, 2026-10-26, cut down: the report blames a mixin
    /// calling Architectury, but Mekanism Magic had already stopped loading.
    const KNOCK_ON_REPORT: &str = "Description: Initializing game

java.lang.IllegalStateException: Mod 'architectury' is not available!
\tat TRANSFORMER/architectury@13.0.11/dev.architectury.platform.hooks.EventBusesHooks.lambda$whenAvailable$0(EventBusesHooks.java:34) ~[architectury-13.0.11-neoforge.jar%231397!/:?] {re:classloading}
\tat java.base/java.util.Optional.orElseThrow(Optional.java:403) ~[?:?] {}
\tat TRANSFORMER/architectury@13.0.11/dev.architectury.networking.NetworkManager.registerReceiver(NetworkManager.java:97) ~[architectury-13.0.11-neoforge.jar%231397!/:?] {re:mixin,re:classloading}
\tat TRANSFORMER/minecraft@1.21.1/net.minecraft.client.Minecraft.handler$jip000$omegaconfig$onReturn(Minecraft.java:38520) ~[client-1.21.1-20240808.144430-srg.jar%231295!/:?] {re:mixin}
\tat TRANSFORMER/minecraft@1.21.1/net.minecraft.client.Minecraft.<init>(Minecraft.java:636) ~[client-1.21.1-20240808.144430-srg.jar%231295!/:?] {re:mixin}

A detailed walkthrough of the error
";
    const KNOCK_ON_LOG: &str = "[26Oct2026 16:46:26.698] [modloading-worker-0/ERROR] [Cristel Lib/]: Structure sets are missing from config: [goety:crypt_wing_a]
[26Oct2026 16:46:39.600] [modloading-worker-0/ERROR] [net.neoforged.fml.javafmlmod.FMLModContainer/LOADING]: Failed to create mod instance. ModID: mekanism_magic, class com.example.mekanismmagic.MekanismMagic
java.lang.IllegalStateException: Forbidden & Arcanus machine content requires 2.6.1 + Valhelsia Core 1.1.5; found 2.6.2 + 1.1.5. Startup was stopped rather than dropping saved Clibano machine registrations.
\tat TRANSFORMER/mekanism_magic@1.0.7/com.example.mekanismmagic.integration.ModCompatibility.requireForbiddenContentVersions(ModCompatibility.java:72) ~[?:?]
\tat MC-BOOTSTRAP/fml_loader@4.0.45/net.neoforged.fml.javafmlmod.FMLModContainer.constructMod(FMLModContainer.java:122) ~[loader-4.0.45.jar%23107!/:4.0]
[26Oct2026 16:46:39.620] [Render thread/INFO] [com.mojang.blaze3d.platform.GlDebug/]: OpenGL debug message
[26Oct2026 16:46:46.036] [Render thread/FATAL] [net.neoforged.fml.ModLoader/LOADING]: Failed to wait for future Mod Construction, 1 errors found
[26Oct2026 16:46:47.853] [Render thread/ERROR] [net.neoforged.fml.ModLoader/]: Cowardly refusing to send event net.neoforged.neoforge.client.event.sound.SoundEngineLoadEvent to a broken mod state
";

    #[test]
    fn a_mod_that_failed_to_load_comes_before_the_knock_on_crash() {
        let mut raws = signals(KNOCK_ON_REPORT);
        knock_on(&mut raws, KNOCK_ON_LOG);
        let got: Vec<(&str, Certainty)> = raws.iter().map(|r| (r.mod_id.as_str(), r.certainty)).collect();
        assert_eq!(
            got,
            // OmegaConfig called Architectury, where it threw: the mod ranks above the library.
            [("mekanism_magic", Certainty::Certain), ("omegaconfig", Certainty::Possible), ("architectury", Certainty::Possible)]
        );
        assert!(raws[0].why.contains("requires 2.6.1 + Valhelsia Core 1.1.5; found 2.6.2"), "{}", raws[0].why);
        assert!(raws[1].why.contains("after mekanism_magic had already failed to load"), "{}", raws[1].why);

        // Only the loader's "broken" lines, no mod named: the trace still drops.
        let mut raws = signals(KNOCK_ON_REPORT);
        knock_on(&mut raws, "[x] [Render thread/FATAL] [ModLoader/]: Failed to wait for future Mod Construction, 2 errors found\n");
        assert!(raws.iter().all(|r| r.certainty == Certainty::Possible));
        assert!(raws[0].why.contains("earlier one in the game log"));

        // A clean log changes nothing.
        let mut raws = signals(KNOCK_ON_REPORT);
        let before = raws.clone();
        knock_on(&mut raws, "");
        assert_eq!(raws, before);
    }

    #[test]
    fn skipped_mods_come_from_debug_log() {
        let dir = std::env::temp_dir().join(format!("hopper-crash-sk-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let p = dir.join("debug.log");
        fs::write(
            &p,
            "[26Oct2026 16:46:39.900] [modloading-worker-0/DEBUG] [net.neoforged.fml.ModLoader/]: Skipping Mod Construction task for mod mekenergistics because a dependency threw an exception.
[26Oct2026 16:46:39.901] [modloading-worker-0/DEBUG] [x/]: Skipping nothing here
[26Oct2026 16:46:39.901] [modloading-worker-0/DEBUG] [net.neoforged.fml.ModLoader/]: Skipping Mod Construction task for mod omni_upgrades because a dependency threw an exception.
[26Oct2026 16:46:40.001] [modloading-worker-0/DEBUG] [net.neoforged.fml.ModLoader/]: Skipping Common setup task for mod omni_upgrades because a dependency threw an exception.
",
        )
        .unwrap();
        assert_eq!(skipped_ids(&p), ["mekenergistics", "omni_upgrades"]);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn loading_lines_keep_the_marks_from_anywhere_in_the_log() {
        let dir = std::env::temp_dir().join(format!("hopper-crash-ll-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let p = dir.join("latest.log");
        // 3 MB of noise after the failure: past the 2 MB the tail reads.
        let noise = "[26Oct2026 16:46:49.590] [Worker/INFO] [x/]: nothing to see here\n".repeat(50_000);
        fs::write(&p, format!("{KNOCK_ON_LOG}{noise}")).unwrap();
        let kept = loading_lines(&p);
        assert!(kept.contains("ModID: mekanism_magic"));
        assert!(kept.contains("found 2.6.2 + 1.1.5"));
        assert!(!kept.contains("Cristel Lib") && !kept.contains("nothing to see here"));
        let (broken, failed) = loading_failures(&kept);
        assert!(broken);
        assert_eq!(failed.len(), 1);
        assert!(failed[0].1.starts_with("Forbidden & Arcanus machine content requires 2.6.1"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_mod_an_error_names_and_its_older_copy() {
        use std::io::Write;
        let root = std::env::temp_dir().join(format!("hopper-crash-wc-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let mods = root.join("mods");
        let set = root.join(".hopper-backups").join("1792845542");
        fs::create_dir_all(&mods).unwrap();
        fs::create_dir_all(&set).unwrap();
        let jar = |p: &Path, id: &str, name: &str, ver: &str| {
            let mut z = zip::ZipWriter::new(fs::File::create(p).unwrap());
            z.start_file::<_, ()>("META-INF/neoforge.mods.toml", Default::default()).unwrap();
            write!(z, "modLoader=\"javafml\"\n[[mods]]\nmodId=\"{id}\"\nversion=\"{ver}\"\ndisplayName=\"{name}\"\n").unwrap();
            z.finish().unwrap();
        };
        jar(&mods.join("mekanism_magic-1.0.7.jar"), "mekanism_magic", "Mekanism Magic", "1.0.7");
        // Its own name has no "&": the error writes it "Forbidden & Arcanus".
        jar(&mods.join("forbidden_arcanus-1.21.1-2.6.2.jar"), "forbidden_arcanus", "Forbidden Arcanus", "2.6.2");
        jar(&mods.join("valhelsia_core-1.1.5.jar"), "valhelsia_core", "Valhelsia Core", "1.1.5");
        jar(&set.join("forbidden_arcanus-2.6.1.jar"), "forbidden_arcanus", "Forbidden Arcanus", "2.6.1");
        // History as the app hands it over (putting it back is tested there).
        let sets = [crate::crashengine::HistorySet {
            when: 1792845542,
            files: vec![crate::crashengine::HistoryFile {
                path: set.join("forbidden_arcanus-2.6.1.jar"),
                name: "forbidden_arcanus-2.6.1.jar".into(),
                restore_to: "mods/forbidden_arcanus-2.6.1.jar".into(),
                ..Default::default()
            }],
        }];
        let list: Vec<String> = ["mekanism_magic-1.0.7.jar", "forbidden_arcanus-1.21.1-2.6.2.jar", "valhelsia_core-1.1.5.jar"]
            .map(String::from)
            .to_vec();
        let (_, failed) = loading_failures(KNOCK_ON_LOG);
        let s = Suspect {
            file_name: list[0].clone(),
            mod_id: "mekanism_magic".into(),
            certainty: Certainty::Certain,
            why: failed[0].0.why.clone(),
            needs: Vec::new(),
            changed: None,
            client_only: false,
            facts: Vec::new(),
            ..Default::default()
        };
        let c = what_changed(&crate::modjar::Plain, &root, &s, &list, &sets).expect("a change");
        assert_eq!(
            (c.file_name.as_str(), c.name.as_str(), c.from.as_str(), c.to.as_str(), c.when),
            ("forbidden_arcanus-1.21.1-2.6.2.jar", "Forbidden Arcanus", "2.6.1", "2.6.2", 1792845542)
        );
        assert_eq!(c.backup, set.join("forbidden_arcanus-2.6.1.jar"));
        // Valhelsia Core is named too, but has no older copy: no change.
        assert_eq!(what_changed(&crate::modjar::Plain, &root, &s, &list, &[]), None);
        // Names and ids as whole words, however they're written.
        assert!(mentions("needs Valhelsia Core 1.1.", "valhelsia_core"));
        assert!(mentions("Forbidden & Arcanus requires", "Forbidden Arcanus"));
        assert!(mentions("requires Create 6.0", "create"));
        assert!(!mentions("Failed to create mod instance", "Create"), "a word, not a name");
        assert!(!mentions("needs JEI", "jei"), "too short to trust");
        let _ = fs::remove_dir_all(&root);
    }

    /// A jar with just enough metadata to name its mod.
    fn fake_jar(p: &Path, id: &str, name: &str, ver: &str) {
        use std::io::Write;
        let mut z = zip::ZipWriter::new(fs::File::create(p).unwrap());
        z.start_file::<_, ()>("META-INF/neoforge.mods.toml", Default::default()).unwrap();
        write!(z, "modLoader=\"javafml\"\n[[mods]]\nmodId=\"{id}\"\nversion=\"{ver}\"\ndisplayName=\"{name}\"\n").unwrap();
        z.finish().unwrap();
    }

    /// A server folder with these mods, its crash report and log.
    fn server_root(tag: &str, mods: &[(&str, &str, &str)], report: (&str, &str), log: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!("hopper-srvcrash-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        for d in ["crash-reports", "logs", "mods"] {
            fs::create_dir_all(root.join(d)).unwrap();
        }
        for (file, id, name) in mods {
            fake_jar(&root.join("mods").join(file), id, name, "1.0");
        }
        fs::write(root.join("crash-reports").join(report.0), report.1).unwrap();
        fs::write(root.join("logs/latest.log"), log).unwrap();
        root
    }

    const TNP_REPORT: &str = include_str!("crashdetect_fixtures/tnp-server-crash.txt");
    const TNP_FML: &str = include_str!("crashdetect_fixtures/tnp-fml-crash.txt");

    const TNP_WATCHDOG: &str = include_str!("crashdetect_fixtures/tnp-watchdog-after-stop.txt");
    const TNP_WATCHDOG_RUN: &str = include_str!("crashdetect_fixtures/tnp-watchdog-run.log");

    fn set_mtime(p: &Path, t: std::time::SystemTime) {
        fs::File::options().write(true).open(p).unwrap().set_modified(t).unwrap();
    }

    /// TNP Limitless 8's server, 2026-10-28 23:04: Mystical Agriculture Plus
    /// crashed it and it stopped, but Distant Horizons' threads kept Java
    /// running. At 23:11 the watchdog (max-tick-time 400 s) wrote a "Watching
    /// Server" report with no Server thread in it: the card named no mod.
    #[test]
    fn a_watchdog_report_after_the_stop_is_not_the_crash() {
        assert!(after_stop(TNP_WATCHDOG));
        assert!(!after_stop(TNP_REPORT));
        let mods = [
            ("MysticalAgriculturePlus-1.0.1.jar", "mysticalagricultureplus", "Mystical Agriculture Plus"),
            ("cc-tweaked-1.21.1-forge-1.120.2.jar", "computercraft", "CC: Tweaked"),
            ("DistantHorizons-3.3.3.jar", "distanthorizons", "Distant Horizons"),
        ];
        let first = "crash-2026-10-28_23.04.39-server.txt";
        let dog = "crash-2026-10-28_23.11.23-server.txt";
        let root = server_root("watchdog", &mods, (first, TNP_REPORT), TNP_WATCHDOG_RUN);
        fs::write(root.join("crash-reports").join(dog), TNP_WATCHDOG).unwrap();
        fs::write(root.join("server.properties"), "motd=x\nmax-tick-time=400001\n").unwrap();
        let t0 = std::time::SystemTime::now() - std::time::Duration::from_secs(3600);
        let secs = std::time::Duration::from_secs;
        set_mtime(&root.join("crash-reports").join(first), t0);
        set_mtime(&root.join("crash-reports").join(dog), t0 + secs(403));
        set_mtime(&root.join("logs/latest.log"), t0 + secs(404));

        let c = server(&root).expect("the crash before the watchdog");
        assert!(c.source.ends_with(first), "{:?}", c.source);
        assert_eq!(c.kind, CrashKind::Mods);
        assert_eq!(c.suspects[0].mod_id, "mysticalagricultureplus");
        assert_eq!(c.suspects[0].certainty, Certainty::Certain);
        assert!(!c.suspects.iter().any(|s| s.mod_id == "distanthorizons"));
        assert!(c.headline.contains("fe_seeds does not exist"), "{}", c.headline);
        assert_eq!(c.lingered, 403);
        assert_eq!(
            c.lingered_note().as_deref(),
            Some("After it stopped, Java kept running for 7 minutes, until Minecraft's watchdog ended it.")
        );

        // Started again after the watchdog (as on rig): latest.log is the new
        // start's and doesn't name the crash; the report alone still does.
        fs::write(root.join("logs/latest.log"), "[28Oct2026 23:11:31.542] [main/INFO] [x/]: ModLauncher running\n").unwrap();
        set_mtime(&root.join("logs/latest.log"), t0 + secs(423));
        let c = server(&root).expect("still the crash before the watchdog");
        assert!(c.source.ends_with(first));
        assert_eq!(c.suspects[0].mod_id, "mysticalagricultureplus");

        // The same report long after the earlier crash (past the watchdog's
        // wait): that one was another run, and this server stopped normally.
        set_mtime(&root.join("crash-reports").join(first), t0 - secs(3600));
        assert!(server(&root).is_none());
        let _ = fs::remove_dir_all(&root);
    }

    /// A watchdog that fires while the server runs is a hang: the mods in the
    /// Server thread's stack are the ones it was stuck in.
    #[test]
    fn a_running_hang_names_the_mods_in_the_server_thread() {
        let hang = TNP_WATCHDOG.replace("Server Stopped: 1", "Server Started: 1").replace(
            "\"Server console handler\"",
            "\"Server thread\" prio=8 Id=60 RUNNABLE\n\
             \tat java.base@21.0.11/java.util.HashMap.get(HashMap.java:556)\n\
             \tat TRANSFORMER/slowmod@2.0/com.slow.Pathfinder.search(Pathfinder.java:88)\n\
             \tat TRANSFORMER/minecraft@1.21.1/net.minecraft.world.entity.Mob.handler$abc000$callermod$onTick(Mob.java)\n\
             \tat TRANSFORMER/minecraft@1.21.1/net.minecraft.server.MinecraftServer.tickServer(MinecraftServer.java:900)\n\
             \n\
             \"Server console handler\"",
        );
        assert!(!after_stop(&hang));
        let got: Vec<(String, Certainty)> = signals(&hang).into_iter().map(|r| (r.mod_id, r.certainty)).collect();
        assert_eq!(got, [("slowmod".to_string(), Certainty::Likely), ("callermod".to_string(), Certainty::Possible)]);
        // After the stop, the dump's other threads (Distant Horizons') name nothing.
        assert!(signals(TNP_WATCHDOG).is_empty());

        let mods = [("slowmod-2.0.jar", "slowmod", "Slow Mod"), ("callermod-1.0.jar", "callermod", "Caller Mod")];
        let root = server_root("hang", &mods, ("crash-2026-10-28_23.11.23-server.txt", &hang), "[x] [Server thread/INFO] [x/]: Done\n");
        let c = server(&root).expect("a hang is a crash");
        assert!(c.source.ends_with("crash-2026-10-28_23.11.23-server.txt"));
        assert_eq!(c.suspects[0].mod_id, "slowmod");
        assert!(c.suspects[0].why.contains("stuck"), "{}", c.suspects[0].why);
        assert_eq!(c.lingered, 0);
        let _ = fs::remove_dir_all(&root);
    }

    /// The same server, 2026-10-26: two mods refused the Building Gadgets 2
    /// version installed.
    #[test]
    fn a_server_fml_report_names_each_mod_that_failed() {
        let mods = [
            ("logisticsnetworks-1.21.1-1.17.2.jar", "logisticsnetworks", "Logistics Networks"),
            ("building-gadgets-extra-neoforge-1.21.1-0.0.7.jar", "buildinggadgetsextra", "Building Gadgets Extra"),
            ("buildinggadgets2-21.1.1.jar", "buildinggadgets2", "Building Gadgets 2"),
        ];
        let root = server_root("fml", &mods, ("crash-2026-10-26_00.46.13-fml.txt", TNP_FML), "[x] [main/INFO] [x/]: Loading\n");
        let c = server(&root).unwrap();
        let got: Vec<(&str, Certainty)> = c.suspects.iter().map(|s| (s.file_name.as_str(), s.certainty)).collect();
        assert_eq!(
            got,
            [
                ("logisticsnetworks-1.21.1-1.17.2.jar", Certainty::Certain),
                ("building-gadgets-extra-neoforge-1.21.1-0.0.7.jar", Certainty::Certain)
            ]
        );
        assert!(c.suspects[0].why.contains("only supports buildinggadgets2 1.3.8 or above"), "{}", c.suspects[0].why);
        assert!(c.headline.starts_with("Mod loading failures have occurred"));
        let _ = fs::remove_dir_all(&root);
    }

    /// What the old server scan caught stays caught: a client-only mod on
    /// the server is certain, and marked to remove.
    #[test]
    fn a_client_only_mod_on_a_server_is_certain() {
        // Forge's list of failed mods.
        let forge = "Description: Mod loading error has occurred\n\njava.lang.RuntimeException: Attempted to load class net/minecraft/client/gui/screens/Screen for invalid dist DEDICATED_SERVER\n\n-- MOD fancymenu --\nDetails:\n\tMod File: /server/mods/fancymenu_neoforge_3.2.jar\n\tFailure message: FancyMenu has failed to load correctly\n\n";
        let mods = [("fancymenu_neoforge_3.2.jar", "fancymenu", "FancyMenu"), ("other-1.0.jar", "other", "Other")];
        let root = server_root("client", &mods, ("crash-2026-10-20_10.00.00-fml.txt", forge), "");
        let c = server(&root).unwrap();
        assert_eq!(c.suspects.len(), 1);
        let s = &c.suspects[0];
        assert_eq!((s.file_name.as_str(), s.certainty, s.client_only), ("fancymenu_neoforge_3.2.jar", Certainty::Certain, true));
        assert_eq!(s.why, CLIENT_ONLY_WHY);

        // NeoForge: the class is the report's own error; the first mod in
        // its trace asked for it.
        let neo = "Description: Exception in server tick loop\n\njava.lang.RuntimeException: Attempted to load class net/minecraft/client/Minecraft for invalid dist DEDICATED_SERVER\n\tat MC-BOOTSTRAP/fml_loader@4.0.45/net.neoforged.fml.X.y(X.java:1) ~[loader-4.0.45.jar%2359!/:4.0] {}\n\tat TRANSFORMER/other@1.0/com.other.Thing.tick(Thing.java:9) ~[other-1.0.jar%23300!/:1.0] {}\n\tat java.base/java.lang.Thread.run(Thread.java:1583) [?:?] {}\n";
        fs::remove_file(root.join("crash-reports/crash-2026-10-20_10.00.00-fml.txt")).unwrap();
        fs::write(root.join("crash-reports/crash-2026-10-21_10.00.00-server.txt"), neo).unwrap();
        let c = server(&root).unwrap();
        let s = &c.suspects[0];
        assert_eq!((s.file_name.as_str(), s.certainty, s.client_only), ("other-1.0.jar", Certainty::Certain, true));
        let _ = fs::remove_dir_all(&root);
    }

    const TNP_MIXIN_REPORT: &str = include_str!("crashdetect_fixtures/tnp-client-mixin-crash.txt");
    const TNP_MIXIN_LOG: &str = include_str!("crashdetect_fixtures/tnp-client-mixin-latest.log");

    /// TNP Limitless 8's client, 2026-10-29, cut down: joining the server,
    /// Small Ships failed to reload the config the server sent (a caught
    /// error; the game went on). 40 s later Make it Compatible: Sable's
    /// mixin into Immersive Portals: Aeronautics didn't fit and the game
    /// crashed. The old scan read Small Ships' error as a loading failure
    /// and the real one as its knock-on effect.
    #[test]
    fn a_mixin_that_does_not_fit_beats_a_config_reload_error() {
        let (_, failed) = loading_failures(TNP_MIXIN_LOG);
        assert!(failed.is_empty(), "a config reload after loading isn't a loading failure");
        assert!(!signals(TNP_MIXIN_LOG).iter().any(|r| r.mod_id == "smallships"));

        let root = std::env::temp_dir().join(format!("hopper-crash-mixin-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        for d in ["crash-reports", "logs", "mods"] {
            fs::create_dir_all(root.join(d)).unwrap();
        }
        let dir = root.join("mods");
        fake_jar(&dir.join("ip_aeronautics-2.7.0.jar"), "ip_aeronautics", "Immersive Portals: Aeronautics", "2.7.0");
        fake_jar(&dir.join("smallships-neoforge-1.21.1-2.0.2.jar"), "smallships", "Small Ships", "2.0.2");
        fake_jar(&dir.join("integrated_api-neoforge-1.21.1-1.9.1.jar"), "integrated_api", "Integrated API", "1.9.1");
        // Make it Compatible's jar is an early loader that carries the mod
        // in META-INF/inner/, with no mod metadata of its own.
        let inner = dir.join("inner.tmp");
        fake_jar(&inner, "micsable", "Make it Compatible: Sable", "1.3.0");
        {
            use std::io::Write;
            let mut z = zip::ZipWriter::new(fs::File::create(dir.join("make-it-compatible-sable-1.3.0.jar")).unwrap());
            z.start_file::<_, ()>("META-INF/MANIFEST.MF", Default::default()).unwrap();
            z.write_all(b"Manifest-Version: 1.0\n").unwrap();
            z.start_file::<_, ()>("META-INF/inner/make-it-compatible-sable-mod.jar", Default::default()).unwrap();
            z.write_all(&fs::read(&inner).unwrap()).unwrap();
            z.finish().unwrap();
        }
        fs::remove_file(&inner).unwrap();
        assert_eq!(crate::modjar::own_ids(&dir.join("make-it-compatible-sable-1.3.0.jar")).0, ["micsable"]);

        let report = root.join("crash-reports/crash-2026-10-29_15.21.16-client.txt");
        fs::write(&report, TNP_MIXIN_REPORT).unwrap();
        fs::write(root.join("logs/latest.log"), TNP_MIXIN_LOG).unwrap();
        let mods: Vec<String> = fs::read_dir(&dir).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        let c = from_report(&root, &report, &mods, |f| crate::modjar::own_ids(&dir.join(f)).0).unwrap();
        let got: Vec<(&str, Certainty)> = c.suspects.iter().map(|s| (s.file_name.as_str(), s.certainty)).collect();
        assert_eq!(got, [("make-it-compatible-sable-1.3.0.jar", Certainty::Certain), ("ip_aeronautics-2.7.0.jar", Certainty::Possible)]);
        assert_eq!(c.suspects[0].why, MIXIN_ERROR_WHY);
        assert!(c.suspects[1].why.contains("micsable's change failed"), "{}", c.suspects[1].why);
        assert!(c.stopped.is_none(), "the game had loaded: nothing stopped it from loading");
        let _ = fs::remove_dir_all(&root);
    }

    const TNP_UNBOUND_REPORT: &str = include_str!("crashdetect_fixtures/tnp-unbound-crash.txt");
    const TNP_UNBOUND_LOG: &str = include_str!("crashdetect_fixtures/tnp-unbound-latest.log");

    /// TNP Limitless 8's client, 2026-11-06, cut down: registering failed
    /// with `Trying to access unbound value: ResourceKey[... /
    /// sussysniffers:sniffer_variant]`, and the loader put it down to
    /// Additional Attributes, whose event happened to read the value. The
    /// value is Sussy Sniffers' own (it never registered it). The report's
    /// own error, in Screenshot Viewer, only followed.
    #[test]
    fn an_unbound_value_blames_its_namespace_not_the_reader() {
        // Without knowing the mods, the loader's word stands.
        let (_, failed) = loading_failures(TNP_UNBOUND_LOG);
        assert_eq!(failed.iter().map(|(r, _)| (r.mod_id.as_str(), r.certainty)).collect::<Vec<_>>(), [("additional_attributes", Certainty::Certain)]);
        // The game's own namespace isn't a mod to blame.
        let vanilla = TNP_UNBOUND_LOG.replace("sussysniffers:sniffer_variant", "minecraft:sniffer_state");
        let (_, failed, _) = loading_failures_by(&vanilla, &|_| Some(true));
        assert_eq!(failed.iter().map(|(r, _)| r.mod_id.as_str()).collect::<Vec<_>>(), ["additional_attributes"]);

        let root = std::env::temp_dir().join(format!("hopper-crash-unbound-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        for d in ["crash-reports", "logs", "mods"] {
            fs::create_dir_all(root.join(d)).unwrap();
        }
        let dir = root.join("mods");
        fake_jar(&dir.join("additional_attributes-1.21.1-1.2.2.jar"), "additional_attributes", "Additional Attributes", "1.2.2");
        fake_jar(&dir.join("sussysniffers-1.21.1-0.1.3.jar"), "sussysniffers", "Sussy Sniffers", "1.21.1-0.1.3");
        fake_jar(&dir.join("screenshot_viewer-1.3.4-neoforge-mc1.21.1.jar"), "screenshot_viewer", "Screenshot Viewer", "1.3.4");
        fake_jar(&dir.join("scc-1.6.1.jar"), "scc", "SCC - Super Cool Calculator", "1.6.1");
        let report = root.join("crash-reports/crash-2026-11-06_00.12.42-client.txt");
        fs::write(&report, TNP_UNBOUND_REPORT).unwrap();
        fs::write(root.join("logs/latest.log"), TNP_UNBOUND_LOG).unwrap();
        // Written when the game crashed, not now: a log that starts after
        // its report isn't the report's (CI ran before 00:07 on that day).
        let start = crate::runlog::first_time(TNP_UNBOUND_LOG).unwrap();
        let at = std::time::UNIX_EPOCH + std::time::Duration::from_secs((start + 300) as u64);
        set_mtime(&report, at);
        set_mtime(&root.join("logs/latest.log"), at);
        let mods: Vec<String> = fs::read_dir(&dir).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        let c = from_report(&root, &report, &mods, |f| crate::modjar::own_ids(&dir.join(f)).0).unwrap();
        let got: Vec<(&str, Certainty)> = c.suspects.iter().map(|s| (s.file_name.as_str(), s.certainty)).collect();
        assert_eq!(got[0], ("sussysniffers-1.21.1-0.1.3.jar", Certainty::Certain), "{got:?}");
        let reader = c.suspects.iter().find(|s| s.mod_id == "additional_attributes").expect("the reader is still named");
        assert_eq!(reader.certainty, Certainty::Possible, "{reader:?}");
        assert!(reader.why.starts_with(UNBOUND_READER_WHY), "{}", reader.why);
        assert!(!to_turn_off(&c).iter().any(|s| s.mod_id == "additional_attributes"));
        assert!(c.suspects[0].steps[0].starts_with("Update Sussy Sniffers"), "{:?}", c.suspects[0].steps);
        let st = c.stopped.as_ref().expect("a story: Sussy Sniffers stopped loading");
        assert_eq!(st.file_name, "sussysniffers-1.21.1-0.1.3.jar");
        assert!(st.error.contains("sussysniffers:sniffer_variant"), "{}", st.error);
        let sv = c.suspects.iter().find(|s| s.mod_id == "screenshot_viewer").expect("the report's own error");
        assert!(sv.knock_on, "{sv:?}");
        let _ = fs::remove_dir_all(&root);
    }

    const TNP_REWRITE_LOG: &str = include_str!("crashdetect_fixtures/tnp-injection-rewrite-latest.log");

    /// TNP Limitless 8's client, 2026-12-17, cut down: the loader named
    /// Subtle Effects, Sophisticated Backpacks and FindMe (whichever mod was
    /// loading), but each error under it is another mod's change that found
    /// nothing to attach to (Re:Animal's, Soph Upgrade Addons'). Async
    /// Particles had cancelled other mods' changes to the same code.
    #[test]
    fn a_change_that_found_nothing_blames_its_owner_and_the_rewriter_not_the_loading_mods() {
        let installed = ["subtle_effects", "sophisticatedbackpacks", "findme", "reanimal", "soph_upgrade_addons", "asyncparticles"];
        let owns = |ns: &str| installed.contains(&ns).then_some(true);
        let (_, failed, _) = loading_failures_by(TNP_REWRITE_LOG, &owns);
        let mut raws: Vec<Raw> = failed.into_iter().map(|(r, _)| r).collect();
        assert_eq!(raws.iter().map(|r| r.mod_id.as_str()).collect::<Vec<_>>(), ["subtle_effects", "sophisticatedbackpacks", "findme"]);
        assert!(raws.iter().all(|r| r.certainty == Certainty::Certain), "the loader's word, before the mixin errors are read");
        blame_the_mixin(&mut raws, TNP_REWRITE_LOG);
        assert!(raws.iter().all(|r| r.certainty == Certainty::Possible), "{raws:?}");
        let why = |id: &str| raws.iter().find(|r| r.mod_id == id).map(|r| r.why.clone()).unwrap_or_default();
        assert!(why("subtle_effects").contains("reanimal's change"), "{}", why("subtle_effects"));
        assert!(why("findme").contains("reanimal's change"), "{}", why("findme"));
        assert!(why("sophisticatedbackpacks").contains("soph_upgrade_addons's change"), "{}", why("sophisticatedbackpacks"));
        blame_cancellers(&mut raws, TNP_REWRITE_LOG, &owns);
        let rewriter = raws.iter().find(|r| r.mod_id == "asyncparticles").expect("the mod that cancelled the others' changes");
        assert_eq!(rewriter.certainty, Certainty::Likely);
        assert!(rewriter.why.contains("einstein.subtle_effects.mixin.client.particle.ParticleEngineMixin"), "{}", rewriter.why);
        // Not installed (or nothing failed): nothing is added.
        let mut none: Vec<Raw> = Vec::new();
        blame_cancellers(&mut none, TNP_REWRITE_LOG, &|_| None);
        assert!(none.is_empty());
        blame_cancellers(&mut none, "[x/WARN] [asyncparticles-member-canceller/]: Cancelled mixin method a.B;c\n", &owns);
        assert!(none.is_empty(), "no failed injection, no blame");
    }
    /// The same crash read end to end: the card names the mods whose
    /// changes failed and the mod that rewrote the code, and the mods that
    /// were only loading are not turned off.
    #[test]
    fn the_card_for_a_rewritten_class_does_not_blame_the_loading_mods() {
        let root = std::env::temp_dir().join(format!("hopper-crash-rewrite-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        for d in ["crash-reports", "logs", "mods"] {
            fs::create_dir_all(root.join(d)).unwrap();
        }
        let dir = root.join("mods");
        for (file, id, name) in [
            ("reanimal-neoforge-0.7.2-1.21.1.jar", "reanimal", "Re:Animal"),
            ("SophUpgradeAddons-1.21.1-0.9.2.1.jar", "soph_upgrade_addons", "Soph Upgrade Addons"),
            ("SubtleEffects-neoforge-1.21.1-1.15.3.jar", "subtle_effects", "Subtle Effects"),
            ("sophisticatedbackpacks-1.21.1-3.26.27.2292.jar", "sophisticatedbackpacks", "Sophisticated Backpacks"),
            ("findme-3.3.5-neoforge.jar", "findme", "FindMe"),
            ("AsyncParticles-21.1.4.14-1.21.1.jar", "asyncparticles", "Async Particles"),
        ] {
            fake_jar(&dir.join(file), id, name, "1.0");
        }
        let report = root.join("crash-reports/crash-2026-12-17_19.21.42-client.txt");
        fs::write(&report, include_str!("crashdetect_fixtures/tnp-injection-rewrite-crash.txt")).unwrap();
        fs::write(root.join("logs/latest.log"), TNP_REWRITE_LOG).unwrap();
        let start = crate::runlog::first_time(TNP_REWRITE_LOG).unwrap();
        let at = std::time::UNIX_EPOCH + std::time::Duration::from_secs((start + 300) as u64);
        set_mtime(&report, at);
        set_mtime(&root.join("logs/latest.log"), at);
        let mods: Vec<String> = fs::read_dir(&dir).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        let c = from_report(&root, &report, &mods, |f| crate::modjar::own_ids(&dir.join(f)).0).unwrap();
        let by = |id: &str| c.suspects.iter().find(|s| s.mod_id == id).map(|s| s.certainty);
        assert_eq!(by("subtle_effects"), Some(Certainty::Possible), "{:?}", c.suspects);
        assert_eq!(by("findme"), Some(Certainty::Possible));
        assert_eq!(by("sophisticatedbackpacks"), Some(Certainty::Possible));
        assert_eq!(by("asyncparticles"), Some(Certainty::Likely));
        assert_eq!(by("reanimal"), Some(Certainty::Certain));
        let off: Vec<String> = to_turn_off(&c).iter().map(|s| s.mod_id.clone()).collect();
        for bystander in ["subtle_effects", "findme", "sophisticatedbackpacks"] {
            assert!(!off.contains(&bystander.to_string()), "{bystander} is only the mod that was loading: {off:?}");
        }
        assert!(c.stopped.is_none(), "no 'Subtle Effects failed to load' story: {:?}", c.stopped);
        let _ = fs::remove_dir_all(&root);
    }

    const TNP_CASCADE_REPORT: &str = include_str!("crashdetect_fixtures/tnp-registry-cascade-crash.txt");
    const TNP_CASCADE_LOG: &str = include_str!("crashdetect_fixtures/tnp-registry-cascade-latest.log");

    /// TNP Limitless 8, 2026-12-17 19:28, cut down: Polymorph+'s change to
    /// Hephaestus found nothing to attach to, so Hephaestus failed to add its
    /// content, and a dozen mods failed in the same step right after it
    /// (their own content "unbound"). Only Polymorph+ is the cause: Create
    /// and CC: Tweaked, whose values the later mods read, are not broken.
    fn cascade_card(tag: &str, log: &str) -> (PathBuf, Crash) {
        let root = std::env::temp_dir().join(format!("hopper-crash-cascade-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        for d in ["crash-reports", "logs", "mods"] {
            fs::create_dir_all(root.join(d)).unwrap();
        }
        let dir = root.join("mods");
        for (file, id, name) in [
            ("polymorph_plus-neoforge-1.6.0-1.21.1.jar", "polymorph_plus", "Polymorph+"),
            ("hephaestus-neoforge-1.21.1-1.0.21.jar", "hephaestus", "Hephaestus Forge"),
            ("create-1.21.1-6.0.10.jar", "create", "Create"),
            ("cc-tweaked-1.21.1-forge-1.120.2.jar", "computercraft", "CC: Tweaked"),
            ("snowyspirit-1.21.1-3.2.2-neoforge.jar", "snowyspirit", "Snowy Spirit"),
            ("AdvancedPeripherals-1.21.1-0.7.62b.jar", "advancedperipherals", "Advanced Peripherals"),
            ("rechiseledcreate-1.1.1-neoforge-mc1.21.jar", "rechiseledcreate", "Rechiseled: Create"),
            ("wormhole-1.1.18-neoforge-mc1.21.jar", "wormhole", "Wormhole (Portals)"),
            ("oritech-neoforge-1.21.1-1.2.14.jar", "oritech", "Oritech"),
        ] {
            fake_jar(&dir.join(file), id, name, "1.0");
        }
        let report = root.join("crash-reports/crash-2026-12-17_19.28.56-client.txt");
        fs::write(&report, TNP_CASCADE_REPORT).unwrap();
        fs::write(root.join("logs/latest.log"), log).unwrap();
        let start = crate::runlog::first_time(log).unwrap();
        let at = std::time::UNIX_EPOCH + std::time::Duration::from_secs((start + 100) as u64);
        set_mtime(&report, at);
        set_mtime(&root.join("logs/latest.log"), at);
        let mods: Vec<String> = fs::read_dir(&dir).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        let c = from_report(&root, &report, &mods, |f| crate::modjar::own_ids(&dir.join(f)).0).unwrap();
        (root, c)
    }

    /// TNP Limitless 8, 2026-12-29 22:49, cut down: Silicium's change to
    /// AzureLib asks for another method shape. The report never names the
    /// changed class; the log's "apply failed" line does, so both are named
    /// and each gets a fix.
    #[test]
    fn a_change_that_no_longer_fits_names_both_mods() {
        let mixin = "silicium.mixins.json:compat.azurelibassets.AzResourceCacheMixin from mod silicium";
        let error = format!("org.spongepowered.asm.mixin.injection.throwables.InvalidInjectionException: Invalid descriptor on {mixin}->@Inject::silicium$listOnly()V! Expected ()V but found (I)V");
        let report_text = format!("---- Minecraft Crash Report ----\nTime: 2026-12-29 22:49:06\nDescription: Rendering overlay\n\n\
            org.spongepowered.asm.mixin.transformer.throwables.MixinTransformerError: An unexpected critical error was encountered\n\
            Caused by: org.spongepowered.asm.mixin.throwables.MixinApplyError: Mixin [{mixin}] from phase [DEFAULT] in config [silicium.mixins.json] FAILED during APPLY\n\
            Caused by: {error}\n");
        let log = format!("[29Dec2026 22:48:30.233] [Render thread/FATAL] [mixin/]: Mixin apply for mod silicium failed {mixin} -> mod.azure.azurelib.common.cache.AzResourceCache: {}\n", error.replacen(':', "", 1));
        let root = std::env::temp_dir().join(format!("hopper-crash-descriptor-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        for d in ["crash-reports", "logs", "mods"] {
            fs::create_dir_all(root.join(d)).unwrap();
        }
        let dir = root.join("mods");
        fake_jar(&dir.join("silicium-1.3.9.jar"), "silicium", "Silicium", "1.3.9");
        let mut z = zip::ZipWriter::new(fs::File::create(dir.join("azurelib-3.2.17.jar")).unwrap());
        z.start_file::<_, ()>("META-INF/neoforge.mods.toml", Default::default()).unwrap();
        std::io::Write::write_all(&mut z, b"modLoader=\"javafml\"\n[[mods]]\nmodId=\"azurelib\"\nversion=\"3.2.17\"\ndisplayName=\"AzureLib\"\n").unwrap();
        z.start_file::<_, ()>("mod/azure/azurelib/common/cache/AzResourceCache.class", Default::default()).unwrap();
        z.finish().unwrap();
        let report = root.join("crash-reports/crash-2026-12-29_22.49.06-client.txt");
        fs::write(&report, report_text).unwrap();
        fs::write(root.join("logs/latest.log"), &log).unwrap();
        let at = std::time::UNIX_EPOCH + std::time::Duration::from_secs((crate::runlog::first_time(&log).unwrap() + 100) as u64);
        set_mtime(&report, at);
        set_mtime(&root.join("logs/latest.log"), at);
        let mods: Vec<String> = fs::read_dir(&dir).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        let c = from_report(&root, &report, &mods, |f| crate::modjar::own_ids(&dir.join(f)).0).unwrap();
        let s = c.suspects.iter().find(|s| s.mod_id == "silicium").unwrap();
        assert_eq!(s.partner.as_ref().map(|p| p.name.as_str()), Some("AzureLib"), "{:?}", c.suspects);
        assert!(s.steps[0].contains("Turn off Silicium") && s.steps.iter().any(|t| t.contains("older AzureLib")), "{:?}", s.steps);
        let _ = fs::remove_dir_all(&root);
    }

    fn assert_only_polymorph_is_the_cause(c: &Crash) {
        let by = |id: &str| c.suspects.iter().find(|s| s.mod_id == id).map(|s| s.certainty);
        assert_eq!(by("polymorph_plus"), Some(Certainty::Certain), "{:?}", c.suspects);
        for later in ["create", "computercraft", "snowyspirit", "advancedperipherals", "oritech"] {
            assert_ne!(by(later), Some(Certainty::Certain), "{later} only followed: {:?}", c.suspects);
        }
        let off: Vec<String> = to_turn_off(c).iter().map(|s| s.mod_id.clone()).collect();
        assert_eq!(off, vec!["polymorph_plus".to_string()], "{:?}", c.suspects);
    }

    #[test]
    fn mods_that_failed_after_a_broken_change_are_not_blamed_for_their_values() {
        let (root, c) = cascade_card("short", TNP_CASCADE_LOG);
        assert_only_polymorph_is_the_cause(&c);
        let _ = fs::remove_dir_all(&root);
    }

    /// A long log is read from its tail: the failure (early in the game's
    /// start) is only in the kept loading lines, and still names its owner.
    #[test]
    fn a_failed_change_early_in_a_long_log_still_names_its_owner() {
        let (first, rest) = TNP_CASCADE_LOG.split_once('\n').unwrap();
        let filler = "[17Dec2026 19:27:30.000] [main/INFO] [x/]: a line of the game's start that says nothing at all\n".repeat(30_000);
        let log = format!("{first}\n{filler}{rest}");
        assert!(log.len() > 2 << 20);
        let (root, c) = cascade_card("long", &log);
        assert_only_polymorph_is_the_cause(&c);
        let _ = fs::remove_dir_all(&root);
    }

    /// The same crash with the run's debug.log, which says which class
    /// Polymorph+'s change went into (Hephaestus's `TableBlockEntity`): the
    /// card names Hephaestus as the mod it was made for, Hephaestus is only
    /// possible, and the mods that failed after it point at Polymorph+'s
    /// change, not at Hephaestus or at the first of themselves.
    #[test]
    fn a_change_that_found_nothing_in_another_mod_names_that_mod() {
        let root = std::env::temp_dir().join(format!("hopper-crash-inject-target-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        for d in ["crash-reports", "logs", "mods"] {
            fs::create_dir_all(root.join(d)).unwrap();
        }
        let dir = root.join("mods");
        for (file, id, name) in [
            ("polymorph_plus-neoforge-1.6.0-1.21.1.jar", "polymorph_plus", "Polymorph+"),
            ("create-1.21.1-6.0.10.jar", "create", "Create"),
            ("cc-tweaked-1.21.1-forge-1.120.2.jar", "computercraft", "CC: Tweaked"),
            ("snowyspirit-1.21.1-3.2.2-neoforge.jar", "snowyspirit", "Snowy Spirit"),
            ("AdvancedPeripherals-1.21.1-0.7.62b.jar", "advancedperipherals", "Advanced Peripherals"),
            ("rechiseledcreate-1.1.1-neoforge-mc1.21.jar", "rechiseledcreate", "Rechiseled: Create"),
            ("wormhole-1.1.18-neoforge-mc1.21.jar", "wormhole", "Wormhole (Portals)"),
            ("oritech-neoforge-1.21.1-1.2.14.jar", "oritech", "Oritech"),
        ] {
            fake_jar(&dir.join(file), id, name, "1.0");
        }
        jar_with_classes(&dir.join("hephaestus-neoforge-1.21.1-1.0.21.jar"), "hephaestus", "Hephaestus Forge", &["com.titammods.block.TableBlockEntity"]);
        let report = root.join("crash-reports/crash-2026-12-17_19.28.56-client.txt");
        fs::write(&report, TNP_CASCADE_REPORT).unwrap();
        fs::write(root.join("logs/latest.log"), TNP_CASCADE_LOG).unwrap();
        fs::write(root.join("logs/debug.log"), include_str!("crashdetect_fixtures/tnp-polymorph-hephaestus-debug.log")).unwrap();
        let start = crate::runlog::first_time(TNP_CASCADE_LOG).unwrap();
        let at = std::time::UNIX_EPOCH + std::time::Duration::from_secs((start + 100) as u64);
        for f in [report.clone(), root.join("logs/latest.log"), root.join("logs/debug.log")] {
            set_mtime(&f, at);
        }
        let mods: Vec<String> = fs::read_dir(&dir).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        let c = from_report(&root, &report, &mods, |f| crate::modjar::own_ids(&dir.join(f)).0).unwrap();
        assert_only_polymorph_is_the_cause(&c);
        let s = |id: &str| c.suspects.iter().find(|s| s.mod_id == id).unwrap_or_else(|| panic!("{id}: {:?}", c.suspects));
        let p = s("polymorph_plus");
        assert_eq!(p.partner.as_ref().map(|x| x.file_name.as_str()), Some("hephaestus-neoforge-1.21.1-1.0.21.jar"), "{p:?}");
        assert!(p.why.contains("made for a different version of Hephaestus Forge"), "{}", p.why);
        let h = s("hephaestus");
        assert_eq!(h.certainty, Certainty::Possible);
        assert!(h.why.contains("Nothing is wrong with Hephaestus Forge"), "{}", h.why);
        for later in ["rechiseledcreate", "snowyspirit", "wormhole"] {
            let w = &s(later).why;
            assert!(!w.contains("from hephaestus failing first"), "{later}: {w}");
            assert!(!w.contains("after rechiseledcreate had already failed"), "{later}: {w}");
        }
        assert!(s("snowyspirit").why.contains("polymorph_plus's change failing first"), "{}", s("snowyspirit").why);
        let _ = fs::remove_dir_all(&root);
    }

    /// TNP Limitless 8, 2026-12-17 19:25: Soph Upgrade Addons' change to
    /// Sophisticated Backpacks found nothing to attach to. Async Particles
    /// had only cancelled a change to the level renderer (Veil's), another
    /// class: it isn't blamed. The run's debug.log names each class.
    #[test]
    fn a_rewrite_of_another_class_does_not_explain_a_failed_change() {
        let log = include_str!("crashdetect_fixtures/tnp-injection-other-class-latest.log");
        let owns = |ns: &str| ["sophisticatedbackpacks", "soph_upgrade_addons", "asyncparticles"].contains(&ns).then_some(true);
        let mut raws: Vec<Raw> = Vec::new();
        blame_cancellers(&mut raws, log, &owns);
        assert!(raws.is_empty(), "{raws:?}");
        let debug = include_str!("crashdetect_fixtures/tnp-injection-other-class-debug.log");
        let got = crate::crashengine::injection_misses(log, debug);
        assert_eq!(got.len(), 1, "{got:?}");
        assert_eq!(got[0].mod_id, "soph_upgrade_addons");
        assert_eq!(got[0].class, "net.p3pp3rf1y.sophisticatedbackpacks.client.KeybindHandler");
        assert!(got[0].member.is_empty());
        // No debug.log from that run: nothing to say about the class.
        assert!(crate::crashengine::injection_misses(log, "").is_empty());
        assert_eq!(mixin_stem("client.ParticleEngineMixin"), "particleengine");
        assert_eq!(mixin_stem("MixinParticleEngine"), "particleengine");
        assert_eq!(mixin_stem("einstein.subtle_effects.mixin.client.particle.ParticleEngineMixin;shouldRenderParticle;(L)Z"), "particleengine");
        assert_eq!(mixin_stem("foundry.veil.mixin.performance.client.PerformanceLevelRendererMixin;m;()V"), "performancelevelrenderer");
    }

    const TNP_CLASH_REPORT: &str = include_str!("crashdetect_fixtures/tnp-server-mixin-clash-crash.txt");
    const TNP_CLASH_LOG: &str = include_str!("crashdetect_fixtures/tnp-server-mixin-clash-latest.log");

    /// TNP Limitless 8's server, 2026-10-29, cut down: Immersive Portals
    /// (just added to the server, off in the client) rewrote
    /// `ChunkMap.onChunkReadyToSend`, so SecurityCraft's mixin into it
    /// couldn't fit. The loader named Nature's Aura, whose setup step only
    /// loaded `ChunkMap`; the old scan called it certain and never named
    /// Immersive Portals.
    #[test]
    fn a_mixin_clash_names_both_mods_and_not_the_one_that_loaded_the_class() {
        let root = server_root(
            "mixinclash",
            &[("NaturesAura-41.10.jar", "naturesaura", "Nature's Aura"), ("[1.21.1] SecurityCraft v1.10.2.1.jar", "securitycraft", "SecurityCraft")],
            ("crash-2026-10-29_16.06.57-fml.txt", TNP_CLASH_REPORT),
            TNP_CLASH_LOG,
        );
        {
            // Immersive Portals: its mixin class is in the jar itself.
            use std::io::Write;
            let mut z = zip::ZipWriter::new(fs::File::create(root.join("mods/immersive_portals-6.0.7-all.jar")).unwrap());
            z.start_file::<_, ()>("META-INF/neoforge.mods.toml", Default::default()).unwrap();
            z.write_all(b"modLoader=\"javafml\"\n[[mods]]\nmodId=\"immersive_portals_core\"\nversion=\"6.0.7\"\ndisplayName=\"Immersive Portals\"\n").unwrap();
            z.start_file::<_, ()>("qouteall/imm_ptl/core/mixin/common/chunk_sync/MixinChunkMap_C.class", Default::default()).unwrap();
            z.write_all(b"\xca\xfe\xba\xbe").unwrap();
            z.finish().unwrap();
        }
        let raws = signals(TNP_CLASH_REPORT);
        // (The mixin library's own frames follow, possible; no jar matches them.)
        let got: Vec<(&str, &str, Certainty)> = raws.iter().take(3).map(|r| (r.mod_id.as_str(), r.class.as_str(), r.certainty)).collect();
        assert_eq!(
            got,
            [
                ("securitycraft", "", Certainty::Certain),
                ("", "qouteall.imm_ptl.core.mixin.common.chunk_sync.MixinChunkMap_C", Certainty::Likely),
                ("naturesaura", "", Certainty::Possible),
            ]
        );
        let c = server(&root).unwrap();
        let got: Vec<(&str, Certainty)> = c.suspects.iter().map(|s| (s.file_name.as_str(), s.certainty)).collect();
        assert_eq!(
            got,
            [
                ("[1.21.1] SecurityCraft v1.10.2.1.jar", Certainty::Certain),
                ("immersive_portals-6.0.7-all.jar", Certainty::Likely),
                ("NaturesAura-41.10.jar", Certainty::Possible),
            ]
        );
        assert_eq!(c.suspects[0].why, MIXIN_CLASH_WHY);
        assert!(c.suspects[1].why.contains("securitycraft's change couldn't fit"), "{}", c.suspects[1].why);
        assert!(c.suspects[2].why.contains("securitycraft's change"), "{}", c.suspects[2].why);
        assert!(c.stopped.is_none());
        let _ = fs::remove_dir_all(&root);
    }

    const ATTACH_REPORT: &str = include_str!("crashdetect_fixtures/tnp-server-mixin-attach-crash.txt");

    /// TNP Limitless 8's server, 2026-11-05, cut down: Data Energistics'
    /// mixin into Expanded AE's menu class uses a class of ExtendedAE Plus,
    /// which isn't installed. The loader names Expanded AE (it only loaded
    /// the menu class); it was called certain and Data Energistics never
    /// named.
    #[test]
    fn a_mixin_using_a_missing_class_beats_the_mod_that_loaded_the_class() {
        let raws = signals(ATTACH_REPORT);
        let got: Vec<(&str, Certainty)> = raws.iter().take(2).map(|r| (r.mod_id.as_str(), r.certainty)).collect();
        assert_eq!(got, [("data_energistics", Certainty::Certain), ("expandedae", Certainty::Possible)], "{raws:#?}");

        let root = server_root(
            "mixinattach",
            &[
                ("expandedae-2.1.4.jar", "expandedae", "Expanded AE"),
                ("data_energistics-1.21.1-3.4.0.jar", "data_energistics", "Data_Energistics"),
                ("scc-1.6.1.jar", "scc", "SCC - Super Cool Calculator"),
            ],
            ("crash-2026-11-05_16.10.54-fml.txt", ATTACH_REPORT),
            // An earlier warning in the log: SCC's mixin into Effortless Building
            // didn't fit, and the game went on.
            "[05Nov2026 16:10:39.330] [modloading-worker-0/WARN] [mixin/]: Mixin apply for mod scc failed scc.mixins.json:EffortlessAe2Mixin from mod scc -> nl.requios.effortlessbuilding.compat.ae2.AE2Integration: org.spongepowered.asm.mixin.injection.throwables.InvalidInjectionException: Invalid descriptor
",
        );
        let c = server(&root).unwrap();
        let got: Vec<(&str, Certainty)> = c.suspects.iter().map(|s| (s.file_name.as_str(), s.certainty)).collect();
        assert_eq!(
            got,
            [("data_energistics-1.21.1-3.4.0.jar", Certainty::Certain), ("expandedae-2.1.4.jar", Certainty::Possible), ("scc-1.6.1.jar", Certainty::Possible)]
        );
        assert_eq!(c.suspects[0].why, MIXIN_ATTACH_WHY);
        assert!(c.suspects[2].why.contains("the game went on"), "{}", c.suspects[2].why);
        assert!(c.suspects[1].why.contains("data_energistics's change"), "{}", c.suspects[1].why);
        let _ = fs::remove_dir_all(&root);
    }

    /// A NeoForge 1.21.1 server, 2026-12-30, cut down: one mod reads a field
    /// of the game's that is private, when a second mod saves every structure
    /// as the world loads. The event bus a third mod replaces only logged it.
    #[test]
    fn a_private_field_names_the_mod_that_read_it() {
        let report = include_str!("crashdetect_fixtures/private-access-report.txt");
        let log = include_str!("crashdetect_fixtures/private-access-latest.log");
        let root = std::env::temp_dir().join(format!("hopper-crash-private-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        for d in ["crash-reports", "logs", "mods"] {
            fs::create_dir_all(root.join(d)).unwrap();
        }
        let dir = root.join("mods");
        let mods = [("mostructures-1.6.0.jar", "mostructures", "Mo' Structures"), ("meridian-1.0.5.jar", "meridian", "Meridian"), ("fastevents-26.12.5.jar", "fastevents", "Fast Events")];
        for (file, id, name) in mods {
            fake_jar(&dir.join(file), id, name, "1.0");
        }
        let p = root.join("crash-reports/crash-2026-12-30_09.01.06-server.txt");
        fs::write(&p, report).unwrap();
        fs::write(root.join("logs/latest.log"), log).unwrap();
        let list: Vec<String> = mods.iter().map(|m| m.0.to_string()).collect();
        let c = from_report(&root, &p, &list, |f| crate::modjar::own_ids(&dir.join(f)).0).unwrap();
        let _ = fs::remove_dir_all(&root);
        let got: Vec<(&str, Certainty)> = c.suspects.iter().map(|s| (s.mod_id.as_str(), s.certainty)).collect();
        assert_eq!(got[0], ("mostructures", Certainty::Likely), "{:#?}", c.suspects);
        assert!(got[1..].iter().all(|g| g.1 == Certainty::Possible), "{:#?}", c.suspects);
        assert!(!got.iter().any(|g| g.0.starts_with("fastevents")), "{:#?}", c.suspects);
    }

    const TAB_REPORT: &str = include_str!("crashdetect_fixtures/litematicatool-tab-crash.txt");
    const TAB_LOG: &str = include_str!("crashdetect_fixtures/litematicatool-tab-latest.log");

    /// A NeoForge 1.21.1 pack (about 400 mods), 2026-10-31, cut down and
    /// anonymized: opening the creative inventory crashed. The report names
    /// Architectury ("encountered an error while dispatching the
    /// BuildCreativeModeTabContentsEvent event") and its trace has only the
    /// game, the loader and two mixins. latest.log has the same error with
    /// the frames inside Architectury's listener: Litematica Tool's
    /// `lambda$init$1` put its item after one that isn't in the game.
    /// MineColonies only rebuilt the tabs (on the server thread, earlier).
    #[test]
    fn a_resource_pack_turned_on_before_a_drawing_crash_is_the_trigger() {
        let report_text = include_str!("crashdetect_fixtures/atm10-pack-overlay-crash.txt");
        let log = include_str!("crashdetect_fixtures/atm10-pack-overlay-latest.log");
        let again = include_str!("crashdetect_fixtures/atm10-pack-overlay-again.log");
        let root = std::env::temp_dir().join(format!("hopper-crash-pack-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        for d in ["crash-reports", "logs", "mods"] {
            fs::create_dir_all(root.join(d)).unwrap();
        }
        let dir = root.join("mods");
        for (file, id, name) in [
            ("FramedBlocks-10.6.3.jar", "framedblocks", "FramedBlocks"),
            ("fusion-1.3.16-neoforge-mc1.21.1.jar", "fusion", "Fusion (Connected Textures)"),
            ("net.caffeinemc.sodium-neoforge-0.8.13+mc1.21.1-mod.jar", "sodium", "Sodium"),
        ] {
            fake_jar(&dir.join(file), id, name, "1.0");
        }
        let mods: Vec<String> = fs::read_dir(&dir).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        let ids = |f: &str| crate::modjar::own_ids(&dir.join(f)).0;
        // Files get the times the game gave them (its report's own time on
        // this PC's clock), never "now": the fixture's day may still be ahead
        // somewhere when the test runs.
        let written = crate::time::local_secs(2026, 11, 10, 21, 56, 48);
        let stamp = |p: &Path, secs: i64| {
            let f = fs::File::options().write(true).open(p).unwrap();
            f.set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(secs as u64)).unwrap();
        };
        let report = root.join("crash-reports/crash-2026-11-10_21.56.40-client.txt");
        fs::write(&report, report_text).unwrap();
        stamp(&report, written);
        let latest = root.join("logs/latest.log");

        // Without a log the report alone blames the mod that threw.
        let c = from_report(&root, &report, &mods, ids).unwrap();
        assert_eq!((c.suspects[0].mod_id.as_str(), c.suspects[0].certainty), ("framedblocks", Certainty::Likely), "{:#?}", c.suspects);
        assert!(c.advice.is_empty());

        // The log says the pack came on 40 seconds before: it is the likely
        // trigger, and the mods that drew it drop to possible. The same with
        // either line ending.
        let lf = log.replace("\r\n", "\n");
        fs::write(&latest, lf.replace('\n', "\r\n")).unwrap();
        stamp(&latest, written + 1);
        let c = from_report(&root, &report, &mods, ids).unwrap();
        assert!(c.advice.starts_with("You turned on the resource pack \"Matcha Block Overlays 2-b1+fusion\" 40 seconds before"), "{}", c.advice);
        fs::write(&latest, &lf).unwrap();
        stamp(&latest, written + 1);
        let c = from_report(&root, &report, &mods, ids).unwrap();
        assert!(c.advice.starts_with("You turned on the resource pack \"Matcha Block Overlays 2-b1+fusion\" 40 seconds before"), "{}", c.advice);
        assert!(c.suspects.iter().all(|s| s.certainty == Certainty::Possible), "{:#?}", c.suspects);
        assert!(to_turn_off(&c).is_empty());
        let fb = c.suspects.iter().find(|s| s.mod_id == "framedblocks").unwrap();
        assert!(fb.facts.iter().any(|f| f.rule == crate::crashpacks::RULE));
        // Read again later, the answer holds.
        let saved = Crash { suspects: Vec::new(), advice: String::new(), ..c.clone() };
        let again_read = reread(&root, &saved, &mods, ids).unwrap();
        assert_eq!((again_read.suspects.clone(), again_read.advice.clone()), (c.suspects.clone(), c.advice.clone()));

        // The next start had it on from the beginning and crashed the same
        // way: its log has one reload, the start before has the crash.
        {
            use std::io::Write;
            let gz = root.join("logs/2026-11-10-2.log.gz");
            let mut e = flate2::write::GzEncoder::new(fs::File::create(&gz).unwrap(), flate2::Compression::fast());
            e.write_all(log.as_bytes()).unwrap();
            e.finish().unwrap();
            stamp(&gz, written - 600);
        }
        fs::write(&latest, again).unwrap();
        // That start began after the first one's crash and ended in this
        // report (a start's log is never from after its own report).
        stamp(&report, written + 100);
        stamp(&latest, written + 101);
        let c = from_report(&root, &report, &mods, ids).unwrap();
        assert!(c.advice.starts_with("The game crashed while drawing blocks, as the last start did right after you turned on the resource pack \"Matcha"), "{}", c.advice);
        assert!(c.suspects.iter().all(|s| s.certainty == Certainty::Possible), "{:#?}", c.suspects);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn a_mod_inside_a_library_s_event_is_the_cause() {
        // The report alone names only the library: it must not stand.
        assert!(signals(TAB_REPORT).iter().any(|r| r.mod_id == "architectury" && r.certainty == Certainty::Certain));
        assert!(!signals(TAB_REPORT).iter().any(|r| r.mod_id == "litematicatool"));

        let root = std::env::temp_dir().join(format!("hopper-crash-tab-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        for d in ["crash-reports", "logs", "mods"] {
            fs::create_dir_all(root.join(d)).unwrap();
        }
        let dir = root.join("mods");
        for (file, id, name) in [
            ("architectury-13.0.11-neoforge.jar", "architectury", "Architectury"),
            ("fancytabsections-6.2.1-NEOFORGE-1.21.1.jar", "fancytabsections", "Fancy Tab Sections"),
            ("LitematicaTool-neoforge-2.0.0.jar", "litematicatool", "LitematicaTool"),
            ("minecolonies-1.1.1403-1.21.1.jar", "minecolonies", "MineColonies"),
            ("modernfix-neoforge-5.27.27+mc1.21.1.jar", "modernfix", "ModernFix"),
        ] {
            fake_jar(&dir.join(file), id, name, "1.0");
        }
        let report = root.join("crash-reports/crash-2026-10-31_15.15.20-client.txt");
        fs::write(&report, TAB_REPORT).unwrap();
        fs::write(root.join("logs/latest.log"), TAB_LOG).unwrap();
        let mods: Vec<String> = fs::read_dir(&dir).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        let c = from_report(&root, &report, &mods, |f| crate::modjar::own_ids(&dir.join(f)).0).unwrap();
        let got: Vec<(&str, Certainty)> = c.suspects.iter().map(|s| (s.mod_id.as_str(), s.certainty)).collect();
        assert_eq!(got[0], ("litematicatool", Certainty::Certain), "{:#?}", c.suspects);
        assert_eq!(c.suspects[0].file_name, "LitematicaTool-neoforge-2.0.0.jar");
        assert!(c.suspects[0].why.contains("creative tab") && c.suspects[0].why.contains("Update or remove this mod"), "{}", c.suspects[0].why);
        let arch = c.suspects.iter().find(|s| s.mod_id == "architectury").unwrap();
        assert_eq!(arch.certainty, Certainty::Possible);
        assert!(arch.why.contains("passed the game's event on") && arch.why.contains(" litematicatool "), "{}", arch.why);
        assert!(c.suspects[1..].iter().all(|s| s.certainty == Certainty::Possible), "{:#?}", c.suspects);
        // The library's own wrapper (a mixin) isn't blamed above it either.
        assert!(c.suspects.iter().filter(|s| s.mod_id == "modernfix").all(|s| s.certainty == Certainty::Possible));
        assert!(c.stopped.is_none());

        // Read again later (the card's reread), the answer holds.
        let saved = Crash { suspects: Vec::new(), ..c.clone() };
        let again = reread(&root, &saved, &mods, |f| crate::modjar::own_ids(&dir.join(f)).0).unwrap();
        assert_eq!(again.suspects, c.suspects);

        // The log without the client's copy: the server thread's trace,
        // where MineColonies only rebuilt the tabs. It ranks below.
        let server_part = &TAB_LOG[..TAB_LOG.find("[31Okt.2026 15:15:19.950]").unwrap()];
        let mut raws = signals(TAB_REPORT);
        blame_inside(&mut raws, TAB_REPORT, server_part, &|| None);
        raws.sort_by_key(|r| r.certainty);
        assert_eq!((raws[0].mod_id.as_str(), raws[0].certainty), ("litematicatool", Certainty::Certain));
        let mc = raws.iter().find(|r| r.mod_id == "minecolonies").unwrap();
        assert_eq!(mc.certainty, Certainty::Possible);
        assert!(mc.why.contains("called litematicatool"), "{}", mc.why);
        // No full trace anywhere: the loader's word stays (and is the only one).
        let mut raws = signals(TAB_REPORT);
        blame_inside(&mut raws, TAB_REPORT, "", &|| None);
        assert_eq!(raws[0].mod_id, "architectury");
        // debug.log is read when latest.log has no trace.
        let mut raws = signals(TAB_REPORT);
        blame_inside(&mut raws, TAB_REPORT, "nothing here", &|| Some(TAB_LOG.to_string()));
        raws.sort_by_key(|r| r.certainty);
        assert_eq!(raws[0].mod_id, "litematicatool");
        let _ = fs::remove_dir_all(&root);
    }

    /// NeoForge's "requires X, currently X is not installed": the crash names
    /// the mod that failed with what it needs (lines kept from a real report
    /// of WaterFrames before WaterMedia was added); the card then says whether
    /// that was installed since.
    #[test]
    fn a_missing_dependency_is_offered_and_its_state_follows_the_folder() {
        let report = "---- Minecraft Crash Report ----
// Don't do that.

Time: 2026-11-13 02:58:44
Description: Mod loading failures have occurred; consult the issue messages for more details

net.neoforged.neoforge.logging.CrashReportExtender$ModLoadingCrashException: Mod loading has failed

-- Mod loading issue for: waterframes --
Details:
	Mod file: /G:/Minecraft/packs/Pack/mods/waterframes-NEOFORGE-mc1.21.1-v3.0.0-alpha.1.jar
	Failure message: Mod waterframes requires watermedia 3.0.0, 3.0.1 or above, and below 3.1
		Currently, watermedia is not installed
		
	Mod version: 3.0.0-alpha.1
	Exception message: <No associated exception found>

-- System Details --
Details:
	Minecraft Version: 1.21.1
";
        let root = std::env::temp_dir().join(format!("hopper-crash-needs-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        for d in ["crash-reports", "logs", "mods"] {
            fs::create_dir_all(root.join(d)).unwrap();
        }
        let mods = root.join("mods");
        jar_with_classes(&mods.join("waterframes-NEOFORGE-mc1.21.1-v3.0.0-alpha.1.jar"), "waterframes", "WaterFrames", &[]);
        let rep = root.join("crash-reports").join("crash-2026-11-13_02.58.44-fml.txt");
        fs::write(&rep, report).unwrap();
        let c = server_report(&root, &rep).expect("a reading");
        assert_eq!(c.suspects.len(), 1, "{:?}", c.suspects);
        let s = &c.suspects[0];
        assert_eq!((s.mod_id.as_str(), s.certainty), ("waterframes", Certainty::Certain));
        assert_eq!(s.needs, [("watermedia".to_string(), "3.0.0, 3.0.1 or above, and below 3.1".to_string())]);
        assert_eq!(verdict(&c, &|st| jar_name(&mods, &st.file_name)), "WaterFrames failed to load");
        // Nothing provides it yet; then a jar does; the game and loader are never offered.
        assert_eq!(need_status(&mods, "watermedia"), NeedStatus::Missing);
        jar_with_classes(&mods.join("watermedia-3.0.1.jar"), "watermedia", "WaterMedia", &[]);
        assert_eq!(need_status(&mods, "watermedia"), NeedStatus::Installed);
        // A jar named like it that doesn't provide it doesn't count.
        jar_with_classes(&mods.join("watermedia_extras-1.0.jar"), "extras", "Extras", &[]);
        assert_eq!(need_status(&mods, "watermedia_extras"), NeedStatus::Missing);
        for id in ["minecraft", "neoforge", "forge", "fabricloader", "quilt_loader", "java"] {
            assert_eq!(need_status(&mods, id), NeedStatus::Loader, "{id}");
        }
        let _ = fs::remove_dir_all(&root);
    }

    /// A jar with mod metadata and these (empty) classes, so its packages
    /// can be found.
    fn jar_with_classes(p: &Path, id: &str, name: &str, classes: &[&str]) {
        use std::io::Write;
        let mut z = zip::ZipWriter::new(fs::File::create(p).unwrap());
        z.start_file::<_, ()>("META-INF/neoforge.mods.toml", Default::default()).unwrap();
        write!(z, "modLoader=\"javafml\"\n[[mods]]\nmodId=\"{id}\"\nversion=\"1.0\"\ndisplayName=\"{name}\"\n").unwrap();
        for c in classes {
            z.start_file::<_, ()>(format!("{}.class", c.replace('.', "/")), Default::default()).unwrap();
            z.write_all(b"\xca\xfe\xba\xbe").unwrap();
        }
        z.finish().unwrap();
    }

    /// An add-on inserts beside an item its base mod stopped listing in its
    /// creative tab (Enigmatic Delicacy beside Legacy Plus 1.1.3's bottle).
    #[test]
    fn a_tab_item_the_base_mod_no_longer_lists_names_both() {
        let report = "---- Minecraft Crash Report ----\nDescription: Exception in server tick loop\n\n\
net.neoforged.fml.ModLoadingException: Loading errors encountered:\n\
\t- Addon (addon) encountered an error while dispatching the net.neoforged.neoforge.event.BuildCreativeModeTabContentsEvent event\n\
\t  java.lang.IllegalArgumentException: Itemstack 1 base:bottle does not exist in tab's list\n\n\
\tat java.base/java.lang.Thread.run(Thread.java:1583) [?:?] {}\n";
        let root = std::env::temp_dir().join(format!("hopper-crash-tabmismatch-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        for d in ["crash-reports", "logs", "mods"] {
            fs::create_dir_all(root.join(d)).unwrap();
        }
        let dir = root.join("mods");
        fake_jar(&dir.join("addon.jar"), "addon", "Addon", "1.0");
        fake_jar(&dir.join("base.jar"), "base", "Base", "1.1.3");
        let rp = root.join("crash-reports/crash-2026-10-31_12.00.00-client.txt");
        fs::write(&rp, report).unwrap();
        let mods = vec!["addon.jar".to_string(), "base.jar".to_string()];
        let c = from_report(&root, &rp, &mods, |f| crate::modjar::own_ids(&dir.join(f)).0).unwrap();
        let s = &c.suspects[0];
        assert_eq!((s.file_name.as_str(), s.partner.as_ref().map(|p| p.file_name.as_str())), ("addon.jar", Some("base.jar")), "{:?}", c.suspects);
        assert!(s.why.contains("Base 1.1.3 doesn't list there"), "{}", s.why);
        assert_eq!(verdict(&c, &|s| s.file_name.trim_end_matches(".jar").to_string()), "addon doesn't match Base");
    }

    /// Hand-written after a common NeoForge crash: an addon calls a method
    /// its library no longer has. The addon's frame threw (likely, told what
    /// it means); the library is named too, by the class's package.
    #[test]
    fn a_missing_method_names_both_mods_with_the_fix() {
        let report = "---- Minecraft Crash Report ----\nDescription: Mod loading error has occurred\n\n\
java.lang.NoSuchMethodError: 'void com.example.corelib.api.Registry.add(java.lang.String, int)'\n\
\tat TRANSFORMER/addon@2.0/com.example.addon.Setup.init(Setup.java:40) ~[addon-2.0.jar%23300!/:2.0] {re:classloading}\n\
\tat TRANSFORMER/corelib@3.0/com.example.corelib.events.Bus.fire(Bus.java:12) ~[corelib-3.0.jar%23301!/:3.0] {}\n\
\tat java.base/java.lang.Thread.run(Thread.java:1583) [?:?] {}\n";
        let root = std::env::temp_dir().join(format!("hopper-crash-nosuchmethod-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        for d in ["crash-reports", "logs", "mods"] {
            fs::create_dir_all(root.join(d)).unwrap();
        }
        let dir = root.join("mods");
        jar_with_classes(&dir.join("addon-2.0.jar"), "addon", "Addon", &["com.example.addon.Setup"]);
        jar_with_classes(&dir.join("corelib-3.0.jar"), "corelib", "Core Lib", &["com.example.corelib.api.Registry", "com.example.corelib.events.Bus"]);
        let rp = root.join("crash-reports/crash-2026-10-31_12.00.00-client.txt");
        fs::write(&rp, report).unwrap();
        let mods: Vec<String> = fs::read_dir(&dir).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        let c = from_report(&root, &rp, &mods, |f| crate::modjar::own_ids(&dir.join(f)).0).unwrap();
        let got: Vec<(&str, Certainty)> = c.suspects.iter().map(|s| (s.file_name.as_str(), s.certainty)).collect();
        assert_eq!(got, [("addon-2.0.jar", Certainty::Likely), ("corelib-3.0.jar", Certainty::Possible)]);
        assert_eq!(c.suspects[0].why, "Addon 2.0 was made for a different version of Core Lib (you have 3.0): it calls the method Registry.add, which Core Lib 3.0 doesn't have.");
        assert!(c.suspects[0].steps[0].contains("Update Addon to a version made for Core Lib 3.0"), "{:?}", c.suspects[0].steps);
        assert_eq!(c.suspects[0].partner.as_ref().map(|p| p.file_name.as_str()), Some("corelib-3.0.jar"));

        // A class built for a newer Java: its jar, and the advice to switch Java.
        let report = "---- Minecraft Crash Report ----\nDescription: Mod loading error has occurred\n\n\
java.lang.UnsupportedClassVersionError: com/example/addon/Setup has been compiled by a more recent version of the Java Runtime (class file version 65.0), this version of the Java Runtime only recognizes class file versions up to 61.0\n\
\tat java.base/java.lang.ClassLoader.defineClass1(Native Method) ~[?:?] {}\n";
        fs::write(&rp, report).unwrap();
        let c = from_report(&root, &rp, &mods, |f| crate::modjar::own_ids(&dir.join(f)).0).unwrap();
        assert_eq!((c.suspects[0].file_name.as_str(), c.suspects[0].certainty), ("addon-2.0.jar", Certainty::Likely));
        assert!(c.advice.contains("needs Java 21, but it ran on Java 17"), "{}", c.advice);
        let _ = fs::remove_dir_all(&root);
    }

    /// Hand-written after NeoForge's RuntimeDistCleaner refusing a mod's own
    /// client class on a dedicated server, with no "-- MOD --" block that
    /// names it: its jar is found by the class's package.
    #[test]
    fn a_client_only_mod_is_found_by_its_class_package() {
        let report = "---- Minecraft Crash Report ----\nDescription: Exception in server tick loop\n\n\
java.lang.RuntimeException: Attempted to load class com/example/fancyhud/client/HudScreen for invalid dist DEDICATED_SERVER\n\
\tat MC-BOOTSTRAP/net.neoforged.fml.loading.RuntimeDistCleaner.processClassWithFlags(RuntimeDistCleaner.java:57) ~[loader-4.0.45.jar%23107!/:4.0] {}\n\
\tat java.base/java.lang.Thread.run(Thread.java:1583) [?:?] {}\n";
        let log = "[12:00:00] [main/INFO] [minecraft/DedicatedServer]: Starting minecraft server version 1.21.1\n\
[12:00:02] [Server thread/ERROR] [ne.ne.fm.lo.RuntimeDistCleaner/DISTXFORM]: Attempted to load class com/example/fancyhud/client/HudScreen for invalid dist DEDICATED_SERVER\n\
[12:00:03] [Server thread/ERROR] [minecraft/MinecraftServer]: This crash report has been saved to: crash-reports/crash-2026-10-31_12.00.03-server.txt\n";
        let root = server_root("clientpkg", &[("other-1.0.jar", "other", "Other")], ("crash-2026-10-31_12.00.03-server.txt", report), log);
        jar_with_classes(&root.join("mods/FancyHud-2.1.jar"), "fancyhud", "Fancy HUD", &["com.example.fancyhud.client.HudScreen"]);
        let c = server(&root).unwrap();
        assert_eq!((c.suspects[0].file_name.as_str(), c.suspects[0].certainty), ("FancyHud-2.1.jar", Certainty::Certain));
        assert!(c.suspects[0].client_only);
        assert!(c.suspects[0].why.contains("Remove it from the server") && c.suspects[0].why.contains("Never sync"), "{}", c.suspects[0].why);
        assert!(!c.suspects.iter().any(|s| s.file_name == "other-1.0.jar"));
        let _ = fs::remove_dir_all(&root);
    }

    /// A server whose port is taken stops without a crash report: the card
    /// says so, with the port, and names no mod.
    #[test]
    fn a_server_port_in_use_is_its_own_crash() {
        let log = "[12:00:00] [Server thread/INFO] [minecraft/DedicatedServer]: Starting minecraft server version 1.21.1\n\
[12:00:00] [Server thread/INFO] [minecraft/DedicatedServer]: Starting Minecraft server on *:25570\n\
[12:00:01] [Server thread/WARN] [minecraft/DedicatedServer]: **** FAILED TO BIND TO PORT!\n\
[12:00:01] [Server thread/WARN] [minecraft/DedicatedServer]: The exception was: java.net.BindException: Address already in use: bind\n\
[12:00:01] [Server thread/WARN] [minecraft/DedicatedServer]: Perhaps a server is already running on that port?\n\
[12:00:01] [Server thread/INFO] [minecraft/MinecraftServer]: Stopping server\n";
        let root = server_root("port", &[("other-1.0.jar", "other", "Other")], ("old.txt", "not this run"), log);
        fs::remove_file(root.join("crash-reports/old.txt")).unwrap();
        let c = server(&root).unwrap();
        assert!(c.server && c.suspects.is_empty());
        assert!(c.advice.contains("already using port 25570"), "{}", c.advice);
        // A server that started fine has no crash.
        fs::write(root.join("logs/latest.log"), "[12:00:09] [Server thread/INFO] [minecraft/DedicatedServer]: Done (8.1s)! For help, type \"help\"\n").unwrap();
        assert!(server(&root).is_none());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn a_driver_crash_names_shader_mods_as_a_factor() {
        let mut s = Vec::new();
        let ids = |f: &str| if f.starts_with("iris") { vec!["iris".to_string()] } else { vec!["sodium".to_string()] };
        shaders_as_a_factor(&mut s, &["iris-1.8.jar".into(), "sodium-0.6.jar".into()], &ids);
        assert_eq!(s.len(), 1);
        assert_eq!((s[0].file_name.as_str(), s[0].certainty), ("iris-1.8.jar", Certainty::Possible));
    }

    const LOOT_CRATE_REPORT: &str = include_str!("crashdetect_fixtures/ftbquests-loot-crate-crash.txt");

    /// A NeoForge 1.21.1 pack, 2026-11-01, cut down (transformer tags and
    /// the details sections removed): right-clicking an FTB Quests loot
    /// crate crashed. FTB Quests fires its own `OpenLootCrateEvent`, made
    /// with Architectury's `createEventResult` but declared to return a
    /// `CompoundEventResult`, so the event's proxy fails its cast. The top
    /// mod frames are Architectury's types (in the error) and Ars Fusion's
    /// wrapper around every item use: neither is the cause.
    #[test]
    fn a_mod_that_fires_its_event_wrong_is_the_cause() {
        let root = std::env::temp_dir().join(format!("hopper-crash-lootcrate-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        for d in ["crash-reports", "logs", "mods"] {
            fs::create_dir_all(root.join(d)).unwrap();
        }
        let dir = root.join("mods");
        for (file, id, name) in [
            ("architectury-13.0.11-neoforge.jar", "architectury", "Architectury"),
            ("ars-fusion-0.1.7-mc1.21.1-neoforge.jar", "ars_fusion", "Ars Fusion"),
            ("BetterThirdPerson-neoforge-1.9.0.jar", "betterthirdperson", "Better Third Person"),
            ("ftb-quests-neoforge-2101.1.37.jar", "ftbquests", "FTB Quests"),
            ("smoothloading-neoforge-1.21.1-0.1.6-alpha.1.jar", "smoothloading", "Smooth Loading"),
        ] {
            fake_jar(&dir.join(file), id, name, "1.0");
        }
        let report = root.join("crash-reports/crash-2026-11-01_04.07.15-client.txt");
        fs::write(&report, LOOT_CRATE_REPORT).unwrap();
        let mods: Vec<String> = fs::read_dir(&dir).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        let c = from_report(&root, &report, &mods, |f| crate::modjar::own_ids(&dir.join(f)).0).unwrap();
        let first = &c.suspects[0];
        assert_eq!((first.file_name.as_str(), first.certainty), ("ftb-quests-neoforge-2101.1.37.jar", Certainty::Certain), "{:#?}", c.suspects);
        for words in ["fired one of its own events", "Architectury's event system", "using an item (Loot Crate)", "this version (2101.1.37)", "Architectury 13.0.11", "Update it", "update the pack", "don't use the Loot Crate"] {
            assert!(first.why.contains(words), "{words}: {}", first.why);
        }
        assert!(c.suspects[1..].iter().all(|s| s.certainty == Certainty::Possible), "{:#?}", c.suspects);
        for id in ["ars_fusion", "betterthirdperson", "smoothloading"] {
            let s = c.suspects.iter().find(|s| s.mod_id == id).unwrap();
            assert!(s.why.contains("wraps this step") && s.why.contains("unlikely the cause"), "{id}: {}", s.why);
        }
        let arch = c.suspects.iter().find(|s| s.mod_id == "architectury").unwrap();
        assert!(arch.why.contains("ftbquests fired the event wrong"), "{}", arch.why);
        let _ = fs::remove_dir_all(&root);
    }

    /// Hand-written after the shapes Java gives a mod and a library that
    /// don't fit: a class cast between their types, a method an interface
    /// asks for that the mod's class lacks, and a class that changed shape.
    #[test]
    fn a_mod_and_its_library_that_dont_fit() {
        let root = std::env::temp_dir().join(format!("hopper-crash-mismatch-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        for d in ["crash-reports", "logs", "mods"] {
            fs::create_dir_all(root.join(d)).unwrap();
        }
        let dir = root.join("mods");
        jar_with_classes(&dir.join("addon-2.0.jar"), "addon", "Addon", &["com.example.addon.Setup", "com.example.addon.AddonWidget"]);
        jar_with_classes(&dir.join("corelib-3.0.jar"), "corelib", "Core Lib", &["com.example.corelib.api.Widget", "com.example.corelib.events.Bus"]);
        let mods: Vec<String> = fs::read_dir(&dir).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        let rp = root.join("crash-reports/crash-2026-10-31_12.00.00-client.txt");
        let run = |error: &str, frames: &str| {
            fs::write(&rp, format!("---- Minecraft Crash Report ----\nDescription: Ticking entity\n\n{error}\n{frames}\tat java.base/java.lang.Thread.run(Thread.java:1583) [?:?] {{}}\n")).unwrap();
            let c = from_report(&root, &rp, &mods, |f| crate::modjar::own_ids(&dir.join(f)).0).unwrap();
            c.suspects.iter().map(|s| (s.file_name.clone(), s.certainty, s.why.clone())).collect::<Vec<_>>()
        };
        let addon_frame = "\tat TRANSFORMER/addon@2.0/com.example.addon.Setup.tick(Setup.java:40) ~[addon-2.0.jar%23300!/:2.0] {}\n";
        let lib_frame = "\tat TRANSFORMER/corelib@3.0/com.example.corelib.events.Bus.fire(Bus.java:12) ~[corelib-3.0.jar%23301!/:3.0] {}\n";

        // A cast between the addon's type and the library's: the addon threw.
        let got = run(
            "java.lang.ClassCastException: class com.example.addon.AddonWidget cannot be cast to class com.example.corelib.api.Widget (com.example.addon.AddonWidget is in module addon@2.0 of loader 'TRANSFORMER' @1a2b; com.example.corelib.api.Widget is in module corelib@3.0 of loader 'TRANSFORMER' @1a2b)",
            &format!("{addon_frame}{lib_frame}"),
        );
        assert_eq!((got[0].0.as_str(), got[0].1), ("addon-2.0.jar", Certainty::Likely), "{got:#?}");
        assert!(got[0].2.contains("expected Widget but got AddonWidget") && got[0].2.contains("Corelib 3.0") && got[0].2.contains("Update it or Corelib"), "{}", got[0].2);
        assert_eq!((got[1].0.as_str(), got[1].1), ("corelib-3.0.jar", Certainty::Possible));

        // The library asks the addon's class for a method it doesn't have:
        // the addon's class is named by its package; the caller only asked.
        let got = run(
            "java.lang.AbstractMethodError: Receiver class com.example.addon.AddonWidget does not define or inherit an implementation of the resolved method 'abstract void render(int)' of interface com.example.corelib.api.Widget.",
            &format!("{lib_frame}{addon_frame}"),
        );
        assert_eq!((got[0].0.as_str(), got[0].1), ("addon-2.0.jar", Certainty::Likely), "{got:#?}");
        assert!(got[0].2.contains("Its AddonWidget is missing render") && got[0].2.contains("Update it"), "{}", got[0].2);
        assert_eq!((got[1].0.as_str(), got[1].1), ("corelib-3.0.jar", Certainty::Possible));

        // The library's class changed from a class to an interface.
        let got = run(
            "java.lang.IncompatibleClassChangeError: Found interface com.example.corelib.api.Widget, but class was expected",
            &format!("{addon_frame}{lib_frame}"),
        );
        assert_eq!((got[0].0.as_str(), got[0].1), ("addon-2.0.jar", Certainty::Likely), "{got:#?}");
        assert!(got[0].2.contains("uses Widget from another mod, which has changed"), "{}", got[0].2);
        assert_eq!((got[1].0.as_str(), got[1].1), ("corelib-3.0.jar", Certainty::Possible));

        // A cast between Java's own types is the mod's own bug: no mismatch story.
        let got = run("java.lang.ClassCastException: class java.lang.String cannot be cast to class java.lang.Integer (java.lang.String and java.lang.Integer are in module java.base of loader 'bootstrap')", addon_frame);
        assert_eq!((got[0].0.as_str(), got[0].1), ("addon-2.0.jar", Certainty::Likely));
        assert_eq!(got[0].2, "The error happened in its code.");
        let _ = fs::remove_dir_all(&root);
    }

    /// A library's frames above the mod that called it don't take "first";
    /// a lambda frame counts as its class.
    #[test]
    fn library_frames_pass_the_blame_to_the_mod_inside() {
        let frames = [
            "\tat TRANSFORMER/neoforge@21.1.259/net.neoforged.X.y(X.java:1) ~[neoforge-21.1.259-universal.jar%23424!/:?]",
            "\tat TRANSFORMER/architectury@13.0.11/dev.architectury.A.b(A.java:1) ~[architectury-13.0.11-neoforge.jar%23445!/:?]",
            "\tat TRANSFORMER/somemod@1.0/com.some.Mod$$Lambda/0x0000000801570218.accept(Unknown Source)",
            "\tat TRANSFORMER/caller@1.0/com.caller.C.d(C.java:1) ~[caller-1.0.jar%2312!/:?]",
        ];
        let mut out = Vec::new();
        walk(&frames, "", false, false, &mut out);
        let got: Vec<(&str, Certainty)> = out.iter().map(|r| (r.mod_id.as_str(), r.certainty)).collect();
        assert_eq!(got, [("somemod", Certainty::Likely), ("architectury", Certainty::Possible), ("caller", Certainty::Possible)]);
        // Only a library: it's still where the error happened.
        let mut out = Vec::new();
        walk(&frames[..2], "", false, false, &mut out);
        assert_eq!((out[0].mod_id.as_str(), out[0].certainty), ("architectury", Certainty::Likely));
        // Fabric: a lambda's frame names its class.
        let m = PLAIN_FRAME.captures("\tat com.some.Mod$$Lambda/0x0000000801570218.accept(Unknown Source)").unwrap();
        assert_eq!(&m[1], "com.some.Mod");
        assert_eq!(&PLAIN_FRAME.captures("\tat com.some.Mod.run(Mod.java:3)").unwrap()[1], "com.some.Mod");
    }

    /// An instance with these mods (file, id, name) and a crash report.
    fn engine_case(tag: &str, mods: &[(&str, &str, &str)], report: &str) -> Crash {
        let root = std::env::temp_dir().join(format!("hopper-engine-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        for d in ["crash-reports", "logs", "mods"] {
            fs::create_dir_all(root.join(d)).unwrap();
        }
        let dir = root.join("mods");
        for (file, id, name) in mods {
            fake_jar(&dir.join(file), id, name, "1.0");
        }
        let p = root.join("crash-reports/crash-2026-11-03_12.00.00-client.txt");
        fs::write(&p, report).unwrap();
        let list: Vec<String> = mods.iter().map(|m| m.0.to_string()).collect();
        let c = from_report(&root, &p, &list, |f| crate::modjar::own_ids(&dir.join(f)).0).unwrap();
        let _ = fs::remove_dir_all(&root);
        c
    }

    /// The error names a mod's content that none of its code ran: that mod,
    /// not the mixin that only wraps the game's call on the way.
    #[test]
    fn the_mod_an_error_names_beats_a_wrapping_mixin() {
        let report = "---- Minecraft Crash Report ----\nDescription: Exception in server tick loop\n\n\
java.lang.IllegalStateException: Trying to access unbound value 'ResourceKey[minecraft:worldgen/structure / ruins:tower]' from registry x\n\
\tat TRANSFORMER/minecraft@1.21.1/net.minecraft.core.Holder$Reference.value(Holder.java:151) ~[server-1.21.1.jar%231!/:?] {}\n\
\tat TRANSFORMER/minecraft@1.21.1/net.minecraft.server.MinecraftServer.wrapOperation$zhe000$wrapper$addRules(MinecraftServer.java:3708) ~[server-1.21.1.jar%231!/:?] {}\n\
\tat TRANSFORMER/minecraft@1.21.1/net.minecraft.server.MinecraftServer.createLevels(MinecraftServer.java:367) ~[server-1.21.1.jar%231!/:?] {}\n\n";
        let c = engine_case("ns", &[("ruins-1.0.jar", "ruins", "Ruins"), ("wrapper-1.0.jar", "wrapper", "Wrapper")], report);
        assert_eq!((c.suspects[0].mod_id.as_str(), c.suspects[0].certainty), ("ruins", Certainty::Likely), "{:#?}", c.suspects);
        assert!(c.suspects[0].why.contains("ruins:tower"), "{}", c.suspects[0].why);
        let w = c.suspects.iter().find(|s| s.mod_id == "wrapper").unwrap();
        assert_eq!(w.certainty, Certainty::Possible);
        assert!(w.facts.iter().any(|f| f.rule == crate::crashengine::WRAPPER && f.weight < 0));
        // Without the engine the wrapper was the likely one.
        assert!(c.suspects[0].facts.iter().any(|f| f.rule == crate::crashengine::IN_MESSAGE));
    }

    /// A mod asked for its models before the game had made them, because
    /// another mod's code ran during the game's startup and set off the
    /// screen rebuild: that other mod is the likely one.
    #[test]
    fn a_mod_that_runs_a_step_too_early_is_the_cause() {
        let report = "---- Minecraft Crash Report ----\nDescription: Initializing game\n\n\
java.lang.IllegalArgumentException: No model for layer victim:shield#main\n\
\tat TRANSFORMER/minecraft@1.21.1/net.minecraft.client.model.geom.EntityModelSet.bakeLayer(EntityModelSet.java:17) ~[client-1.21.1.jar%231!/:?] {}\n\
\tat TRANSFORMER/victim@1.0/com.victim.client.Renderer.<init>(Renderer.java:106) ~[victim-1.0.jar%232!/:?] {}\n\
\tat TRANSFORMER/victim@1.0/com.victim.client.Events.boot(Events.java:120) ~[victim-1.0.jar%232!/:?] {}\n\
\tat MC-BOOTSTRAP/net.neoforged.bus/net.neoforged.bus.EventBus.post(EventBus.java:360) ~[bus-8.0.jar%233!/:?] {}\n\
\tat TRANSFORMER/minecraft@1.21.1/net.minecraft.client.gui.screens.Screen.rebuildWidgets(Screen.java:337) ~[client-1.21.1.jar%231!/:?] {}\n\
\tat TRANSFORMER/minecraft@1.21.1/com.mojang.blaze3d.platform.Window.redirect$abc000$speedy$monitor(Window.java:5543) ~[client-1.21.1.jar%231!/:?] {}\n\
\tat TRANSFORMER/minecraft@1.21.1/com.mojang.blaze3d.platform.Window.setWindowed(Window.java:365) ~[client-1.21.1.jar%231!/:?] {}\n\
\tat TRANSFORMER/earlybird@1.0/com.earlybird.Bar.apply(Bar.java:58) ~[earlybird-1.0.jar%234!/:?] {}\n\
\tat TRANSFORMER/minecraft@1.21.1/net.minecraft.client.Minecraft.<init>(Minecraft.java:636) ~[client-1.21.1.jar%231!/:?] {}\n\
\tat TRANSFORMER/minecraft@1.21.1/net.minecraft.client.main.Main.main(Main.java:214) ~[client-1.21.1.jar%231!/:?] {}\n\n";
        let mods = [("victim-1.0.jar", "victim", "Victim"), ("earlybird-1.0.jar", "earlybird", "Early Bird"), ("speedy-1.0.jar", "speedy", "Speedy")];
        let c = engine_case("early", &mods, report);
        assert_eq!((c.suspects[0].mod_id.as_str(), c.suspects[0].certainty), ("earlybird", Certainty::Likely), "{:#?}", c.suspects);
        assert!(c.suspects[0].why.contains("Victim asked for something before the game had made it"), "{}", c.suspects[0].why);
        let v = c.suspects.iter().find(|s| s.mod_id == "victim").unwrap();
        assert_eq!(v.certainty, Certainty::Possible);
        // A mixin that only redirects a call on the way isn't the one.
        assert!(c.suspects.iter().filter(|s| s.mod_id == "speedy").all(|s| s.certainty == Certainty::Possible));
    }

    /// A loading-failure report whose stack runs: Guava, Moonlight's
    /// `registerProvider`, then `top` (the named mod's constructor frames).
    fn race_report(named: &str, display: &str, jar: &str, moonlight: &str) -> String {
        format!(
            "---- Minecraft Crash Report ----\nDescription: Mod loading failures have occurred; consult the issue messages for more details\n\n\
net.neoforged.neoforge.logging.CrashReportExtender$ModLoadingCrashException: Mod loading has failed\n\
\n-- Mod loading issue for: {named} --\nDetails:\n\tMod file: /G:/Minecraft/packs/X/mods/{jar}\n\tFailure message: {display} ({named}) has failed to load correctly\n\t\tjava.util.ConcurrentModificationException: null\n\tException message: java.util.ConcurrentModificationException\nStacktrace:\n\
\tat MC-BOOTSTRAP/com.google.common@32.1.2-jre/com.google.common.collect.AbstractMapBasedMultimap$WrappedCollection$WrappedIterator.validateIterator(AbstractMapBasedMultimap.java:459) ~[guava-32.1.2-jre.jar%2382!/:?] {{}}\n\
\tat MC-BOOTSTRAP/com.google.common@32.1.2-jre/com.google.common.collect.AbstractMapBasedMultimap$WrappedCollection$WrappedIterator.hasNext(AbstractMapBasedMultimap.java:465) ~[guava-32.1.2-jre.jar%2382!/:?] {{}}\n\
\tat TRANSFORMER/moonlight@1.21.1-{moonlight}/net.mehvahdjukaar.moonlight.core.pack.DynamicResourcesInternals.registerProvider(DynamicResourcesInternals.java:125) ~[moonlight-1.21.1-{moonlight}-neoforge.jar%231785!/:1.21.1-{moonlight}] {{re:classloading}}\n\
\tat TRANSFORMER/moonlight@1.21.1-{moonlight}/net.mehvahdjukaar.moonlight.api.platform.RegHelper.registerDynamicResourceProvider(RegHelper.java:886) ~[moonlight-1.21.1-{moonlight}-neoforge.jar%231785!/:1.21.1-{moonlight}] {{re:classloading}}\n\
\tat TRANSFORMER/{named}@1.21.1-1.0/com.x.{named}.Init.commonInit(Init.java:89) ~[{jar}%232045!/:1.0] {{re:classloading}}\n\
\tat TRANSFORMER/{named}@1.21.1-1.0/com.x.{named}.Forge.<init>(Forge.java:35) ~[{jar}%232045!/:1.0] {{re:classloading,re:mixin}}\n\
\tat java.base/jdk.internal.reflect.DirectConstructorHandleAccessor.newInstance(DirectConstructorHandleAccessor.java:62) ~[?:?] {{}}\n\
\tat MC-BOOTSTRAP/fml_loader@4.0.45/net.neoforged.fml.javafmlmod.FMLModContainer.constructMod(FMLModContainer.java:122) ~[loader-4.0.45.jar%2359!/:4.0] {{}}\n\
\tat MC-BOOTSTRAP/fml_loader@4.0.45/net.neoforged.fml.ModLoader.lambda$dispatchParallelTask$7(ModLoader.java:231) ~[loader-4.0.45.jar%2359!/:4.0] {{}}\n\n"
        )
    }

    const RACE_MODS: [(&str, &str, &str); 3] = [
        ("moonlight-1.21.1-3.8.2-neoforge.jar", "moonlight", "Moonlight Lib"),
        ("supplementaries-1.21.1-4.0.2-neoforge.jar", "supplementaries", "Supplementaries"),
        ("snowyspirit-1.21.1-3.1.17.jar", "snowyspirit", "Snowy Spirit"),
    ];

    /// Mods load in parallel and Moonlight reads a list another mod is
    /// changing: the loader names whichever mod was loading, but Moonlight
    /// threw. Moonlight is the likely one, the named mod only possible, and
    /// nothing offers to turn the named mod off.
    #[test]
    fn a_race_inside_a_library_is_not_the_named_mods_fault() {
        for (named, display, jar, moon) in [
            ("supplementaries", "Supplementaries", "supplementaries-1.21.1-4.0.2-neoforge.jar", "3.8.2"),
            ("snowyspirit", "Snowy Spirit", "snowyspirit-1.21.1-3.1.17.jar", "3.8.1"),
        ] {
            let c = engine_case(&format!("race-{named}"), &RACE_MODS, &race_report(named, display, jar, moon));
            let top = &c.suspects[0];
            assert_eq!((top.mod_id.as_str(), top.certainty), ("moonlight", Certainty::Likely), "{:#?}", c.suspects);
            assert!(top.timing && top.why.contains(display), "{}", top.why);
            assert!(top.steps[0].starts_with("Start again") && top.steps[1].contains("update Moonlight Lib (1.0 installed)"), "{:?}", top.steps);
            let named = c.suspects.iter().find(|s| s.mod_id == named).unwrap();
            assert_eq!(named.certainty, Certainty::Possible, "{:#?}", c.suspects);
            assert!(named.why.contains("was loading when Moonlight Lib failed"), "{}", named.why);
            assert!(to_turn_off(&c).is_empty(), "{:#?}", to_turn_off(&c));
            assert_eq!(verdict(&c, &|s| s.mod_id.clone()), "likely moonlight");
        }
    }

    /// The same error thrown in the named mod's own code is still that
    /// mod's: the rule only fires when another mod's code threw it.
    #[test]
    fn a_race_in_the_named_mods_own_code_still_blames_it() {
        let report = race_report("supplementaries", "Supplementaries", "supplementaries-1.21.1-4.0.2-neoforge.jar", "3.8.2")
            .lines()
            .filter(|l| !l.contains("moonlight@"))
            .collect::<Vec<_>>()
            .join("\n");
        let c = engine_case("race-own", &RACE_MODS, &report);
        let s = c.suspects.iter().find(|s| s.mod_id == "supplementaries").unwrap();
        assert_eq!(s.certainty, Certainty::Certain, "{:#?}", c.suspects);
        assert!(c.suspects.iter().all(|s| !s.timing), "{:#?}", c.suspects);
        assert!(to_turn_off(&c).iter().any(|s| s.mod_id == "supplementaries"));
    }

    /// A file another program holds: the computer, not the mod the loader
    /// names, with what to do.
    #[test]
    fn a_locked_file_is_advice_not_a_mod() {
        let report = "---- Minecraft Crash Report ----\nDescription: Mod loading failures have occurred\n\n\
-- Mod loading issue for: scripts --\nDetails:\n\tMod file: /x/mods/scripts-1.0.jar\n\tFailure message: Scripts (scripts) has failed to load correctly\n\
\t\tjava.lang.RuntimeException: java.nio.file.FileSystemException: ./libraries-scripts/sdk.jar: The process cannot access the file because it is being used by another process\n\
\tException message: java.nio.file.FileSystemException: ./libraries-scripts/sdk.jar: The process cannot access the file because it is being used by another process\n\n";
        let c = engine_case("locked", &[("scripts-1.0.jar", "scripts", "Scripts")], report);
        assert!(c.advice.contains("another copy"), "{}", c.advice);
        assert_eq!(c.suspects[0].certainty, Certainty::Possible, "{:#?}", c.suspects);
        assert!(c.suspects[0].facts.iter().any(|f| f.rule == crate::crashengine::ENVIRONMENT));
    }

    /// Prints what Hopper's crash card would name for the newest report in
    /// a copy of an instance (`HOPPER_CRASH_ROOT`, with its crash-reports,
    /// logs and mods). `cargo test copied_instance_crash -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn copied_instance_crash() {
        let Ok(root) = std::env::var("HOPPER_CRASH_ROOT") else { return };
        let root = PathBuf::from(root);
        let dir = root.join("mods");
        let report = crate::logs::crash_reports(&root).into_iter().next().unwrap();
        let mods: Vec<String> = fs::read_dir(&dir).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        let c = from_report(&root, &report, &mods, |f| crate::modjar::own_ids(&dir.join(f)).0).unwrap();
        println!("{}", c.headline);
        for s in &c.suspects {
            println!("   {:?} {} [{}] {}", s.certainty, s.mod_id, s.file_name, s.why);
        }
        println!("   advice: {}", c.advice);
    }

    const VISTA_LOG: &str = include_str!("crashdetect_fixtures/atm10-vista-mixin-latest.log");

    /// The "While you last played" box: only Vista: Advanced Player's
    /// mixin failed. Connectivity's refmap warning (181 mods print one), its
    /// mixin frame in a later network error's trace, and the mixin whose
    /// target mod isn't installed (`@Mixin target … was not found`) don't
    /// count.
    #[test]
    fn only_real_mixin_failures_are_warned_about() {
        let ids: Vec<String> = mixin_failures(VISTA_LOG).into_iter().map(|r| r.mod_id).collect();
        assert_eq!(ids, ["vista_advanced_player"]);
        // A log of just the harmless lines: nothing.
        let harmless: String = VISTA_LOG
            .lines()
            .filter(|l| l.contains("refmap") || l.contains("was not found") || l.contains("connectivity$"))
            .map(|l| format!("{l}\n"))
            .collect();
        assert!(harmless.contains("connectivity.refmap.json") && harmless.contains("redirect$zzl000$connectivity"));
        assert!(mixin_failures(&harmless).is_empty(), "{:?}", mixin_failures(&harmless));
        // The live watch, end to end, is tested with the app (crashapp.rs).
    }
}
