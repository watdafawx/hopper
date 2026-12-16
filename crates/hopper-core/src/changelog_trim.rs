//! Cuts a mod file's changelog down to what is new since the installed file.
//!
//! Many mods paste every earlier release under the newest one, so the 5.3.6
//! file's text holds 5.3.6 down to 5.3.1 while 5.3.5 is installed. Only the
//! part above the installed version's heading is news; the rest is kept as
//! `earlier` so the dialogs can show it behind a collapsed row. When the
//! installed version can't be found with some confidence, nothing is cut:
//! hiding text on a guess is worse than showing too much.

/// A changelog split into what is new and what the installed file already had.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Trimmed {
    pub newer: String,
    /// Empty when nothing was cut.
    pub earlier: String,
    /// Version sections (at least 1 when `earlier` isn't empty) in `earlier`.
    pub earlier_count: usize,
}

impl Trimmed {
    fn whole(text: &str) -> Trimmed {
        Trimmed { newer: text.to_string(), earlier: String::new(), earlier_count: 0 }
    }
}

/// Dotted version numbers in `s` ("5.3.6", "1.21.1"), in order.
fn version_tokens(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let flush = |cur: &mut String, out: &mut Vec<String>| {
        let t = cur.trim_matches('.');
        if t.contains('.') && t.split('.').all(|p| !p.is_empty()) {
            out.push(t.to_string());
        }
        cur.clear();
    };
    for c in s.chars() {
        if c.is_ascii_digit() || (c == '.' && !cur.is_empty()) {
            cur.push(c);
        } else {
            flush(&mut cur, &mut out);
        }
    }
    flush(&mut cur, &mut out);
    out
}

/// The version of a file, from its display name or file name: the last
/// dotted number in each ("Mod-NeoForge-1.21.1-5.3.5.jar" is 5.3.5).
pub fn installed_versions<'a>(names: impl IntoIterator<Item = &'a str>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for n in names {
        if let Some(v) = version_tokens(n).pop()
            && !out.contains(&v)
        {
            out.push(v);
        }
    }
    out
}

/// How a heading is marked: the kind (`#` lines, bold lines, bare lines) and
/// how many `#`. Sections are the headings of one level, so a sub-heading
/// that mentions a version ("### Fixes for 1.21.1") stays inside its section.
#[derive(Clone, Copy, PartialEq, Debug)]
struct Level(u8, usize);

struct Head {
    line: usize,
    level: Level,
    versions: Vec<String>,
}

fn heads_of(lines: &[&str]) -> Vec<Head> {
    lines
        .iter()
        .enumerate()
        .filter_map(|(line, l)| heading_versions(l).map(|(level, versions)| Head { line, level, versions }))
        .collect()
}

/// The headings that start a section like `heads[k]` does: its kind, with
/// as many `#` or fewer.
fn same_level(heads: &[Head], k: usize) -> Vec<&Head> {
    let me = heads[k].level;
    heads.iter().filter(|h| h.level.0 == me.0 && h.level.1 <= me.1).collect()
}

/// A heading line's level and version numbers, or `None` when the line
/// isn't a version heading: a `#` line, a line that is all bold, or a short
/// bare line like `5.3.6` or `v5.3.6 Release`.
fn heading_versions(line: &str) -> Option<(Level, Vec<String>)> {
    let t = line.trim();
    if t.is_empty() {
        return None;
    }
    let mut level = Level(0, t.len() - t.trim_start_matches('#').len());
    let text = if t.starts_with('#') {
        t.trim_start_matches('#').trim()
    } else if (t.starts_with("**") && t.ends_with("**") && t.len() > 4) || (t.starts_with("__") && t.ends_with("__") && t.len() > 4) {
        level = Level(1, 0);
        t[2..t.len() - 2].trim()
    } else {
        level = Level(2, 0);
        // Bare: short, no list marker, no sentence.
        if t.starts_with(['-', '*', '+', '•', '>']) || t.split_whitespace().count() > 4 || t.ends_with(['.', ':', ';', ',']) && version_tokens(t).is_empty() {
            return None;
        }
        t
    };
    let v = named_versions(text);
    (!v.is_empty()).then_some((level, v))
}

