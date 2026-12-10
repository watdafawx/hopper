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

use regex::Regex;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

/// Kept beside the instance until the next game that ends normally.
pub const FILE: &str = ".hopper-crash.json";

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Certainty {
    Certain,
    Likely,
    Possible,
}

impl Default for Certainty {
    fn default() -> Self {
        Certainty::Possible
    }
}

impl Certainty {
    pub fn label(self) -> &'static str {
        match self {
            Certainty::Certain => "Certain",
            Certainty::Likely => "Likely",
            Certainty::Possible => "Possible",
        }
    }

    /// The word a player reads on a crash card: Sure, Probably, Maybe.
    /// (`label` stays for the engine's own notes and the web panel's tags.)
    pub fn word(self) -> &'static str {
        match self {
            Certainty::Certain => "Sure",
            Certainty::Likely => "Probably",
            Certainty::Possible => "Maybe",
        }
    }

    /// How many of the meter's three dots are filled for this word.
    pub fn dots(self) -> usize {
        match self {
            Certainty::Certain => 3,
            Certainty::Likely => 2,
            Certainty::Possible => 1,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum CrashKind {
    /// Mods are named.
    Mods,
    /// Java ran out of memory.
    Memory,
    /// Java itself crashed (a driver or native library).
    Native,
    #[default]
    Unknown,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Suspect {
    /// The jar in the instance's mods folder (as named on disk).
    pub file_name: String,
    /// Its mod id, when the crash says it.
    pub mod_id: String,
    pub certainty: Certainty,
    /// One plain sentence.
    pub why: String,
    /// What it needs that isn't installed: (mod id, versions).
    #[serde(default)]
    pub needs: Vec<(String, String)>,
    /// Another mod its error names that changed lately, with its older copy.
    #[serde(default)]
    pub changed: Option<Changed>,
    /// A client-only mod on a dedicated server: it goes, not just off.
    #[serde(default)]
    pub client_only: bool,
    /// What Hopper weighed for it, strongest first: the card's "Why" list
    /// (see [`crate::crashengine`]). Empty on cards saved before it.
    #[serde(default)]
    pub facts: Vec<Fact>,
    /// The error only followed from another mod's failure (the report's
    /// own error after loading had failed): shown as "knock-on", never
    /// turned off.
    #[serde(default)]
    pub knock_on: bool,
    /// What to do about it, in order, one plain sentence each.
    #[serde(default)]
    pub steps: Vec<String>,
    /// The other mod its error is about (the one whose code it called and
    /// didn't find), to name beside it.
    #[serde(default)]
    pub partner: Option<Partner>,
    /// A timing problem inside this mod (two mods used it at the same
    /// moment while loading): starting again often fixes it, so the card
    /// doesn't offer to turn it off first.
    #[serde(default)]
    pub timing: bool,
}

/// A second mod a suspect's error names: its jar, name and version.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Partner {
    pub file_name: String,
    pub name: String,
    pub version: String,
}

/// One thing a crash says about a mod, and how much it counted for or
/// against it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Fact {
    /// The rule that found it (`crashengine::IN_MESSAGE`, …).
    pub rule: String,
    /// Points for the mod (negative: against it; 0: where it is, only).
    pub weight: i32,
    /// One plain sentence.
    pub text: String,
}

/// When a game here last ended without a crash (seconds since the epoch),
/// beside the instance.
pub const GOOD_RUN_FILE: &str = ".hopper-good-run";

/// Notes that a game (or server) here just ended normally: what's added or
/// updated after it is new since the last game that worked.
pub fn mark_good_run(root: &Path) {
    let _ = fs::write(root.join(GOOD_RUN_FILE), crate::time::now().to_string());
}

/// When the last game that worked ended, if Hopper saw one.
pub fn last_good_run(root: &Path) -> Option<i64> {
    fs::read_to_string(root.join(GOOD_RUN_FILE)).ok()?.trim().parse().ok()
}

/// A mod that changed before the crash, which a suspect's error names:
/// "Forbidden & Arcanus was updated Oct 24 (2.6.1 → 2.6.2)".
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Changed {
    /// The jar in the mods folder now.
    pub file_name: String,
    /// Its display name (or mod id).
    pub name: String,
    /// The older copy's version and the installed one's (either may be empty).
    pub from: String,
    pub to: String,
    /// When the older copy was set aside (seconds since the epoch).
    pub when: i64,
    /// The older copy, in `.hopper-backups`.
    pub backup: PathBuf,
}

/// A mod that failed while the game was loading, when the crash came
/// after (a knock-on effect): the story the crash card tells.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Stopped {
    /// Its jar in the mods folder.
    pub file_name: String,
    pub mod_id: String,
    /// Its own error message (empty when the log has none).
    pub error: String,
    /// Mods the loader skipped because they need it (jars), from
    /// `logs/debug.log`.
    pub skipped: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Crash {
    /// When the game ended (seconds since the epoch).
    pub when: i64,
    /// The file the findings came from.
    pub source: PathBuf,
    /// The report's description and its error line.
    pub headline: String,
    pub kind: CrashKind,
    /// Most certain first.
    pub suspects: Vec<Suspect>,
    /// Suspects the player turned off from the crash card, to turn back on.
    #[serde(default)]
    pub turned_off: Vec<String>,
    /// The mod that stopped loading, when the crash followed from that.
    #[serde(default)]
    pub stopped: Option<Stopped>,
    /// Settings in the blamed mods' configs that turn off the item the
    /// crash names (a workaround that keeps the mod).
    #[serde(default)]
    pub switches: Vec<crate::configswitch::Switch>,
    /// Switches turned off from the card or the config editor since, to
    /// say so and turn back on.
    #[serde(default)]
    pub switched_off: Vec<crate::configswitch::Switch>,
    /// A dedicated server's crash (the cards say "server", not "game").
    #[serde(default)]
    pub server: bool,
    /// Seconds Java kept running after the server stopped from this crash,
    /// until Minecraft's watchdog ended it (0: it exited).
    #[serde(default)]
    pub lingered: i64,
    /// One plain sentence about a cause that isn't one mod, with what to do
    /// (the wrong Java, a graphics driver, a world entry whose mod is gone).
    #[serde(default)]
    pub advice: String,
    /// The older log of the report's start the findings were read from
    /// ("logs/2026-11-05-7.log.gz"), when it wasn't the current latest.log.
    #[serde(default)]
    pub log_file: Option<String>,
    /// The report's own error only followed from an earlier one (it came
    /// while the loader undid the registries): it isn't the cause.
    #[serde(default)]
    pub follow_up: bool,
    /// Not a crash: a stuck start's saved thread dump (stuckfile.rs). The
    /// card says "got stuck starting".
    #[serde(default)]
    pub stuck: bool,
    /// The mod the report's first loading issue names ([`issue_name`]),
    /// for a title when no mod in the folder matched.
    #[serde(default)]
    pub failed_name: String,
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

impl Crash {
    /// The line the crash card adds when Java didn't exit after the crash.
    pub fn lingered_note(&self) -> Option<String> {
        if self.lingered <= 0 {
            return None;
        }
        let how_long = if self.lingered < 90 {
            format!("{} seconds", self.lingered)
        } else {
            let m = (self.lingered + 30) / 60;
            if m == 1 { "a minute".into() } else { format!("{m} minutes") }
        };
        Some(format!("After it stopped, Java kept running for {how_long}, until Minecraft's watchdog ended it."))
    }
}

/// Settings in the crash's mods' configs that work around it (see
/// crashconfig.rs): those still as the crash had them, and those changed
/// since (the crash is worked around until the next game says otherwise).
/// Only the Certain and Likely mods' configs are read for what the crash
/// names; a mixin whose failure is the error points at its own mod.
fn switches(root: &Path, text: &str, log: &str, suspects: &[Suspect], server: bool) -> (Vec<crate::configswitch::Switch>, Vec<crate::configswitch::Switch>) {
    let ids: Vec<String> =
        suspects.iter().filter(|s| s.certainty <= Certainty::Likely && !s.mod_id.is_empty()).map(|s| s.mod_id.clone()).collect();
    crate::crashconfig::suggest(root, text, log, &ids, server)
}

fn re(p: &str) -> Regex {
    Regex::new(p).expect("static regex")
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
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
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
        n.ends_with(".jar") && loose(&n).contains(&want) && crate::deps::provides(&e.path()).iter().any(|p| p == id)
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

    // The exception's own trace: the first stack, up to the first blank
    // line or the report's details.
    if let Some(start) = lines.iter().position(|l| FRAME.is_match(l)) {
        let frames: Vec<&str> =
            lines[start..].iter().take_while(|l| !l.trim().is_empty() && !l.starts_with("A detailed")).copied().collect();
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
    for l in frames {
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
        if out.iter().chain(&held).any(|r| if mixin { r.mod_id == id } else { same(r, &id, &jar) }) {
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

/// A mixin that failed is the crash, even when the loader names another
/// mod: that mod only asked for the class the mixin changes. It drops to
/// possible so it isn't turned off for nothing.
fn blame_the_mixin(raws: &mut [Raw], text: &str) {
    let lines: Vec<&str> = text.lines().collect();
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
    if FRAME.is_match(lines[start]) {
        return; // NeoForge/Forge: handled with the jar names.
    }
    // A mod already named as the cause makes these frames only the way there.
    let mut first = out.iter().all(|r| r.certainty == Certainty::Possible);
    for l in lines[start..].iter().take_while(|l| !l.trim().is_empty() && !l.starts_with("A detailed")) {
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

/// A library (a mod at least [`crate::bisect::LIBRARY_MIN`] others need,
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
    let is_library = |s: &Suspect| (users(s) >= crate::bisect::LIBRARY_MIN || pass_through(s)) && !its_own(s);
    let mut library: Option<String> = None;
    for s in suspects.iter_mut().filter(|s| s.certainty == Certainty::Likely) {
        let n = users(s);
        if is_library(s) {
            s.certainty = Certainty::Possible;
            s.why = if n >= crate::bisect::LIBRARY_MIN {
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
    // The first mod in the chain that isn't a library.
    if let Some(s) = suspects.iter_mut().find(|s| s.certainty == Certainty::Possible && !is_library(s)) {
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
                if !e.needs.contains(&n) {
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
pub fn detect(root: &Path, started: i64, mods: &[String], ids: impl Fn(&str) -> Vec<String>) -> Option<Crash> {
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
    let (mut suspects, stopped) = analyze(&crate::deps::Jars, &history(root), &crate::instances::added_dates(root), root, &text, &log, &loading, before, mods, &ids);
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
    let (switches, switched_off) = switches(root, &text, &log, &suspects, false);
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
pub fn reread(root: &Path, saved: &Crash, mods: &[String], ids: impl Fn(&str) -> Vec<String>) -> Option<Crash> {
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
    let (mut suspects, stopped) = analyze(&crate::deps::Jars, &history(root), &crate::instances::added_dates(root), root, &text, &log, &loading, before, mods, &ids);
    let mut advice = crate::crashsigs::advice(&text, &log, "", saved.server);
    if !saved.server {
        pack_trigger(root, &text, before, &mut suspects, &mut advice);
    }
    let (switches, switched_off) = switches(root, &text, &log, &suspects, saved.server);
    // A change already put back (its older copy left backups for the mods
    // folder) stays on the card, to say so.
    for s in suspects.iter_mut().filter(|s| s.changed.is_none()) {
        let kept = saved.suspects.iter().find(|o| o.file_name == s.file_name).and_then(|o| o.changed.clone());
        if let Some(ch) = kept
            && !crate::backups::exists(&ch.backup)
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
pub fn from_report(root: &Path, report: &Path, mods: &[String], ids: impl Fn(&str) -> Vec<String>) -> Option<Crash> {
    from_report_as(root, report, mods, &ids, false)
}

/// [`from_report`] for a game or (`server`) a dedicated server. The log is
/// the one of the report's own start, found by time: latest.log, or an
/// older one the next start packed away. A report whose error only followed
/// from an earlier one names the cause only there.
fn from_report_as(root: &Path, report: &Path, mods: &[String], ids: &impl Fn(&str) -> Vec<String>, server: bool) -> Option<Crash> {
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
    let (mut suspects, stopped) = analyze(&crate::deps::Jars, &history(root), &crate::instances::added_dates(root), root, &text, &log, &loading, written, mods, ids);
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
    let (switches, switched_off) = switches(root, &text, &log, &suspects, server);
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
pub fn explain(root: &Path) -> String {
    let dir = root.join("mods");
    let c = if root.join("server.properties").is_file() {
        server(root)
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
            .and_then(|r| from_report(root, &r, &mods, |f| crate::deps::own_ids(&dir.join(f)).0))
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
pub(crate) const CRASH_SAVED: [&str; 3] = ["Preparing crash report with UUID", "This crash report has been saved to", "Crash report saved to"];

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
pub fn server(root: &Path) -> Option<Crash> {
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
        mods.iter().map(|m| (m.clone(), crate::deps::own_ids(&dir.join(m)).0)).collect();
    let ids = |f: &str| own.get(f).cloned().unwrap_or_default();
    let text = report.as_deref().map(|p| tail(p, 2 << 20)).unwrap_or_default();
    // latest.log may be a later start's (the server was started again after
    // the watchdog): then it says nothing about this crash.
    let log = if log_names_report { before_crash(&log) } else { "" };
    let loading = if log_names_report { loading_lines(&log_path) } else { String::new() };
    let when = report.as_deref().or(native.as_deref()).and_then(modified_secs).unwrap_or(log_end);
    let (mut suspects, stopped) = analyze(&crate::deps::Jars, &history(root), &crate::instances::added_dates(root), root, &text, log, &loading, when, &mods, &ids);
    client_only(root, &text, log, &mut suspects, &mods, &ids);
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
    let (switches, switched_off) = switches(root, &text, log, &suspects, true);
    let advice = crate::crashsigs::advice(&text, log, &native.as_deref().map(|n| tail(n, 64 << 10)).unwrap_or_default(), true);
    let source = report.or(native).unwrap_or_default();
    let failed_name = issue_name(&text);
    Some(Crash { when, source, headline, kind, suspects, turned_off: Vec::new(), stopped, switches, switched_off, server: true, lingered, advice, failed_name, ..Default::default() })
}

/// Any crash report of a dedicated server, read like [`server`] reads the
/// last one: the newest one of the current run gets the full reading (with
/// its log); an older one is read from the report alone (its log is gone).
pub fn server_report(root: &Path, report: &Path) -> Option<Crash> {
    if crate::stuckfile::is_stuck(report) {
        return crate::stuckfile::read(report, true);
    }
    // Only the newest report can be the last start's (the full reading
    // costs more: it reads the whole log).
    let newest = crate::logs::crash_reports(root).into_iter().find(|p| p.extension().is_some_and(|e| e == "txt") && !crate::stuckfile::is_stuck(p));
    if newest.as_deref() == Some(report)
        && let Some(c) = server(root)
        && c.source == report
    {
        return Some(c);
    }
    report_only(root, report)
}

/// Any crash report of a game (an instance), read with the log of its own
/// start when that is still there. For the lists of reports; the crash
/// Hopper saw the game end with has its own reading ([`detect`]).
pub fn game_report(root: &Path, report: &Path) -> Option<Crash> {
    if crate::stuckfile::is_stuck(report) {
        return crate::stuckfile::read(report, false);
    }
    let dir = root.join("mods");
    let mods: Vec<String> = fs::read_dir(&dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.ends_with(".jar") || n.ends_with(".jar.disabled"))
        .collect();
    from_report_as(root, report, &mods, &|f: &str| crate::deps::own_ids(&dir.join(f)).0, false)
}

/// A server's report read from the report and its start's log, when that
/// log is still there.
fn report_only(root: &Path, report: &Path) -> Option<Crash> {
    let dir = root.join("mods");
    let mods: Vec<String> = fs::read_dir(&dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.ends_with(".jar") || n.ends_with(".jar.disabled"))
        .collect();
    let mut c = from_report_as(root, report, &mods, &|f: &str| crate::deps::own_ids(&dir.join(f)).0, true)?;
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
/// most likely first) that isn't a knock-on or a mod that only read another
/// mod's value. Whatever it is sure of is shown beside it, so a guess is
/// named as one. Views name [`lead`], which puts the mod that stopped
/// loading first.
pub fn lead_suspect(c: &Crash) -> Option<&Suspect> {
    c.suspects.iter().find(|s| !s.knock_on && !only_read(s))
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
        && last_good_run(root).is_some_and(|t| t > 0 && t < ch.when)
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

/// A jar's name when it gives itself one (mods.toml / fabric.mod.json), so a
/// card can say "Unknown mod" instead of a file stem like "auditdep-1.0".
pub fn jar_known_name(mods_dir: &Path, file: &str) -> Option<String> {
    let (_, name) = crate::deps::own_ids(&mods_dir.join(file));
    (!name.is_empty()).then_some(name)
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
/// knock-on, a timing problem, a client-only mod or one that only read
/// another mod's value). The card words that button "Turn off this mod", so
/// a guess is never passed off as a finding.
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
        .find(|s| s.certainty == Certainty::Possible && !s.client_only && !s.knock_on && !s.timing && !only_read(s))
        .into_iter()
        .collect()
}

/// One line for a crash, naming [`lead`] first: "Mystical Agriculture Plus
/// failed to load", "A and B failed to load", "A and 2 more failed to
/// load", "likely X", else a plain title ([`plain_title`]). `name` gives a
/// jar's name for people.
pub fn verdict(c: &Crash, name: &dyn Fn(&Suspect) -> String) -> String {
    if c.stuck {
        // A stuck start isn't a crash: say so first.
        let likely: Vec<String> = c.suspects.iter().filter(|s| s.certainty <= Certainty::Likely && !s.knock_on).map(|s| name(s)).collect();
        return if likely.is_empty() { "Stuck start".into() } else { format!("Stuck start: likely {}", likely.join(", ")) };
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

/// A config of a mod a server crash names that isn't the same as in the
/// paired instance: one setting (the switch for the item the crash names:
/// "fe_seed: instance false, server true"), or the whole file.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ConfigDiff {
    pub mod_id: String,
    /// The file, relative to both folders with `/` (`config/x-common.toml`).
    pub file: String,
    /// The setting that differs, with its value in the instance and on the
    /// server; `None` when the files differ somewhere else.
    pub setting: Option<(crate::configswitch::Switch, bool, bool)>,
}

/// The configs of the mods a server crash names (Certain and Likely) that
/// differ from the paired instance's: first the settings for the item the
/// crash names, then whole files. `server_text` reads a file of the server
/// (relative path), there or through Hopper Server.
pub fn config_differs(inst_root: &Path, c: &Crash, server_text: impl Fn(&str) -> Option<String>) -> Vec<ConfigDiff> {
    let texts = |rels: &[String]| rels.iter().filter_map(|r| server_text(r).map(|t| (r.clone(), t))).collect();
    config_differs_with(inst_root, c, |_| std::collections::HashMap::new(), texts)
}

/// [`config_differs`] for a server that is far away (Hopper Server): its
/// files' content hashes come in one request (`server_hashes`, as
/// [`crate::hopperd::Client::hashes`]), and the text of the files whose
/// hash differs from the instance's copy in one more (`server_texts`, as
/// [`crate::hopperd::Client::read_texts`]; a file left out of its answer
/// isn't compared). A file the server has no hash for is read as before.
/// The result is the same either way.
pub fn config_differs_with(
    inst_root: &Path,
    c: &Crash,
    server_hashes: impl Fn(&[String]) -> std::collections::HashMap<String, String>,
    server_texts: impl Fn(&[String]) -> std::collections::HashMap<String, String>,
) -> Vec<ConfigDiff> {
    let norm = |t: &str| t.lines().map(str::trim_end).filter(|l| !l.is_empty()).collect::<Vec<_>>().join("\n");
    let mut out: Vec<ConfigDiff> = Vec::new();
    let on = c.switches.iter().map(|s| (s, true));
    let off = c.switched_off.iter().map(|s| (s, false));
    for (s, server) in on.chain(off) {
        let Some(mine) = fs::read_to_string(inst_root.join(&s.file)).ok().and_then(|t| crate::configswitch::value_in(&t, &s.key)) else {
            continue;
        };
        if mine != server && !out.iter().any(|d| d.file == s.file) {
            out.push(ConfigDiff { mod_id: s.mod_id.clone(), file: s.file.clone(), setting: Some((s.clone(), mine, server)) });
        }
    }
    let mut wanted: Vec<(String, String)> = Vec::new();
    for s in c.suspects.iter().filter(|s| s.certainty <= Certainty::Likely && !s.mod_id.is_empty() && !s.client_only) {
        for rel in crate::modconfig::files_for(inst_root, std::slice::from_ref(&s.mod_id)).into_iter().take(8) {
            if out.iter().any(|d| d.file == rel) || wanted.iter().any(|w| w.1 == rel) || !crate::configdiff::safe_rel(&rel) {
                continue;
            }
            wanted.push((s.mod_id.clone(), rel));
        }
    }
    let rels: Vec<String> = wanted.iter().map(|w| w.1.clone()).collect();
    let theirs_hash = if rels.is_empty() { Default::default() } else { server_hashes(&rels) };
    let mut differ: Vec<(String, String, String)> = Vec::new();
    for (mod_id, rel) in wanted {
        let Ok(mine) = fs::read_to_string(inst_root.join(&rel)) else { continue };
        // The very same bytes: nothing to read from the server.
        if theirs_hash.get(&rel).is_some_and(|h| *h == sha1_smol::Sha1::from(mine.as_bytes()).hexdigest()) {
            continue;
        }
        differ.push((mod_id, rel, mine));
    }
    // Every file still in question in one ask, not one ask per file: a big
    // pack's crash named enough mods to hit Hopper Server's rate limit.
    let rels: Vec<String> = differ.iter().map(|d| d.1.clone()).collect();
    let theirs_text = if rels.is_empty() { Default::default() } else { server_texts(&rels) };
    for (mod_id, rel, mine) in differ {
        let Some(theirs) = theirs_text.get(&rel) else { continue };
        if norm(&mine) != norm(theirs) {
            out.push(ConfigDiff { mod_id, file: rel, setting: None });
        }
    }
    out
}

/// Client-only mods on a dedicated server, from what they leave in the
/// crash report and the log's last lines before it (a client class loaded
/// on the server, a client mixin that failed, a client class missing; see
/// `crashscan`): certain, and they go from the server rather than off.
fn client_only(root: &Path, text: &str, log: &str, suspects: &mut Vec<Suspect>, mods: &[String], ids: &impl Fn(&str) -> Vec<String>) {
    let mut last: Vec<&str> = log.lines().rev().take(800).collect();
    last.reverse();
    let last = last.join("\n");
    let mut files: Vec<String> = Vec::new();
    let mut index: Option<PackageIndex> = None;
    for t in [text, last.as_str()] {
        for h in crate::crashscan::hits(t).0.into_iter().filter(|h| h.reason.contains("client")) {
            // A mod's own client class (`com/x/client/XScreen`) names its
            // jar by the package; the game's own client classes don't.
            let class = h.class.replace('/', ".");
            let r = Raw { mod_id: h.mod_id, jar: h.file_name, certainty: Certainty::Certain, why: String::new(), class: String::new(), needs: Vec::new() };
            let by_package = || {
                if class.is_empty() || LIBRARY_PACKAGES.iter().any(|p| class.starts_with(p)) {
                    return None;
                }
                let idx = index.get_or_insert_with(|| PackageIndex::build(&root.join("mods"), mods));
                idx.jar_of(&class).map(str::to_string)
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
    if files.is_empty() && headline(text).contains("for invalid dist DEDICATED_SERVER") {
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

/// The mods a crash report (and the game log) points at, most likely first.
/// `loading` is what [`loading_lines`] kept of the whole game log.
/// Only backups set aside by `before` (the crash) count as what changed.
/// The instance's History as the rules read it.
pub fn history(root: &Path) -> Vec<crate::crashengine::HistorySet> {
    crate::backups::list(root)
        .into_iter()
        .map(|s| crate::crashengine::HistorySet {
            when: s.when,
            files: s
                .files
                .iter()
                .map(|f| crate::crashengine::HistoryFile { path: f.path.clone(), name: f.name.clone(), restore_to: f.restore_to.clone(), now: f.now.clone(), title: f.title() })
                .collect(),
        })
        .collect()
}

fn analyze(
    facts: &dyn crate::modfacts::ModFacts,
    history: &[crate::crashengine::HistorySet],
    added: &std::collections::HashMap<String, i64>,
    root: &Path,
    text: &str,
    log: &str,
    loading: &str,
    before: i64,
    mods: &[String],
    ids: &impl Fn(&str) -> Vec<String>,
) -> (Vec<Suspect>, Option<Stopped>) {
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
        for mut r in signals(log).into_iter().filter(|r| r.certainty != Certainty::Possible) {
            if let Some(c) = &report_mixin
                && r.certainty == Certainty::Likely
                && r.why == MIXIN_WARNED_WHY
                && !r.mod_id.eq_ignore_ascii_case(c)
            {
                r.certainty = Certainty::Possible;
                r.why = format!("One of its changes to the game's code (a mixin) didn't fit earlier, but the game went on. {c}'s mixin is what stopped it.");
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
    let owns = |ns: &str| {
        let n = mods.iter().filter(|f| f.ends_with(".jar") && ids(f).iter().any(|i| i.eq_ignore_ascii_case(ns))).count();
        (n > 0).then_some(n == 1)
    };
    knock_on_by(&mut raws, loading, &owns);
    // The log's loader list names the mod again as certain: the report's
    // failed mixin still explains it.
    blame_the_mixin(&mut raws, text);
    blame_the_mixin(&mut raws, log);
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
        let input = crate::crashengine::Input { text, log, root, mods, facts, history, added };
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
        let first = failed.first().map(|(r, _)| r.mod_id.clone());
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
                Some(f) => format!("Knock-on: the report's error came after {f} had already failed to load. Ignore it; fix {f} first."),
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
            let owner = idx.jar_of_class(&part.class).map(str::to_string);
            let Some((why, steps, partner)) = crate::crashengine::explain_mismatch(facts, &dir, &part, &s.file_name, owner.as_deref()) else { continue };
            s.facts.insert(0, Fact { rule: crate::crashengine::MISMATCH.into(), weight: 0, text: why.clone() });
            s.why = why;
            s.steps = steps;
            s.partner = partner;
        }
    }
    if engine {
        loading_race(facts, text, &mut suspects, &root.join("mods"), mods, ids);
    }
    // What the loader names may say which other mod it wanted: if that one
    // changed lately, the change is the likely trigger.
    let sets: Vec<crate::crashengine::HistorySet> = history.iter().filter(|s| s.when <= before).cloned().collect();
    for s in suspects.iter_mut().filter(|s| s.certainty == Certainty::Certain) {
        s.changed = what_changed(facts, root, s, mods, &sets);
    }
    // A mixin that didn't find a part of another mod's class: that mod
    // changed, or is another version than the mixin was made for.
    if engine {
        for miss in [text, log].iter().flat_map(|t| crate::crashengine::mixin_misses(t)).fold(Vec::new(), |mut v, m| {
            if !v.contains(&m) {
                v.push(m);
            }
            v
        }) {
            let idx = get();
            let Some(owner) = idx.jar_of_class(&miss.class).map(str::to_string) else { continue };
            mixin_target(facts, root, text, before, &miss, &owner, &mut suspects, &sets);
        }
    }
    // The mod reading an unbound value was updated lately and its owner
    // wasn't: the update is the likely cause, not the owner.
    let swapped = updated_reader(facts, root, before, &mut suspects, &sets);
    // The mod that owns an unbound value: say what to do about it.
    for s in suspects.iter_mut().filter(|s| s.why.starts_with(UNBOUND_OWNER_WHY) && s.steps.is_empty()) {
        let name = jar_name_with(facts, &root.join("mods"), &s.file_name);
        s.steps = vec![
            format!("Update {name}: a broken version, or one that doesn't match your other mods, usually causes this."),
            format!("Or turn off {name} and start again (mods that need it go too)."),
        ];
    }
    let stopped = stopped(root, loading, &suspects, mods, ids, &owns, swapped.as_ref());
    let dir = root.join("mods");
    for s in suspects.iter_mut().filter(|s| s.steps.is_empty()) {
        s.steps = default_steps(s, &jar_name_with(facts, &dir, &s.file_name));
    }
    (suspects, stopped)
}

/// How far back History and older crash reports count for "what changed".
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
    let report_ver = |t: &str| owner_ids.iter().find_map(|id| crate::crashengine::version_in_report(t, id)).map(|v| crate::undo::version_of(&v));
    let now_ver = report_ver(text).unwrap_or_else(|| crate::crashengine::shown_version(facts, &dir, owner));
    let member = &miss.member;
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
    // B's latest change in History, before this crash.
    let changed = if repeated {
        None
    } else {
        sets.iter().filter(|s| s.when > before - RECENT).find_map(|set| {
            let f = set.files.iter().find(|f| {
                f.restore_to.starts_with("mods/")
                    && f.name.to_ascii_lowercase().trim_end_matches(".disabled").ends_with(".jar")
                    && f.name.trim_end_matches(".disabled") != owner
                    && (f.now.as_deref() == Some(owner)
                        || f.title.eq_ignore_ascii_case(&oname)
                        || facts.own_ids(&f.path).0.iter().any(|i| owner_ids.contains(i)))
            })?;
            let from = crate::undo::version_of(f.name.trim_end_matches(".disabled"));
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
            format!("It looks for {member} in {oname}, which this {oname} no longer has."),
            format!("Changed by an update: {ofull} doesn't have {member}, which {caller} looks for. Nothing is wrong with {oname} itself."),
        )
    } else {
        (
            format!("{caller} was made for a different version of {oname} (you have {now_ver}): it looks for {member} in {oname}, which this {oname} doesn't have."),
            vec![
                format!("Turn off {caller} until there's a version made for {ofull}. {oname} can stay."),
                format!("Or update {caller}, if a newer version is out."),
            ],
            format!("It looks for {member} in {oname}, which this {oname} doesn't have."),
            format!("{caller} changes its code and didn't find {member} there. Nothing is wrong with {oname} itself."),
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

/// A suspect's steps to show. `newer`: whether a newer version of it is
/// out, when the app knows (from its own update check; `None`: unknown).
/// With none out, "Update <mod>" goes, and the "Or …" step after it leads.
pub fn steps_shown(s: &Suspect, mods_dir: &Path, newer: Option<bool>) -> Vec<String> {
    if newer != Some(false) {
        return s.steps.clone();
    }
    let name = jar_name(mods_dir, &s.file_name).to_lowercase();
    let mut out: Vec<String> = s
        .steps
        .iter()
        .filter(|t| {
            let l = t.to_lowercase();
            !(l.starts_with(&format!("update {name}")) || l.starts_with(&format!("or update {name}")))
        })
        .cloned()
        .collect();
    if let Some(first) = out.first_mut()
        && let Some(rest) = first.strip_prefix("Or ")
    {
        let mut c = rest.chars();
        *first = c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default();
    }
    out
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
fn default_steps(s: &Suspect, name: &str) -> Vec<String> {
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
            format!("Or turn off {name} and start again (mods that need it go too)."),
        ],
        Certainty::Possible => Vec::new(),
    }
}

/// A jar's name for people when the instance's list has none: the name the
/// jar gives itself, else its file name without ".jar".
pub fn jar_name(mods_dir: &Path, file: &str) -> String {
    jar_name_with(&crate::deps::Jars, mods_dir, file)
}

/// [`jar_name`] from the given jar facts.
pub fn jar_name_with(facts: &dyn crate::modfacts::ModFacts, mods_dir: &Path, file: &str) -> String {
    let bare = file.trim_end_matches(".disabled");
    let (_, name) = facts.own_ids(&mods_dir.join(file));
    if name.is_empty() { bare.trim_end_matches(".jar").to_string() } else { name }
}

/// Puts the older copy of a changed mod back: the jar there now goes to
/// `.hopper-backups` first (so Backups can undo this), then the older copy
/// returns to the mods folder. The restored jar's path.
pub fn put_back(root: &Path, c: &Changed) -> anyhow::Result<PathBuf> {
    let saved = crate::backups::list(root)
        .into_iter()
        .flat_map(|s| s.files)
        .find(|f| f.path == c.backup)
        .ok_or_else(|| anyhow::anyhow!("The older copy of {} isn't in History any more.", c.name))?;
    let now = root.join("mods").join(&c.file_name);
    if now.is_file() {
        let dir = root.join(crate::sync::BACKUP_DIR).join(crate::time::now().to_string());
        fs::create_dir_all(&dir)?;
        crate::retention::schedule(root);
        let aside = dir.join(&c.file_name);
        if fs::rename(&now, &aside).is_err() {
            fs::copy(&now, &aside)?;
            fs::remove_file(&now)?;
        }
        crate::backups::record(&dir, &aside, &format!("mods/{}", c.file_name));
    }
    crate::backups::restore(root, &saved)
}

/// Turns these jars off in a server folder, as Hopper Server does: through
/// the folder's mod list when it has one (its entry follows), else by
/// renaming each to `.disabled`.
pub fn turn_off_in(root: &Path, files: &[String]) -> anyhow::Result<()> {
    let mut inst = crate::instances::load(root).filter(|i| i.unreadable.is_none());
    for f in files {
        let bare = f.trim_end_matches(".disabled");
        let listed = inst
            .as_mut()
            .and_then(|i| Some((i.addons.iter().position(|a| a.file_name.eq_ignore_ascii_case(bare) && a.folder() == "mods")?, i)));
        match listed {
            Some((idx, i)) => crate::install::set_enabled(i, idx, false).map_err(crate::install::explain_locked)?,
            None => {
                let p = root.join("mods").join(bare);
                if p.is_file() {
                    fs::rename(&p, root.join("mods").join(format!("{bare}.disabled")))?;
                }
            }
        }
    }
    Ok(())
}

/// `Skipping Mod Construction task for mod x because a dependency threw an exception.`
static SKIPPED: LazyLock<Regex> =
    LazyLock::new(|| re(r"Skipping .+? task for mod ([\w.-]+) because a dependency threw an exception"));

/// The first mod the loader says failed, as a story for the card, with
/// the mods skipped because of it. Those lines are only in `debug.log`
/// (of the same run as `latest.log`).
/// `swapped`: (owner, reader) of an unbound value whose reader's update is
/// the cause ([`updated_reader`]): the reader is the one that stopped it.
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
    let recent: Vec<&crate::crashengine::HistorySet> = sets.iter().filter(|s| s.when > before - RECENT).collect();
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
    // Later failures said they came after the owner; they came after the reader.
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
    suspects.sort_by_key(|s| s.certainty);
    Some((ns, reader_id))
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
        for (k, n) in lines.iter().enumerate().skip(i + 1).take(60) {
            if n.starts_with('[') {
                break;
            }
            undoing |= n.contains(UNDO_FRAME);
            if let Some(m) = EXCEPTION.captures(n)
                && (k == i + 1 || n.trim_start().starts_with("Caused by:"))
            {
                msg = m[1].trim().to_string();
            }
        }
        if out.iter().any(|(r, _)| r.mod_id == id) || undo.iter().any(|(r, _)| r.mod_id == id) {
            continue;
        }
        if undoing {
            undo.push((Raw { mod_id: id, jar: String::new(), certainty: Certainty::Possible, why: String::new(), class: String::new(), needs: Vec::new() }, msg));
            continue;
        }
        if let Some((ns, full)) = crate::crashengine::unbound_id(&msg)
            && !ns.eq_ignore_ascii_case(&id)
            && !NOT_MODS.contains(&ns.as_str())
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
                if !facts.own_ids(&f.path).0.iter().any(|i| ids.contains(i)) {
                    continue;
                }
                let from = facts.own_version(&f.path);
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
    pub fn look(&mut self, root: &Path, started: i64, mods: &[String], ids: impl Fn(&str) -> Vec<String>) -> LiveNews {
        let g = self.games.entry(root.to_path_buf()).or_default();
        if g.started != started {
            *g = LiveGame { started, ..Default::default() };
        }
        let mut news = LiveNews::default();
        // A crash report while it's open.
        let newest = crate::logs::crash_reports(root)
            .into_iter()
            .find(|p| modified_secs(p).is_some_and(|t| t >= started));
        if let Some(p) = newest
            && g.reported.as_ref() != Some(&p)
        {
            g.reported = Some(p);
            news.crash = detect(root, started, mods, &ids);
        }
        // New log lines: mixin failures.
        let log = root.join("logs").join("latest.log");
        let len = fs::metadata(&log).map_or(0, |m| m.len());
        if len < g.log_read {
            g.log_read = 0; // a new log
        }
        if len > g.log_read {
            let text = read_from(&log, g.log_read, 1 << 20);
            g.log_read = len;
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
        let c = detect(&root, 0, &mods, |f| crate::deps::own_ids(&dir.join(f)).0).expect("a crash");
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
        match reread(&root, &saved, &mods, |f| crate::deps::own_ids(&dir.join(f)).0) {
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
        let d = crate::deps::dependents(Path::new(&dir));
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
        let n = w.look(&root, started, &mods, ids);
        assert!(n.crash.is_none() && n.warnings.is_empty());
        // A mixin failure appears.
        let mut log = fs::read_to_string(root.join("logs/latest.log")).unwrap();
        log.push_str("[main/ERROR] [mixin/]: Mixin apply for mod coolmod failed coolmod.mixins.json:A
");
        fs::write(root.join("logs/latest.log"), &log).unwrap();
        let n = w.look(&root, started, &mods, ids);
        assert_eq!(n.warnings.len(), 1);
        assert_eq!(n.warnings[0].file_name, "coolmod-1.0.jar");
        // Not again.
        log.push_str("[main/ERROR] [mixin/]: Mixin apply for mod coolmod failed coolmod.mixins.json:B
");
        fs::write(root.join("logs/latest.log"), &log).unwrap();
        assert!(w.look(&root, started, &mods, ids).warnings.is_empty());
        // A crash report while it's open: told once.
        fs::write(root.join("crash-reports/crash-now-fml.txt"), LOADING).unwrap();
        let n = w.look(&root, started, &mods, ids);
        assert_eq!(n.crash.unwrap().suspects[0].file_name, mods[1]);
        assert!(w.look(&root, started, &mods, ids).crash.is_none());
        assert!(w.reported(&root).is_some());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn a_game_only_trace_names_no_mod() {
        let t = "Description: Rendering screen\n\njava.lang.NullPointerException\n\tat TRANSFORMER/minecraft@1.21.1/net.minecraft.client.X.y(X.java:1) ~[client-1.21.1-srg.jar%231!/:?] {}\n";
        assert!(signals(t).is_empty());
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
        fs::write(set.join(crate::backups::ORIGINS), r#"{"forbidden_arcanus-2.6.1.jar":"mods/forbidden_arcanus-2.6.1.jar"}"#).unwrap();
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
        let c = what_changed(&crate::deps::Jars, &root, &s, &list, &history(&root)).expect("a change");
        assert_eq!(
            (c.file_name.as_str(), c.name.as_str(), c.from.as_str(), c.to.as_str(), c.when),
            ("forbidden_arcanus-1.21.1-2.6.2.jar", "Forbidden Arcanus", "2.6.1", "2.6.2", 1792845542)
        );
        // Putting it back swaps the two: 2.6.1 in mods, 2.6.2 in backups.
        let back = put_back(&root, &c).unwrap();
        assert_eq!(back, mods.join("forbidden_arcanus-2.6.1.jar"));
        assert!(!mods.join("forbidden_arcanus-1.21.1-2.6.2.jar").exists());
        let aside: Vec<String> = crate::backups::list(&root).into_iter().flat_map(|s| s.files).map(|f| f.restore_to).collect();
        assert_eq!(aside, ["mods/forbidden_arcanus-1.21.1-2.6.2.jar"]);
        assert!(put_back(&root, &c).is_err(), "the older copy is used up");
        fs::rename(mods.join("forbidden_arcanus-2.6.1.jar"), set.join("forbidden_arcanus-2.6.1.jar")).ok();
        // Valhelsia Core is named too, but has no older copy: no change.
        let _ = fs::remove_dir_all(root.join(".hopper-backups"));
        assert_eq!(what_changed(&crate::deps::Jars, &root, &s, &list, &history(&root)), None);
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

    const LOOP_REPORT: &str = include_str!("crashdetect_fixtures/emi-loop-crash.txt");
    const LOOP_LOG: &str = include_str!("crashdetect_fixtures/emi-loop-latest.log");

    /// TNP Limitless 8's client, 2026-11-03, cut down: a StackOverflowError
    /// whose report is DataResult$Error.lambda$ap$2 a thousand times. Just
    /// before it, Collapsible Groups (a beta added that day) had EMI
    /// serialize every item without the game's registries; each failure
    /// chained another error, and Silent Gear's nested gear data made the
    /// chain deep enough to overflow.
    #[test]
    fn a_loop_the_report_cannot_name_is_read_from_the_log() {
        let mods = [
            ("collapsible_groups-neoforge-2.0.0-beta6.jar", "collapsible_groups", "Collapsible Groups"),
            ("emi-1.1.24+1.21.1+neoforge.jar", "emi", "EMI"),
            ("silent-gear-1.21.1-neoforge-4.0.20.jar", "silentgear", "Silent Gear"),
            ("cc-tweaked-1.21.1-forge-1.120.2.jar", "computercraft", "CC: Tweaked"),
            ("MysticalAgriculturePlus-2.0.1.jar", "mysticalagricultureplus", "Mystical Agriculture Plus"),
            // Wraps every tick of the game (a mixin): in every trace, never the cause.
            ("smoothloading-neoforge-1.21.1-0.1.6-alpha.1.jar", "smoothloading", "Smooth Loading"),
        ];
        let root = server_root("emi-loop", &mods, ("crash-2026-11-03_06.15.27-client.txt", LOOP_REPORT), LOOP_LOG);
        // Hopper's list says when each mod went in: Collapsible Groups today.
        let today = crate::time::now_iso();
        let hopper = serde_json::json!({ "addons": [
            { "file_name": mods[0].0, "date_added": today },
            { "file_name": mods[2].0, "date_added": "2026-01-01T00:00:00Z" },
        ] });
        fs::write(root.join(crate::instances::HOPPER_FILE), hopper.to_string()).unwrap();
        let jars: Vec<String> = mods.iter().map(|m| m.0.to_string()).collect();
        let dir = root.join("mods");
        let report = root.join("crash-reports/crash-2026-11-03_06.15.27-client.txt");
        let c = from_report(&root, &report, &jars, |f| crate::deps::own_ids(&dir.join(f)).0).unwrap();
        assert_eq!(c.kind, CrashKind::Mods);
        let got: Vec<(&str, Certainty)> = c.suspects.iter().map(|s| (s.mod_id.as_str(), s.certainty)).collect();
        assert_eq!(
            got,
            [
                ("collapsible_groups", Certainty::Likely),
                ("mysticalagricultureplus", Certainty::Possible),
                ("silentgear", Certainty::Possible),
            ],
            "EMI and DataFixerUpper only passed the work on; the report's blamed frame names no mod"
        );
        let why = &c.suspects[0].why;
        assert!(why.contains("stuck in a loop inside DataFixerUpper"), "{why}");
        assert!(why.contains("test version (2.0.0-beta6)"), "{why}");
        assert!(why.ends_with("You added it today."), "{why}");
        assert!(c.suspects[2].why.contains("trigger, not the cause") && !c.suspects[2].why.contains("added"), "{}", c.suspects[2].why);
        assert!(c.advice.is_empty(), "the suspects say it: {}", c.advice);
        // A card saved by an older Hopper that named nothing is read again.
        let old = Crash { source: report.clone(), headline: c.headline.clone(), kind: CrashKind::Unknown, ..Default::default() };
        let again = reread(&root, &old, &jars, |f| crate::deps::own_ids(&dir.join(f)).0).expect("today's rules name a mod");
        assert_eq!(again.kind, CrashKind::Mods);
        assert_eq!(again.suspects, c.suspects);
        // Hopper Server reads a server's crash the same way.
        let s = server(&root).expect("this run's report");
        assert_eq!(s.suspects.iter().map(|s| s.mod_id.as_str()).collect::<Vec<_>>(), ["collapsible_groups", "mysticalagricultureplus", "silentgear"]);
        assert!(s.suspects[0].why.starts_with("The server got stuck in a loop"), "{}", s.suspects[0].why);

        // Without the log's errors: no mod, but the card says what happened.
        fs::write(root.join("logs/latest.log"), "[03Nov2026 06:15:20.000] [Render thread/INFO] [x/]: nothing\n").unwrap();
        let c = from_report(&root, &report, &jars, |f| crate::deps::own_ids(&dir.join(f)).0).unwrap();
        assert!(c.suspects.is_empty(), "{:?}", c.suspects);
        assert!(c.advice.contains("loop inside DataFixerUpper") && c.advice.contains("added or updated last"), "{}", c.advice);
        let _ = fs::remove_dir_all(&root);
    }

    const TNP_REPORT: &str = include_str!("crashdetect_fixtures/tnp-server-crash.txt");
    const TNP_LOG: &str = include_str!("crashdetect_fixtures/tnp-server-latest.log");
    const TNP_FML: &str = include_str!("crashdetect_fixtures/tnp-fml-crash.txt");
    const TNP_SERVER_CFG: &str = include_str!("crashdetect_fixtures/tnp-server-mysticalagricultureplus-common.toml");
    const TNP_INSTANCE_CFG: &str = include_str!("crashdetect_fixtures/tnp-instance-mysticalagricultureplus-common.toml");

    /// TNP Limitless 8's server, 2026-10-28, cut down: Mystical Agriculture
    /// Plus failed while the server started. While it shut down (after the
    /// report was written), Small Ships' config failed to unload: the old
    /// scan blamed that one. Stuck threads kept the log going for minutes.
    #[test]
    fn a_server_crash_names_the_mod_and_not_the_shutdown() {
        let mods = [
            ("MysticalAgriculturePlus-1.0.1.jar", "mysticalagricultureplus", "Mystical Agriculture Plus"),
            ("cc-tweaked-1.21.1-forge-1.120.2.jar", "computercraft", "CC: Tweaked"),
            ("smallships-neoforge-1.21.1-2.0.2.jar", "smallships", "Small Ships"),
        ];
        let root = server_root("tnp", &mods, ("crash-2026-10-28_22.47.24-server.txt", TNP_REPORT), TNP_LOG);
        let cfg = "config/mysticalagricultureplus-common.toml";
        fs::create_dir_all(root.join("config")).unwrap();
        fs::write(root.join(cfg), TNP_SERVER_CFG).unwrap();
        let later = std::time::SystemTime::now() + std::time::Duration::from_secs(600);
        fs::File::options().write(true).open(root.join("logs/latest.log")).unwrap().set_modified(later).unwrap();
        let c = server(&root).expect("the log names the report: this run's crash");
        assert!(c.server);
        assert_eq!(c.kind, CrashKind::Mods);
        let got: Vec<(&str, Certainty)> = c.suspects.iter().map(|s| (s.mod_id.as_str(), s.certainty)).collect();
        assert_eq!(got, [("mysticalagricultureplus", Certainty::Certain), ("computercraft", Certainty::Possible)]);
        assert!(c.suspects[0].why.contains("creative tab next to mysticalagricultureplus:fe_seeds"), "{}", c.suspects[0].why);
        assert!(c.suspects[1].why.contains("set off the step where mysticalagricultureplus failed"), "{}", c.suspects[1].why);
        assert!(c.stopped.is_none(), "the report itself names it: no knock-on story");
        assert!(!c.suspects.iter().any(|s| s.client_only));
        assert!(c.headline.contains("fe_seeds does not exist"));
        assert!(!before_crash(TNP_LOG).contains("smallships") && TNP_LOG.contains("smallships"));
        assert!(!loading_lines(&root.join("logs/latest.log")).contains("smallships"));

        // The player turned the FE Seed off in the pack for this crash; the
        // server still has it on.
        let keys: Vec<&str> = c.switches.iter().map(|s| s.key.as_str()).collect();
        assert_eq!(keys, ["fe_seed"]);
        let inst = root.with_file_name(format!("{}-instance", root.file_name().unwrap().to_string_lossy()));
        let _ = fs::remove_dir_all(&inst);
        fs::create_dir_all(inst.join("config")).unwrap();
        fs::write(inst.join(cfg), TNP_INSTANCE_CFG).unwrap();
        let d = config_differs(&inst, &c, |rel| fs::read_to_string(root.join(rel)).ok());
        assert_eq!(d.len(), 1);
        assert_eq!(d[0].file, cfg);
        let (sw, mine, theirs) = d[0].setting.clone().expect("the setting, not just the file");
        assert_eq!((sw.key.as_str(), mine, theirs), ("fe_seed", false, true));
        // The same in both: nothing to say.
        fs::write(inst.join(cfg), TNP_SERVER_CFG).unwrap();
        assert!(config_differs(&inst, &c, |rel| fs::read_to_string(root.join(rel)).ok()).is_empty());
        let _ = fs::remove_dir_all(&inst);

        // Started again since: a new log that doesn't name the report.
        fs::write(root.join("logs/latest.log"), "[29Oct2026 10:00:00.000] [main/INFO] [x/]: Starting\n").unwrap();
        fs::File::options().write(true).open(root.join("logs/latest.log")).unwrap().set_modified(later).unwrap();
        assert!(server(&root).is_none());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn config_differs_asks_the_server_for_text_only_where_the_hash_differs() {
        use std::cell::Cell;
        use std::collections::HashMap;
        let inst = std::env::temp_dir().join(format!("hopper-cfgdiff-hash-{}", std::process::id()));
        let _ = fs::remove_dir_all(&inst);
        fs::create_dir_all(inst.join("config")).unwrap();
        let mine = "a = 1\nb = 2\n";
        fs::write(inst.join("config/mymod-common.toml"), mine).unwrap();
        let c = Crash {
            suspects: vec![Suspect { mod_id: "mymod".into(), certainty: Certainty::Likely, ..Default::default() }],
            ..Default::default()
        };
        let rel = "config/mymod-common.toml";
        let sha = |t: &str| sha1_smol::Sha1::from(t.as_bytes()).hexdigest();
        let reads = Cell::new(0);
        // Counts asks, not files: every file in question goes in one.
        let text = |t: &'static str| {
            let reads = &reads;
            move |rels: &[String]| {
                reads.set(reads.get() + 1);
                rels.iter().map(|r| (r.clone(), t.to_string())).collect::<HashMap<_, _>>()
            }
        };
        let hashes = |h: String| move |_: &[String]| HashMap::from([(rel.to_string(), h.clone())]);

        // Same hash: same bytes, so no text crosses the wire and no difference.
        assert!(config_differs_with(&inst, &c, hashes(sha(mine)), text("never")).is_empty());
        assert_eq!(reads.get(), 0);
        // Another hash: the text is read and compared (a different value is a difference).
        let d = config_differs_with(&inst, &c, hashes(sha("x")), text("a = 1\nb = 3\n"));
        assert_eq!((d.len(), reads.get()), (1, 1));
        // Another hash but the same words (line endings): read, not a difference.
        reads.set(0);
        assert!(config_differs_with(&inst, &c, hashes(sha("x")), text("a = 1\r\nb = 2\r\n")).is_empty());
        assert_eq!(reads.get(), 1);
        // No hash for the file (an older server): read as before.
        reads.set(0);
        let d = config_differs_with(&inst, &c, |_| HashMap::new(), text("a = 9\n"));
        assert_eq!((d.len(), reads.get()), (1, 1));
        // Several files of the mod differ: still one ask for their text.
        fs::write(inst.join("config/mymod-server.toml"), mine).unwrap();
        fs::write(inst.join("config/mymod-client.toml"), mine).unwrap();
        reads.set(0);
        let d = config_differs_with(&inst, &c, |_| HashMap::new(), text("a = 9\n"));
        assert_eq!(reads.get(), 1);
        assert!(d.len() >= 2, "{d:?}");
        let _ = fs::remove_dir_all(&inst);
    }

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
        assert_eq!(crate::deps::own_ids(&dir.join("make-it-compatible-sable-1.3.0.jar")).0, ["micsable"]);

        let report = root.join("crash-reports/crash-2026-10-29_15.21.16-client.txt");
        fs::write(&report, TNP_MIXIN_REPORT).unwrap();
        fs::write(root.join("logs/latest.log"), TNP_MIXIN_LOG).unwrap();
        let mods: Vec<String> = fs::read_dir(&dir).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        let c = from_report(&root, &report, &mods, |f| crate::deps::own_ids(&dir.join(f)).0).unwrap();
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
        let c = from_report(&root, &report, &mods, |f| crate::deps::own_ids(&dir.join(f)).0).unwrap();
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

    /// The TNP crash as a player sent it on 2026-12-10, renamed: Large Meals
    /// (needs Farmer's Delight) was updated 1.0.1 → 1.1.0 a few minutes
    /// before, and its new code reads `farmersdelight:shepherds_pie_block`,
    /// which this Farmer's Delight doesn't have. MineColonies failed in the
    /// same step after it, and the report's own error (GlitchCore's config)
    /// only followed. Every view tells one story: Large Meals, roll it back.
    fn large_meals_root(tag: &str, updated: bool) -> (PathBuf, PathBuf, Vec<String>) {
        use std::io::Write;
        let root = std::env::temp_dir().join(format!("hopper-crash-largemeals-{tag}-{updated}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        for d in ["crash-reports", "logs", "mods"] {
            fs::create_dir_all(root.join(d)).unwrap();
        }
        let dir = root.join("mods");
        fake_jar(&dir.join("glitchcore-neoforge-1.21.1-2.1.0.0.jar"), "glitchcore", "GlitchCore", "2.1.0.0");
        fake_jar(&dir.join("minecolonies-1.1.1000-1.21.1.jar"), "minecolonies", "MineColonies", "1.1.1000");
        fake_jar(&dir.join("FarmersDelight-1.21.1-1.2.9.jar"), "farmersdelight", "Farmer's Delight", "1.21.1-1.2.9");
        let meals = |p: &Path, ver: &str| {
            let mut z = zip::ZipWriter::new(fs::File::create(p).unwrap());
            z.start_file::<_, ()>("META-INF/neoforge.mods.toml", Default::default()).unwrap();
            write!(
                z,
                "modLoader=\"javafml\"\n[[mods]]\nmodId=\"largemeals\"\nversion=\"{ver}\"\ndisplayName=\"Large Meals\"\n\
                 [[dependencies.largemeals]]\nmodId=\"farmersdelight\"\ntype=\"required\"\nversionRange=\"[1.2,)\"\nordering=\"AFTER\"\nside=\"BOTH\"\n"
            )
            .unwrap();
            z.finish().unwrap();
        };
        meals(&dir.join("largemeals-1.21.1-1.1.0.jar"), "1.21.1-1.1.0");
        if updated {
            let set = root.join(crate::sync::BACKUP_DIR).join((crate::time::now() - 1200).to_string());
            fs::create_dir_all(&set).unwrap();
            let old = set.join("largemeals-1.21.1-1.0.1.jar");
            meals(&old, "1.21.1-1.0.1");
            crate::backups::record(&set, &old, "mods/largemeals-1.21.1-1.0.1.jar");
        }
        let rename = |t: &str| {
            t.replace("additional_attributes", "largemeals")
                .replace("neoforge:entity_data_serializers / sussysniffers:sniffer_variant", "minecraft:block / farmersdelight:shepherds_pie_block")
                .replace("screenshot_viewer", "glitchcore")
        };
        let log = rename(TNP_UNBOUND_LOG).replace(
            "[06Nov2026 00:12:39.888] [Render thread/FATAL]",
            "[06Nov2026 00:12:35.700] [modloading-sync-worker/ERROR] [net.neoforged.fml.ModContainer/LOADING]: Caught exception during event net.neoforged.neoforge.registries.RegisterEvent@1a2b3c4d dispatch for modid minecolonies\n\
             java.lang.NullPointerException: Registry Object not present: minecolonies:blockhutcook\n\
             [06Nov2026 00:12:39.888] [Render thread/FATAL]",
        );
        let report = root.join("crash-reports/crash-2026-12-10_16.55.12-client.txt");
        fs::write(&report, rename(TNP_UNBOUND_REPORT)).unwrap();
        fs::write(root.join("logs/latest.log"), log).unwrap();
        let at = std::time::SystemTime::now() - std::time::Duration::from_secs(600);
        set_mtime(&report, at);
        set_mtime(&root.join("logs/latest.log"), at);
        let mods: Vec<String> = fs::read_dir(&dir).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        (root, report, mods)
    }

    #[test]
    fn an_updated_reader_of_an_unbound_value_is_the_cause() {
        let (root, report, mods) = large_meals_root("reader", true);
        let dir = root.join("mods");
        let c = from_report(&root, &report, &mods, |f| crate::deps::own_ids(&dir.join(f)).0).unwrap();
        let got: Vec<(&str, Certainty, bool)> = c.suspects.iter().map(|s| (s.mod_id.as_str(), s.certainty, s.knock_on)).collect();
        let l = lead(&c).unwrap_or_else(|| panic!("a lead: {got:?}"));
        assert_eq!((l.mod_id.as_str(), l.certainty), ("largemeals", Certainty::Likely), "{got:?}");
        assert_eq!(l.partner.as_ref().map(|p| p.name.as_str()), Some("Farmer's Delight"));
        let ch = l.changed.as_ref().expect("its own update");
        assert_eq!((ch.from.as_str(), ch.to.as_str()), ("1.21.1-1.0.1", "1.21.1-1.1.0"));
        assert_eq!(lead_rollback(&c).map(|ch| ch.file_name.as_str()), Some("largemeals-1.21.1-1.1.0.jar"));
        // The card, the row and the banner name the same mod.
        assert_eq!(c.stopped.as_ref().map(|s| s.mod_id.as_str()), Some("largemeals"), "{got:?}");
        let name = |s: &Suspect| jar_name(&dir, &s.file_name);
        let v = verdict(&c, &name);
        assert!(v.starts_with("likely Large Meals"), "{v}");
        assert!(v.ends_with("failed to load"), "{v}");
        assert_eq!(plain_headline(&c, Some("Large Meals")), "Large Meals failed to load.");
        assert_eq!(plain_explain(&c).as_deref(), Some("It was updated today and no longer works with your Farmer's Delight."));
        // Rolling back is the fix: turning off offers the lead at most.
        let offer: Vec<&str> = turn_off_offer(&c).iter().map(|s| s.mod_id.as_str()).collect();
        assert!(offer.len() <= 1 && offer.iter().all(|i| *i == "largemeals"), "{offer:?}");
        // The owner is only touched; the others only followed.
        let fd = c.suspects.iter().find(|s| s.mod_id == "farmersdelight").expect("the owner is named");
        assert_eq!(fd.certainty, Certainty::Possible, "{fd:?}");
        for id in ["glitchcore", "minecolonies"] {
            let s = c.suspects.iter().find(|s| s.mod_id == id).unwrap_or_else(|| panic!("{id}: {got:?}"));
            assert!(s.knock_on, "{s:?}");
        }
        let st = story(&root, &c, &|f| jar_name(&dir, f));
        assert_eq!(st.timeline[0].text, "Large Meals was updated, 1.21.1-1.0.1 → 1.21.1-1.1.0.");
        assert_eq!(st.timeline[0].when, "Today");
        assert!(st.error.contains("farmersdelight:shepherds_pie_block"), "{}", st.error);
        for f in ["glitchcore-neoforge-1.21.1-2.1.0.0.jar", "minecolonies-1.1.1000-1.21.1.jar", "FarmersDelight-1.21.1-1.2.9.jar"] {
            assert!(st.others.iter().any(|o| o == f), "{f}: {:?}", st.others);
        }
        // The main button works: the older copy is back, the newer one aside.
        let back = put_back(&root, lead_rollback(&c).unwrap()).expect("rolls back");
        assert_eq!(back, dir.join("largemeals-1.21.1-1.0.1.jar"));
        assert!(back.is_file() && !dir.join("largemeals-1.21.1-1.1.0.jar").exists());
        let _ = fs::remove_dir_all(&root);

        // No update in History: the owner stays the cause, as before.
        let (root, report, mods) = large_meals_root("reader", false);
        let dir = root.join("mods");
        let c = from_report(&root, &report, &mods, |f| crate::deps::own_ids(&dir.join(f)).0).unwrap();
        assert_eq!(lead(&c).map(|s| (s.mod_id.as_str(), s.certainty)), Some(("farmersdelight", Certainty::Certain)));
        let _ = fs::remove_dir_all(&root);
    }

    /// One story on every fixture: the row's verdict, the card's headline
    /// and the "stopped loading" banner name the same lead.
    #[test]
    fn the_row_the_card_and_the_banner_name_the_same_mod() {
        let (root, report, mods) = large_meals_root("story", true);
        let dir = root.join("mods");
        let c = from_report(&root, &report, &mods, |f| crate::deps::own_ids(&dir.join(f)).0).unwrap();
        let name = |s: &Suspect| jar_name(&dir, &s.file_name);
        let l = lead(&c).unwrap();
        let n = name(l);
        assert!(verdict(&c, &name).trim_start_matches("likely ").starts_with(&n));
        assert!(plain_headline(&c, Some(&n)).starts_with(&n));
        assert_eq!(c.stopped.as_ref().map(|s| s.file_name.as_str()), Some(l.file_name.as_str()));
        let row = crate::crashgroup::row_verdict(&verdict(&c, &name));
        assert!(row.title.starts_with(&n), "{}", row.title);
        assert_eq!(row.certainty, Some(l.certainty));
        let _ = fs::remove_dir_all(&root);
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
        let ids = |f: &str| crate::deps::own_ids(&dir.join(f)).0;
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
        stamp(&latest, written + 1);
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
        let c = from_report(&root, &report, &mods, |f| crate::deps::own_ids(&dir.join(f)).0).unwrap();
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
        let again = reread(&root, &saved, &mods, |f| crate::deps::own_ids(&dir.join(f)).0).unwrap();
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
        let c = from_report(&root, &rp, &mods, |f| crate::deps::own_ids(&dir.join(f)).0).unwrap();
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
        let c = from_report(&root, &rp, &mods, |f| crate::deps::own_ids(&dir.join(f)).0).unwrap();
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
        let c = from_report(&root, &report, &mods, |f| crate::deps::own_ids(&dir.join(f)).0).unwrap();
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
            let c = from_report(&root, &rp, &mods, |f| crate::deps::own_ids(&dir.join(f)).0).unwrap();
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
        let c = from_report(&root, &p, &list, |f| crate::deps::own_ids(&dir.join(f)).0).unwrap();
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
        let c = from_report(&root, &report, &mods, |f| crate::deps::own_ids(&dir.join(f)).0).unwrap();
        println!("{}", c.headline);
        for s in &c.suspects {
            println!("   {:?} {} [{}] {}", s.certainty, s.mod_id, s.file_name, s.why);
        }
        println!("   advice: {}", c.advice);
    }

    /// Prints what the real crash reports of every instance name.
    /// `cargo test real_crash_reports -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn real_crash_reports() {
        for inst in crate::instances::discover(Path::new(r"G:\Games\Minecraft\Curse\Instances")) {
            for p in crate::logs::crash_reports(&inst.root).into_iter().take(4) {
                let text = fs::read_to_string(&p).unwrap_or_default();
                println!("{} / {}", inst.name, p.file_name().unwrap().to_string_lossy());
                println!("   {}", headline(&text));
                let mut ids = Vec::new();
                for r in signals(&text) {
                    println!("   {:?} {} [{}] {}", r.certainty, r.mod_id, r.jar, r.why);
                    if r.certainty <= Certainty::Likely {
                        ids.push(r.mod_id.clone());
                    }
                }
                let (on, off) = crate::crashconfig::suggest(&inst.root, &text, "", &ids, false);
                for sw in on.iter().chain(&off) {
                    println!("      setting ({}): {} = {} -> {} ({}) at {}:{}", sw.score, sw.key, sw.from_text(), sw.to_text(), sw.label, sw.file, sw.line);
                }
            }
        }
    }

    const VISTA_REPORT: &str = include_str!("crashdetect_fixtures/atm10-vista-mixin-crash.txt");
    const VISTA_AGAIN_REPORT: &str = include_str!("crashdetect_fixtures/atm10-vista-mixin-again-crash.txt");
    const VISTA_LOG: &str = include_str!("crashdetect_fixtures/atm10-vista-mixin-latest.log");

    /// A jar with mod metadata, a version and these (empty) classes.
    fn versioned_jar(p: &Path, id: &str, name: &str, ver: &str, classes: &[&str]) {
        use std::io::Write;
        let mut z = zip::ZipWriter::new(fs::File::create(p).unwrap());
        z.start_file::<_, ()>("META-INF/neoforge.mods.toml", Default::default()).unwrap();
        write!(z, "modLoader=\"javafml\"\n[[mods]]\nmodId=\"{id}\"\nversion=\"{ver}\"\ndisplayName=\"{name}\"\n").unwrap();
        for c in classes {
            z.start_file::<_, ()>(format!("{}.class", c.replace('.', "/")), Default::default()).unwrap();
            z.write_all(b"\xca\xfe\xba\xbe").unwrap();
        }
        z.finish().unwrap();
    }

    /// All the Mods 10, 2026-11-12: Vista: Advanced Player's mixin, with
    /// `@Shadow projectorID`, and Vista installed at `vista_ver`; History
    /// holds the Vista jar `set_aside`, set aside 4 hours before.
    fn vista_root(tag: &str, vista_ver: &str, set_aside: &str) -> (PathBuf, Vec<String>) {
        let root = std::env::temp_dir().join(format!("hopper-vista-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        for d in ["crash-reports", "logs", "mods"] {
            fs::create_dir_all(root.join(d)).unwrap();
        }
        let dir = root.join("mods");
        let vista = format!("vista-1.21.1-{vista_ver}-neoforge.jar");
        let class = "net.mehvahdjukaar.vista.client.video_source.WebUrlVideoSource";
        versioned_jar(&dir.join(&vista), "vista", "Vista", &format!("1.21.1-{vista_ver}"), &[class, "net.mehvahdjukaar.vista.common.wave_gate.WaveGateBlockEntity"]);
        versioned_jar(&dir.join("vista-advanced-player-1.21.1-1.0.1.jar"), "vista_advanced_player", "Vista: Advanced Player", "1.0.1", &["com.animenkin.vistaplus.mixin.WebUrlVideoSourceMixin"]);
        versioned_jar(&dir.join("connectivity-1.21.1-7.7.jar"), "connectivity", "Connectivity Mod", "7.7", &["com.connectivity.Connectivity"]);
        let old_ver = set_aside.split('-').nth(2).unwrap_or_default();
        // 20 minutes back, not hours: the card says "today", and a few hours
        // back crossed midnight for runs in the small hours.
        let set = root.join(crate::sync::BACKUP_DIR).join((crate::time::now() - 1200).to_string());
        fs::create_dir_all(&set).unwrap();
        let old = set.join(set_aside);
        versioned_jar(&old, "vista", "Vista", &format!("1.21.1-{old_ver}"), &[class]);
        crate::backups::record(&set, &old, &format!("mods/{set_aside}"));
        let mods: Vec<String> = fs::read_dir(&dir).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        (root, mods)
    }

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

        // The live watch, end to end, on a copy of the log.
        let (root, mods) = vista_root("live", "5.6.8", "vista-1.21.1-5.6.5-neoforge.jar");
        fs::write(root.join("logs/latest.log"), VISTA_LOG).unwrap();
        let dir = root.join("mods");
        let news = LiveWatch::default().look(&root, crate::time::now() - 600, &mods, |f| crate::deps::own_ids(&dir.join(f)).0);
        let warned: Vec<&str> = news.warnings.iter().map(|s| s.file_name.as_str()).collect();
        assert_eq!(warned, ["vista-advanced-player-1.21.1-1.0.1.jar"]);
        let _ = fs::remove_dir_all(&root);
    }

    /// The first crash: Vista was updated 5.6.5 → 5.6.8 at 02:55, and its
    /// add-on's mixin looks for a field 5.6.8 doesn't have. The add-on is
    /// certain; Vista only changed (possible, not "its code was running").
    /// Turning the add-on off comes first; undoing the Vista update is the
    /// second, "may help" option.
    #[test]
    fn a_mixin_into_an_updated_mod_names_the_update() {
        let (root, mods) = vista_root("updated", "5.6.8", "vista-1.21.1-5.6.5-neoforge.jar");
        let report = root.join("crash-reports/crash-2026-11-12_06.32.00-client.txt");
        fs::write(&report, VISTA_REPORT).unwrap();
        fs::write(root.join("logs/latest.log"), VISTA_LOG).unwrap();
        let dir = root.join("mods");
        let c = from_report(&root, &report, &mods, |f| crate::deps::own_ids(&dir.join(f)).0).unwrap();
        let addon = &c.suspects[0];
        assert_eq!((addon.file_name.as_str(), addon.certainty), ("vista-advanced-player-1.21.1-1.0.1.jar", Certainty::Certain));
        // In the first 20 minutes after midnight the update was yesterday.
        let why = |day: &str| format!("Vista was updated {day} (5.6.5 → 5.6.8). Vista: Advanced Player was made for an older Vista.");
        assert!(addon.why == why("today") || addon.why == why("yesterday"), "{}", addon.why);
        assert!(addon.steps[0].starts_with("Turn off Vista: Advanced Player"), "{:?}", addon.steps);
        assert!(addon.steps[1].starts_with("Or undo the Vista update (back to 5.6.5). This may help"), "{:?}", addon.steps);
        assert!(!addon.steps.iter().any(|s| s.starts_with("Update ")), "{:?}", addon.steps);
        let ch = addon.changed.as_ref().expect("the Vista update");
        assert_eq!((ch.file_name.as_str(), ch.from.as_str(), ch.to.as_str()), ("vista-1.21.1-5.6.8-neoforge.jar", "5.6.5", "5.6.8"));
        assert_eq!(addon.partner.as_ref().map(|p| p.name.as_str()), Some("Vista"));
        assert!(addon.facts.iter().any(|f| f.text == "It looks for projectorID in Vista, which this Vista no longer has."), "{:?}", addon.facts);
        assert!(addon.facts.iter().any(|f| f.text.contains("here in the world")), "the crash came in the world, not at start");
        let vista = c.suspects.iter().find(|s| s.file_name.starts_with("vista-1.21.1")).expect("Vista is named");
        assert_eq!(vista.certainty, Certainty::Possible);
        assert!(vista.why.starts_with("Changed by an update: Vista 5.6.8 doesn't have projectorID"), "{}", vista.why);
        assert!(!vista.why.contains("was running"), "{}", vista.why);
        assert!(vista.steps.is_empty() && vista.changed.is_none());
        assert_eq!(to_turn_off(&c).iter().map(|s| s.file_name.as_str()).collect::<Vec<_>>(), ["vista-advanced-player-1.21.1-1.0.1.jar"]);
        let name = |s: &Suspect| jar_name(&dir, &s.file_name);
        assert_eq!(verdict(&c, &name), "Vista: Advanced Player doesn't match Vista", "not \"failed to load\": it crashed in the world");
        let _ = fs::remove_dir_all(&root);
    }

    /// The second crash, 06:50: the player put Vista 5.6.5 back and the
    /// same mixin failed the same way. The add-on fits neither version: no
    /// rollback offer, just turn it off.
    #[test]
    fn the_same_mixin_failing_after_a_rollback_drops_the_rollback() {
        let (root, mods) = vista_root("again", "5.6.5", "vista-1.21.1-5.6.8-neoforge.jar");
        let first = root.join("crash-reports/crash-2026-11-12_06.32.00-client.txt");
        fs::write(&first, VISTA_REPORT).unwrap();
        set_mtime(&first, std::time::SystemTime::now() - std::time::Duration::from_secs(1110));
        let report = root.join("crash-reports/crash-2026-11-12_06.50.30-client.txt");
        fs::write(&report, VISTA_AGAIN_REPORT).unwrap();
        let dir = root.join("mods");
        let c = from_report(&root, &report, &mods, |f| crate::deps::own_ids(&dir.join(f)).0).unwrap();
        let addon = &c.suspects[0];
        assert_eq!((addon.file_name.as_str(), addon.certainty), ("vista-advanced-player-1.21.1-1.0.1.jar", Certainty::Certain));
        assert_eq!(addon.why, "Vista: Advanced Player doesn't work with this Vista (tried 5.6.8 and 5.6.5). Turn it off until it's updated.");
        assert_eq!(addon.steps, ["Turn off Vista: Advanced Player until it's updated. Vista can stay."]);
        assert!(addon.changed.is_none(), "no rollback offer");
        assert!(addon.facts.iter().any(|f| f.text == "It looks for projectorID in Vista, which neither Vista 5.6.8 nor 5.6.5 has."), "{:?}", addon.facts);
        let vista = c.suspects.iter().find(|s| s.file_name.starts_with("vista-1.21.1")).expect("Vista is named");
        assert_eq!(vista.certainty, Certainty::Possible);
        assert!(vista.why.contains("Nothing is wrong with Vista itself"), "{}", vista.why);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn update_steps_go_when_no_newer_version_is_out() {
        let dir = std::env::temp_dir().join(format!("hopper-steps-{}", std::process::id()));
        let s = Suspect {
            file_name: "coolmod.jar".into(),
            steps: vec!["Update coolmod: a newer version may fix this.".into(), "Or turn off coolmod and start again (mods that need it go too).".into()],
            ..Default::default()
        };
        assert_eq!(steps_shown(&s, &dir, None), s.steps, "unknown: kept");
        assert_eq!(steps_shown(&s, &dir, Some(true)), s.steps);
        assert_eq!(steps_shown(&s, &dir, Some(false)), ["Turn off coolmod and start again (mods that need it go too)."]);
    }
}
