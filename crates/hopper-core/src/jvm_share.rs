//! Java arguments that come from someone else (a friend's group, a shared
//! pack): which flags must never be taken over, and which ones this Java
//! can't use. Pure functions on the text; the original text is never changed,
//! callers keep what they get back and show the rest as skipped.

use crate::jvm_args::Target;
use crate::jvm_editor::{takes_next, tokens};
use crate::java::{JavaInstall, JavaRequirement, Vendor};
use crate::jvm_flags::{self, Gate, Sev};
use std::ops::Range;
use std::path::PathBuf;

/// One argument that was left out, and why. `line` counts from 1.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Flagged {
    pub line: usize,
    pub flag: String,
    pub reason: String,
}

/// The arguments this Java can use, and the ones it can't.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ForJava {
    /// Arguments in their original order (a flag and its separate value
    /// stay together as one entry).
    pub kept: Vec<String>,
    pub skipped: Vec<Flagged>,
}

/// Arguments whose next word is their value, which the editor's table
/// doesn't list as one (class path and friends).
fn path_flag(t: &str) -> bool {
    matches!(
        t,
        "-cp" | "-classpath" | "--class-path" | "-p" | "--module-path" | "--upgrade-module-path" | "--patch-module"
    )
}

/// Why this one argument must never be accepted from another person, or None.
/// `value` is `true` when it follows a flag that takes its value as the next
/// word (so it is the value, not a flag).
fn unsafe_reason(t: &str) -> Option<&'static str> {
    const LOADS: &str = "Loads another program into the game.";
    const RUNS: &str = "Runs a command on your computer when Java fails.";
    const REMOTE: &str = "Opens the game to remote control.";
    const CODE: &str = "Changes which code Java loads.";
    const FILE: &str = "Writes or reads a file at a path on your computer.";
    let low = t.to_ascii_lowercase();
    if t.starts_with('@') {
        return Some("Reads more flags from a file Hopper can't check.");
    }
    if t.starts_with("-javaagent") || t.starts_with("-agentpath") || t.starts_with("-agentlib") || t.starts_with("-Xrun") {
        return if low.contains("jdwp") { Some(REMOTE) } else { Some(LOADS) };
    }
    if t.starts_with("-Xdebug") || low.starts_with("-xrunjdwp") {
        return Some(REMOTE);
    }
    if path_flag(t) || t == "-jar" || t.starts_with("-Xbootclasspath") || t.starts_with("--module-path=")
        || t.starts_with("--class-path=") || t.starts_with("--upgrade-module-path=") || t.starts_with("--patch-module=")
    {
        return Some(CODE);
    }
    if let Some(rest) = t.strip_prefix("-XX:") {
        let rest = rest.trim_start_matches(['+', '-']);
        let name = rest.split('=').next().unwrap_or("");
        if matches!(name, "OnError" | "OnOutOfMemoryError") {
            return Some(RUNS);
        }
        if matches!(
            name,
            "ErrorFile" | "HeapDumpPath" | "SharedArchiveFile" | "ArchiveClassesAtExit" | "ExtraSharedClassListFile"
                | "LogFile" | "CompileCommandFile" | "ReplayDataFile" | "InlineDataFile" | "LockFile"
        ) {
            return Some(FILE);
        }
        if matches!(name, "Flags" | "VMOptionsFile") {
            return Some("Reads more flags from a file Hopper can't check.");
        }
    }
    if t.starts_with("-Xlog") && low.contains("file=") {
        return Some(FILE);
    }
    if t.starts_with("-Xshare:dump") || t.starts_with("-XX:SharedClassListFile") {
        return Some(FILE);
    }
    if let Some(prop) = t.strip_prefix("-D") {
        let name = prop.split('=').next().unwrap_or("");
        if name.starts_with("com.sun.management.") || name.starts_with("java.rmi.") || name.starts_with("jdk.jmx.") {
            return Some(REMOTE);
        }
        if matches!(
            name,
            "java.class.path" | "java.library.path" | "java.ext.dirs" | "java.endorsed.dirs" | "sun.boot.library.path"
                | "sun.boot.class.path" | "java.system.class.loader" | "java.security.manager" | "java.security.policy"
                | "java.security.properties" | "jdk.module.path" | "jdk.module.upgrade.path" | "jdk.attach.allowAttachSelf"
        ) {
            return Some(CODE);
        }
    }
    // Any value that points outside the game: an absolute path, a home
    // folder, a network share or an address.
    let value = if t.starts_with("-D") || t.starts_with("-XX:") || t.starts_with("--") || t.starts_with("-X") {
        t.split_once('=').map(|(_, v)| v).or_else(|| t.split_once(':').filter(|_| t.starts_with("-X") && !t.starts_with("-XX:")).map(|(_, v)| v))
    } else {
        None
    };
    if let Some(v) = value {
        let v = v.trim_matches('"');
        let drive = v.len() >= 3 && v.as_bytes()[0].is_ascii_alphabetic() && v.as_bytes()[1] == b':' && matches!(v.as_bytes()[2], b'\\' | b'/');
        if v.starts_with('/') || v.starts_with('\\') || v.starts_with('~') || drive {
            return Some(if v.starts_with("\\\\") || v.starts_with("//") {
                "Points at a network share."
            } else {
                "Points at a path on your computer."
            });
        }
        let lv = v.to_ascii_lowercase();
        if ["http://", "https://", "ftp://", "file:", "jar:"].iter().any(|p| lv.starts_with(p)) {
            return Some("Points at an address outside the game.");
        }
    }
    None
}

