//! Java arguments that come from someone else (a friend's group, a shared
//! pack): which flags must never be taken over, and which ones this Java
//! can't use. Pure functions on the text; the original text is never changed,
//! callers keep what they get back and show the rest as skipped.

use crate::jvm_args::Target;
use crate::jvm_editor::{takes_next, tokens};
use crate::jvm_flags::{self, Gate, Sev};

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
    let toks = tokens(args);
    let mut out = Vec::new();
    let mut i = 0;
    while i < toks.len() {
        let (r, t) = (&toks[i].0, toks[i].1);
        if let Some(reason) = unsafe_reason(t) {
            out.push(Flagged { line: line_of(args, r.start), flag: t.to_string(), reason: reason.to_string() });
            // The word after a separate-value flag is its value, not a flag.
            if (path_flag(t) || t == "-jar" || takes_next(t)) && toks.get(i + 1).is_some_and(|n| !n.1.starts_with('-')) {
                i += 1;
            }
        }
        i += 1;
    }
    out
}

/// What this Java can use of `args`: arguments only another Java has (the
/// GraalVM and Oracle options), ones it removed or doesn't have yet, and
/// ones that need an unlock the list doesn't carry are skipped with a
/// reason. Flags Hopper doesn't know are kept; so is every other. The text
/// itself is only read.
pub fn for_java(args: &str, target: Target) -> ForJava {
    let toks = tokens(args);
    let unlocked = |g: Gate| toks.iter().any(|(_, t)| *t == g.unlock());
    let mut out = ForJava::default();
    let mut i = 0;
    while i < toks.len() {
        let (r, t) = (&toks[i].0, toks[i].1);
        let mut entry = t.to_string();
        let mut next = 0;
        if takes_next(t) && toks.get(i + 1).is_some_and(|n| !n.1.starts_with('-')) {
            entry = format!("{t} {}", toks[i + 1].1);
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
            Some(reason) => out.skipped.push(Flagged { line: line_of(args, r.start), flag: entry, reason }),
            None => out.kept.push(entry),
        }
        i += 1 + next;
    }
    out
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
}
