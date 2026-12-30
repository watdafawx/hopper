//! What a setting's comment says about it, for every config format: the
//! description, and the limits mods write there in many spellings
//! (`Range: 0 ~ 10`, `[range: 0 ~ 10, default: 5]`, `Range: 1 - 10`,
//! `Allowed Values: A, B`, `Valid values: [A, B]`, `Default value: 5`,
//! values each on their own line as `FAST` or `FAST: what it does`,
//! `Requires a world restart`).

use super::Restart;

/// A comment, read.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Hints {
    /// The description, limits lines taken out.
    pub text: String,
    pub range: Option<(Option<f64>, Option<f64>)>,
    pub allowed: Vec<String>,
    /// Words that look like values listed one per line, by how they are
    /// written: only a guess until the setting's value is one of them
    /// ([`Hints::choices`]).
    listed: [Vec<String>; 3],
    /// Which of those lists has a word standing alone, nothing said of it.
    bare: [bool; 3],
    pub default: Option<String>,
    pub restart: Restart,
}

/// A number from a hint. Huge ends (`3.4028234663852886E38`, `2.1E308`)
/// mean "no limit" and read as none.
pub(crate) fn num(s: &str) -> Option<f64> {
    let s = s.trim().trim_end_matches(['.', ',', ']', ')']).trim_start_matches(['[', '(']);
    s.trim().parse::<f64>().ok().filter(|n| n.is_finite() && n.abs() < 1e30)
}

fn big(s: &str) -> bool {
    s.trim().parse::<f64>().is_ok_and(|n| !n.is_finite() || n.abs() >= 1e30)
}

/// `0 ~ 10`, `> 0`, `>= 1`, `< 5`, `[1 ~ 64]`, `1 - 10`, `-5 - 10`.
pub(crate) fn range(s: &str) -> Option<(Option<f64>, Option<f64>)> {
    let s = s.trim().trim_start_matches(['[', '(']).trim_end_matches(['.', ']', ')']).trim();
    if let Some(r) = s.strip_prefix('>') {
        return Some((num(r.trim_start_matches('=')), None));
    }
    if let Some(r) = s.strip_prefix('<') {
        return Some((None, num(r.trim_start_matches('='))));
    }
    let (a, b) = match s.split_once('~') {
        Some(p) => p,
        // `1 - 10`: a dash between spaces, so `-5` stays a number.
        // HammerLib writes `[16; 16384]`.
        None => s.split_once(" - ").or_else(|| s.split_once(" to ")).or_else(|| s.split_once(';'))?,
    };
    let (lo, hi) = (num(a), num(b));
    // Something that isn't a number at all isn't a range.
    if lo.is_none() && !big(a) || hi.is_none() && !big(b) {
        return None;
    }
    Some((lo, hi))
}

/// `A, B, C` or `[A, B, C]` or `"A", "B"`.
fn choices(s: &str) -> Vec<String> {
    let s = s.trim().trim_end_matches('.').trim();
    let s = s.strip_prefix('[').and_then(|x| x.strip_suffix(']')).unwrap_or(s);
    s.split(',').map(|v| v.trim().trim_matches('"').trim().to_string()).filter(|v| !v.is_empty()).collect()
}

/// Capitals that open a remark, not a value.
const REMARKS: [&str; 14] =
    ["NOTE", "NOTES", "NOTICE", "WARNING", "IMPORTANT", "CAUTION", "ATTENTION", "TIP", "HINT", "EXAMPLE", "EXAMPLES", "TODO", "RANGE", "OPTIONS"];