/// The line (from 1) a byte offset is on.
fn line_of(text: &str, at: usize) -> usize {
    text[..at].bytes().filter(|b| *b == b'\n').count() + 1
}

/// Arguments that must never be taken over from another person, each with
/// the line it is on and a plain reason. Their separate values (the word
/// after `-cp`) go with them.
pub fn unsafe_flags(args: &str) -> Vec<Flagged> {
    flagged(args, |t| unsafe_reason(t).map(|r| (t.to_string(), r.to_string()))).into_iter().map(|(_, f)| f).collect()
}

/// The arguments `reason` says no to (it gives the text to show and why),
/// each with the bytes it takes in `args`: a separate value (the word after
/// `-cp`) goes with its flag.
fn flagged(args: &str, reason: impl Fn(&str) -> Option<(String, String)>) -> Vec<(Range<usize>, Flagged)> {
    let toks = tokens(args);
    let mut out = Vec::new();
    let mut i = 0;
    while i < toks.len() {
        let (r, t) = (toks[i].0.clone(), toks[i].1);
        if let Some((shown, why)) = reason(t) {
            let mut range = r.clone();
            // The word after a separate-value flag is its value, not a flag.
            if (path_flag(t) || t == "-jar" || takes_next(t)) && toks.get(i + 1).is_some_and(|n| !n.1.starts_with('-')) {
                i += 1;
                range.end = toks[i].0.end;
            }
            out.push((range, Flagged { line: line_of(args, r.start), flag: shown, reason: why }));
        }
        i += 1;
    }
    out
}

// ── Sharing with a group ────────────────────────────────────────────────

/// Why an argument stays on this PC beyond the unsafe ones: a property whose
/// name or value looks like a password (shown masked), or whose value is a
/// folder on this PC. The same tests as shared mod settings.
fn private_reason(t: &str) -> Option<(String, String)> {
    let body = t.strip_prefix("-D").or_else(|| t.strip_prefix("--"))?;
    let (name, value) = body.split_once('=')?;
    if crate::configedit::secret_key(name) || crate::configsync::secret_value(value) {
        let shown = format!("{}={}", &t[..t.len() - value.len() - 1], "••••••••");
        return Some((shown, "Looks like a password.".to_string()));
    }
    if crate::configsync::path_value(value) {
        return Some((t.to_string(), "Points at a path on your computer.".to_string()));
    }
    None
}

/// Every argument that never goes from one person's Hopper to another's, in
/// either direction: the unsafe ones and the private ones.
fn never_shared(args: &str) -> Vec<(Range<usize>, Flagged)> {
    flagged(args, |t| unsafe_reason(t).map(|r| (t.to_string(), r.to_string())).or_else(|| private_reason(t)))
}

/// What of an instance's Java arguments a group gets.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Shareable {
    /// The arguments on one line, single spaces, no comments, without the
    /// memory flags (memory is its own switch) and without what `stays`.
    pub text: String,
    /// What stays on this PC, and why ("2 arguments stay on this PC").
    pub stays: Vec<Flagged>,
}

/// `args` as a group gets them ([`Shareable`]). The same text always gives
/// the same result, so two PCs compare their arguments by it.
pub fn shareable(args: &str) -> Shareable {
    let never = never_shared(args);
    let out: Vec<&str> = tokens(args)
        .into_iter()
        .filter(|(r, t)| !crate::jvm_args::is_memory(t) && !never.iter().any(|(n, _)| n.start <= r.start && r.end <= n.end))
        .map(|(_, t)| t)
        .collect();
    Shareable { text: out.join(" "), stays: never.into_iter().map(|(_, f)| f).collect() }
}

/// Whether two argument texts give a group the same thing.
pub fn same_shared(a: &str, b: &str) -> bool {
    shareable(a).text == shareable(b).text
}

/// A group's arguments taken in on this PC.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TakenIn {
    /// The instance's new arguments: this PC's memory flags, the group's
    /// arguments, then this PC's own that never leave it.
    pub text: String,
    /// The group's arguments that weren't used, and why ("2 of Mia's
    /// arguments weren't used").
    pub refused: Vec<Flagged>,
}

/// The group's argument text `group` taken in on a PC whose arguments are
/// `local`. What never comes from another person is refused (checked again
/// here: a sender's Hopper may not have); this PC's memory flags and its own
/// arguments that never leave it stay. Flags only another Java can use stay
/// in the text: [`for_java`] leaves them out when the game starts, so the
/// group's text is whole again when this PC edits and shares it.
pub fn take_in(group: &str, local: &str) -> TakenIn {
    let refused = never_shared(group).into_iter().map(|(_, f)| f).collect();
    let mut parts: Vec<String> = tokens(local).into_iter().filter(|(_, t)| crate::jvm_args::is_memory(t)).map(|(_, t)| t.to_string()).collect();
    let theirs = shareable(group).text;
    if !theirs.is_empty() {
        parts.push(theirs);
    }
    parts.extend(never_shared(local).into_iter().map(|(r, _)| local[r].to_string()));
    TakenIn { text: parts.join(" "), refused }
}

