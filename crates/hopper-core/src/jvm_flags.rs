//! The Java options Hopper knows (about 490: the documented HotSpot `-XX`
//! flags, `-X` options, module options, agents, common `-D` properties and
//! GraalVM's compiler options), read from `jvm_flags.tsv`.
//!
//! The table says what each option is called, what kind of value it takes
//! and in which Java it exists, is deprecated, is ignored or is refused.
//! This module finds an argument's entry, checks its value and Java, and
//! suggests the near match for a typo. Hopper's own sentences are in the
//! table; the editor and Hopper Server's panel show them as they are.

use std::collections::HashMap;
use std::sync::OnceLock;

/// How an option is written.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Form {
    /// `-XX:+Name`, `-XX:-Name` or `-XX:Name=value`.
    Xx,
    /// The value follows the name: `-Xmx4G`.
    Att,
    /// `-Name:value` (the value may be optional): `-Xshare:auto`.
    Col,
    /// A bare `-Name`.
    Flag,
    /// `-Dname=value`.
    Prop,
    /// `--name value` or `--name=value`.
    Long,
}

/// What an option's value looks like.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Ty {
    Bool,
    /// A memory size: `4G`, `512m`, `65536k` or bytes.
    Size,
    Int,
    /// A whole number of 0 or more.
    Uint,
    /// A whole number from 0 to 100.
    Pct,
    Dbl,
    Str,
    /// No value.
    None,
    Enum(Vec<String>),
}

/// Why an option needs an unlock flag before it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Gate {
    /// `-XX:+UnlockExperimentalVMOptions`
    Experimental,
    /// `-XX:+UnlockDiagnosticVMOptions`
    Diagnostic,
}

impl Gate {
    pub fn unlock(self) -> &'static str {
        match self {
            Gate::Experimental => "-XX:+UnlockExperimentalVMOptions",
            Gate::Diagnostic => "-XX:+UnlockDiagnosticVMOptions",
        }
    }
}

/// One option in the table.
#[derive(Clone, Debug)]
pub struct Def {
    pub form: Form,
    /// The name without its dash or sign: `MaxGCPauseMillis`, `Xmx`, `add-opens`.
    pub key: String,
    pub ty: Ty,
    /// A short group name (`g1`, `mem`, `jit`…), for counting and grouping.
    pub cat: String,
    /// The first Java major it works in.
    pub since: u32,
    /// The first Java major that accepts it but ignores it (0: never).
    pub ignored: u32,
    /// The first Java major that refuses it (0: never).
    pub removed: u32,
    /// The first Java major that warns it is deprecated (0: never).
    pub deprecated: u32,
    gates: Vec<(Gate, u32, u32)>,
    min: Option<String>,
    max: Option<String>,
    pub doc: String,
}

impl Def {
    /// The unlock the option needs on this Java, if any.
    pub fn gate_at(&self, major: u32) -> Option<Gate> {
        self.gates.iter().find(|(_, a, b)| major >= *a && (*b == 0 || major <= *b)).map(|(g, _, _)| *g)
    }

    /// Only GraalVM has it (its compiler options and JVMCI flags).
    pub fn graal_only(&self) -> bool {
        self.cat.starts_with("gra")
    }

    /// Only Oracle GraalVM has it, not the Community build.
    pub fn oracle_only(&self) -> bool {
        self.cat == "grae"
    }

    /// The option as the editor inserts it.
    pub fn template(&self) -> String {
        let sample = match &self.ty {
            Ty::Enum(v) => v.first().cloned().unwrap_or_default(),
            _ => String::new(),
        };
        match self.form {
            Form::Xx if self.ty == Ty::Bool => format!("-XX:+{}", self.key),
            Form::Xx => format!("-XX:{}={sample}", self.key),
            Form::Att => format!("-{}", self.key),
            Form::Col => format!("-{}:{sample}", self.key),
            Form::Flag => format!("-{}", self.key),
            Form::Prop => format!("-D{}={sample}", self.key),
            Form::Long if sample.is_empty() => format!("--{}", self.key),
            Form::Long => format!("--{}={sample}", self.key),
        }
    }
}

struct Table {
    defs: Vec<Def>,
    by_key: HashMap<(Form, String), usize>,
    /// (template, sentence) for the editor's suggestions.
    catalog: Vec<(&'static str, &'static str)>,
}