/// A line that opens with an UPPER_CASE word standing alone or before `:`,
/// ` - ` or ` = `: the word, which of those (0 for alone and `:`, which
/// lists mix), and the text after it.
fn listed_value(l: &str) -> Option<(&str, usize, &str)> {
    let l = l.trim();
    let l = l.strip_prefix("- ").or_else(|| l.strip_prefix("* ")).unwrap_or(l).trim_start();
    let end = l.find(|c: char| !(c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')).unwrap_or(l.len());
    let (word, rest) = l.split_at(end);
    if word.len() < 2 || !word.starts_with(|c: char| c.is_ascii_uppercase()) {
        return None;
    }
    if rest.is_empty() {
        return Some((word, 0, ""));
    }
    let (style, text) = if let Some(t) = rest.strip_prefix(':') {
        (0, t)
    } else {
        let r = rest.trim_start();
        if r.len() == rest.len() {
            return None;
        }
        r.strip_prefix('-').map(|t| (1, t)).or_else(|| r.strip_prefix('=').map(|t| (2, t)))?
    };
    if !text.is_empty() && !text.starts_with(char::is_whitespace) || REMARKS.contains(&word) {
        return None;
    }
    let text = text.trim();
    // `DEFAULT: FAST` names the default; `DEFAULT: the usual one` is a value.
    if word == "DEFAULT" && !text.is_empty() && !text.contains(' ') {
        return None;
    }
    Some((word, style, text))
}

/// A value stuck to the end of the line before it (`... "a b"NEXT_ONE: ...`,
/// a line break the mod forgot).
fn glued_value(text: &str) -> Option<&str> {
    text.match_indices(": ").find_map(|(at, _)| {
        let head = &text[..at];
        let start = head.rfind(|c: char| !(c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_'))?;
        let (before, word) = head.split_at(start + head[start..].chars().next()?.len_utf8());
        (before.ends_with(['"', '.', ')']) && word.contains('_') && word.starts_with(|c: char| c.is_ascii_uppercase())).then_some(word)
    })
}

/// Every word of the comment that may be a listed value, by style.
fn listed_values<S: AsRef<str>>(lines: &[S]) -> ([Vec<String>; 3], [bool; 3]) {
    let mut out: [Vec<String>; 3] = Default::default();
    let mut bare = [false; 3];
    for l in lines {
        let Some((word, style, text)) = listed_value(l.as_ref().trim_start_matches('\u{200b}')) else { continue };
        bare[style] |= text.is_empty();
        for w in std::iter::once(word).chain(glued_value(text)) {
            if !out[style].iter().any(|x| x == w) {
                out[style].push(w.to_string());
            }
        }
    }
    (out, bare)
}

impl Hints {
    /// The values a text setting can be picked from: the labelled list, else
    /// the values listed one per line. Those count when there are at least
    /// two and the setting's value or default is one of them, so capitals in
    /// a description never turn into choices. A value typed by hand is none
    /// of them: the list then has to be clear by itself (three or more, or
    /// each one described), so the dropdown is still there after a save.
    pub(super) fn choices(&mut self, value: &str) -> Vec<String> {
        if !self.allowed.is_empty() {
            return std::mem::take(&mut self.allowed);
        }
        let named = |l: &Vec<String>| l.len() >= 2 && l.iter().any(|w| w == value || Some(w) == self.default.as_ref());
        let clear = |i: usize| self.listed[i].len() >= 3 || self.listed[i].len() == 2 && !self.bare[i];
        let at = self.listed.iter().position(named).or_else(|| (0..3).find(|&i| clear(i)));
        at.map(|i| std::mem::take(&mut self.listed[i])).unwrap_or_default()
    }
}

/// The text after `label:` when `l` starts with one of `labels` (any case).
fn after<'a>(l: &'a str, labels: &[&str]) -> Option<&'a str> {
    let low = l.to_ascii_lowercase();
    labels.iter().find(|p| low.starts_with(*p)).map(|p| l[p.len()..].trim())
}

fn restart_of(low: &str) -> Restart {
    if !(low.contains("restart") || low.contains("reload") || low.contains("relog")) || !low.contains("require") && !low.contains("need") {
        return Restart::None;
    }
    if low.contains("world") || low.contains("rejoin") || low.contains("relog") || low.contains("reload") {
        Restart::World
    } else {
        Restart::Game
    }
}

/// One `key: value` part of a hint line, if it's a limit.
fn take(h: &mut Hints, part: &str) -> bool {
    let p = part.trim();
    if let Some(r) = after(p, &["range:"]) {
        h.range = range(r).or(h.range);
        return true;
    }
    if let Some(v) = after(p, &["allowed values:", "valid values:", "allowed:", "valid:", "possible values:", "options:", "must be one of:", "must be one of"]) {
        let c = choices(v);
        // One "value" with spaces is a sentence ("Valid values: A list of …").
        if !c.is_empty() && !(c.len() == 1 && c[0].contains(' ')) {
            h.allowed = c;
        }
        return true;
    }
    if let Some(v) = after(p, &["default value:", "default:", "defaults to:", "default is:"]) {
        let v = v.trim();
        // A sentence's full stop, but not a list's bracket.
        let v = if v.ends_with(']') && !v.contains('[') { v.trim_end_matches(']') } else { v };
        let v = v.trim_end_matches('.').trim();
        h.default = Some(v.trim_matches('"').to_string()).filter(|v| !v.is_empty()).or(Some(String::new()));
        return true;
    }
    false
}

/// Reads comment lines (`#`/`//` already trimmed).
pub fn describe<S: AsRef<str>>(lines: &[S]) -> Hints {
    let (listed, bare) = listed_values(lines);
    let mut h = Hints { listed, bare, ..Default::default() };
    // `DEFAULT: the usual one` among other values is one of them, not the
    // setting's default.
    let default_is_value = h.listed[0].len() >= 3 && h.listed[0].iter().any(|w| w == "DEFAULT");
    let mut text: Vec<String> = Vec::new();
    for l in lines {
        // Carbon Config puts a zero-width space after its `#`.
        let l = l.as_ref().trim().trim_start_matches('\u{200b}').trim();
        // Create writes `#.` lines as spacers.
        if l.is_empty() || l.chars().all(|c| c == '.' || c == '-' || c == '=' || c == '#') {
            continue;
        }
        if default_is_value && listed_value(l).is_some_and(|(w, s, _)| w == "DEFAULT" && s == 0) {
            text.push(l.to_string());
            continue;
        }
        let low = l.to_ascii_lowercase();
        let r = restart_of(&low);
        if r != Restart::None {
            h.restart = h.restart.max(r);
            // A line that's only the restart note isn't description.
            if l.len() < 48 {
                continue;
            }
        }
        // Old Forge `.cfg`: `Some text [range: 0 ~ 10, default: 5]`.
        if let Some(open) = low.rfind("[range:").or_else(|| low.rfind("[default:"))
            && l.ends_with(']')
        {
            let inner = &l[open + 1..l.len() - 1];
            // `default` may hold commas itself; read range first.
            let mut rest = inner;
            if let Some(r) = after(rest, &["range:"]) {
                let (rg, tail) = r.split_once(", default:").map_or((r, None), |(a, b)| (a, Some(b)));
                h.range = range(rg).or(h.range);
                rest = tail.unwrap_or("");
                if tail.is_some() {
                    h.default = Some(rest.trim().trim_matches('"').to_string());
                }
            } else {
                take(&mut h, rest);
            }
            let before = l[..open].trim();
            if !before.is_empty() {
                text.push(before.to_string());
            }
            continue;
        }
        // HammerLib: `Some text (Range: [16; 16384])`.
        if let Some(open) = low.rfind("(range:")
            && l.ends_with(')')
        {
            take(&mut h, &l[open + 1..l.len() - 1]);
            let before = l[..open].trim();
            if !before.is_empty() {
                text.push(before.to_string());
            }
            continue;
        }
        // `Default: 1; Range: [-1 ~ 127]` (Forge cfg) and the like.
        let parts: Vec<&str> = l.split("; ").collect();
        if parts.iter().all(|p| {
            let mut probe = Hints::default();
            take(&mut probe, p)
        }) {
            for p in parts {
                take(&mut h, p);
            }
            continue;
        }
        text.push(l.to_string());
    }
    h.text = text.join(" ");
    h
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(s: &str) -> Hints {
        describe(&s.lines().collect::<Vec<_>>())
    }

    #[test]
    fn spellings() {
        let h = d("How far\nRange: 1 ~ 64\nDefault: 8");
        assert_eq!((h.text.as_str(), h.range, h.default.as_deref()), ("How far", Some((Some(1.0), Some(64.0))), Some("8")));
        assert_eq!(d("Range: > 1").range, Some((Some(1.0), None)));
        assert_eq!(d("Range: 0.0 ~ 3.4028234663852886E38").range, Some((Some(0.0), None)));
        assert_eq!(d("Range: 1 - 10").range, Some((Some(1.0), Some(10.0))));
        assert_eq!(d("Range: -5 - 10").range, Some((Some(-5.0), Some(10.0))));
        let h = d("Default: 1; Range: [-1 ~ 127]");
        assert_eq!((h.range, h.default.as_deref(), h.text.as_str()), (Some((Some(-1.0), Some(127.0))), Some("1"), ""));
        let h = d("Turns it on [default: true]");
        assert_eq!((h.text.as_str(), h.default.as_deref()), ("Turns it on", Some("true")));
        let h = d("Max size [range: 1 ~ 32, default: 4]");
        assert_eq!((h.range, h.default.as_deref()), (Some((Some(1.0), Some(32.0))), Some("4")));
        assert_eq!(d("Allowed Values: FAST, SAFE").allowed, ["FAST", "SAFE"]);
        assert_eq!(d("Valid Values: [A, B, C]").allowed, ["A", "B", "C"]);
        assert!(d("Valid Values: A chat formatting string").allowed.is_empty());
        assert_eq!(d("Default value: \"x\"").default.as_deref(), Some("x"));
        assert_eq!(d("Requires a world restart").restart, Restart::World);
        assert_eq!(d("This requires a game restart to apply").restart, Restart::Game);
        assert_eq!(d(".\nA line\n.").text, "A line");
        // A sentence mentioning a range isn't a limit.
        assert_eq!(d("The range of the wand").range, None);
        assert_eq!(d("Range: far").range, None);
        // HammerLib, Carbon Config.
        let h = d("Item size (Range: [16; 16384])");
        assert_eq!((h.text.as_str(), h.range), ("Item size", Some((Some(16.0), Some(16384.0)))));
        assert_eq!(d("Height (Range: [0.0; 16.0))").range, Some((Some(0.0), Some(16.0))));
        assert_eq!(d("Capacity (Range: [1; 9223372036854775807])").range, Some((Some(1.0), Some(9223372036854775807.0))));
        assert_eq!(d("\u{200b} Must be one of [PLANKS, STONE]").allowed, ["PLANKS", "STONE"]);
        assert_eq!(d("Must be one of: A, B").allowed, ["A", "B"]);
        assert_eq!(d("\u{200b} Requires Restart").restart, Restart::Game);
    }

    /// The choices a setting with this comment and value gets.
    fn picks(comment: &str, value: &str) -> Vec<String> {
        d(comment).choices(value)
    }

    #[test]
    fn values_one_per_line() {
        // Each alone, its description under it; one is also named in a sentence.
        let plan = "How should chunks be made?\n\nOLD_ONLY \nOnly what is there.\n\nFEATURES \nMakes everything.\nFor old chunks OLD_ONLY is used.\n\nNote: may be slow.\n\nSERVER\nAsks the server.";
        assert_eq!(picks(plan, "FEATURES"), ["OLD_ONLY", "FEATURES", "SERVER"]);
        // Alone and with a colon in one list.
        assert_eq!(picks("Show it?\nOVERLAY: may be the same as CHAT for some versions\nCHAT\nLOG\nDISABLED", "DISABLED"), ["OVERLAY", "CHAT", "LOG", "DISABLED"]);
        // With a dash or an equals sign, or as a bulleted list.
        assert_eq!(picks("Options:\nAUTO - picks one\nOPEN_GL - the usual", "AUTO"), ["AUTO", "OPEN_GL"]);
        assert_eq!(picks("OFF = nothing\nMODERN = new\nLEGACY = old", "OFF"), ["OFF", "MODERN", "LEGACY"]);
        assert_eq!(picks("- NEVER: no\n- ALWAYS: yes", "NEVER"), ["NEVER", "ALWAYS"]);
        // Capitals of another style aren't part of the list.
        assert_eq!(picks("FULL\nACID - never lost\nSlow\nNORMAL\nFast\nOFF", "NORMAL"), ["FULL", "NORMAL", "OFF"]);
        // A forgotten line break.
        assert_eq!(picks("NAME: Example: \"A\"\nNAME_IP: Example: \"A 1.2\"NAME_IP_PORT: Example: \"A 1.2:3\"", "NAME"), ["NAME", "NAME_IP", "NAME_IP_PORT"]);
        // The default is enough when the value is a custom one.
        assert_eq!(picks("CHAT\nLOG\nDefault: LOG", "mine"), ["CHAT", "LOG"]);
        // A labelled list wins.
        assert_eq!(picks("FAST: quick\nSAFE: slow\nAllowed Values: FAST, SAFE, AUTO", "FAST"), ["FAST", "SAFE", "AUTO"]);
    }

    #[test]
    fn a_typed_value_keeps_a_clear_list() {
        assert_eq!(picks("COMPLETE: see through\nDISABLED: opaque", "Mine"), ["COMPLETE", "DISABLED"]);
        assert_eq!(picks("CHAT\nLOG\nTITLE", "Mine"), ["CHAT", "LOG", "TITLE"]);
    }

    #[test]
    fn default_as_a_value() {
        let mut h = d("Which one?\nDEFAULT: the usual one\nDEBUG: for testing\nDISABLED: none");
        assert_eq!((h.default.as_deref(), h.text.contains("DEFAULT: the usual one")), (None, true));
        assert_eq!(h.choices("DEFAULT"), ["DEFAULT", "DEBUG", "DISABLED"]);
        let mut h = d("FAST: quick\nSAFE: slow\nAUTO: either\nDEFAULT: FAST");
        assert_eq!(h.default.as_deref(), Some("FAST"));
        assert_eq!(h.choices("SAFE"), ["FAST", "SAFE", "AUTO"]);
    }

    #[test]
    fn capitals_in_prose_are_not_choices() {
        let none: [String; 0] = [];
        let prose = "Uses more CPU and RAM for LODs.\nCPU: how much of it\nRAM\nGPU usage goes up too.\nNOTE: needs a fast PC";
        assert_eq!(picks(prose, "MEDIUM"), none);
        assert_eq!(picks(prose, ""), none);
        // Named in a sentence or after a label: not a list.
        assert_eq!(picks("Lowest Quality: HEIGHT_MAP\nHighest Quality: PIXEL_ART", "HEIGHT_MAP"), none);
        assert_eq!(picks("If [AUTO] is selected it uses STABLE or NIGHTLY.", "AUTO"), none);
        // One value isn't a list, and a remark isn't a value.
        assert_eq!(picks("AUTO: picks one\nNOTE: slow\nWARNING: very", "AUTO"), none);
        // Other case, other value.
        assert_eq!(picks("FAST\nSAFE", "fast"), none);
        // Only text settings.
        let s = crate::configedit::parse("#ON: yes\n#OFF: no\na = true\n#ONE\n#TWO\nb = 2\n").unwrap();
        assert!(s[0].entries.iter().all(|e| e.allowed.is_empty()));
    }
}