/// The memory a group shares, in MB.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Memory {
    /// Hopper picks it on each PC.
    Auto,
    /// `-Xms` (None: Java's own start size) and `-Xmx`.
    Set { xms: Option<u32>, xmx: u32 },
}

impl Memory {
    /// An instance's memory: its maximum (0: Hopper's pick) and the `-Xms`
    /// in its arguments.
    pub fn of(memory_mb: u32, args: &str) -> Memory {
        if memory_mb == 0 {
            return Memory::Auto;
        }
        Memory::Set { xms: crate::jvm_args::memory(args).0, xmx: memory_mb }
    }

    /// As it travels: `"auto"`, or `"<xms>/<xmx>"` with `-` for no `-Xms`.
    pub fn text(self) -> String {
        match self {
            Memory::Auto => "auto".into(),
            Memory::Set { xms, xmx } => format!("{}/{xmx}", xms.map_or("-".into(), |m| m.to_string())),
        }
    }

    pub fn parse(s: &str) -> Option<Memory> {
        if s == "auto" {
            return Some(Memory::Auto);
        }
        let (a, b) = s.split_once('/')?;
        let xmx: u32 = b.parse().ok().filter(|m| *m > 0)?;
        let xms = if a == "-" { None } else { Some(a.parse().ok()?) };
        Some(Memory::Set { xms, xmx })
    }

    /// What this PC can give: at most `max_mb` (its RAM less room for the
    /// system, [`crate::jvm_args::memory_max_mb`]), the start never above
    /// the maximum. The bool says it was cut.
    pub fn fit(self, max_mb: u32) -> (Memory, bool) {
        match self {
            Memory::Auto => (Memory::Auto, false),
            Memory::Set { xms, xmx } => {
                let top = xmx.min(max_mb.max(1));
                let (xms, xmx2) = crate::jvm_args::memory_pair(xms, top);
                (Memory::Set { xms, xmx: xmx2 }, top < xmx)
            }
        }
    }

    /// The instance's memory and arguments with this memory: the maximum
    /// for its setting, and `-Xms`/`-Xmx` in the arguments as the memory
    /// slider writes them (blank arguments stay blank without a start size).
    pub fn apply(self, args: &str) -> (u32, String) {
        match self {
            Memory::Auto => (0, args.to_string()),
            Memory::Set { xms, xmx } => {
                if args.trim().is_empty() && xms.is_none() {
                    return (xmx, args.to_string());
                }
                (xmx, crate::jvm_args::set_memory(args, xms, Some(xmx)))
            }
        }
    }

    /// "8 to 10 GB", "10.5 GB", "Automatic".
    pub fn label(self) -> String {
        match self {
            Memory::Auto => "Automatic".into(),
            Memory::Set { xms: Some(a), xmx } if a < xmx => format!("{} to {} GB", gb_num(a), gb_num(xmx)),
            Memory::Set { xmx, .. } => format!("{} GB", gb_num(xmx)),
        }
    }
}

/// "8" of "8 GB", "10.5" of "10.5 GB": a set amount reads as the slider
/// shows it, not rounded.
fn gb_num(mb: u32) -> String {
    if mb % 1024 == 0 { (mb / 1024).to_string() } else { format!("{:.1}", f64::from(mb) / 1024.0) }
}

/// Which build of Java a group uses: the kind Hopper can tell apart and
/// look for, never a path.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JavaKind {
    /// Oracle GraalVM (Hopper can download 21 and 25).
    OracleGraal,
    /// GraalVM Community (Hopper can't download it).
    CommunityGraal,
    /// Eclipse Temurin (Hopper can download any version).
    Temurin,
    /// Any other build Hopper knows by name.
    Other(Vendor),
}

impl JavaKind {
    pub fn of(j: &JavaInstall) -> JavaKind {
        match j.vendor_kind() {
            Vendor::GraalVm if j.vendor.to_lowercase().contains("oracle") => JavaKind::OracleGraal,
            Vendor::GraalVm => JavaKind::CommunityGraal,
            Vendor::Temurin => JavaKind::Temurin,
            v => JavaKind::Other(v),
        }
    }

    fn id(self) -> &'static str {
        match self {
            JavaKind::OracleGraal => "graalvm",
            JavaKind::CommunityGraal => "graalvm-community",
            JavaKind::Temurin => "temurin",
            JavaKind::Other(Vendor::Microsoft) => "microsoft",
            JavaKind::Other(Vendor::Zulu) => "zulu",
            JavaKind::Other(Vendor::Liberica) => "liberica",
            JavaKind::Other(Vendor::Corretto) => "corretto",
            JavaKind::Other(Vendor::Oracle) => "oracle",
            JavaKind::Other(Vendor::Semeru) => "semeru",
            JavaKind::Other(Vendor::Mojang) => "minecraft",
            JavaKind::Other(_) => "other",
        }
    }

    fn from_id(s: &str) -> Option<JavaKind> {
        Some(match s {
            "graalvm" => JavaKind::OracleGraal,
            "graalvm-community" => JavaKind::CommunityGraal,
            "temurin" => JavaKind::Temurin,
            "microsoft" => JavaKind::Other(Vendor::Microsoft),
            "zulu" => JavaKind::Other(Vendor::Zulu),
            "liberica" => JavaKind::Other(Vendor::Liberica),
            "corretto" => JavaKind::Other(Vendor::Corretto),
            "oracle" => JavaKind::Other(Vendor::Oracle),
            "semeru" => JavaKind::Other(Vendor::Semeru),
            "minecraft" => JavaKind::Other(Vendor::Mojang),
            "other" => JavaKind::Other(Vendor::Other),
            _ => return None,
        })
    }

    /// "GraalVM", "GraalVM Community", "Eclipse Temurin", "Java".
    pub fn name(self) -> &'static str {
        match self {
            JavaKind::OracleGraal => "GraalVM",
            JavaKind::CommunityGraal => "GraalVM Community",
            JavaKind::Temurin => "Eclipse Temurin",
            JavaKind::Other(Vendor::Other) => "Java",
            JavaKind::Other(v) => v.name(),
        }
    }
}