fn parse_ty(s: &str) -> Ty {
    match s {
        "bool" => Ty::Bool,
        "size" => Ty::Size,
        "int" => Ty::Int,
        "uint" => Ty::Uint,
        "pct" => Ty::Pct,
        "dbl" => Ty::Dbl,
        "none" => Ty::None,
        s => match s.strip_prefix("enum:") {
            Some(v) => Ty::Enum(v.split(['|', ',']).map(|x| x.trim_matches('\\').to_string()).filter(|x| !x.is_empty()).collect()),
            None => Ty::Str,
        },
    }
}

fn parse_form(s: &str) -> Option<Form> {
    Some(match s {
        "xx" => Form::Xx,
        "att" => Form::Att,
        "col" => Form::Col,
        "flag" => Form::Flag,
        "prop" => Form::Prop,
        "long" => Form::Long,
        _ => return None,
    })
}

fn parse_gates(s: &str) -> Vec<(Gate, u32, u32)> {
    s.split(',')
        .filter_map(|seg| {
            let gate = match seg.chars().next()? {
                'x' => Gate::Experimental,
                'd' => Gate::Diagnostic,
                _ => return None,
            };
            let (a, b) = seg[1..].split_once('-')?;
            Some((gate, a.parse().ok()?, b.parse().unwrap_or(0)))
        })
        .collect()
}

fn parse_table(text: &str) -> Table {
    let mut defs = Vec::new();
    for line in text.lines() {
        if line.starts_with('#') || line.trim().is_empty() {
            continue;
        }
        let f: Vec<&str> = line.split('\t').collect();
        if f.len() < 11 {
            continue;
        }
        let Some(form) = parse_form(f[0]) else { continue };
        let num = |s: &str| s.parse::<u32>().unwrap_or(0);
        let (min, max) = match f[9].split_once("..") {
            Some((a, b)) => ((!a.is_empty()).then(|| a.to_string()), (!b.is_empty()).then(|| b.to_string())),
            None => (None, None),
        };
        defs.push(Def {
            form,
            key: f[1].to_string(),
            ty: parse_ty(f[2]),
            cat: f[3].to_string(),
            since: num(f[4]),
            ignored: num(f[5]),
            removed: num(f[6]),
            deprecated: num(f[7]),
            gates: parse_gates(f[8]),
            min,
            max,
            doc: f[10..].join("\t"),
        });
    }
    let mut by_key = HashMap::new();
    for (i, d) in defs.iter().enumerate() {
        by_key.entry((d.form, d.key.clone())).or_insert(i);
    }
    // Leaked once: the suggestions list borrows them for the program's life.
    let catalog = defs
        .iter()
        .filter(|d| d.removed == 0 && d.ignored == 0)
        .map(|d| (&*Box::leak(d.template().into_boxed_str()), &*Box::leak(d.doc.clone().into_boxed_str())))
        .collect();
    Table { defs, by_key, catalog }
}

fn table() -> &'static Table {
    static T: OnceLock<Table> = OnceLock::new();
    T.get_or_init(|| parse_table(include_str!("jvm_flags.tsv")))
}

/// Every option in the table.
pub fn all() -> &'static [Def] {
    &table().defs
}

/// (template, sentence) of every current option, for the editor's suggestions.
pub fn catalog() -> &'static [(&'static str, &'static str)] {
    &table().catalog
}

/// An argument matched to its entry, with the parts the entry needs.
#[derive(Clone, Copy, Debug)]
pub struct Use<'a> {
    pub def: &'static Def,
    /// `Some(true)` for `-XX:+Name`, `Some(false)` for `-XX:-Name`.
    pub sign: Option<bool>,
    pub value: Option<&'a str>,
}

fn lookup(form: Form, key: &str) -> Option<&'static Def> {
    let t = table();
    t.by_key.get(&(form, key.to_string())).map(|&i| &t.defs[i])
}

/// A property's name as the table writes it: GraalVM used `graal.` before 24.
fn prop_key(name: &str) -> String {
    match name.strip_prefix("graal.") {
        Some(rest) => format!("jdk.graal.{rest}"),
        None => name.to_string(),
    }
}