/// Words that make the version after them the one the notes are counted from
/// ("Changes since 1.2.2"), not the one they belong to.
const COUNTED_FROM: [&str; 12] = ["since", "from", "after", "vs", "vs.", "versus", "relative to", "compared to", "compared with", "相较", "相比", "对比"];

/// The versions a heading is about.
fn named_versions(heading: &str) -> Vec<String> {
    let low = heading.to_lowercase();
    let mut at = 0;
    version_tokens(&low)
        .into_iter()
        .filter(|v| {
            let i = at + low[at..].find(v.as_str()).unwrap_or(0);
            at = i + v.len();
            // "since v1.2.2", "since version 1.2.2", "相较于 1.2.2"
            let before = low[..i].trim_end().trim_end_matches('v').trim_end().trim_end_matches("version").trim_end().trim_end_matches('于');
            !COUNTED_FROM.iter().any(|w| before.strip_suffix(w).is_some_and(|rest| !rest.ends_with(|c: char| c.is_ascii_alphabetic())))
        })
        .collect()
}

fn join(lines: &[&str]) -> String {
    lines.join("\n").trim_matches('\n').trim_end().to_string()
}

/// If every non-blank line of `installed` follows, in order, from some line
/// of `lines` on (nothing else between), returns where that starts.
fn overlap_start(lines: &[&str], installed: &str) -> Option<usize> {
    let want: Vec<&str> = installed.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    let first = *want.first()?;
    // Too little text to be a sign of anything ("Bug fixes").
    if want.iter().map(|l| l.len()).sum::<usize>() < 24 {
        return None;
    }
    'start: for (i, l) in lines.iter().enumerate() {
        if l.trim() != first {
            continue;
        }
        let mut have = lines[i..].iter().map(|l| l.trim()).filter(|l| !l.is_empty());
        for w in &want {
            if have.next() != Some(*w) {
                continue 'start;
            }
        }
        return Some(i);
    }
    None
}

/// `text` is the changelog of a file newer than the installed one;
/// `installed_versions` are version numbers of the installed file (see
/// [`installed_versions`]) and `installed_text` its own changelog, if any.
pub fn trim_to_newer(text: &str, installed_versions: &[String], installed_text: Option<&str>) -> Trimmed {
    let lines: Vec<&str> = text.lines().collect();
    let heads = heads_of(&lines);

    let mut end = lines.len();
    let mut earlier_count = 0;
    // 1. By headings: the installed version's section and everything below.
    if let Some(k) = heads.iter().position(|h| h.versions.iter().any(|t| installed_versions.contains(t))) {
        let secs = same_level(&heads, k);
        if let Some(pos) = secs.iter().position(|h| h.line == heads[k].line)
            && secs.len() >= 2
            && pos > 0
        {
            end = heads[k].line;
            earlier_count = secs.len() - pos;
        }
    }
    // 2. By overlap: the installed file's own text sits inside this one.
    if let Some(it) = installed_text
        && let Some(i) = overlap_start(&lines[..end], it)
        && i < end
        && lines[..i].iter().any(|l| !l.trim().is_empty())
    {
        // Sections in what is cut: the headings of the shallowest level in it.
        let below: Vec<&Head> = heads.iter().filter(|h| h.line >= i).collect();
        let top = below.iter().map(|h| (h.level.0, h.level.1)).min();
        let n = below.iter().filter(|h| Some((h.level.0, h.level.1)) == top).count();
        earlier_count = earlier_count.max(n).max(1);
        end = i;
    }
    if end == lines.len() {
        return Trimmed::whole(text);
    }
    let (newer, earlier) = (join(&lines[..end]), join(&lines[end..]));
    if newer.trim().is_empty() {
        return Trimmed::whole(text);
    }
    Trimmed { newer, earlier, earlier_count }
}