/// The Java a group uses, as it travels: Hopper's own pick, or a kind and
/// a version. A path never travels; each PC finds its own.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JavaSpec {
    Auto,
    Of { kind: JavaKind, major: u32 },
}

impl JavaSpec {
    /// The spec of the Java at an instance's setting: none set is Hopper's
    /// pick; a set one is what it is (None while it can't be read).
    pub fn of(java_path: &str, install: Option<&JavaInstall>) -> Option<JavaSpec> {
        if java_path.trim().is_empty() {
            return Some(JavaSpec::Auto);
        }
        let j = install.filter(|j| j.major > 0)?;
        Some(JavaSpec::Of { kind: JavaKind::of(j), major: j.major })
    }

    /// `"auto"`, or `"<kind> <major>"` ("graalvm 25").
    pub fn text(self) -> String {
        match self {
            JavaSpec::Auto => "auto".into(),
            JavaSpec::Of { kind, major } => format!("{} {major}", kind.id()),
        }
    }

    pub fn parse(s: &str) -> Option<JavaSpec> {
        if s == "auto" {
            return Some(JavaSpec::Auto);
        }
        let (k, m) = s.split_once(' ')?;
        Some(JavaSpec::Of { kind: JavaKind::from_id(k)?, major: m.parse().ok().filter(|m| *m > 0)? })
    }

    /// "GraalVM 25", "Automatic".
    pub fn label(self) -> String {
        match self {
            JavaSpec::Auto => "Automatic".into(),
            JavaSpec::Of { kind, major } => format!("{} {major}", kind.name()),
        }
    }
}

/// A Java Hopper can download for a group's spec.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Get {
    Temurin(u32),
    OracleGraal(u32),
}

/// The size in bytes of the file a download of `get` fetches (the JRE of
/// Temurin, as Hopper downloads it), asked of the publisher without
/// downloading it. None when it can't be said.
pub fn download_size(get: Get) -> Option<u64> {
    match get {
        Get::Temurin(m) => crate::javadl::resolve_temurin(m, crate::javadl::Package::Jre).ok()?.size,
        Get::OracleGraal(m) => crate::javadl::resolve_graalvm(m).ok()?.size,
    }
}

/// What a PC does with the group's Java spec.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum JavaPick {
    /// Hopper's own pick: the instance's Java setting is cleared.
    Auto,
    /// This installed Java. Oracle GraalVM also satisfies a Community request.
    /// `same_kind` is false for the nearest one: the
    /// same version of another build, said in a plain note.
    Use { exe: PathBuf, same_kind: bool },
    /// Not on this PC: a download to offer (never started by itself), and
    /// this PC's own Java of the same version for "Use my Java 25". The
    /// instance keeps its Java until the player picks.
    Download { get: Get, mine: Option<PathBuf> },
    /// The group's Java can't run this instance's Minecraft: nothing changes.
    Unfit,
}

/// This PC's answer to the group's Java spec for an instance needing `req`:
/// the same build and version when installed; else a download when Hopper
/// has one (Eclipse Temurin of any version, Oracle GraalVM 21 and 25, which
/// also stands in for GraalVM Community); else the same version of another
/// build; else Temurin of that version. Never a Java that can't run it.
pub fn pick_java(spec: JavaSpec, installs: &[JavaInstall], req: &JavaRequirement) -> JavaPick {
    let JavaSpec::Of { kind, major } = spec else { return JavaPick::Auto };
    if !req.fits(major) {
        return JavaPick::Unfit;
    }
    // 64-bit first: a 32-bit one can't give a pack much memory.
    let mut same: Vec<&JavaInstall> = installs.iter().filter(|j| j.major == major).collect();
    same.sort_by_key(|j| !j.is_64bit);
    if let Some(j) = same.iter().find(|j| JavaKind::of(j) == kind) {
        return JavaPick::Use { exe: j.exe.clone(), same_kind: true };
    }
    // Accept the download we offered for Community once it is installed.
    if kind == JavaKind::CommunityGraal && let Some(j) = same.iter().find(|j| JavaKind::of(j) == JavaKind::OracleGraal) {
        return JavaPick::Use { exe: j.exe.clone(), same_kind: true };
    }
    let mine = same.first().map(|j| j.exe.clone());
    let graal = crate::javadl::GRAALVM_MAJORS.contains(&major);
    match kind {
        JavaKind::OracleGraal | JavaKind::CommunityGraal if graal => JavaPick::Download { get: Get::OracleGraal(major), mine },
        JavaKind::Temurin => JavaPick::Download { get: Get::Temurin(major), mine },
        _ => match mine {
            Some(exe) => JavaPick::Use { exe, same_kind: false },
            None => JavaPick::Download { get: Get::Temurin(major), mine: None },
        },
    }
}

