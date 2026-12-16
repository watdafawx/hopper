//! What the "Group sync" block in an instance's Settings says about the
//! Java settings a group copy shares (Java arguments, memory, Java version):
//! one row per switch, in plain words, with the buttons a row needs. Built
//! from what this PC has and the group's value, so the words follow the
//! state on every draw.

use crate::instances::LaunchSettings;
use crate::java::JavaInstall;
use crate::jvm_share::{self, Get, JavaKind, JavaPick, JavaSpec, Memory};
use crate::synccore::Key;
use std::path::PathBuf;

/// This PC's side of a group copy.
pub struct Here<'a> {
    pub settings: &'a LaunchSettings,
    pub game_version: &'a str,
    /// The Javas found on this PC (none yet while they are looked for).
    pub javas: &'a [JavaInstall],
    /// This PC's memory in MB (0: unknown).
    pub pc_mb: u32,
}

/// The group's value of a key: its text, and who set it (None: you).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Theirs {
    pub value: String,
    pub by: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tone {
    Plain,
    /// Something the player may want to act on.
    Warn,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Line {
    pub text: String,
    pub tone: Tone,
}

/// A button a row offers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Act {
    /// Download this Java (the download button of Settings' Java field).
    Download(Get),
    /// "Use my Java 25": this PC's own Java of the group's version.
    UseMine { exe: PathBuf, major: u32 },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    pub key: Key,
    pub title: &'static str,
    pub on: bool,
    /// Off: the "Yours" chip.
    pub yours: bool,
    pub lines: Vec<Line>,
    pub acts: Vec<Act>,
}

fn plain(text: impl Into<String>) -> Line {
    Line { text: text.into(), tone: Tone::Plain }
}

fn warn(text: impl Into<String>) -> Line {
    Line { text: text.into(), tone: Tone::Warn }
}

/// "Mia's" or "your".
fn whose(by: &Option<String>) -> String {
    match by {
        Some(n) if !n.is_empty() => format!("{n}'s"),
        Some(_) => "a friend's".into(),
        None => "your".into(),
    }
}

pub fn title(key: &Key) -> &'static str {
    match key {
        Key::JvmArgs => "Java arguments",
        Key::Memory => "Memory",
        _ => "Java version",
    }
}

/// The Java at the instance's setting, as the player knows it.
fn java_now(here: &Here) -> String {
    crate::synccore::bridge::java_label(&here.settings.java_path, here.javas)
}

fn install_at<'a>(here: &Here<'a>) -> Option<&'a JavaInstall> {
    let path = here.settings.java_path.trim();
    here.javas.iter().find(|j| !path.is_empty() && j.exe.to_string_lossy().eq_ignore_ascii_case(path))
}

/// The three rows, in the order of [`Key::JAVA`].
pub fn rows(here: &Here, on: &dyn Fn(&Key) -> bool, theirs: &dyn Fn(&Key) -> Option<Theirs>) -> Vec<Row> {
    Key::JAVA.iter().map(|k| row(here, k, on(k), theirs(k))).collect()
}

fn row(here: &Here, key: &Key, on: bool, theirs: Option<Theirs>) -> Row {
    let mut r = Row { key: key.clone(), title: title(key), on, yours: !on, lines: Vec::new(), acts: Vec::new() };
    match key {
        Key::JvmArgs => args_row(here, &mut r, theirs),
        Key::Memory => memory_row(here, &mut r, theirs),
        _ => java_row(here, &mut r, theirs),
    }
    r
}