/// The entry for an argument, or None when Hopper doesn't know it.
pub fn find(token: &str) -> Option<Use<'_>> {
    if let Some(rest) = token.strip_prefix("-XX:") {
        let (sign, rest) = match rest.as_bytes().first() {
            Some(b'+') => (Some(true), &rest[1..]),
            Some(b'-') => (Some(false), &rest[1..]),
            _ => (None, rest),
        };
        let (name, value) = match rest.split_once('=') {
            Some((n, v)) => (n, Some(v)),
            None => (rest, None),
        };
        return lookup(Form::Xx, name).map(|def| Use { def, sign, value });
    }
    if let Some(rest) = token.strip_prefix("-D") {
        let (name, value) = match rest.split_once('=') {
            Some((n, v)) => (n, Some(v)),
            None => (rest, None),
        };
        return lookup(Form::Prop, &prop_key(name)).map(|def| Use { def, sign: None, value });
    }
    if let Some(rest) = token.strip_prefix("--") {
        let (name, value) = match rest.split_once('=') {
            Some((n, v)) => (n, Some(v)),
            None => (rest, None),
        };
        return lookup(Form::Long, name).map(|def| Use { def, sign: None, value });
    }
    let rest = token.strip_prefix('-')?;
    for key in ["Xmx", "Xms", "Xmn", "Xss"] {
        if let Some(v) = rest.strip_prefix(key) {
            return lookup(Form::Att, key).map(|def| Use { def, sign: None, value: Some(v) });
        }
    }
    let (name, value) = match rest.split_once(':') {
        Some((n, v)) => (n, Some(v)),
        None => (rest, None),
    };
    if let Some(def) = lookup(Form::Col, name) {
        return Some(Use { def, sign: None, value });
    }
    // -ea:package and -ea:package... are the assertion switch with a scope.
    lookup(Form::Flag, name).filter(|d| value.is_none() || d.key == "ea").map(|def| Use { def, sign: None, value })
}

/// What an option does, or None for one Hopper doesn't know.
pub fn explain(token: &str) -> Option<String> {
    let u = find(token)?;
    Some(if u.sign == Some(false) { format!("Turned off here. {}", u.def.doc) } else { u.def.doc.clone() })
}

/// The next argument is this option's value, not an option (`--add-opens
/// java.base/java.lang=ALL-UNNAMED`).
pub fn takes_next(token: &str) -> bool {
    match find(token) {
        Some(u) => u.def.form == Form::Long && u.value.is_none() && u.def.ty != Ty::None,
        None => false,
    }
}

/// Written by the Generator: its switches rewrite these, so a hand-edit may be undone.
pub fn generator_controls(token: &str) -> bool {
    const KEYS: [&str; 17] = [
        "UseG1GC", "UseZGC", "UseShenandoahGC", "ZGenerational", "ShenandoahGCMode", "AlwaysPreTouch", "DisableExplicitGC",
        "UseStringDeduplication", "UseCompactObjectHeaders", "ReservedCodeCacheSize", "UseJVMCICompiler", "EagerJVMCI",
        "jdk.graal.CompilerConfiguration", "user.language", "user.country", "user.region", "jdk.nio.maxCachedBufferSize",
    ];
    find(token).is_some_and(|u| KEYS.contains(&u.def.key.as_str()))
}

/// How bad a finding is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sev {
    /// Works, but probably not as meant.
    Warn,
    /// Java won't start (or the option can't work) like this.
    Error,
}

/// A memory size in bytes: `4G`, `512m`, `65536k` or plain bytes.
pub fn parse_size(s: &str) -> Option<u128> {
    let s = s.trim();
    let (num, mult) = match s.char_indices().last()? {
        (i, c) if c.is_ascii_alphabetic() => (
            &s[..i],
            match c.to_ascii_lowercase() {
                'k' => 1u128 << 10,
                'm' => 1 << 20,
                'g' => 1 << 30,
                't' => 1 << 40,
                _ => return None,
            },
        ),
        _ => (s, 1),
    };
    num.parse::<u128>().ok().and_then(|n| n.checked_mul(mult))
}

fn parse_int(s: &str) -> Option<i128> {
    match s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
        Some(h) => i128::from_str_radix(h, 16).ok(),
        None => s.parse().ok(),
    }
}