/// A file's own changelog: what sits below its own version's section
/// (older releases a cumulative text repeats) is cut into `earlier`, so the
/// installed file, or a newest one with no older file to compare to, shows
/// just its own notes. Whole when `own_versions` isn't a heading or there are
/// fewer than 2 sections, or the own section is the last.
pub fn trim_to_own(text: &str, own_versions: &[String]) -> Trimmed {
    let lines: Vec<&str> = text.lines().collect();
    let heads = heads_of(&lines);
    let Some(k) = heads.iter().position(|h| h.versions.iter().any(|t| own_versions.contains(t))) else {
        return Trimmed::whole(text);
    };
    let secs = same_level(&heads, k);
    let pos = secs.iter().position(|h| h.line == heads[k].line).unwrap_or(0);
    // Fewer than 2 sections, or its own is the last: nothing below to cut.
    let Some(next) = secs.get(pos + 1).filter(|_| secs.len() >= 2) else {
        return Trimmed::whole(text);
    };
    let end = next.line;
    Trimmed { newer: join(&lines[..end]), earlier: join(&lines[end..]), earlier_count: secs.len() - pos - 1 }
}

/// A card's cut text without the sections a card below it already shows: a
/// file that repeats the releases before it, listed above their own cards,
/// had an "Earlier versions" row holding nothing but copies. `below` is the
/// [`visible_text`] of each of those cards. By the text, not the version
/// numbers: nothing is dropped that isn't there to read.
pub fn drop_shown(cut: Trimmed, below: &[String]) -> Trimmed {
    let lines: Vec<&str> = cut.earlier.lines().collect();
    let heads = heads_of(&lines);
    if heads.is_empty() {
        return cut;
    }
    let mut starts: Vec<usize> = same_level(&heads, 0).iter().map(|h| h.line).collect();
    if starts.first() != Some(&0) {
        starts.insert(0, 0);
    }
    starts.push(lines.len());
    let kept: Vec<String> = starts
        .windows(2)
        .map(|w| join(&lines[w[0]..w[1]]))
        .filter(|section| {
            let seen = visible_text(section);
            !seen.is_empty() && !below.iter().any(|card| card.contains(&seen))
        })
        .collect();
    let earlier_count = kept.len().min(cut.earlier_count);
    Trimmed { earlier: kept.join("\n\n"), earlier_count, ..cut }
}

/// A file's changelog (markdown) for a card opened on its own, as in the
/// "Other versions" list: only its own version's notes, the rest in `earlier`.
pub fn trim_file(md: &str, file: &crate::cf::File) -> Trimmed {
    let own = installed_versions([file.display_name.as_str(), file.file_name.as_str()]);
    trim_to_own(md, &own)
}