fn args_row(here: &Here, r: &mut Row, theirs: Option<Theirs>) {
    let mine = &here.settings.java_args;
    if !r.on {
        r.lines.push(plain(match &theirs {
            None => "Yours stay on this PC. Nobody in the group shares theirs yet.".to_string(),
            Some(t) if jvm_share::same_shared(mine, &t.value) => "Yours stay on this PC. They match the group's.".to_string(),
            Some(_) => "Yours stay on this PC. The group's are different.".to_string(),
        }));
        return;
    }
    match &theirs {
        Some(t) if t.by.is_some() => r.lines.push(plain(format!("The same as the group. Last changed by {}.", name_of(&t.by)))),
        _ => r.lines.push(plain("Shared with the group.")),
    }
    // What the group's text has that this PC refused.
    if let Some(t) = &theirs {
        let refused = jvm_share::take_in(&t.value, mine).refused;
        if !refused.is_empty() {
            let n = refused.len();
            let of = whose(&t.by);
            let head = if n == 1 { format!("1 of {of} arguments wasn't used:") } else { format!("{n} of {of} arguments weren't used:") };
            r.lines.push(warn(head));
            for f in refused {
                r.lines.push(warn(format!("{}: {}", f.flag, f.reason)));
            }
        }
    }
    let stays = jvm_share::shareable(mine).stays;
    if !stays.is_empty() {
        let n = stays.len();
        r.lines.push(plain(if n == 1 { "1 argument stays on this PC: it points at your files or looks like a password.".to_string() } else { format!("{n} arguments stay on this PC: they point at your files or look like passwords.") }));
    }
    // Flags the Java this PC starts with can't use: left out at the start.
    if let Some(j) = install_at(here) {
        let skipped = jvm_share::for_java(mine, crate::jvm_args::Target::of(j)).skipped;
        if !skipped.is_empty() {
            let n = skipped.len();
            let what = if n == 1 { "1 argument doesn't work".to_string() } else { format!("{n} arguments don't work") };
            r.lines.push(plain(format!("{what} on {} and {} left out when the game starts. The group keeps {}.", java_now(here), if n == 1 { "is" } else { "are" }, if n == 1 { "it" } else { "them" })));
        }
    }
}

fn name_of(by: &Option<String>) -> String {
    match by {
        Some(n) if !n.is_empty() => n.clone(),
        Some(_) => "a friend".into(),
        None => "you".into(),
    }
}

fn memory_row(here: &Here, r: &mut Row, theirs: Option<Theirs>) {
    let mine = Memory::of(here.settings.memory_mb, &here.settings.java_args);
    let group = theirs.as_ref().and_then(|t| Memory::parse(&t.value));
    if !r.on {
        r.lines.push(plain(match group {
            None => format!("Yours stays {}. Nobody in the group shares theirs yet.", mine.label()),
            Some(g) if g == mine => format!("Yours stays {}, the same as the group's.", mine.label()),
            Some(g) => format!("Yours stays {}. The group uses {}.", mine.label(), g.label()),
        }));
        return;
    }
    let Some(g) = group else {
        r.lines.push(plain(format!("{}, shared with the group.", mine.label())));
        return;
    };
    let max = crate::jvm_args::memory_max_mb(u64::from(here.pc_mb));
    let (fit, cut) = g.fit(max);
    if cut {
        let pc = crate::memory::gb(here.pc_mb);
        r.lines.push(warn(format!("The group uses {}. This PC has {pc}, so it gets {} at most.", g.label(), fit.label())));
    } else {
        r.lines.push(plain(format!("{}, the same as the group.", g.label())));
    }
}

fn java_row(here: &Here, r: &mut Row, theirs: Option<Theirs>) {
    let now = java_now(here);
    let spec = theirs.as_ref().and_then(|t| JavaSpec::parse(&t.value));
    if !r.on {
        r.lines.push(plain(match spec {
            None => format!("Yours stays {now}. Nobody in the group shares theirs yet."),
            Some(s) if s.label() == now => format!("Yours stays {now}, the same as the group's."),
            Some(s) => format!("Yours stays {now}. The group uses {}.", s.label()),
        }));
        return;
    }
    let Some(spec) = spec else {
        r.lines.push(plain(format!("{now}, shared with the group.")));
        return;
    };
    let req = crate::java::requirement(here.game_version, crate::java::Side::Client);
    let mine_spec = JavaSpec::of(&here.settings.java_path, install_at(here));
    match jvm_share::pick_java(spec, here.javas, &req) {
        JavaPick::Auto => r.lines.push(plain("Automatic, the same as the group: Hopper picks the Java.")),
        JavaPick::Use { exe, same_kind } => {
            let have = crate::synccore::bridge::java_label(&exe.to_string_lossy(), here.javas);
            if !same_kind {
                r.lines.push(plain(format!("The group uses {}. Hopper can't download it, so this PC uses its own {have}.", spec.label())));
            } else if have == spec.label() {
                r.lines.push(plain(format!("{have}, the same as the group. Installed on this PC.")));
            } else {
                r.lines.push(plain(format!("The group uses {}. This PC uses Oracle {have}.", spec.label())));
            }
        }
        JavaPick::Download { get, mine } => {
            let JavaSpec::Of { kind, major } = spec else { return };
            let using_mine = mine.as_ref().is_some_and(|m| m.to_string_lossy().eq_ignore_ascii_case(here.settings.java_path.trim()));
            if kind == JavaKind::CommunityGraal {
                r.lines.push(plain(format!("The group uses {}. Hopper can only download Oracle GraalVM {major}, which is free to use.", spec.label())));
            } else {
                r.lines.push(plain(format!("The group uses {}. It isn't on this PC yet, and nothing downloads until you say so.", spec.label())));
            }
            if using_mine {
                r.lines.push(plain(format!("For now this PC uses its own {now}.")));
            } else if mine_spec != Some(spec) {
                r.lines.push(plain(format!("Until then you keep {now}.")));
            }
            r.acts.push(Act::Download(get));
            if let Some(exe) = mine.filter(|_| !using_mine) {
                r.acts.push(Act::UseMine { exe, major });
            }
        }
        // The unfit one is what this PC has: nothing "stays" to reassure
        // with, so say where to fix it.
        JavaPick::Unfit if mine_spec == Some(spec) => {
            r.lines.push(warn(format!("{} can't run this pack. Minecraft {} needs Java {} or newer: pick one in this instance's Settings.", spec.label(), here.game_version, req.min)));
        }
        JavaPick::Unfit => {
            let who = theirs.as_ref().map(|t| whose(&t.by)).unwrap_or_else(|| "The group's".into());
            let who = capital(&who);
            r.lines.push(warn(format!("{who} {} can't run this pack. Minecraft {} needs Java {} or newer, so your Java stays {now}.", spec.label(), here.game_version, req.min)));
        }
    }
}