/// Whether `v` is in the entry's range; `Some(message)` when it isn't.
fn out_of_range(d: &Def, v: f64, as_size: bool) -> Option<String> {
    let bound = |s: &Option<String>| -> Option<f64> {
        let s = s.as_deref()?;
        if as_size { parse_size(s).map(|n| n as f64) } else { s.parse().ok() }
    };
    let (lo, hi) = (bound(&d.min), bound(&d.max));
    let (lo_s, hi_s) = (d.min.as_deref().unwrap_or(""), d.max.as_deref().unwrap_or(""));
    match (lo, hi) {
        (Some(l), Some(h)) if v < l || v > h => Some(format!("Must be between {lo_s} and {hi_s}.")),
        (Some(l), None) if v < l => Some(format!("Must be at least {lo_s}.")),
        (None, Some(h)) if v > h => Some(format!("Must be at most {hi_s}.")),
        _ => None,
    }
}

/// What's wrong with the value written for an option: the wrong kind of
/// value, out of range, or not one of the choices. A bad `-XX` value stops
/// Java; a bad `-D` property value only does nothing useful.
pub fn check_value(u: &Use<'_>) -> Vec<(Sev, String)> {
    let d = u.def;
    let Some(v) = u.value else { return Vec::new() };
    let sev = if d.form == Form::Prop { Sev::Warn } else { Sev::Error };
    let bad = |msg: String| vec![(sev, msg)];
    // `-XX:` flags written as switches have no value: the form check says so.
    if d.form == Form::Xx && d.ty == Ty::Bool {
        return Vec::new();
    }
    if v.is_empty() && d.ty != Ty::Str {
        return bad("Needs a value after the =.".into());
    }
    match &d.ty {
        Ty::Bool => {
            if v != "true" && v != "false" {
                return bad(format!("\"{v}\" isn't true or false."));
            }
        }
        Ty::Size => match parse_size(v) {
            None => return bad(format!("\"{v}\" isn't a size: write it like 4G, 512m or 65536k.")),
            Some(n) => {
                if let Some(m) = out_of_range(d, n as f64, true) {
                    return bad(m);
                }
            }
        },
        Ty::Int | Ty::Uint | Ty::Pct => match parse_int(v) {
            None => return bad(format!("\"{v}\" isn't a whole number.")),
            Some(n) => {
                if n < 0 && d.ty != Ty::Int {
                    return bad("Can't be negative.".into());
                }
                if d.ty == Ty::Pct && n > 100 {
                    return bad("Is a percentage: 0 to 100.".into());
                }
                if let Some(m) = out_of_range(d, n as f64, false) {
                    return bad(m);
                }
            }
        },
        Ty::Dbl => match v.parse::<f64>() {
            Err(_) => return bad(format!("\"{v}\" isn't a number: write it like 0.5.")),
            Ok(n) => {
                if let Some(m) = out_of_range(d, n, false) {
                    return bad(m);
                }
            }
        },
        Ty::Enum(choices) => {
            // Property values are compared without case; Java's own options are exact.
            let hit = |c: &String| if d.form == Form::Prop { c.eq_ignore_ascii_case(v) } else { c == v };
            if !choices.iter().any(hit) {
                return bad(format!("\"{v}\" isn't one of: {}.", choices.join(", ")));
            }
        }
        Ty::Str | Ty::None => {}
    }
    Vec::new()
}

/// What the Java does with the option: too new, ignored, removed or deprecated.
/// Empty when the Java is unknown or fine with it.
pub fn check_java(token: &str, u: &Use<'_>, major: Option<u32>) -> Vec<(Sev, String)> {
    let (d, Some(m)) = (u.def, major) else { return Vec::new() };
    let mut out = Vec::new();
    if d.removed != 0 && m >= d.removed {
        let sev = if d.form == Form::Prop { Sev::Warn } else { Sev::Error };
        let tail = if sev == Sev::Error { format!("Java {m} won't start with it.") } else { format!("Java {m} ignores it.") };
        out.push((sev, format!("{token} was removed in Java {}: {tail}", d.removed)));
    } else if d.ignored != 0 && m >= d.ignored {
        out.push((Sev::Warn, format!("{token}: Java {m} ignores this option (support was removed in Java {}), so it does nothing.", d.ignored)));
    } else if m < d.since {
        if d.form == Form::Prop {
            out.push((Sev::Warn, format!("{token} needs Java {} or newer; Java {m} ignores it.", d.since)));
        } else {
            out.push((Sev::Error, format!("{token} needs Java {} or newer; this is Java {m}, which won't start with it.", d.since)));
        }
    } else if d.deprecated != 0 && m >= d.deprecated {
        out.push((Sev::Warn, format!("{token} is deprecated since Java {}: it still works but may stop.", d.deprecated)));
    }
    out
}