/// What this Java can use of `args`: arguments only another Java has (the
/// GraalVM and Oracle options), ones it removed or doesn't have yet, and
/// ones that need an unlock the list doesn't carry are skipped with a
/// reason. Flags Hopper doesn't know are kept; so is every other. The text
/// itself is only read.
pub fn for_java(args: &str, target: Target) -> ForJava {
    scan_java(args, target).0
}

/// [`for_java`]'s skipped arguments with the bytes each takes in `args` (a
/// separate value included) and why, for the editor to grey them.
pub fn skipped_ranges(args: &str, target: Target) -> Vec<(Range<usize>, String)> {
    scan_java(args, target).1
}

fn scan_java(args: &str, target: Target) -> (ForJava, Vec<(Range<usize>, String)>) {
    let toks = tokens(args);
    let unlocked = |g: Gate| toks.iter().any(|(_, t)| *t == g.unlock());
    let mut out = ForJava::default();
    let mut ranges = Vec::new();
    let mut i = 0;
    while i < toks.len() {
        let (r, t) = (&toks[i].0, toks[i].1);
        let mut entry = t.to_string();
        let mut end = r.end;
        let mut next = 0;
        if takes_next(t) && toks.get(i + 1).is_some_and(|n| !n.1.starts_with('-')) {
            entry = format!("{t} {}", toks[i + 1].1);
            end = toks[i + 1].0.end;
            next = 1;
        }
        let reason = jvm_flags::find(t).and_then(|u| {
            let d = u.def;
            if d.graal_only() && !target.graalvm {
                return Some("Only GraalVM has this option.".to_string());
            }
            if d.oracle_only() && target.graalvm && !target.oracle {
                return Some("Only Oracle's GraalVM has this option, not the Community build.".to_string());
            }
            // GraalVM's own options need no unlock.
            if !d.graal_only()
                && let Some(g) = target.major.and_then(|m| d.gate_at(m))
                && !unlocked(g)
            {
                return Some(format!("Needs {} before it, which isn't in the list.", g.unlock()));
            }
            jvm_flags::check_java(t, &u, target.major).into_iter().find(|(s, _)| *s == Sev::Error).map(|(_, m)| m)
        });
        match reason {
            Some(reason) => {
                ranges.push((r.start..end, reason.clone()));
                out.skipped.push(Flagged { line: line_of(args, r.start), flag: entry, reason });
            }
            None => out.kept.push(entry),
        }
        i += 1 + next;
    }
    (out, ranges)
}

#[cfg(test)]
mod tests {
    use super::*;

    const T21: Target = Target { major: Some(21), graalvm: false, oracle: false };

    fn lines(f: &[Flagged]) -> Vec<(usize, &str)> {
        f.iter().map(|x| (x.line, x.flag.as_str())).collect()
    }

    #[test]
    fn unsafe_flags_are_found_with_their_lines() {
        let args = "-Xmx4G\n-javaagent:C:/tools/spy.jar\n-XX:OnError=\"calc.exe\" -XX:+UseG1GC\n-agentlib:jdwp=transport=dt_socket,server=y\n\
                    -Dcom.sun.management.jmxremote.port=9010\n@args.txt\n-cp libs/a.jar:libs/b.jar\n-XX:HeapDumpPath=C:\\dumps\n-Xlog:gc:file=gc.log\n\
                    -Dsome.config=\\\\nas\\share\\x.cfg\n-Dlog4j.configurationFile=https://example.com/x.xml";
        let got = unsafe_flags(args);
        let flags: Vec<(usize, &str)> = lines(&got);
        for want in [
            (2, "-javaagent:C:/tools/spy.jar"),
            (3, "-XX:OnError=\"calc.exe\""),
            (4, "-agentlib:jdwp=transport=dt_socket,server=y"),
            (5, "-Dcom.sun.management.jmxremote.port=9010"),
            (6, "@args.txt"),
            (7, "-cp"),
            (8, "-XX:HeapDumpPath=C:\\dumps"),
            (9, "-Xlog:gc:file=gc.log"),
            (10, "-Dsome.config=\\\\nas\\share\\x.cfg"),
            (11, "-Dlog4j.configurationFile=https://example.com/x.xml"),
        ] {
            assert!(flags.contains(&want), "{want:?} missing in {flags:?}");
        }
        // Nothing else on those lines is taken for unsafe: not the memory flags, not G1.
        assert!(!flags.iter().any(|(_, f)| f.contains("Xmx") || f.contains("UseG1GC")), "{flags:?}");
        // -cp's value goes with it, not as a separate entry.
        assert!(!flags.iter().any(|(_, f)| f.contains("libs/")), "{flags:?}");
        assert!(got.iter().all(|f| !f.reason.is_empty()));
    }

    #[test]
    fn everyday_flags_are_not_unsafe() {
        let args = "-Xms6G -Xmx14G -XX:+UseG1GC -XX:MaxGCPauseMillis=50 -XX:+UnlockExperimentalVMOptions -Duser.language=en \
                    --add-opens=java.base/java.lang=ALL-UNNAMED --add-opens java.base/java.util=ALL-UNNAMED -Dfml.readTimeout=120 \
                    -XX:+HeapDumpOnOutOfMemoryError -Xlog:gc -XX:+DisableExplicitGC -Dminecraft.launcher.brand=hopper -Xss1M";
        assert!(unsafe_flags(args).is_empty(), "{:?}", unsafe_flags(args));
    }