/// What to show for a file's card: only its own version's notes (see
/// [`trim_to_own`]), and for a file newer than the installed one also
/// nothing the installed file had (see [`trim_to_newer`]). `installed` is
/// that file's versions and changelog; `None` for the installed file itself.
pub fn trim_card(text: &str, own_versions: &[String], installed: Option<(&[String], Option<&str>)>) -> Trimmed {
    let own = trim_to_own(text, own_versions);
    let Some((inst_versions, inst_text)) = installed else { return own };
    let n = trim_to_newer(&own.newer, inst_versions, inst_text);
    if n.earlier.is_empty() {
        return own;
    }
    let earlier = [n.earlier, own.earlier].iter().filter(|s| !s.is_empty()).cloned().collect::<Vec<_>>().join("

");
    Trimmed { newer: n.newer, earlier, earlier_count: n.earlier_count + own.earlier_count }
}

/// The text a card shows for a version with no notes. As markdown it is the
/// same string on every empty version, so a compare of raw text called them
/// "the same notes".
pub const NO_CHANGELOG: &str = "No changelog for this version.";

/// What a reader would see of a changelog, boiled down for comparing: tags,
/// comments, entities (`&nbsp;`), markdown marks alone on a line (`#`, `---`,
/// `*`) and extra whitespace gone. Empty when nothing would be read, and for
/// the "No changelog" placeholder.
pub fn visible_text(raw: &str) -> String {
    let mut text = String::with_capacity(raw.len());
    let mut rest = raw;
    while let Some(i) = rest.find('<') {
        text.push_str(&rest[..i]);
        rest = &rest[i..];
        if let Some(after) = rest.strip_prefix("<!--") {
            rest = after.find("-->").map_or("", |e| &after[e + 3..]);
            continue;
        }
        // A real tag starts with a letter, `/` or `!`; a lone `<` is text.
        let is_tag = rest[1..].chars().next().is_some_and(|c| c.is_ascii_alphabetic() || c == '/' || c == '!');
        match (is_tag, rest.find('>')) {
            (true, Some(e)) => {
                let name = rest[1..e].trim_start_matches('/').split(|c: char| !c.is_ascii_alphanumeric()).next().unwrap_or("");
                // Block tags end a line, so words don't glue together.
                let block = matches!(
                    name.to_ascii_lowercase().as_str(),
                    "br" | "p" | "div" | "li" | "ul" | "ol" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "tr" | "hr" | "pre" | "blockquote"
                );
                text.push(if block { '\n' } else { ' ' });
                rest = &rest[e + 1..];
            }
            _ => {
                text.push('<');
                rest = &rest[1..];
            }
        }
    }
    text.push_str(rest);
    let text = crate::richtext::decode_entities(&text).replace(['\u{a0}', '\u{200b}', '\u{feff}'], " ");
    let lines: Vec<String> = text
        .lines()
        .map(|l| l.split_whitespace().collect::<Vec<_>>().join(" "))
        .filter(|l| !l.chars().all(|c| matches!(c, '#' | '-' | '*' | '_' | '=' | '>' | '`' | '|' | '~' | '\\' | ' ' | '+' | ':')))
        .collect();
    let out = lines.join("\n");
    if out.trim_matches(|c: char| c == '*' || c == '_' || c.is_whitespace()) == NO_CHANGELOG {
        return String::new();
    }
    out
}

/// Whether a changelog has anything to read.
pub fn has_visible_text(raw: &str) -> bool {
    !visible_text(raw).is_empty()
}

/// Lines of a changelog that are more than markup ("---", "#"): what the
/// reader would count.
pub fn text_lines(raw: &str) -> usize {
    visible_text(raw).lines().count()
}

/// A changelog this short is shown whole in a list of versions; a longer
/// one (most of a big mod's) folds behind a "Show changelog" row unless it
/// is the newest, since every line of every card is built and painted on
/// every frame of a scroll.
pub const SHORT_LINES: usize = 6;
/// The same for the characters: a few very long lines are not short.
pub const SHORT_CHARS: usize = 600;

/// Whether a changelog is short enough to show whole (see [`SHORT_LINES`]).
pub fn is_short(raw: &str) -> bool {
    text_lines(raw) <= SHORT_LINES && raw.len() <= SHORT_CHARS
}

/// The newest version's changelog is shown whole up to this many lines; a
/// longer one shows its first [`PREVIEW_LINES`] and a "Show all" row.
pub const CLIP_OVER: usize = 30;
pub const PREVIEW_LINES: usize = 20;

/// The start of a markdown changelog: about `max` lines, cut where a new
/// top-level line begins (an indented line belongs to the bullet above it,
/// so "(cherry picked from commit ...)" never loses its bullet) and never
/// inside a code fence (one still open at the cut is closed).
pub fn preview(md: &str, max: usize) -> String {
    let mut out: Vec<&str> = Vec::new();
    let (mut count, mut fence) = (0, false);
    for line in md.lines() {
        let t = line.trim_start();
        let blank = t.is_empty();
        if !blank && count >= max && !fence && t.len() == line.len() {
            break;
        }
        if t.starts_with("```") || t.starts_with("~~~") {
            fence = !fence;
        }
        if !blank {
            count += 1;
        }
        out.push(line);
    }
    while out.last().is_some_and(|l| l.trim().is_empty()) {
        out.pop();
    }
    let mut s = out.join("\n");
    if fence {
        s.push_str("\n```");
    }
    s
}

/// The name of the first of `earlier` (name, notes) that reads the same as
/// `notes`. `None` when `notes` has nothing to read: an empty version is
/// never "the same" as another empty one.
pub fn same_notes<'a>(notes: &str, earlier: impl IntoIterator<Item = (&'a str, &'a str)>) -> Option<String> {
    let mine = visible_text(notes);
    if mine.is_empty() {
        return None;
    }
    earlier.into_iter().find(|(_, m)| visible_text(m) == mine).map(|(n, _)| n.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_few_short_lines_are_short_and_a_long_changelog_is_not() {
        assert!(is_short(""));
        assert!(is_short("- Fix a crash\n- Add an option"));
        // Rules and blank lines don't count towards the lines (a heading does).
        assert!(is_short("## Changes\n\n---\n\n- a\n- b\n- c\n- d\n- e"));
        assert_eq!(text_lines("- a\n\n- b\n---\n"), 2);
        let seven: String = (0..7).map(|i| format!("- line {i}\n")).collect();
        assert!(!is_short(&seven));
        // Few lines, but a wall of text.
        assert!(!is_short(&"word ".repeat(150)));
    }

    #[test]
    fn a_preview_cuts_between_top_level_lines_and_keeps_nested_ones() {
        let md = "## Changes\n\n- one\n  - (cherry picked from commit a1)\n- two\n  - (cherry picked from commit b2)\n  - more\n- three\n- four";
        // 4 lines asked for: "## Changes", "- one", its nested line and "- two"
        // are 4; two's nested lines still belong to it.
        assert_eq!(
            preview(md, 4),
            "## Changes\n\n- one\n  - (cherry picked from commit a1)\n- two\n  - (cherry picked from commit b2)\n  - more"
        );
        // Short enough: all of it, without trailing blank lines.
        assert_eq!(preview("- a\n- b\n\n\n", 10), "- a\n- b");
        assert_eq!(preview("", 5), "");
    }

    #[test]
    fn a_preview_never_stops_inside_a_code_fence() {
        let md = "- a\n- b\n```\nline 1\nline 2\n\nline 3\n```\n- c";
        // The cut falls in the fence: it runs to the closing fence.
        assert_eq!(preview(md, 3), "- a\n- b\n```\nline 1\nline 2\n\nline 3\n```");
        // A fence left open (text that ends inside one) is closed.
        assert_eq!(preview("- a\n```\nx\ny", 2), "- a\n```\nx\ny\n```");
    }

    #[test]
    fn empty_looking_changelogs_have_no_text() {
        for raw in [
            "", "<p></p>", "<p>&nbsp;</p>", "<br/>", "\n\n", "<!-- -->", "<p> </p><br>", "#", "---", "* ",
            "*No changelog for this version.*", "<p><i>No changelog for this version.</i></p>",
        ] {
            assert!(!has_visible_text(raw), "{raw:?}");
        }
    }

    #[test]
    fn real_text_is_visible() {
        for raw in ["Fixed a crash", "<p>Fixed</p>", "## Fixes\n- a", "a < b", "<img src=x> text"] {
            assert!(has_visible_text(raw), "{raw:?}");
        }
    }

    #[test]
    fn same_only_with_real_identical_text() {
        let e = |raw| [("v1.6.6", raw)];
        // Both empty, in every shape: never "same".
        for (a, b) in [
            ("<p></p>", "<p></p>"),
            ("<p>&nbsp;</p>", "<p>&nbsp;</p>"),
            ("<br/>", "<br/>"),
            ("\n\n", "\n\n"),
            ("<!-- -->", "<!-- -->"),
            ("*No changelog for this version.*", "*No changelog for this version.*"),
            ("<p></p>", "\n"),
        ] {
            assert_eq!(same_notes(a, e(b)), None, "{a:?} {b:?}");
        }
        // Real and identical, even when written a little differently.
        assert_eq!(same_notes("Fixed a crash", e("Fixed a crash")).as_deref(), Some("v1.6.6"));
        assert_eq!(same_notes("<p>Fixed&nbsp;a  crash</p>", e("Fixed a crash")).as_deref(), Some("v1.6.6"));
        // Real then different real; empty then real; real then empty.
        assert_eq!(same_notes("Fixed a crash", e("Added a block")), None);
        assert_eq!(same_notes("<p></p>", e("Fixed a crash")), None);
        assert_eq!(same_notes("Fixed a crash", e("<p></p>")), None);
    }

    fn v(s: &str) -> Vec<String> {
        vec![s.to_string()]
    }

    const TREES: &str = "\
## Oh-The-Trees-You'll-Grow-NeoForge-1.21.1-5.3.6
- Fixed saplings not growing in the nether

## Oh-The-Trees-You'll-Grow-NeoForge-1.21.1-5.3.5
- Added birch variants

## Oh-The-Trees-You'll-Grow-NeoForge-1.21.1-5.3.4
- Config cleanup

## Oh-The-Trees-You'll-Grow-NeoForge-1.21.1-5.3.3
- Fixed a crash

## Oh-The-Trees-You'll-Grow-NeoForge-1.21.1-5.3.2
- Tweaks

## Oh-The-Trees-You'll-Grow-NeoForge-1.21.1-5.3.1
- First release";

    #[test]
    fn a_heading_counted_from_the_installed_version_is_still_news() {
        let md = "## Applied Enhancements 1.2.3\nMinecraft 1.21.1 · NeoForge\n\n### English · Changes since 1.2.2\n- Fixed stuck plans\n\n### 简体中文 · 相较 1.2.2 的改动\n- 修复了卡住问题";
        let t = trim_card(md, &v("1.2.3"), Some((&v("1.2.2"), None)));
        assert_eq!(t, Trimmed::whole(md));
        assert_eq!(trim_to_newer("## 1.2.3\n- a\n\n## Changes since version 1.2.2\n- b", &v("1.2.2"), None).earlier_count, 0);
        // The same words with a "v", and a range: only the version counted
        // from is skipped.
        assert_eq!(trim_to_newer("## 1.2.3\n- a\n\n## Compared to v1.2.2\n- b", &v("1.2.2"), None).earlier_count, 0);
        let ranges = "## Changes from 1.2.2 to 1.2.3\n- new\n\n## Changes from 1.2.1 to 1.2.2\n- old";
        assert_eq!(trim_to_newer(ranges, &v("1.2.2"), None).newer, "## Changes from 1.2.2 to 1.2.3\n- new");
    }

    #[test]
    fn oh_the_trees() {
        let inst = installed_versions(["Oh-The-Trees-You'll-Grow-NeoForge-1.21.1-5.3.5.jar"]);
        assert_eq!(inst, v("5.3.5"));
        let t = trim_to_newer(TREES, &inst, None);
        assert!(t.newer.contains("5.3.6") && t.newer.contains("nether") && !t.newer.contains("5.3.5"));
        assert!(t.earlier.starts_with("## Oh-The-Trees-You'll-Grow-NeoForge-1.21.1-5.3.5"));
        assert!(t.earlier.contains("First release"));
        assert_eq!(t.earlier_count, 5);
    }

    #[test]
    fn plain_and_bold_headings() {
        let t = trim_to_newer("5.3.6\n- new\n\n5.3.5\n- old\n\n5.3.4\n- older", &v("5.3.5"), None);
        assert_eq!((t.newer.as_str(), t.earlier_count), ("5.3.6\n- new", 2));
        let t = trim_to_newer("**v2.1.0 Release**\n- new\n\n**v2.0.0 (hotfix)**\n- old", &v("2.0.0"), None);
        assert_eq!((t.newer.as_str(), t.earlier_count), ("**v2.1.0 Release**\n- new", 1));
    }

    #[test]
    fn newer_versions_between_kept() {
        let t = trim_to_newer("# 3.0\n- c\n# 2.0\n- b\n# 1.0\n- a", &v("1.0"), None);
        assert_eq!(t.newer, "# 3.0\n- c\n# 2.0\n- b");
        assert_eq!(t.earlier, "# 1.0\n- a");
    }

    #[test]
    fn no_headings_no_overlap_untouched() {
        let txt = "Fixed a crash.\nAdded a thing.";
        assert_eq!(trim_to_newer(txt, &v("5.3.5"), Some("Something else entirely here.")), Trimmed::whole(txt));
    }

    #[test]
    fn installed_missing_untouched() {
        let t = trim_to_newer(TREES, &v("9.9.9"), None);
        assert_eq!(t, Trimmed::whole(TREES));
    }

    #[test]
    fn one_section_untouched() {
        let txt = "## 5.3.6\n- only";
        assert_eq!(trim_to_newer(txt, &v("5.3.6"), None), Trimmed::whole(txt));
    }

    #[test]
    fn installed_on_top_untouched() {
        // Newest heading is the installed one: nothing to cut above it.
        assert_eq!(trim_to_newer("# 1.0\n- a\n# 0.9\n- b", &v("1.0"), None), Trimmed::whole("# 1.0\n- a\n# 0.9\n- b"));
    }

    #[test]
    fn overlap_with_odd_headings() {
        let old = "The big update\n- Added trees everywhere\n- Fixed the lag";
        let new = "Shiny new thing\n- Does stuff\n\nThe big update\n- Added trees everywhere\n- Fixed the lag";
        let t = trim_to_newer(new, &v("1.0"), Some(old));
        assert_eq!(t.newer, "Shiny new thing\n- Does stuff");
        assert_eq!(t.earlier, old);
        assert_eq!(t.earlier_count, 1);
    }

    #[test]
    fn overlap_needs_whole_text_and_news_above() {
        let old = "- Added trees everywhere\n- Fixed the lag";
        // Identical text: nothing new above it, so keep it all.
        assert_eq!(trim_to_newer(old, &v("1.0"), Some(old)), Trimmed::whole(old));
        // Only partly shared: no cut.
        let new = "- a new line here\n- Added trees everywhere\n- something different";
        assert_eq!(trim_to_newer(new, &v("1.0"), Some(old)), Trimmed::whole(new));
    }

    #[test]
    fn sub_headings_stay_in_their_section() {
        let txt = "## 2.0\n### Fixes\n- x\n## 1.0\n### Fixes\n- y";
        let t = trim_to_newer(txt, &v("1.0"), None);
        assert_eq!(t.newer, "## 2.0\n### Fixes\n- x");
        assert_eq!(t.earlier_count, 1);
    }

    #[test]
    fn installed_card_cut_at_own_section() {
        // Installed 5.3.6 is the newest: nothing to compare to, cut below its own section.
        let text = TREES;
        let inst = installed_versions(["Oh-The-Trees-You'll-Grow-NeoForge-1.21.1-5.3.6.jar"]);
        let t = trim_card(text, &inst, None);
        assert!(t.newer.contains("nether") && !t.newer.contains("5.3.5"));
        assert!(t.earlier.contains("5.3.5") && t.earlier.contains("First release"));
        assert_eq!(t.earlier_count, 5);
    }

    #[test]
    fn own_cut_exact_trees() {
        // The file's own version is the top section of a cumulative text.
        let t = trim_card(TREES, &v("5.3.6"), None);
        assert!(t.newer.contains("nether") && !t.newer.contains("5.3.5"));
        assert_eq!(t.earlier_count, 5);
        // Own section last, missing, or only one section: whole.
        assert_eq!(trim_card(TREES, &v("5.3.1"), None), Trimmed::whole(TREES));
        assert_eq!(trim_card(TREES, &v("7.0.0"), None), Trimmed::whole(TREES));
        assert_eq!(trim_card("## 1.0
- a", &v("1.0"), None), Trimmed::whole("## 1.0
- a"));
    }

    #[test]
    fn newer_card_cut_both_ways() {
        // 5.3.7 over installed 5.3.5: own cut and installed cut agree; nothing between is lost.
        let text = format!("## x-5.3.7
- seven

## x-5.3.6
- six

{}", TREES.replace("-NeoForge-1.21.1", ""));
        let t = trim_card(&text, &v("5.3.7"), Some((&v("5.3.5"), None)));
        assert!(t.newer.contains("seven") && !t.newer.contains("six"));
        assert!(t.earlier.contains("six") && t.earlier.contains("First release"));
    }

    #[test]
    fn version_mentions_in_subheadings_are_not_sections() {
        // Sections are the `##` headings; "### 1.21.1" lines inside them are not.
        let mut txt = String::new();
        for v in ["5.3.6", "5.3.5", "5.3.4", "5.3.3"] {
            txt += &format!("## {v}
### Fixes for 1.21.1
- x
### Added in 1.20.1
- y

");
        }
        let t = trim_card(txt.trim_end(), &v("5.3.5"), None);
        assert!(t.newer.contains("## 5.3.6") && t.newer.contains("## 5.3.5") && !t.newer.contains("5.3.4"));
        assert_eq!(t.earlier_count, 2);
        // And against the installed 5.3.5 from a newer file.
        let t = trim_to_newer(txt.trim_end(), &v("5.3.5"), None);
        assert_eq!(t.earlier_count, 3);
        assert!(t.newer.contains("5.3.6") && !t.newer.contains("## 5.3.5"));
    }

    #[test]
    fn sections_with_their_own_card_below_are_dropped() {
        // Bumblezone: every heading ends in the Minecraft version.
        let (a, b, c) = (
            "### (V.7.20.2 Changes) (1.21.1 Minecraft)\n#### Loot:\nFixed the loot.",
            "### (V.7.20.1 Changes) (1.21.1 Minecraft)\n#### Misc:\nFixed a crash.",
            "### (V.7.20.0 Changes) (1.21.1 Minecraft)\n#### Dimension:\nFixed the bees.",
        );
        let own = v("1.21.1");
        let cut = trim_card(&format!("{a}\n{b}\n{c}"), &own, None);
        assert_eq!(cut.earlier_count, 2);
        let t = drop_shown(cut.clone(), &[visible_text(b), visible_text(c)]);
        assert_eq!((t.newer.as_str(), t.earlier.as_str(), t.earlier_count), (a, "", 0));
        // A section no card shows stays behind the row.
        let t = drop_shown(cut.clone(), &[visible_text(b)]);
        assert_eq!((t.earlier.as_str(), t.earlier_count), (c, 1));
        assert_eq!(drop_shown(cut.clone(), &[]).earlier_count, 2);
    }

    #[test]
    fn older_file_case() {
        // "Roll back to 5.3.5" card, installed 5.3.6: its own text is 5.3.5 down to 5.3.1.
        let file = TREES.split_once("

").unwrap().1;
        let t = trim_card(file, &v("5.3.5"), None);
        assert!(t.newer.contains("birch") && !t.newer.contains("5.3.4"));
        assert_eq!(t.earlier_count, 4);
    }

    #[test]
    fn versions_from_names() {
        assert_eq!(installed_versions(["jei-1.21.1-neoforge-19.21.0.247.jar", "JEI 19.21.0.247"]), v("19.21.0.247"));
    }
}