/// Edit distance, case-insensitive.
fn distance(a: &str, b: &str) -> usize {
    let (a, b): (Vec<char>, Vec<char>) = (a.to_lowercase().chars().collect(), b.to_lowercase().chars().collect());
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for i in 1..=a.len() {
        let mut prev = row[0];
        row[0] = i;
        for j in 1..=b.len() {
            let cur = row[j];
            row[j] = (prev + usize::from(a[i - 1] != b[j - 1])).min(row[j] + 1).min(row[j - 1] + 1);
            prev = cur;
        }
    }
    row[b.len()]
}

/// For an argument Hopper doesn't know: the known option it's most likely a
/// typo of, written the way the user wrote it (`-XX:MaxGCPauseMilis=50` ->
/// `-XX:MaxGCPauseMillis`). None when nothing is close.
pub fn suggest(token: &str) -> Option<String> {
    let (form, prefix, name) = if let Some(rest) = token.strip_prefix("-XX:") {
        let rest = rest.trim_start_matches(['+', '-']);
        (Form::Xx, "-XX:", rest.split('=').next().unwrap_or(rest))
    } else if let Some(rest) = token.strip_prefix("-D") {
        (Form::Prop, "-D", rest.split('=').next().unwrap_or(rest))
    } else if let Some(rest) = token.strip_prefix("--") {
        (Form::Long, "--", rest.split('=').next().unwrap_or(rest))
    } else {
        return None;
    };
    if name.len() < 4 {
        return None;
    }
    // Close enough: one slip per six letters, two at most.
    let limit = (name.len() / 6).clamp(1, 2);
    let (best, d) = table()
        .defs
        .iter()
        .filter(|d| d.form == form && d.removed == 0)
        .map(|d| (d, distance(name, &d.key)))
        .min_by_key(|(_, dist)| *dist)?;
    // The same name in the same case is known, not a typo; a different case is one.
    if name == best.key || d > limit {
        return None;
    }
    let sign = if form == Form::Xx && best.ty == Ty::Bool {
        if token.starts_with("-XX:-") { "-" } else { "+" }
    } else {
        ""
    };
    Some(format!("{prefix}{sign}{}", best.key))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fnd(t: &str) -> &'static Def {
        find(t).unwrap_or_else(|| panic!("{t} unknown")).def
    }

    #[test]
    fn table_loads_with_every_form() {
        let all = all();
        assert!(all.len() > 450, "{}", all.len());
        for form in [Form::Xx, Form::Att, Form::Col, Form::Flag, Form::Prop, Form::Long] {
            assert!(all.iter().any(|d| d.form == form), "{form:?}");
        }
        // Every entry has a sentence in Hopper's own short wording.
        for d in all {
            assert!(d.doc.len() > 15 && d.doc.len() < 260, "{}: {}", d.key, d.doc);
            assert!(!d.doc.contains('\t'));
        }
        // No option listed twice in the same form.
        let mut seen = std::collections::HashSet::new();
        for d in all {
            assert!(seen.insert((d.form, d.key.clone())), "{} twice", d.key);
        }
    }

    #[test]
    fn finds_each_kind_of_argument() {
        assert_eq!(fnd("-XX:+UseG1GC").key, "UseG1GC");
        assert_eq!(find("-XX:-UseG1GC").unwrap().sign, Some(false));
        let u = find("-XX:MaxGCPauseMillis=50").unwrap();
        assert_eq!((u.def.key.as_str(), u.value, u.sign), ("MaxGCPauseMillis", Some("50"), None));
        assert_eq!(find("-Xmx14G").unwrap().value, Some("14G"));
        assert_eq!(find("-Xss512k").unwrap().def.key, "Xss");
        assert_eq!(fnd("-Xshare:auto").key, "Xshare");
        assert_eq!(fnd("-Xlog").key, "Xlog");
        assert_eq!(fnd("-Xlog:gc*:file=gc.log").key, "Xlog");
        assert_eq!(fnd("-Xint").key, "Xint");
        assert_eq!(fnd("-javaagent:foo.jar=opt").key, "javaagent");
        assert_eq!(fnd("-Dfile.encoding=UTF-8").key, "file.encoding");
        assert_eq!(fnd("--add-opens=java.base/java.lang=ALL-UNNAMED").key, "add-opens");
        assert_eq!(fnd("-ea:com.example...").key, "ea");
        // The old graal. prefix finds the jdk.graal. entry.
        assert_eq!(fnd("-Dgraal.TuneInlinerExploration=1").key, "jdk.graal.TuneInlinerExploration");
        assert!(find("-XX:+SomethingNobodyKnows").is_none());
        assert!(find("-Dmy.own.property=1").is_none());
        assert!(find("-Xint:foo").is_none());
        assert!(takes_next("--add-opens") && !takes_next("--add-opens=a/b=c") && !takes_next("--enable-preview"));
    }

    fn check(t: &str) -> Vec<String> {
        check_value(&find(t).unwrap()).into_iter().map(|(_, m)| m).collect()
    }

    #[test]
    fn checks_values() {
        assert!(check("-Xmx14G").is_empty() && check("-Xmx512m").is_empty() && check("-Xmx4194304").is_empty());
        assert!(check("-Xmx4X")[0].contains("isn't a size"));
        assert!(check("-Xmx1k")[0].contains("at least 2m"));
        assert!(check("-XX:MaxGCPauseMillis=50").is_empty());
        assert!(check("-XX:MaxGCPauseMillis=fast")[0].contains("whole number"));
        assert!(check("-XX:MaxGCPauseMillis=-5")[0].contains("negative"));
        assert!(check("-XX:InitiatingHeapOccupancyPercent=150")[0].contains("0 to 100") || check("-XX:InitiatingHeapOccupancyPercent=150")[0].contains("at most"));
        assert!(check("-XX:G1HeapRegionSize=8M").is_empty());
        assert!(check("-XX:G1HeapRegionSize=abc")[0].contains("size"));
        assert!(check("-XX:MaxRAMPercentage=75.5").is_empty());
        assert!(check("-XX:MaxRAMPercentage=lots")[0].contains("number"));
        assert!(check("-XX:ShenandoahGCMode=generational").is_empty());
        assert!(check("-XX:ShenandoahGCMode=fast")[0].contains("satb"));
        assert!(check("-Xshare:maybe")[0].contains("auto"));
        assert!(check("-XX:ReservedCodeCacheSize=")[0].contains("Needs a value"));
        // -D values only warn.
        let u = find("-Djava.net.preferIPv4Stack=yes").unwrap();
        assert_eq!(check_value(&u)[0].0, Sev::Warn);
        assert!(check("-Dhttp.proxyPort=99999")[0].contains("between 1 and 65535"));
        assert!(check("-Dfile.encoding=UTF-8").is_empty());
        // A switch has no value to check here.
        assert!(check("-XX:+UseG1GC").is_empty());
    }

    #[test]
    fn knows_each_java() {
        let msg = |t: &str, m: u32| check_java(t, &find(t).unwrap(), Some(m));
        // CMS: fine on 8, deprecated 9+, ignored in 14, refused from 15.
        assert!(msg("-XX:+UseConcMarkSweepGC", 8).is_empty());
        assert_eq!(msg("-XX:+UseConcMarkSweepGC", 11)[0].0, Sev::Warn);
        assert!(msg("-XX:+UseConcMarkSweepGC", 14)[0].1.contains("ignores"));
        let gone = msg("-XX:+UseConcMarkSweepGC", 21);
        assert_eq!(gone[0].0, Sev::Error);
        assert!(gone[0].1.contains("won't start") && gone[0].1.contains("removed in Java 15"));
        // New options on old Javas.
        let new = msg("-XX:+UseCompactObjectHeaders", 21);
        assert_eq!(new[0].0, Sev::Error);
        assert!(new[0].1.contains("needs Java 24"), "{new:?}");
        assert!(msg("-XX:+UseCompactObjectHeaders", 25).is_empty());
        assert!(msg("-XX:+ZGenerational", 17)[0].1.contains("needs Java 21"));
        assert!(msg("-XX:+ZGenerational", 23)[0].1.contains("deprecated"));
        assert!(msg("-XX:+ZGenerational", 24)[0].1.contains("ignores"));
        // Biased locking: deprecated 15, ignored 18, refused 19.
        assert!(msg("-XX:+UseBiasedLocking", 17)[0].1.contains("deprecated"));
        assert_eq!(msg("-XX:+UseBiasedLocking", 21)[0].0, Sev::Error);
        // A property that older Javas simply don't read.
        let p = msg("-Dstdout.encoding=UTF-8", 17);
        assert_eq!(p[0].0, Sev::Warn);
        // Unknown Java: nothing to say.
        assert!(check_java("-XX:+UseConcMarkSweepGC", &find("-XX:+UseConcMarkSweepGC").unwrap(), None).is_empty());
    }

    #[test]
    fn gates_follow_the_java() {
        let g = |t: &str, m: u32| fnd(t).gate_at(m);
        assert_eq!(g("-XX:G1NewSizePercent=30", 21), Some(Gate::Experimental));
        assert_eq!(g("-XX:+UseCompactObjectHeaders", 24), Some(Gate::Experimental));
        assert_eq!(g("-XX:+UseCompactObjectHeaders", 25), None);
        assert_eq!(g("-XX:+UseZGC", 12), Some(Gate::Experimental));
        assert_eq!(g("-XX:+UseZGC", 17), None);
        assert_eq!(g("-XX:+UseShenandoahGC", 21), None);
        assert_eq!(g("-XX:+AlwaysPreTouchStacks", 22), Some(Gate::Diagnostic));
        assert_eq!(g("-XX:+UseG1GC", 21), None);
    }

    #[test]
    fn suggests_the_near_match() {
        assert_eq!(suggest("-XX:MaxGCPauseMilis=50").as_deref(), Some("-XX:MaxGCPauseMillis"));
        assert_eq!(suggest("-XX:+UseG1GCC").as_deref(), Some("-XX:+UseG1GC"));
        assert_eq!(suggest("-XX:+useg1gc").as_deref(), Some("-XX:+UseG1GC"));
        assert_eq!(suggest("-Duser.langauge=en").as_deref(), Some("-Duser.language"));
        assert_eq!(suggest("--add-open").as_deref(), Some("--add-opens"));
        // Far from everything, or too short to guess: nothing.
        assert_eq!(suggest("-XX:+UseFooBar"), None);
        assert_eq!(suggest("-XX:+X"), None);
        assert_eq!(suggest("-Dmy.mod.flag=1"), None);
        // A known name isn't a typo.
        assert_eq!(suggest("-XX:+UseG1GC"), None);
    }

    #[test]
    fn explains_and_marks_the_generator() {
        assert!(explain("-XX:+HeapDumpOnOutOfMemoryError").unwrap().contains("memory"));
        assert!(explain("-XX:-HeapDumpOnOutOfMemoryError").unwrap().starts_with("Turned off here."));
        assert!(explain("-XX:+Nope").is_none());
        assert!(generator_controls("-XX:+AlwaysPreTouch") && generator_controls("-Duser.language=en"));
        assert!(!generator_controls("-XX:+UseParallelGC") && !generator_controls("-Xmx4G"));
        // Graal compiler options know which edition has them.
        assert!(fnd("-Djdk.graal.Vectorization=true").oracle_only());
        assert!(fnd("-Djdk.graal.Inline=true").graal_only() && !fnd("-Djdk.graal.Inline=true").oracle_only());
    }

    #[test]
    fn catalog_lists_current_options_only() {
        let c = catalog();
        assert!(c.iter().any(|(t, _)| *t == "-XX:+AlwaysPreTouch"));
        assert!(c.iter().any(|(t, _)| *t == "-XX:MaxGCPauseMillis="));
        assert!(c.iter().any(|(t, _)| *t == "--add-opens java.base/java.lang=ALL-UNNAMED") || c.iter().any(|(t, _)| t.starts_with("--add-opens")));
        // Removed options aren't suggested.
        assert!(!c.iter().any(|(t, _)| t.contains("UseConcMarkSweepGC")));
    }

    #[test]
    fn every_template_finds_its_own_entry() {
        for d in all() {
            let t = d.template();
            let u = find(&t).unwrap_or_else(|| panic!("{t} isn't found"));
            assert_eq!((u.def.form, &u.def.key), (d.form, &d.key), "{t}");
        }
        // The ranges and gates in the table parse (a typo there would silently drop them).
        let ranged = all().iter().filter(|d| d.min.is_some() || d.max.is_some()).count();
        let gated = all().iter().filter(|d| !d.gates.is_empty()).count();
        assert!(ranged > 40 && gated > 60, "{ranged} {gated}");
    }
}