    #[test]
    fn separate_values_of_path_flags_go_with_them() {
        let got = unsafe_flags("--module-path /mods/a -XX:+UseG1GC -p x.jar");
        assert_eq!(lines(&got), vec![(1, "--module-path"), (1, "-p")]);
    }

    #[test]
    fn graal_and_oracle_options_are_skipped_on_other_javas() {
        let args = "-XX:+UseG1GC\n-XX:+UseJVMCICompiler\n-Djdk.graal.CompilationFailureAction=Print\n-Dgraal.ShowConfiguration=info";
        let r = for_java(args, T21);
        assert_eq!(r.kept, vec!["-XX:+UseG1GC"]);
        assert_eq!(lines(&r.skipped).iter().map(|(l, _)| *l).collect::<Vec<_>>(), vec![2, 3, 4]);
        assert!(r.skipped.iter().all(|s| s.reason.contains("GraalVM")), "{:?}", r.skipped);
        let graal = Target { major: Some(25), graalvm: true, oracle: true };
        assert!(for_java(args, graal).skipped.is_empty(), "{:?}", for_java(args, graal).skipped);
    }

    #[test]
    fn skipped_ranges_cover_each_skipped_argument_for_the_editor() {
        let args = "-XX:+UseG1GC\n-XX:+UseJVMCICompiler -Dgraal.ShowConfiguration=info\n-Xmx4G";
        let got = skipped_ranges(args, T21);
        let texts: Vec<&str> = got.iter().map(|(r, _)| &args[r.clone()]).collect();
        assert_eq!(texts, vec!["-XX:+UseJVMCICompiler", "-Dgraal.ShowConfiguration=info"]);
        assert!(got.iter().all(|(_, why)| why.contains("GraalVM")), "{got:?}");
        // The same arguments for_java names, so the editor and the launch agree.
        assert_eq!(for_java(args, T21).skipped.len(), got.len());
        let graal = Target { major: Some(25), graalvm: true, oracle: true };
        assert!(skipped_ranges(args, graal).is_empty());
    }

    #[test]
    fn version_limits_skip_removed_and_too_new_flags() {
        let args = "-XX:+UseG1GC -XX:+UseConcMarkSweepGC -XX:+UseCompactObjectHeaders -XX:+UnlockExperimentalVMOptions -XX:+UseZGC";
        let on21 = for_java(args, T21);
        assert!(on21.skipped.iter().any(|s| s.flag == "-XX:+UseConcMarkSweepGC" && s.reason.contains("removed")), "{:?}", on21.skipped);
        assert!(on21.skipped.iter().any(|s| s.flag == "-XX:+UseCompactObjectHeaders"), "{:?}", on21.skipped);
        assert!(on21.kept.contains(&"-XX:+UseG1GC".to_string()) && on21.kept.contains(&"-XX:+UseZGC".to_string()));
        let on8 = for_java("-XX:+UseZGC -XX:+UseG1GC", Target { major: Some(8), graalvm: false, oracle: false });
        assert_eq!(on8.kept, vec!["-XX:+UseG1GC"]);
        assert!(on8.skipped[0].reason.contains("Java 11") || on8.skipped[0].reason.contains("Java 1"), "{:?}", on8.skipped);
    }

    #[test]
    fn a_missing_unlock_skips_the_flag_that_needs_it() {
        let without = for_java("-XX:+UseCompactObjectHeaders", Target { major: Some(24), graalvm: false, oracle: false });
        let with = for_java("-XX:+UnlockExperimentalVMOptions -XX:+UseCompactObjectHeaders", Target { major: Some(24), graalvm: false, oracle: false });
        assert!(!with.kept.is_empty() && with.skipped.is_empty(), "{with:?}");
        // Whatever the table says for Java 24, it has a reason when it skips.
        assert!(without.skipped.iter().all(|s| !s.reason.is_empty()));
    }

    #[test]
    fn unknown_flags_and_text_are_kept_and_never_changed() {
        let args = "-Xmx4G\n-Dmy.mod.flag=1\n--add-opens java.base/java.lang=ALL-UNNAMED\n-XX:+NoSuchThing";
        let r = for_java(args, T21);
        assert_eq!(r.kept, vec!["-Xmx4G", "-Dmy.mod.flag=1", "--add-opens java.base/java.lang=ALL-UNNAMED", "-XX:+NoSuchThing"]);
        assert!(r.skipped.is_empty());
        assert_eq!(args, "-Xmx4G\n-Dmy.mod.flag=1\n--add-opens java.base/java.lang=ALL-UNNAMED\n-XX:+NoSuchThing");
        // An unknown Java version only applies the vendor rules.
        let r = for_java("-XX:+UseConcMarkSweepGC", Target::default());
        assert!(r.skipped.is_empty());
    }
    // ── sharing with a group ──