fn capital(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
        None => String::new(),
    }
}

/// The line under the rows: how the switches work.
pub const HOW: &str = "What you switch on goes both ways: the group's lands here, and your changes reach the group. Switch off to keep yours.";

/// The group popover's summary of what the copy shares: "Shares the Java
/// arguments and Java version. Memory stays yours." None when nothing is
/// switched on.
pub fn summary(on: &dyn Fn(&Key) -> bool) -> Option<String> {
    let (shared, kept): (Vec<&Key>, Vec<&Key>) = Key::JAVA.iter().partition(|k| on(k));
    if shared.is_empty() {
        return None;
    }
    let names = |keys: &[&Key]| and_list(&keys.iter().map(|k| lower(title(k))).collect::<Vec<_>>());
    let mut s = format!("Shares the {}.", names(&shared));
    if !kept.is_empty() {
        let n = names(&kept);
        s.push_str(&format!(" {} {} yours.", capital(&n), if kept.len() == 1 && kept[0] != &Key::JvmArgs { "stays" } else { "stay" }));
    }
    Some(s)
}

/// The question asked of a member whose switches are off when friends share
/// Java settings: (the question's first line, what saying yes does).
pub fn offer(who: &[String], keys: &[Key], pack: &str) -> (String, String) {
    let names: Vec<String> = who.iter().map(|n| if n.is_empty() { "A friend".to_string() } else { n.clone() }).collect();
    let what = and_list(&keys.iter().map(|k| lower(title(k))).collect::<Vec<_>>());
    let title = format!("{} {} {what} for {pack}", and_list(&names), if names.len() > 1 { "share" } else { "shares" });
    let mut body = "Use theirs on this PC? Yours are replaced, and History can undo it.".to_string();
    if keys.contains(&Key::Java) {
        body.push_str(" Nothing downloads until you say so.");
    }
    (title, body)
}