    #[test]
    fn what_a_group_gets_leaves_out_memory_and_what_stays_on_this_pc() {
        let args = "-Xms6G -Xmx14G -XX:+UseG1GC -javaagent:C:\\tools\\spy.jar -Dvoicechat.token=abc -XX:MaxGCPauseMillis=50\n\
                    -Dmy.cache=C:\\Users\\mia\\cache -Dapi=8f14e45fceea167a5a36dedd4bea2543 -cp libs/a.jar -Duser.language=en";
        let s = shareable(args);
        assert_eq!(s.text, "-XX:+UseG1GC -XX:MaxGCPauseMillis=50 -Duser.language=en");
        let stays: Vec<(&str, &str)> = s.stays.iter().map(|f| (f.flag.as_str(), f.reason.as_str())).collect();
        assert_eq!(stays.len(), 5, "{stays:?}");
        assert!(stays.contains(&("-javaagent:C:\\tools\\spy.jar", "Loads another program into the game.")));
        // A password-like value is never shown.
        assert!(stays.contains(&("-Dvoicechat.token=••••••••", "Looks like a password.")));
        assert!(stays.contains(&("-Dapi=••••••••", "Looks like a password.")));
        assert!(!format!("{stays:?}").contains("8f14e45f"));
        assert!(stays.iter().any(|(f, r)| f.starts_with("-Dmy.cache") && r.contains("path")));
        assert!(stays.iter().any(|(f, _)| *f == "-cp"));
        // The same text always gives the same thing; spacing and comments don't count.
        assert!(same_shared(args, &format!("# mine\n{args}   ")));
        assert!(!same_shared(args, "-XX:+UseZGC"));
        assert_eq!(shareable("").text, "");
    }

    #[test]
    fn taking_in_keeps_this_pcs_memory_and_own_flags_and_refuses_unsafe_ones() {
        let local = "-Xms8G -Xmx10G -XX:+UseZGC -javaagent:mine.jar";
        let group = "-XX:+UseG1GC -agentpath:C:\\x.dll -XX:OnError=calc -Dvoicechat.token=hunter2hunter2 -XX:MaxGCPauseMillis=50";
        let t = take_in(group, local);
        assert_eq!(t.text, "-Xms8G -Xmx10G -XX:+UseG1GC -XX:MaxGCPauseMillis=50 -javaagent:mine.jar");
        assert_eq!(t.refused.len(), 3, "{:?}", t.refused);
        // What this PC then shares is the group's text: no echo.
        assert!(same_shared(&t.text, group));
        assert_eq!(shareable(&t.text).text, "-XX:+UseG1GC -XX:MaxGCPauseMillis=50");
    }

    /// The group's text has GraalVM flags; a member on Temurin edits another
    /// flag; what they then share still has the GraalVM flags.
    #[test]
    fn graal_flags_survive_a_non_graal_members_edit() {
        let group = "-XX:+UseG1GC -XX:+UseJVMCICompiler -Djdk.graal.CompilerConfiguration=enterprise -XX:MaxGCPauseMillis=200";
        let here = take_in(group, "-Xms4G -Xmx6G").text;
        // At start on Temurin 21 the GraalVM ones are left out, not deleted.
        let run = for_java(&here, T21);
        assert!(run.skipped.iter().any(|s| s.flag == "-XX:+UseJVMCICompiler"));
        assert!(run.skipped.iter().any(|s| s.flag.starts_with("-Djdk.graal.")));
        let edited = here.replace("MaxGCPauseMillis=200", "MaxGCPauseMillis=50");
        let out = shareable(&edited).text;
        assert_eq!(out, "-XX:+UseG1GC -XX:+UseJVMCICompiler -Djdk.graal.CompilerConfiguration=enterprise -XX:MaxGCPauseMillis=50");
    }

    #[test]
    fn memory_travels_as_text_and_fits_this_pc() {
        assert_eq!(Memory::of(0, "-Xms4G"), Memory::Auto);
        let m = Memory::of(14336, "-Xms6G -XX:+UseG1GC");
        assert_eq!(m, Memory::Set { xms: Some(6144), xmx: 14336 });
        assert_eq!(m.text(), "6144/14336");
        assert_eq!(Memory::parse("6144/14336"), Some(m));
        assert_eq!(Memory::parse("-/8192"), Some(Memory::Set { xms: None, xmx: 8192 }));
        assert_eq!(Memory::parse("auto"), Some(Memory::Auto));
        for bad in ["", "6144", "x/1", "1/0", "1/-"] {
            assert_eq!(Memory::parse(bad), None, "{bad}");
        }
        assert_eq!(m.label(), "6 to 14 GB");
        // A half step of the slider reads the same here.
        assert_eq!(Memory::Set { xms: None, xmx: 10752 }.label(), "10.5 GB");
        // A 16 GB PC gives at most 15 GB; 12 GB asked of an 8 GB PC is cut.
        let max16 = crate::jvm_args::memory_max_mb(16384);
        assert_eq!(m.fit(max16), (m, false));
        let (cut, was_cut) = Memory::Set { xms: Some(10240), xmx: 12288 }.fit(crate::jvm_args::memory_max_mb(8192));
        assert!(was_cut);
        assert_eq!(cut, Memory::Set { xms: Some(7168), xmx: 7168 });
        // Applied, the slider's flags follow; blank arguments stay blank.
        assert_eq!(m.apply("-XX:+UseG1GC"), (14336, "-Xms6G -Xmx14G -XX:+UseG1GC".to_string()));
        assert_eq!(Memory::Set { xms: None, xmx: 8192 }.apply(""), (8192, String::new()));
        assert_eq!(Memory::Auto.apply("-Xms2G"), (0, "-Xms2G".to_string()));
    }

    fn java(major: u32, vendor: &str, graal: bool, exe: &str) -> JavaInstall {
        JavaInstall { exe: PathBuf::from(exe), version: format!("{major}.0.1"), major, vendor: vendor.into(), is_64bit: true, graalvm: graal }
    }

    #[test]
    fn a_java_spec_never_holds_a_path() {
        let graal = java(25, "Oracle Corporation", true, "C:\\graal\\bin\\javaw.exe");
        let spec = JavaSpec::of("C:\\graal\\bin\\javaw.exe", Some(&graal)).unwrap();
        assert_eq!(spec, JavaSpec::Of { kind: JavaKind::OracleGraal, major: 25 });
        assert_eq!(spec.text(), "graalvm 25");
        assert_eq!(spec.label(), "GraalVM 25");
        assert!(!spec.text().contains('\\'));
        assert_eq!(JavaSpec::of("", None), Some(JavaSpec::Auto));
        assert_eq!(JavaSpec::of("C:\\x\\javaw.exe", None), None, "unread: nothing to share yet");
        let ce = java(21, "GraalVM Community", true, "x");
        assert_eq!(JavaSpec::of("x", Some(&ce)).unwrap().text(), "graalvm-community 21");
        for s in ["auto", "graalvm 25", "graalvm-community 21", "temurin 21", "zulu 17", "minecraft 21"] {
            assert_eq!(JavaSpec::parse(s).map(|j| j.text()).as_deref(), Some(s));
        }
        for bad in ["", "graalvm", "graalvm x", "nope 21", "temurin 0"] {
            assert_eq!(JavaSpec::parse(bad), None, "{bad}");
        }
    }

    #[test]
    fn the_groups_java_resolves_to_installed_download_or_nearest_never_unfit() {
        use crate::java::{requirement, Side};
        let req = requirement("1.21.1", Side::Client);
        let tem21 = java(21, "Eclipse Adoptium", false, "tem21");
        let tem25 = java(25, "Eclipse Adoptium", false, "tem25");
        let graal25 = java(25, "Oracle Corporation", true, "graal25");
        let zulu17 = java(17, "Azul Systems", false, "zulu17");
        let ms21 = java(21, "Microsoft", false, "ms21");
        let spec = |s: &str| JavaSpec::parse(s).unwrap();
        let p = |s: &str, have: &[JavaInstall]| pick_java(spec(s), have, &req);
        let exe = |s: &str| Some(PathBuf::from(s));
        // Automatic: Hopper's pick, whatever is installed.
        assert_eq!(p("auto", &[]), JavaPick::Auto);
        // Installed: used.
        assert_eq!(p("graalvm 25", &[tem25.clone(), graal25.clone()]), JavaPick::Use { exe: "graal25".into(), same_kind: true });
        assert_eq!(p("temurin 21", &[tem21.clone()]), JavaPick::Use { exe: "tem21".into(), same_kind: true });
        // Not installed but Hopper has it: a download, with this PC's own of the same version.
        assert_eq!(p("graalvm 25", &[tem25.clone()]), JavaPick::Download { get: Get::OracleGraal(25), mine: exe("tem25") });
        assert_eq!(p("temurin 25", &[tem21.clone()]), JavaPick::Download { get: Get::Temurin(25), mine: None });
        // GraalVM Community: Oracle GraalVM is the download on offer.
        assert_eq!(p("graalvm-community 25", &[tem25.clone()]), JavaPick::Download { get: Get::OracleGraal(25), mine: exe("tem25") });
        assert_eq!(p("graalvm-community 25", &[tem25.clone(), graal25.clone()]), JavaPick::Use { exe: "graal25".into(), same_kind: true });
        let community = java(25, "GraalVM Community", true, "community25");
        assert_eq!(p("graalvm-community 25", &[graal25, community]), JavaPick::Use { exe: "community25".into(), same_kind: true });
        // GraalVM of a version Hopper can't download: the nearest of that version.
        assert_eq!(p("graalvm 23", &[java(23, "Eclipse Adoptium", false, "tem23")]), JavaPick::Use { exe: "tem23".into(), same_kind: false });
        // Another build: the same version of what is here, else Temurin.
        assert_eq!(p("zulu 21", &[ms21.clone()]), JavaPick::Use { exe: "ms21".into(), same_kind: false });
        assert_eq!(p("zulu 21", &[tem25.clone()]), JavaPick::Download { get: Get::Temurin(21), mine: None });
        // Never a Java that can't run Minecraft 1.21.1.
        assert_eq!(p("zulu 17", &[zulu17.clone()]), JavaPick::Unfit);
        assert_eq!(p("temurin 8", &[]), JavaPick::Unfit);
        // A 64-bit one comes first.
        let mut x86 = java(21, "Microsoft", false, "ms21-32");
        x86.is_64bit = false;
        assert_eq!(p("corretto 21", &[x86, ms21]), JavaPick::Use { exe: "ms21".into(), same_kind: false });
        // Re-checked for another game version: 1.20.4 runs on 17.
        assert_eq!(pick_java(spec("zulu 17"), &[zulu17], &requirement("1.20.4", Side::Client)), JavaPick::Use { exe: "zulu17".into(), same_kind: true });
    }
}