/// "a, b and c".
fn and_list(items: &[String]) -> String {
    match items {
        [] => String::new(),
        [one] => one.clone(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    }
}

/// "Java arguments" → "Java arguments", "Memory" → "memory".
fn lower(t: &str) -> String {
    if t.starts_with("Java") { t.to_string() } else { t.to_lowercase() }
}

/// The Java keys whose shared value differs between two settings.
pub fn changed(old: &LaunchSettings, new: &LaunchSettings) -> Vec<Key> {
    let mut out = Vec::new();
    if !jvm_share::same_shared(&old.java_args, &new.java_args) {
        out.push(Key::JvmArgs);
    }
    if Memory::of(old.memory_mb, &old.java_args) != Memory::of(new.memory_mb, &new.java_args) {
        out.push(Key::Memory);
    }
    if old.java_path.trim() != new.java_path.trim() {
        out.push(Key::Java);
    }
    out
}

/// The Save bar's line for unsaved Java changes of a group copy: "Saving
/// also changes the Java arguments for everyone in Crew. Memory stays
/// yours." None when no shared setting changed.
pub fn save_line(group: &str, on: &dyn Fn(&Key) -> bool, old: &LaunchSettings, new: &LaunchSettings) -> Option<String> {
    let keys = changed(old, new);
    let (shared, kept): (Vec<&Key>, Vec<&Key>) = keys.iter().partition(|k| on(k));
    if shared.is_empty() {
        return None;
    }
    let g = if group.is_empty() { "the group".to_string() } else { group.to_string() };
    let names = and_list(&shared.iter().map(|k| lower(title(k))).collect::<Vec<_>>());
    let mut s = format!("Saving also changes the {names} for everyone in {g}.");
    if shared.contains(&&Key::JvmArgs) {
        let n = jvm_share::shareable(&new.java_args).stays.len();
        if n == 1 {
            s.push_str(" 1 argument stays on this PC.");
        } else if n > 1 {
            s.push_str(&format!(" {n} arguments stay on this PC."));
        }
    }
    if !kept.is_empty() {
        let n = and_list(&kept.iter().map(|k| lower(title(k))).collect::<Vec<_>>());
        let verb = if kept.len() == 1 && kept[0] != &Key::JvmArgs { "stays" } else { "stay" };
        s.push_str(&format!(" {} {verb} yours.", capital(&n)));
    }
    Some(s)
}

/// What switching a key on asks first, when it replaces this PC's value:
/// (title, body, button). None when nothing of this PC's is lost (the group
/// has none yet, or the same).
pub fn confirm(here: &Here, key: &Key, group: &str, theirs: Option<&Theirs>) -> Option<(String, String, String)> {
    let t = theirs?;
    let g = if group.is_empty() { "the group".to_string() } else { group.to_string() };
    let same = match key {
        Key::JvmArgs => jvm_share::same_shared(&here.settings.java_args, &t.value),
        Key::Memory => Memory::parse(&t.value) == Some(Memory::of(here.settings.memory_mb, &here.settings.java_args)),
        _ => JavaSpec::parse(&t.value) == JavaSpec::of(&here.settings.java_path, install_at(here)),
    };
    if same {
        return None;
    }
    let what = lower(title(key));
    let body = match key {
        Key::JvmArgs => "Yours are replaced by the group's. Your memory isn't touched. You can undo it in History.".to_string(),
        Key::Memory => {
            let label = Memory::parse(&t.value).map(Memory::label).unwrap_or_default();
            format!("Yours is replaced by the group's ({label}), at most what this PC can give. You can undo it in History.")
        }
        _ => {
            let label = JavaSpec::parse(&t.value).map(JavaSpec::label).unwrap_or_default();
            format!("This pack starts with {label}, like the group's, when it's on this PC. A download waits for your yes. You can undo it in History.")
        }
    };
    Some((format!("Use {g}'s {what}?"), body, "Use the group's".to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_question_names_who_what_and_the_pack() {
        let (title, body) = offer(&["Mia".into()], &[Key::JvmArgs, Key::Java], "ATM10");
        assert_eq!(title, "Mia shares Java arguments and Java version for ATM10");
        assert_eq!(body, "Use theirs on this PC? Yours are replaced, and History can undo it. Nothing downloads until you say so.");
        let (title, body) = offer(&["".into(), "Noah".into()], &[Key::Memory], "ATM10");
        assert_eq!(title, "A friend and Noah share memory for ATM10");
        assert!(!body.contains("downloads"));
    }

    fn java(major: u32, vendor: &str, graal: bool, exe: &str) -> JavaInstall {
        JavaInstall { exe: exe.into(), version: format!("{major}.0.1"), major, vendor: vendor.into(), is_64bit: true, graalvm: graal }
    }

    fn here<'a>(s: &'a LaunchSettings, javas: &'a [JavaInstall]) -> Here<'a> {
        Here { settings: s, game_version: "1.21.1", javas, pc_mb: 16384 }
    }

    fn mia(v: &str) -> Option<Theirs> {
        Some(Theirs { value: v.into(), by: Some("Mia".into()) })
    }

    fn texts(r: &Row) -> Vec<&str> {
        r.lines.iter().map(|l| l.text.as_str()).collect()
    }

    #[test]
    fn switched_off_rows_say_yours_and_how_the_group_differs() {
        let s = LaunchSettings { memory_mb: 10240, java_args: "-Xms8G -Xmx10G -XX:+UseG1GC".into(), ..Default::default() };
        let h = here(&s, &[]);
        let r = row(&h, &Key::Memory, false, mia("6144/14336"));
        assert!(r.yours);
        assert_eq!(texts(&r), vec!["Yours stays 8 to 10 GB. The group uses 6 to 14 GB."]);
        let r = row(&h, &Key::JvmArgs, false, None);
        assert_eq!(texts(&r), vec!["Yours stay on this PC. Nobody in the group shares theirs yet."]);
        let r = row(&h, &Key::JvmArgs, false, mia("-XX:+UseG1GC"));
        assert_eq!(texts(&r), vec!["Yours stay on this PC. They match the group's."]);
        let r = row(&h, &Key::Java, false, mia("graalvm 25"));
        assert_eq!(texts(&r), vec!["Yours stays Automatic. The group uses GraalVM 25."]);
    }

    #[test]
    fn a_friends_refused_arguments_are_named_with_their_reasons() {
        let s = LaunchSettings { java_args: "-XX:+UseG1GC".into(), ..Default::default() };
        let h = here(&s, &[]);
        let r = row(&h, &Key::JvmArgs, true, mia("-XX:+UseG1GC -javaagent:C:/Users/mia/agent.jar -Dvoicechat.token=hunter2"));
        let t = texts(&r);
        assert_eq!(t[0], "The same as the group. Last changed by Mia.");
        assert_eq!(t[1], "2 of Mia's arguments weren't used:");
        assert_eq!(r.lines.iter().filter(|l| l.tone == Tone::Warn).count(), 3);
        assert!(!t.concat().contains("hunter2"), "{t:?}");
    }

    #[test]
    fn your_private_arguments_stay_and_graal_flags_wait_for_graal() {
        let s = LaunchSettings { java_args: "-XX:+UseG1GC -Dmy.secret=abc -XX:+UseJVMCICompiler".into(), java_path: "C:/j/tem21/bin/javaw.exe".into(), ..Default::default() };
        let javas = [java(21, "Eclipse Adoptium", false, "C:/j/tem21/bin/javaw.exe")];
        let r = row(&here(&s, &javas), &Key::JvmArgs, true, Some(Theirs { value: "-XX:+UseG1GC -XX:+UseJVMCICompiler".into(), by: None }));
        let t = texts(&r);
        assert_eq!(t[0], "Shared with the group.");
        assert!(t.iter().any(|l| l.starts_with("1 argument stays on this PC")), "{t:?}");
        assert!(t.iter().any(|l| l.starts_with("1 argument doesn't work on Eclipse Temurin 21")), "{t:?}");
    }

    #[test]
    fn memory_switched_on_is_cut_to_this_pc() {
        let s = LaunchSettings { memory_mb: 8192, ..Default::default() };
        let h = Here { pc_mb: 8192, ..here(&s, &[]) };
        let r = row(&h, &Key::Memory, true, mia("-/16384"));
        assert_eq!(r.lines[0].tone, Tone::Warn);
        assert_eq!(texts(&r), vec!["The group uses 16 GB. This PC has 8 GB, so it gets 7 GB at most."]);
        let r = row(&here(&s, &[]), &Key::Memory, true, mia("-/8192"));
        assert_eq!(texts(&r), vec!["8 GB, the same as the group."]);
    }

    #[test]
    fn the_java_row_offers_the_download_and_this_pcs_own_or_refuses_an_unfit_one() {
        let tem25 = java(25, "Eclipse Adoptium", false, "C:/j/tem25/bin/javaw.exe");
        let s = LaunchSettings::default();
        let javas = [tem25.clone()];
        let r = row(&here(&s, &javas), &Key::Java, true, mia("graalvm-community 25"));
        assert_eq!(r.acts, vec![Act::Download(Get::OracleGraal(25)), Act::UseMine { exe: tem25.exe.clone(), major: 25 }]);
        assert_eq!(texts(&r)[0], "The group uses GraalVM Community 25. Hopper can only download Oracle GraalVM 25, which is free to use.");
        // "Use my Java 25" picked: no second offer of it.
        let s2 = LaunchSettings { java_path: "C:/j/tem25/bin/javaw.exe".into(), ..Default::default() };
        let r = row(&here(&s2, &javas), &Key::Java, true, mia("graalvm 25"));
        assert_eq!(r.acts, vec![Act::Download(Get::OracleGraal(25))]);
        assert_eq!(texts(&r)[1], "For now this PC uses its own Eclipse Temurin 25.");
        // Installed: said so, no button.
        let graal = java(25, "Oracle Corporation", true, "C:/j/graal25/bin/javaw.exe");
        let s3 = LaunchSettings { java_path: "C:/j/graal25/bin/javaw.exe".into(), ..Default::default() };
        let all = [graal];
        let r = row(&here(&s3, &all), &Key::Java, true, mia("graalvm 25"));
        assert_eq!(texts(&r), vec!["GraalVM 25, the same as the group. Installed on this PC."]);
        assert!(r.acts.is_empty());
        let r = row(&here(&s3, &all), &Key::Java, true, mia("graalvm-community 25"));
        assert_eq!(texts(&r), vec!["The group uses GraalVM Community 25. This PC uses Oracle GraalVM 25."]);
        assert!(r.acts.is_empty());
        // Too old for Minecraft 1.21.1.
        let r = row(&here(&s, &javas), &Key::Java, true, mia("temurin 8"));
        assert_eq!(r.lines[0].tone, Tone::Warn);
        assert_eq!(texts(&r), vec!["Mia's Eclipse Temurin 8 can't run this pack. Minecraft 1.21.1 needs Java 21 or newer, so your Java stays Automatic."]);
        // The too-old one is this PC's own: where to fix it, not "stays".
        let tem17 = java(17, "Eclipse Adoptium", false, "C:/j/tem17/bin/javaw.exe");
        let s4 = LaunchSettings { java_path: "C:/j/tem17/bin/javaw.exe".into(), ..Default::default() };
        let old_only = [tem17];
        let r = row(&here(&s4, &old_only), &Key::Java, true, mia("temurin 17"));
        assert_eq!(texts(&r), vec!["Eclipse Temurin 17 can't run this pack. Minecraft 1.21.1 needs Java 21 or newer: pick one in this instance's Settings."]);
    }

    #[test]
    fn the_summary_names_what_is_shared_and_what_stays() {
        let on = |set: &'static [Key]| move |k: &Key| set.contains(k);
        assert_eq!(summary(&on(&[])), None);
        assert_eq!(summary(&on(&[Key::JvmArgs, Key::Java])).as_deref(), Some("Shares the Java arguments and Java version. Memory stays yours."));
        assert_eq!(summary(&on(&[Key::JvmArgs, Key::Memory, Key::Java])).as_deref(), Some("Shares the Java arguments, memory and Java version."));
        assert_eq!(summary(&on(&[Key::Memory])).as_deref(), Some("Shares the memory. Java arguments and Java version stay yours."));
    }

    #[test]
    fn the_save_bar_says_what_goes_to_the_group_and_what_stays() {
        let old = LaunchSettings { memory_mb: 8192, java_args: "-Xmx8G -XX:+UseG1GC".into(), ..Default::default() };
        let new = LaunchSettings { memory_mb: 10240, java_args: "-Xmx10G -XX:+UseZGC -Dmy.token=abc".into(), ..Default::default() };
        let args_only = |k: &Key| *k == Key::JvmArgs;
        assert_eq!(
            save_line("Crew", &args_only, &old, &new).as_deref(),
            Some("Saving also changes the Java arguments for everyone in Crew. 1 argument stays on this PC. Memory stays yours.")
        );
        assert_eq!(save_line("Crew", &|_| false, &old, &new), None);
        // Only the memory moved, and it isn't shared: nothing to say.
        let mem = LaunchSettings { memory_mb: 10240, java_args: "-Xmx10G -XX:+UseG1GC".into(), ..Default::default() };
        assert_eq!(save_line("Crew", &args_only, &old, &mem), None);
    }

    #[test]
    fn switching_on_asks_only_when_something_of_yours_is_replaced() {
        let s = LaunchSettings { java_args: "-XX:+UseG1GC".into(), ..Default::default() };
        let h = here(&s, &[]);
        assert_eq!(confirm(&h, &Key::JvmArgs, "Crew", None), None);
        assert_eq!(confirm(&h, &Key::JvmArgs, "Crew", mia("-XX:+UseG1GC").as_ref()), None);
        let (title, body, ok) = confirm(&h, &Key::JvmArgs, "Crew", mia("-XX:+UseZGC").as_ref()).unwrap();
        assert_eq!(title, "Use Crew's Java arguments?");
        assert!(body.contains("undo it in History"));
        assert_eq!(ok, "Use the group's");
    }
}
