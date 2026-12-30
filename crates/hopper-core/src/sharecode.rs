//! Share codes: a short string that sets up the exact pack someone else has.
//!
//! A code names the modpack and its version (CurseForge or Modrinth), then
//! only what differs from it: mods added or moved to another file, pack
//! mods removed or turned off, and the loader when it was changed. Without
//! a pack it names the Minecraft version, the loader and every mod. Nothing
//! is uploaded anywhere; the code itself carries all of it.
//!
//! Layout (then base64url, after the `HOP-` prefix):
//! `version, flags, pack, [name], [loader], mask, groups…, check`. Numbers
//! are LEB128 varints, strings a varint length and UTF-8. `mask` has a bit
//! per group present, and each present group is a count and its items:
//! CurseForge files and projects as sorted deltas (a file id is enough,
//! CurseForge says whose it is), Modrinth versions (the same) and file
//! names as strings. `check` is the first two bytes of the SHA-1 of
//! everything before it. When deflate makes the body smaller, the version
//! byte has its top bit set and the rest is deflated.

use crate::cf;
use crate::instances::{Addon, Instance};
use crate::jobs::Job;
use crate::modrinth::{self, is_mr, num_id};
use anyhow::{Context, bail, ensure};
use base64::Engine as _;
use std::collections::{HashMap, HashSet};
use std::path::Path;

pub const PREFIX: &str = "HOP-";
const VERSION: u8 = 1;
/// A code that also carries mods from GitHub and other links (pinned
/// sources, after the groups). Older Hopper says it's from a newer one.
const VERSION_SOURCES: u8 = 2;
/// The first item of a lock's line in the sources list. A Hopper that knows
/// only pinned sources reads each line as `(pin, enabled)`, fails on this one
/// and goes on without it: no error, and no other mod is lost. Locks are
/// carried this way so a code with them still reads as version 2.
const LOCK_TAG: &str = "lock";

const PACK_NONE: u8 = 0;
const PACK_CF: u8 = 1;
const PACK_MR: u8 = 2;
const HAS_NAME: u8 = 1 << 2;
const HAS_LOADER: u8 = 1 << 3;

const DEFLATED: u8 = 0x80;

/// The pack a code starts from.
#[derive(Clone, Debug, PartialEq)]
pub enum Base {
    /// No pack: an empty instance with this Minecraft and loader.
    Plain { game_version: String, loader: String },
    Curse { project: u64, file: u64 },
    Modrinth { project: String, version: String },
}

/// A pack mod, by CurseForge project or by file name.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum Target {
    Curse(u64),
    Named(String),
}

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum Entry {
    /// This CurseForge file, in place of whatever file of its project is there.
    CurseFile { file: u64, enabled: bool },
    /// This Modrinth version, the same way.
    ModrinthFile { version: String, enabled: bool },
    /// A pack mod that isn't there.
    Remove(Target),
    /// A pack mod that's turned off.
    Off(Target),
    /// A mod from GitHub or another link: its pinned release and sha256.
    Source { pin: crate::sources::carry::Pin, enabled: bool },
    /// A mod's lock on the sender's PC ([`Addon::locked`] and
    /// [`Addon::locked_version`]): `key` is the mod's
    /// [`crate::groupkey::addon_key`]. Only a group keeps locks the same
    /// (see `groupsync`); a plain follow or a new install leaves them out,
    /// a lock stays one player's choice there. Carried in the code's
    /// "sources" list as a line older Hopper skips (see [`LOCK_TAG`]).
    Lock { key: String, version: String, locked: bool },
}

/// What a code describes.
#[derive(Clone, Debug, PartialEq)]
pub struct Share {
    pub base: Base,
    /// The instance's name, when it isn't the pack's.
    pub name: Option<String>,
    /// The loader, when it isn't the pack's.
    pub loader: Option<String>,
    pub entries: Vec<Entry>,
}

impl Share {
    /// "3 mods added or changed, 1 removed, 2 off".
    pub fn summary(&self) -> String {
        let (mut files, mut removed, mut off) = (0, 0, 0);
        for e in &self.entries {
            match e {
                Entry::CurseFile { .. } | Entry::ModrinthFile { .. } | Entry::Source { .. } => files += 1,
                Entry::Remove(_) => removed += 1,
                Entry::Off(_) => off += 1,
                Entry::Lock { .. } => {}
            }
        }
        let mut parts = Vec::new();
        let plain = matches!(self.base, Base::Plain { .. });
        if files > 0 {
            let s = if files == 1 { "" } else { "s" };
            parts.push(if plain {
                format!("{files} mod{s}")
            } else {
                format!("{files} mod{s} added or changed")
            });
        }
        if removed > 0 {
            parts.push(format!("{removed} removed"));
        }
        if off > 0 {
            parts.push(format!("{off} turned off"));
        }
        if parts.is_empty() {
            return if plain { "no mods".into() } else { "the pack as published".into() };
        }
        parts.join(", ")
    }
}

// ── the text ────────────────────────────────────────────────────────

pub fn encode(s: &Share) -> String {
    let mut b = Vec::new();
    let mut flags = match s.base {
        Base::Plain { .. } => PACK_NONE,
        Base::Curse { .. } => PACK_CF,
        Base::Modrinth { .. } => PACK_MR,
    };
    if s.name.is_some() {
        flags |= HAS_NAME;
    }
    if s.loader.is_some() {
        flags |= HAS_LOADER;
    }
    b.push(flags);
    match &s.base {
        Base::Plain { game_version, loader } => {
            put_str(&mut b, game_version);
            put_str(&mut b, loader);
        }
        Base::Curse { project, file } => {
            put_num(&mut b, *project);
            put_num(&mut b, *file);
        }
        Base::Modrinth { project, version } => {
            put_str(&mut b, project);
            put_str(&mut b, version);
        }
    }
    if let Some(n) = &s.name {
        put_str(&mut b, n);
    }
    if let Some(l) = &s.loader {
        put_str(&mut b, l);
    }
    // One bit per group that has anything, then those groups.
    let g = Groups::of(&s.entries);
    let nums = [&g.cf_on, &g.cf_off, &g.remove_cf, &g.off_cf];
    let strs = [&g.mr_on, &g.mr_off, &g.remove_named, &g.off_named];
    let mut mask = 0u8;
    for (i, v) in nums.iter().enumerate() {
        mask |= u8::from(!v.is_empty()) << i;
    }
    for (i, v) in strs.iter().enumerate() {
        mask |= u8::from(!v.is_empty()) << (4 + i);
    }
    b.push(mask);
    for v in nums.iter().filter(|v| !v.is_empty()) {
        put_sorted(&mut b, v);
    }
    for v in strs.iter().filter(|v| !v.is_empty()) {
        put_strs(&mut b, v);
    }
    let version = if g.sources.is_empty() {
        VERSION
    } else {
        put_strs(&mut b, &g.sources);
        VERSION_SOURCES
    };

    let mut out = vec![version];
    let packed = deflate(&b);
    if packed.len() < b.len() {
        out[0] |= DEFLATED;
        out.extend_from_slice(&packed);
    } else {
        out.extend_from_slice(&b);
    }
    let check = sha1_smol::Sha1::from(&out).digest().bytes();
    out.extend_from_slice(&check[..2]);
    format!(
        "{PREFIX}{}",
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(&out)
    )
}

/// Entries by kind, in the order the code stores them.
#[derive(Default)]
struct Groups {
    cf_on: Vec<u64>,
    cf_off: Vec<u64>,
    mr_on: Vec<String>,
    mr_off: Vec<String>,
    remove_cf: Vec<u64>,
    remove_named: Vec<String>,
    off_cf: Vec<u64>,
    off_named: Vec<String>,
    /// Pinned sources as compact JSON (`[pin, enabled]`).
    sources: Vec<String>,
}

impl Groups {
    fn of(entries: &[Entry]) -> Self {
        let mut g = Groups::default();
        for e in entries {
            match e {
                Entry::CurseFile { file, enabled: true } => g.cf_on.push(*file),
                Entry::CurseFile { file, enabled: false } => g.cf_off.push(*file),
                Entry::ModrinthFile { version, enabled: true } => g.mr_on.push(version.clone()),
                Entry::ModrinthFile { version, enabled: false } => g.mr_off.push(version.clone()),
                Entry::Remove(Target::Curse(p)) => g.remove_cf.push(*p),
                Entry::Remove(Target::Named(n)) => g.remove_named.push(n.clone()),
                Entry::Off(Target::Curse(p)) => g.off_cf.push(*p),
                Entry::Off(Target::Named(n)) => g.off_named.push(n.clone()),
                Entry::Source { pin, enabled } => {
                    g.sources.push(serde_json::to_string(&(pin, enabled)).unwrap_or_default())
                }
                Entry::Lock { key, version, locked } => {
                    g.sources.push(serde_json::to_string(&(LOCK_TAG, key, version, locked)).unwrap_or_default())
                }
            }
        }
        g
    }

    fn entries(self) -> Vec<Entry> {
        let mut v = Vec::new();
        v.extend(self.cf_on.into_iter().map(|file| Entry::CurseFile { file, enabled: true }));
        v.extend(self.cf_off.into_iter().map(|file| Entry::CurseFile { file, enabled: false }));
        v.extend(self.mr_on.into_iter().map(|version| Entry::ModrinthFile { version, enabled: true }));
        v.extend(self.mr_off.into_iter().map(|version| Entry::ModrinthFile { version, enabled: false }));
        v.extend(self.remove_cf.into_iter().map(|p| Entry::Remove(Target::Curse(p))));
        v.extend(self.remove_named.into_iter().map(|n| Entry::Remove(Target::Named(n))));
        v.extend(self.off_cf.into_iter().map(|p| Entry::Off(Target::Curse(p))));
        v.extend(self.off_named.into_iter().map(|n| Entry::Off(Target::Named(n))));
        // One line is a pinned source, or a lock. Anything else (a newer
        // Hopper's) is skipped, as an older Hopper skips the locks.
        v.extend(self.sources.iter().filter_map(|s| {
            if let Ok((tag, key, version, locked)) = serde_json::from_str::<(String, String, String, bool)>(s) {
                return (tag == LOCK_TAG).then_some(Entry::Lock { key, version, locked });
            }
            serde_json::from_str::<(crate::sources::carry::Pin, bool)>(s).ok().map(|(pin, enabled)| Entry::Source { pin, enabled })
        }));
        v
    }
}

/// A code with a "follow" part: the relay's one-time invite (eight hex
/// characters) after a `.`, which base64url never contains. Redeeming it
/// pairs the two PCs and follows the pack; the code part works on its own
/// after the invite has run out.
pub fn with_follow(code: &str, invite: &str) -> String {
    format!("{}.{}", code.trim(), invite.trim().to_uppercase())
}

/// Splits a pasted code into the code and its follow part, if it has one.
/// Spaces and line breaks are dropped first.
pub fn follow_part(text: &str) -> (String, Option<String>) {
    let text: String = text.chars().filter(|c| !c.is_whitespace()).collect();
    match text.rsplit_once('.') {
        Some((code, inv)) if inv.len() == 8 && inv.chars().all(|c| c.is_ascii_hexdigit()) => {
            (code.to_string(), Some(inv.to_uppercase()))
        }
        _ => (text, None),
    }
}

/// Reads a code. Spaces and line breaks (from chat apps wrapping it) are
/// ignored, and the `HOP-` prefix is optional. A follow part
/// ([`follow_part`]) is ignored here.
pub fn decode(text: &str) -> anyhow::Result<Share> {
    let (text, _) = follow_part(text);
    let body = text
        .strip_prefix(PREFIX)
        .or_else(|| text.strip_prefix(&PREFIX.to_lowercase()))
        .unwrap_or(&text);
    ensure!(!body.is_empty(), "Paste a share code");
    let raw = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(body.trim_end_matches('='))
        .ok()
        .context("That isn't a share code (it has characters a code never has)")?;
    ensure!(raw.len() > 4, "That share code is cut short");
    let (b, check) = raw.split_at(raw.len() - 2);
    ensure!(
        sha1_smol::Sha1::from(b).digest().bytes()[..2] == *check,
        "That share code is damaged or incomplete; copy it again"
    );
    let version = b[0] & !DEFLATED;
    ensure!(
        version == VERSION || version == VERSION_SOURCES,
        "This share code is from a newer Hopper; update Hopper to use it"
    );
    let body = if b[0] & DEFLATED != 0 {
        inflate(&b[1..]).context("That share code is damaged")?
    } else {
        b[1..].to_vec()
    };
    let mut r = Reader { b: &body, at: 0 };
    let flags = r.byte()?;
    let base = match flags & 3 {
        PACK_NONE => Base::Plain { game_version: r.str()?, loader: r.str()? },
        PACK_CF => Base::Curse { project: r.num()?, file: r.num()? },
        PACK_MR => Base::Modrinth { project: r.str()?, version: r.str()? },
        _ => bail!("That share code is damaged"),
    };
    let name = (flags & HAS_NAME != 0).then(|| r.str()).transpose()?;
    let loader = (flags & HAS_LOADER != 0).then(|| r.str()).transpose()?;
    let mask = r.byte()?;
    let mut nums: [Vec<u64>; 4] = Default::default();
    let mut strs: [Vec<String>; 4] = Default::default();
    for (i, v) in nums.iter_mut().enumerate() {
        if mask & (1 << i) != 0 {
            *v = r.sorted()?;
        }
    }
    for (i, v) in strs.iter_mut().enumerate() {
        if mask & (1 << (4 + i)) != 0 {
            *v = r.strs()?;
        }
    }
    let [cf_on, cf_off, remove_cf, off_cf] = nums;
    let [mr_on, mr_off, remove_named, off_named] = strs;
    let sources = if version == VERSION_SOURCES { r.strs()? } else { Vec::new() };
    let g = Groups { cf_on, cf_off, mr_on, mr_off, remove_cf, remove_named, off_cf, off_named, sources };
    ensure!(r.at == body.len(), "That share code is damaged");
    Ok(Share { base, name, loader, entries: g.entries() })
}

fn deflate(b: &[u8]) -> Vec<u8> {
    use std::io::Write as _;
    let mut z = flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::best());
    let _ = z.write_all(b);
    z.finish().unwrap_or_default()
}

fn inflate(b: &[u8]) -> anyhow::Result<Vec<u8>> {
    use std::io::Read as _;
    let mut out = Vec::new();
    // A real code is far smaller; a damaged one can't balloon.
    flate2::read::DeflateDecoder::new(b)
        .take(4 << 20)
        .read_to_end(&mut out)?;
    Ok(out)
}

fn put_num(b: &mut Vec<u8>, mut n: u64) {
    loop {
        let low = (n & 0x7f) as u8;
        n >>= 7;
        if n == 0 {
            b.push(low);
            return;
        }
        b.push(low | 0x80);
    }
}

fn put_str(b: &mut Vec<u8>, s: &str) {
    put_num(b, s.len() as u64);
    b.extend_from_slice(s.as_bytes());
}

fn put_strs(b: &mut Vec<u8>, v: &[String]) {
    put_num(b, v.len() as u64);
    for s in v {
        put_str(b, s);
    }
}

/// Numbers sorted, each as the step from the one before: neighbouring
/// CurseForge ids are close, so most steps fit in two bytes.
fn put_sorted(b: &mut Vec<u8>, v: &[u64]) {
    let mut v = v.to_vec();
    v.sort_unstable();
    v.dedup();
    put_num(b, v.len() as u64);
    let mut last = 0;
    for n in v {
        put_num(b, n - last);
        last = n;
    }
}

struct Reader<'a> {
    b: &'a [u8],
    at: usize,
}

impl Reader<'_> {
    fn byte(&mut self) -> anyhow::Result<u8> {
        let v = *self.b.get(self.at).context("That share code is cut short")?;
        self.at += 1;
        Ok(v)
    }

    fn num(&mut self) -> anyhow::Result<u64> {
        let mut n = 0u64;
        for shift in (0..64).step_by(7) {
            let v = self.byte()?;
            n |= ((v & 0x7f) as u64) << shift;
            if v & 0x80 == 0 {
                return Ok(n);
            }
        }
        bail!("That share code is damaged")
    }

    fn count(&mut self) -> anyhow::Result<usize> {
        let n = self.num()?;
        ensure!(n <= 20_000, "That share code is damaged");
        Ok(n as usize)
    }

    fn str(&mut self) -> anyhow::Result<String> {
        let len = self.num()? as usize;
        let end = self.at.checked_add(len).filter(|&e| e <= self.b.len());
        let end = end.context("That share code is cut short")?;
        let s = std::str::from_utf8(&self.b[self.at..end]).context("That share code is damaged")?;
        self.at = end;
        Ok(s.to_string())
    }

    fn strs(&mut self) -> anyhow::Result<Vec<String>> {
        (0..self.count()?).map(|_| self.str()).collect()
    }

    fn sorted(&mut self) -> anyhow::Result<Vec<u64>> {
        let mut last = 0u64;
        (0..self.count()?)
            .map(|_| {
                last = last.checked_add(self.num()?).context("That share code is damaged")?;
                Ok(last)
            })
            .collect()
    }
}

// ── making one from an instance ─────────────────────────────────────

/// A code for `inst`, and the names of files it can't carry (jars that
/// aren't on CurseForge or Modrinth).
pub struct Made {
    pub code: String,
    pub share: Share,
    pub left_out: Vec<String>,
    /// The modpack's own loader (None: not a pack instance), which a code
    /// leaves out when the instance has that one.
    pub pack_loader: Option<String>,
}

/// What the pack itself puts in an instance.
struct PackFiles {
    /// CurseForge pack: project → file.
    curse: HashMap<u64, u64>,
    /// Modrinth pack: sha1 → file name.
    sha1: HashMap<String, String>,
    loader: String,
}

pub fn make(inst: &Instance, job: &Job) -> anyhow::Result<Made> {
    let (base, pack) = match inst.pack.as_ref().filter(|p| p.project_id != 0) {
        None => (
            Base::Plain {
                game_version: inst.game_version.clone(),
                loader: inst.loader.clone(),
            },
            None,
        ),
        Some(p) if is_mr(p.project_id) => {
            let (project, version) = modrinth_pack_ids(inst, job)?;
            let index = mr_index_of(&project, &version, job)?;
            let sha1 = index
                .files
                .iter()
                .filter(|f| !f.env.as_ref().and_then(|e| e.get("client")).is_some_and(|c| c == "unsupported"))
                .filter_map(|f| {
                    let h = f.hashes.get("sha1")?.to_ascii_lowercase();
                    Some((h, f.file_name().to_string()))
                })
                .collect();
            let pf = PackFiles { curse: HashMap::new(), sha1, loader: index.loader() };
            (Base::Modrinth { project, version }, Some(pf))
        }
        Some(p) => {
            ensure!(
                p.file_id != 0,
                "{} was imported from a zip, so there's no published pack version to point to",
                inst.name
            );
            let manifest = curse_manifest(inst, p.project_id, p.file_id, job)?;
            let pf = PackFiles {
                curse: manifest.files.iter().map(|f| (f.project_id, f.file_id)).collect(),
                sha1: HashMap::new(),
                loader: manifest.loader(),
            };
            (Base::Curse { project: p.project_id, file: p.file_id }, Some(pf))
        }
    };

    let mut entries = Vec::new();
    let mut left_out = Vec::new();
    // Pack files still there, so the rest count as removed.
    let mut kept_cf: HashSet<u64> = HashSet::new();
    let mut kept_sha1: HashSet<String> = HashSet::new();
    let pack_project = inst.pack.as_ref().map_or(0, |p| p.project_id);
    // The jars in the pack's own files: the pack brings them, whatever
    // project they were matched to, so only turning one off is the player's.
    let ships = crate::groupkey::pack_ships(inst);
    for a in &inst.addons {
        // CurseForge lists the pack's own zip among an instance's files.
        if a.class_id == cf::CLASS_MODPACKS || (pack_project != 0 && a.project_id == pack_project) {
            continue;
        }
        // Kept only on this PC: sent as friends last had it, below.
        if crate::onlyhere::is_kept(inst, a) {
            continue;
        }
        if let Some(pf) = &pack {
            let in_pack = if !is_mr(a.project_id) && a.project_id != 0 && pf.curse.get(&a.project_id) == Some(&a.file_id) {
                kept_cf.insert(a.project_id);
                Some(Target::Curse(a.project_id))
            } else if let Some(h) = addon_sha1(inst, a).filter(|h| pf.sha1.contains_key(h)) {
                kept_sha1.insert(h);
                Some(Target::Named(a.file_name.clone()))
            } else if a.from_pack && crate::groupkey::ships_jar(&ships, a) {
                Some(Target::Named(a.file_name.clone()))
            } else {
                None
            };
            if let Some(t) = in_pack {
                if !a.enabled {
                    entries.push(Entry::Off(t));
                }
                continue;
            }
        }
        // From GitHub or a link: pinned to the exact release and file.
        if let Some(s) = &a.source {
            let mut source = s.clone();
            source.prev_project = 0;
            source.prev_mr_project.clear();
            entries.push(Entry::Source {
                pin: crate::sources::carry::Pin { file: a.file_name.clone(), source },
                enabled: a.enabled,
            });
            continue;
        }
        match file_entry(a) {
            Some(e) => entries.push(e),
            None => left_out.push(if a.name.is_empty() { a.file_name.clone() } else { a.name.clone() }),
        }
    }
    // Jars dropped into mods/ by hand that Hopper doesn't track yet: no
    // code can carry them either, but naming them tells friends what to ask
    // for. A Modrinth pack's own file (listed by name) isn't one.
    let pack_names: HashSet<String> = pack.iter().flat_map(|pf| pf.sha1.values().map(|n| n.to_lowercase())).collect();
    for jar in crate::install::loose_jars(inst) {
        let name = jar.strip_suffix(".disabled").unwrap_or(&jar).to_string();
        if !pack_names.contains(&name.to_lowercase()) && !crate::packjar::ships(&ships, &name) && !left_out.iter().any(|n: &String| n.eq_ignore_ascii_case(&name)) {
            left_out.push(name);
        }
    }
    let mut loader = None;
    if let Some(pf) = &pack {
        // A pack mod moved to another file is in the list already, and
        // replaces the pack's; only the ones with nothing there go.
        let present: HashSet<u64> = inst.addons.iter().map(|a| a.project_id).collect();
        let mut removed: Vec<u64> = pf
            .curse
            .keys()
            .filter(|p| !kept_cf.contains(p) && !present.contains(p) && !inst.only_here.contains_key(&format!("p:{p}")))
            .copied()
            .collect();
        removed.sort_unstable();
        entries.extend(removed.into_iter().map(|p| Entry::Remove(Target::Curse(p))));
        let present_names: HashSet<String> =
            inst.addons.iter().map(|a| a.file_name.to_lowercase()).collect();
        let mut gone: Vec<&String> = pf
            .sha1
            .iter()
            .filter(|(h, name)| {
                !kept_sha1.contains(*h)
                    && !present_names.contains(&name.to_lowercase())
                    && !inst.only_here.contains_key(&format!("n:{}", name.to_lowercase()))
            })
            .map(|(_, name)| name)
            .collect();
        gone.sort();
        entries.extend(gone.into_iter().map(|n| Entry::Remove(Target::Named(n.clone()))));
        if !inst.loader.is_empty() && inst.loader != pf.loader {
            loader = Some(inst.loader.clone());
        }
    }
    entries.extend(crate::onlyhere::theirs(inst));
    entries.extend(lock_entries(inst, pack_project));
    let pack_name = inst.pack.as_ref().map(|p| p.name.as_str()).unwrap_or("");
    let name = (inst.name != pack_name && !inst.name.is_empty()).then(|| inst.name.clone());
    let share = Share { base, name, loader, entries };
    let pack_loader = pack.map(|pf| pf.loader);
    Ok(Made { code: encode(&share), share, left_out, pack_loader })
}

/// The locks a code carries: one for each mod the player keeps on its
/// version here ([`Entry::Lock`]). Mods kept only on this PC aren't shared,
/// so neither are their locks.
fn lock_entries(inst: &Instance, pack_project: u64) -> Vec<Entry> {
    inst.addons
        .iter()
        .filter(|a| a.locked || !a.locked_version.is_empty())
        .filter(|a| a.class_id != cf::CLASS_MODPACKS && !(pack_project != 0 && a.project_id == pack_project))
        .filter(|a| !crate::onlyhere::is_kept(inst, a))
        .map(|a| Entry::Lock { key: crate::groupkey::addon_key(a), version: a.locked_version.clone(), locked: a.locked })
        .collect()
}

/// The file entry for an addon, or `None` when it's on neither site.
pub(crate) fn file_entry(a: &Addon) -> Option<Entry> {
    if crate::sources::is_src(a.project_id) {
        return None;
    }
    if is_mr(a.project_id) || (!a.mr_version.is_empty() && a.project_id == 0) {
        let version = non_empty(&a.mr_version).or_else(|| modrinth::real_id(a.file_id).ok())?;
        return Some(Entry::ModrinthFile { version, enabled: a.enabled });
    }
    (a.project_id != 0 && a.file_id != 0).then_some(Entry::CurseFile { file: a.file_id, enabled: a.enabled })
}

fn non_empty(s: &str) -> Option<String> {
    (!s.is_empty()).then(|| s.to_string())
}

/// An addon's SHA-1: recorded, or read from the file.
fn addon_sha1(inst: &Instance, a: &Addon) -> Option<String> {
    if !a.mr_sha1.is_empty() {
        return Some(a.mr_sha1.to_ascii_lowercase());
    }
    let bytes = std::fs::read(inst.addon_path(a)).ok()?;
    Some(modrinth::sha1(&bytes))
}

/// The CurseForge pack's manifest: the copy beside the instance when it's
/// for this version, else the pack zip's.
pub(crate) fn curse_manifest(
    inst: &Instance,
    project: u64,
    file: u64,
    job: &Job,
) -> anyhow::Result<crate::instances::PackManifest> {
    let local = std::fs::read(inst.root.join("manifest.json"))
        .ok()
        .and_then(|b| serde_json::from_slice::<crate::instances::PackManifest>(strip_bom(&b)).ok())
        .filter(|m| !m.files.is_empty());
    // An instance updated outside Hopper may keep an older manifest; the
    // zip is cached, so checking against it is cheap after the first time.
    if let Some(m) = local
        && m.project_id == project
        && let Some(p) = inst.pack.as_ref()
        && (m.version == p.version || p.version.is_empty())
    {
        return Ok(m);
    }
    let f = cf::file(project, file)?;
    let zip = crate::modpack::fetch_pack_zip(&f, job)?;
    crate::modpack::read_manifest(&zip)
}

fn strip_bom(b: &[u8]) -> &[u8] {
    b.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(b)
}

/// The Modrinth project and version of a Modrinth pack instance. Packs
/// installed before Hopper kept them are looked up by name and version
/// number, and the instance remembers what was found.
/// The index of a Modrinth pack instance's own pack version (its zip is
/// cached after the first time).
pub(crate) fn mr_pack_index(inst: &Instance, job: &Job) -> anyhow::Result<crate::modpack::MrIndex> {
    let (project, version) = modrinth_pack_ids(inst, job)?;
    mr_index_of(&project, &version, job)
}

fn mr_index_of(project: &str, version: &str, job: &Job) -> anyhow::Result<crate::modpack::MrIndex> {
    let file = crate::source::file(num_id(project), num_id(version))?;
    let zip = crate::modpack::fetch_mrpack(&file, job)?;
    crate::modpack::read_mr_index(&zip)
}

fn modrinth_pack_ids(inst: &Instance, job: &Job) -> anyhow::Result<(String, String)> {
    let p = inst.pack.as_ref().context("no pack")?;
    if !p.mr_project.is_empty() && !p.mr_version.is_empty() {
        return Ok((p.mr_project.clone(), p.mr_version.clone()));
    }
    if let (Ok(proj), Ok(ver)) = (modrinth::real_id(p.project_id), modrinth::real_id(p.file_id)) {
        return Ok((proj, ver));
    }
    job.detail(format!("Looking {} up on Modrinth", p.name));
    let search = cf::Search {
        class_id: cf::CLASS_MODPACKS,
        text: p.name.clone(),
        ..Default::default()
    };
    let (hits, _) = modrinth::search(&search)?;
    for m in hits.iter().filter(|m| m.id == p.project_id || m.name.eq_ignore_ascii_case(&p.name)) {
        let Some(project) = m.modrinth.clone() else { continue };
        let versions = modrinth::versions(&project, "", cf::Loader::Any)?;
        let hit = versions.iter().find(|v| {
            v.id == p.mr_version || num_id(&v.id) == p.file_id || v.version_number == p.version
        });
        if let Some(v) = hit {
            let mut fixed = inst.clone();
            if let Some(fp) = fixed.pack.as_mut() {
                fp.mr_project = project.clone();
                fp.mr_version = v.id.clone();
            }
            let _ = fixed.save();
            return Ok((project, v.id.clone()));
        }
    }
    bail!(
        "Couldn't find {} {} on Modrinth to point the code at",
        p.name,
        p.version
    )
}

// ── setting one up ──────────────────────────────────────────────────

/// Installs what `code` describes as a new instance under `instances_root`.
pub fn install(instances_root: &Path, code: &str, job: &Job) -> anyhow::Result<Instance> {
    install_share(instances_root, &decode(code)?, job)
}

/// The mods from GitHub and other links a code brings (their pins), for
/// the ask before installing it.
pub fn pins(share: &Share) -> Vec<crate::sources::carry::Pin> {
    share
        .entries
        .iter()
        .filter_map(|e| match e {
            Entry::Source { pin, .. } => Some(pin.clone()),
            _ => None,
        })
        .collect()
}

/// The code without the mods in `skip` (the player left mods from other
/// sources out), and a note listing them for the result.
pub fn without(share: &Share, skip: &[crate::sources::carry::Pin]) -> (Share, Option<String>) {
    let mut s = share.clone();
    s.entries.retain(|e| !matches!(e, Entry::Source { pin, .. } if skip.contains(pin)));
    (s, crate::sources::carry::skipped_note(skip))
}

// ── what a saved code may claim ─────────────────────────────────────
//
// Group sync keeps, per member, the last code this PC "took in" and later
// works out their changes as the difference between that code and their next
// one. So a saved code must never claim more than reality: an entry in it
// that didn't land (a file that failed to download, a mod whose project
// couldn't be looked up, a mod from a source nobody confirmed) would never
// show up as a difference again, and the mod would be missing here for good,
// with every screen saying the copy is in step. One rule for both places
// that save one (a follow's first install, a merge): take out of the code
// what didn't land before it is kept. What's left out then shows as a
// difference the next time the member's code is read, and goes in.

/// `share` without the entries `gone` picks, and those entries.
pub fn pruned(share: &Share, gone: impl Fn(&Entry) -> bool) -> (Share, Vec<Entry>) {
    let mut out = Vec::new();
    let mut s = share.clone();
    s.entries.retain(|e| {
        let go = gone(e);
        if go {
            out.push(e.clone());
        }
        !go
    });
    (s, out)
}

/// [`pruned`] for a code as text. None when nothing is taken out (or the
/// code doesn't read: then it is kept as it is).
pub fn pruned_code(code: &str, gone: impl Fn(&Entry) -> bool) -> Option<(String, Vec<Entry>)> {
    let (s, out) = pruned(&decode(code).ok()?, gone);
    (!out.is_empty()).then(|| (encode(&s), out))
}

/// Whether the file an entry names is in `inst`, matched the way
/// [`apply_existing`] finds a file that is here already: a CurseForge or
/// Modrinth file by its id, a mod from a link by its pin (the same file and
/// bytes). Anything else a code lists (a removal, a switch off, a lock) has
/// no file to land.
pub fn on_disk(inst: &Instance, e: &Entry) -> bool {
    match e {
        Entry::CurseFile { file, .. } => inst.addons.iter().any(|a| a.file_id == *file && !is_mr(a.project_id)),
        Entry::ModrinthFile { version, .. } => {
            inst.addons.iter().any(|a| a.mr_version == *version || (is_mr(a.project_id) && a.file_id == num_id(version)))
        }
        Entry::Source { pin, .. } => {
            let key = format!("s:{}#{}", pin.source.url, pin.source.pattern);
            crate::groupkey::pinned_here(inst, crate::groupkey::find_addon(inst, &key), pin).is_some()
        }
        Entry::Remove(_) | Entry::Off(_) | Entry::Lock { .. } => true,
    }
}

/// A code after it was applied to `inst` (as saved: its mods folder is what
/// counts).
pub struct Landed {
    /// The code without the entries that didn't land: what the follow, and
    /// the group copy that starts from it, may say it has.
    pub code: String,
    /// The entries that didn't land (a download failed, or the player
    /// didn't allow the source).
    pub missing: Vec<Entry>,
}

/// What of `share` landed in `inst` after [`apply_existing`]. The apply
/// notes a file it couldn't put in and goes on, so only the folder says.
pub fn landed(inst: &Instance, share: &Share) -> Landed {
    let (kept, missing) = pruned(share, |e| !on_disk(inst, e));
    Landed { code: if missing.is_empty() { encode(share) } else { encode(&kept) }, missing }
}

/// An entry for people, in a note: a mod's name when the code has one (a
/// pin), else what it is.
pub fn entry_says(e: &Entry) -> String {
    match e {
        Entry::CurseFile { file, .. } => format!("a CurseForge mod (file {file})"),
        Entry::ModrinthFile { version, .. } => format!("a Modrinth mod (version {version})"),
        Entry::Source { pin, .. } => crate::sources::carry::display_name(pin),
        Entry::Remove(_) | Entry::Off(_) | Entry::Lock { .. } => String::new(),
    }
}

/// [`entry_says`] for several: "a CurseForge mod (file 51), Foo and 2 more".
pub fn entries_say(entries: &[Entry]) -> String {
    const SHOWN: usize = 3;
    let names: Vec<String> = entries.iter().map(entry_says).filter(|n| !n.is_empty()).collect();
    let mut list: Vec<String> = names.iter().take(SHOWN).cloned().collect();
    if names.len() > SHOWN {
        list.push(format!("{} more", names.len() - SHOWN));
    }
    match list.as_slice() {
        [] => String::new(),
        [one] => one.clone(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    }
}

/// [`install`] for a decoded code.
pub fn install_share(instances_root: &Path, share: &Share, job: &Job) -> anyhow::Result<Instance> {
    install_share_then(instances_root, share, job, |_| {})
}

/// [`install_share`], calling `made` once the instance is saved with its
/// id and before the code's mods go in. Following a pack records the
/// follow there: putting the mods in takes minutes for a big pack, and an
/// install that fails, is cancelled or is cut short by Hopper closing
/// must still leave its instance known as the follow, so the follow
/// finishes into it instead of making another copy on the next start.
pub fn install_share_then(instances_root: &Path, share: &Share, job: &Job, made: impl FnOnce(&Instance)) -> anyhow::Result<Instance> {
    let share = share.clone();
    let mut inst = match &share.base {
        Base::Plain { game_version, loader } => {
            let name = share.name.clone().unwrap_or_else(|| format!("Shared {game_version}"));
            crate::modpack::create(instances_root, &name, game_version, loader)?
        }
        Base::Curse { project, file } => {
            job.detail("Looking up the pack on CurseForge");
            let m = cf::get_mod(*project)?;
            let f = cf::file(*project, *file)?;
            crate::modpack::install(instances_root, &m, &f, job)?
        }
        Base::Modrinth { project, version } => {
            job.detail("Looking up the pack on Modrinth");
            let (p, v) = (num_id(project), num_id(version));
            let m = crate::source::get_mod(p)?;
            let f = crate::source::file(p, v)?;
            crate::modpack::install_mrpack(instances_root, &m, &f, job)?
        }
    };
    if let (Some(name), false) = (&share.name, matches!(share.base, Base::Plain { .. })) {
        inst.name = name.clone();
    }
    if let Some(l) = &share.loader {
        inst.loader = l.clone();
    }
    // Following it right away needs its id before anything loads it again.
    inst.ensure_id();
    // Its first mods aren't changes for History.
    let _quiet = crate::actor::quiet(&inst.root);
    inst.save()?;
    made(&inst);
    // Checked only now: the pack is on disk either way, and a cancel
    // before `made` would leave it there unknown.
    job.check_cancelled()?;
    apply_existing(&mut inst, &share, None, job)?;
    Ok(inst)
}

/// Brings an instance in line with the code's entries, in place. A file
/// that fails is noted and the rest still go in. The caller checks that the
/// instance starts from the same pack (see [`crate::recipe::fit`]).
///
/// `prev` is the code applied here last time, for a followed pack. A code
/// lists added and switched-off mods, not what's gone or back to normal,
/// so what the sender removed or turned back on since then is only seen by
/// comparing the two.
pub fn apply_existing(inst: &mut Instance, share: &Share, prev: Option<&Share>, job: &Job) -> anyhow::Result<()> {
    let find = |inst: &Instance, t: &Target| {
        inst.addons.iter().position(|a| match t {
            Target::Curse(p) => a.project_id == *p,
            Target::Named(n) => a.file_name.eq_ignore_ascii_case(n),
        })
    };
    // Read before anything changes: the old code's files are matched to
    // the mods here by their file ids.
    let was = prev.map(|p| seen_in(inst, p)).unwrap_or_default();
    // Mods kept only on this PC are left alone; what the code says about
    // them is only remembered as how friends have them (`listed`).
    let kept = |inst: &Instance, who: &Who| inst.only_here.contains_key(&who.key());
    let mut listed: HashMap<String, Entry> = HashMap::new();
    for e in &share.entries {
        if let Entry::Remove(t) | Entry::Off(t) = e {
            listed.insert(target_who(t).key(), e.clone());
        }
        if let Entry::Source { pin, .. } = e {
            listed.insert(source_who(&pin.source).key(), e.clone());
        }
    }
    for e in &share.entries {
        if let Entry::Remove(t) = e
            && !kept(inst, &target_who(t))
            && let Some(i) = find(inst, t)
        {
            let name = inst.addons[i].name.clone();
            crate::actor::claim_addon(&inst.addons[i]);
            if let Err(e) = crate::install::remove(inst, i) {
                job.note(format!("Couldn't remove {name}: {e:#}"));
            }
        }
    }
    // Whose each CurseForge file is, a few hundred per request.
    let cf_ids: Vec<u64> = share
        .entries
        .iter()
        .filter_map(|e| match e {
            Entry::CurseFile { file, .. } => Some(*file),
            _ => None,
        })
        .collect();
    let mut owner: HashMap<u64, u64> = HashMap::new();
    let mut sizes: HashMap<u64, u64> = HashMap::new();
    for chunk in cf_ids.chunks(500) {
        job.detail("Looking up the mods on CurseForge");
        for f in cf::get_files(chunk)? {
            owner.insert(f.id, f.mod_id);
            sizes.insert(f.id, f.file_length);
        }
    }
    let mut now: Vec<Seen> = Vec::new();
    let mut files: Vec<(u64, u64, bool)> = Vec::new();
    // A file that couldn't be looked up is missing from `now` without being
    // gone from their copy, so nothing is removed this time.
    let mut unsure = false;
    for e in &share.entries {
        match e {
            Entry::CurseFile { file, enabled } => match owner.get(file) {
                Some(&p) => {
                    listed.insert(Who::Project(p).key(), e.clone());
                    files.push((p, *file, *enabled))
                }
                None => {
                    unsure = true;
                    job.note(format!("CurseForge has no file {file} any more"))
                }
            },
            Entry::ModrinthFile { version, enabled } => match modrinth::version(version) {
                Ok(v) => {
                    listed.insert(Who::Project(num_id(&v.project_id)).key(), e.clone());
                    files.push((num_id(&v.project_id), num_id(&v.id), *enabled))
                }
                Err(e) => {
                    unsure = true;
                    job.note(format!("Modrinth version {version}: {e:#}"))
                }
            },
            Entry::Source { pin, enabled } => now.push(Seen { who: source_who(&pin.source), own: true, on: *enabled }),
            Entry::Remove(t) | Entry::Off(t) => now.push(Seen { who: target_who(t), own: false, on: false }),
            // A lock is the player's own on a plain follow; only a group
            // keeps them the same.
            Entry::Lock { .. } => {}
        }
    }
    now.extend(files.iter().map(|&(p, _, on)| Seen { who: Who::Project(p), own: true, on }));
    // Gone from their copy since the last code: it goes here too. Only what
    // the last code listed as theirs, so mods added on this PC stay.
    let (gone, back_on) = follow_changes(&was, &now);
    let gone: Vec<Who> = to_remove(&gone, unsure).iter().filter(|w| !kept(inst, w)).cloned().collect();
    // Their older code may have listed a jar the pack ships as their own.
    let ships = crate::groupkey::pack_ships(inst);
    for who in &gone {
        if let Some(i) = inst.addons.iter().position(|a| !a.from_pack && !crate::groupkey::ships_jar(&ships, a) && who.is(a)) {
            let name = inst.addons[i].name.clone();
            crate::actor::claim_addon(&inst.addons[i]);
            if let Err(e) = crate::install::remove(inst, i) {
                job.note(format!("Couldn't remove {name}: {e:#}"));
            }
        }
    }
    // The whole count is known now: the files to get or switch off, and the
    // mods from links that aren't here yet. Not the ones already in place: a
    // follow of 280 mods that brings 7 new ones is an update of 7.
    let work: Vec<bool> = files.iter().map(|&(p, f, on)| !kept(inst, &Who::Project(p)) && needs_work(inst, p, f, on)).collect();
    let to_get = work.iter().filter(|w| **w).count();
    let bytes: u64 = files
        .iter()
        .filter(|(p, f, _)| !kept(inst, &Who::Project(*p)) && !inst.addons.iter().any(|a| a.project_id == *p && a.file_id == *f))
        .map(|(_, f, _)| sizes.get(f).copied().unwrap_or(0))
        .sum();
    let from_links = share
        .entries
        .iter()
        .filter(|e| match e {
            Entry::Source { pin, .. } => {
                !kept(inst, &source_who(&pin.source)) && crate::groupkey::pinned_here(inst, crate::groupkey::find_addon(inst, &format!("s:{}#{}", pin.source.url, pin.source.pattern)), pin).is_none()
            }
            _ => false,
        })
        .count();
    // One file alone shows its own bar, unless the pack before it counted.
    if to_get + from_links >= 2 || (to_get + from_links >= 1 && job.counting()) {
        job.expect(to_get + from_links, crate::jobs::Unit::Mods, bytes);
    }
    for ((project, file, enabled), counted) in files.iter().zip(work) {
        job.check_cancelled()?;
        if kept(inst, &Who::Project(*project)) {
            continue;
        }
        // History names who changed it (see crate::actor).
        crate::actor::claim_key(&format!("p:{project}"));
        if let Some(a) = inst.addons.iter().find(|a| a.project_id == *project) {
            crate::actor::claim_addon(a);
        }
        // Already here: nothing to download, only its switch to set.
        let here = inst.addons.iter().any(|a| a.project_id == *project && a.file_id == *file);
        let put = if here {
            Ok(crate::install::FileInstall::Installed(String::new()))
        } else {
            crate::install::install_file_outcome(inst, *project, *file, None, job)
        };
        match &put {
            _ if !counted => {}
            Err(_) => job.file_failed(),
            // A website-only file counts as waiting (see `Job::web_file`).
            Ok(crate::install::FileInstall::Pending(_)) => {}
            Ok(crate::install::FileInstall::Installed(_)) => job.file_done(if here { 0 } else { sizes.get(file).copied().unwrap_or(0) }),
        }
        match put {
            Err(e) => job.note(format!("Couldn't add a file: {e:#}")),
            Ok(_) if !enabled => {
                if let Some(i) = inst.addons.iter().position(|a| a.project_id == *project)
                    && let Err(e) = crate::install::set_enabled_later(inst, i, false)
                {
                    job.note(format!("Couldn't turn {} off: {e:#}", inst.addons[i].name));
                }
            }
            Ok(_) => {}
        }
    }
    // Mods from GitHub and other links: the pinned file, checked against
    // its sha256. The source isn't trusted by this; updates wait for the
    // player to confirm it. A GitHub rate limit is said once, not per mod.
    let mut limited: Option<(crate::sources::http::RateLimited, usize)> = None;
    for e in &share.entries {
        if let Entry::Source { pin, enabled } = e
            && !kept(inst, &source_who(&pin.source))
        {
            job.check_cancelled()?;
            let key = format!("s:{}#{}", pin.source.url, pin.source.pattern);
            // Already here as that file: nothing to download (a followed
            // pack applies again on every change, with all its GitHub mods
            // in it). Only a switch off is made; one that is off here and on
            // in the code is `back_on`'s, below.
            if let Some(i) = crate::groupkey::pinned_here(inst, crate::groupkey::find_addon(inst, &key), pin) {
                if !*enabled && inst.addons[i].enabled {
                    crate::actor::claim_key(&key);
                    if let Err(e) = crate::install::set_enabled_later(inst, i, false) {
                        job.note(format!("Couldn't turn {} off: {e:#}", inst.addons[i].name));
                    }
                }
                continue;
            }
            job.detail(format!("Getting {} from {}", pin.file, pin.source.publisher));
            crate::actor::claim_key(&key);
            let got = crate::sources::install_pinned(inst, pin, *enabled, job);
            match &got {
                Ok(_) => job.file_done(0),
                Err(_) => job.file_failed(),
            }
            if let Err(e) = got {
                match crate::sources::http::rate_limited(&e) {
                    Some(r) => limited = Some((r, limited.map_or(0, |(_, n)| n) + 1)),
                    None => job.note(format!("{}: {e:#}", pin.file)),
                }
            }
        }
    }
    if let Some((r, n)) = limited {
        let what = if n == 1 { "1 mod from GitHub isn't in yet".to_string() } else { format!("{n} mods from GitHub aren't in yet") };
        job.note(format!("{what}: GitHub is limiting downloads until {}. Update again after that.", r.at()));
    }
    for e in &share.entries {
        if let Entry::Off(t) = e
            && !kept(inst, &target_who(t))
            && let Some(i) = find(inst, t)
        {
            crate::actor::claim_addon(&inst.addons[i]);
            crate::install::set_enabled_later(inst, i, false)?;
        }
    }
    // Turned back on in their copy. A file put in again keeps the switch it
    // had here, so this sets it.
    let back_on: Vec<Who> = back_on.into_iter().filter(|w| !kept(inst, w)).collect();
    for who in &back_on {
        if let Some(i) = inst.addons.iter().position(|a| who.is(a))
            && let Err(e) = {
                crate::actor::claim_addon(&inst.addons[i]);
                crate::install::set_enabled_later(inst, i, true)
            }
        {
            job.note(format!("Couldn't turn {} on: {e:#}", inst.addons[i].name));
        }
    }
    // How friends have the kept mods now. One the code doesn't list is
    // the pack's own or not theirs, unless a lookup failed.
    for (k, kept) in inst.only_here.iter_mut() {
        match listed.get(k) {
            Some(e) => kept.theirs = Some(e.clone()),
            None if !unsure => kept.theirs = None,
            None => {}
        }
    }
    inst.save()
}

/// Whether a code's file changes anything here: it isn't in, or it is and
/// has to be switched off. (One off here stays off unless `back_on` says so.)
fn needs_work(inst: &Instance, project: u64, file: u64, on: bool) -> bool {
    !inst.addons.iter().any(|a| a.project_id == project && a.file_id == file && (on || !a.enabled))
}

/// Which mod an entry of a code is, to compare two codes of one pack.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Who {
    /// A CurseForge or Modrinth project (Modrinth's as Hopper's number).
    Project(u64),
    /// A mod from GitHub or a link: its source and file shape.
    Source(String, String),
    /// A pack file known by name (lower case).
    Named(String),
}

impl Who {
    /// The same mod's [`crate::groupkey::addon_key`].
    fn key(&self) -> String {
        match self {
            Who::Project(p) => format!("p:{p}"),
            Who::Source(url, pattern) => format!("s:{url}#{pattern}"),
            Who::Named(n) => format!("n:{n}"),
        }
    }

    fn is(&self, a: &Addon) -> bool {
        match self {
            Who::Project(p) => a.project_id == *p,
            Who::Source(url, pattern) => a.source.as_ref().is_some_and(|s| s.url == *url && s.pattern == *pattern),
            Who::Named(n) => a.file_name.eq_ignore_ascii_case(n),
        }
    }
}

/// One mod as a code lists it: `own` for a file of the sender's (not a
/// pack mod turned off or removed), and whether it's on.
#[derive(Clone, Debug, PartialEq)]
struct Seen {
    who: Who,
    own: bool,
    on: bool,
}

fn source_who(s: &crate::sources::ModSource) -> Who {
    Who::Source(s.url.clone(), s.pattern.clone())
}

fn target_who(t: &Target) -> Who {
    match t {
        Target::Curse(p) => Who::Project(*p),
        Target::Named(n) => Who::Named(n.to_lowercase()),
    }
}

/// The mods `prev` lists, matched to the instance's mods (a code names
/// files, not projects). One that isn't here any more is left out.
fn seen_in(inst: &Instance, prev: &Share) -> Vec<Seen> {
    prev.entries
        .iter()
        .filter_map(|e| match e {
            Entry::CurseFile { file, enabled } => inst
                .addons
                .iter()
                .find(|a| a.file_id == *file && !is_mr(a.project_id))
                .map(|a| Seen { who: Who::Project(a.project_id), own: true, on: *enabled }),
            Entry::ModrinthFile { version, enabled } => inst
                .addons
                .iter()
                .find(|a| a.mr_version == *version || (is_mr(a.project_id) && a.file_id == num_id(version)))
                .map(|a| Seen { who: Who::Project(a.project_id), own: true, on: *enabled }),
            Entry::Source { pin, enabled } => Some(Seen { who: source_who(&pin.source), own: true, on: *enabled }),
            Entry::Remove(t) | Entry::Off(t) => Some(Seen { who: target_who(t), own: false, on: false }),
            Entry::Lock { .. } => None,
        })
        .collect()
}

/// What a followed pack's new code changes beyond what it lists: mods the
/// last code had as the sender's own and this one doesn't (they removed
/// them), and mods that were off and now aren't (a file of theirs switched
/// on, or a pack mod no longer listed as off).
fn follow_changes(was: &[Seen], now: &[Seen]) -> (Vec<Who>, Vec<Who>) {
    let find = |w: &Who| now.iter().find(|n| n.who == *w);
    let gone = was.iter().filter(|w| w.own && find(&w.who).is_none()).map(|w| w.who.clone()).collect();
    let back_on = was
        .iter()
        .filter(|w| {
            !w.on
                && match find(&w.who) {
                    Some(n) => n.on,
                    // A pack mod that isn't listed is the pack's own: on.
                    None => !w.own,
                }
        })
        .map(|w| w.who.clone())
        .collect();
    (gone, back_on)
}

/// What to remove from a followed pack: nothing while a lookup failed, since
/// a mod missing from the new code may only be one we couldn't identify.
fn to_remove(gone: &[Who], unsure: bool) -> &[Who] {
    if unsure { &[] } else { gone }
}

/// The sources a code's mods come from ("owner/repo" on GitHub…), for the
/// confirm before installing it.
pub fn sources_of(share: &Share) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    for e in &share.entries {
        if let Entry::Source { pin, .. } = e {
            let item = (pin.source.kind.label().to_string(), pin.source.publisher.clone());
            if !out.contains(&item) {
                out.push(item);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seen(who: Who, own: bool, on: bool) -> Seen {
        Seen { who, own, on }
    }

    #[test]
    fn nothing_is_removed_when_a_file_lookup_failed() {
        // The old code listed A and B. The new one lists only A, as B's file
        // couldn't be looked up, so B only looks gone.
        let was = [seen(Who::Project(1), true, true), seen(Who::Project(2), true, true)];
        let now = [seen(Who::Project(1), true, true)];
        let (gone, _) = follow_changes(&was, &now);
        assert_eq!(gone, vec![Who::Project(2)]);
        assert_eq!(to_remove(&gone, false), &[Who::Project(2)]);
        assert!(to_remove(&gone, true).is_empty());
    }

    #[test]
    fn a_followed_pack_change_is_found_by_comparing_codes() {
        let p = Who::Project;
        let was = vec![
            seen(p(1), true, false), // their file, off
            seen(p(2), true, true),  // their file, on
            seen(p(3), false, false), // a pack mod turned off
            seen(p(4), false, false), // a pack mod turned off
            seen(p(5), true, false), // their file, off
        ];
        let now = vec![
            seen(p(1), true, true),   // switched on
            seen(p(4), false, false), // still off
            seen(p(5), true, false),  // still off (maybe a newer file)
        ];
        let (gone, back_on) = follow_changes(&was, &now);
        // 2 was removed; 3 isn't listed any more, so it's the pack's (on).
        assert_eq!(gone, vec![p(2)]);
        assert_eq!(back_on, vec![p(1), p(3)]);
        // A pack mod they removed outright isn't switched on.
        let (gone, back_on) = follow_changes(&[seen(p(3), false, false)], &[seen(p(3), false, false)]);
        assert!(gone.is_empty() && back_on.is_empty());
        // Nothing to compare with: nothing changes beyond the code.
        assert_eq!(follow_changes(&[], &now), (Vec::new(), Vec::new()));
    }

    /// "257 / 291 mods" for an update that brought 7: the ones already here
    /// were counted too.
    #[test]
    fn only_files_that_change_something_are_counted() {
        let a = |project: u64, file: u64, enabled: bool| Addon { project_id: project, file_id: file, enabled, ..Default::default() };
        let inst = Instance { addons: vec![a(1, 10, true), a(2, 20, false), a(3, 30, true), a(4, 40, true)], ..Default::default() };
        assert!(!needs_work(&inst, 1, 10, true), "here and on");
        assert!(!needs_work(&inst, 2, 20, false), "here and off, as in the code");
        assert!(!needs_work(&inst, 2, 20, true), "off here stays off");
        assert!(needs_work(&inst, 3, 30, false), "has to be switched off");
        assert!(needs_work(&inst, 4, 41, true), "another file of a mod that's here");
        assert!(needs_work(&inst, 5, 50, true), "new");
    }

    #[test]
    fn the_last_code_is_matched_to_the_mods_here_by_file() {
        let a = |project: u64, file: u64| Addon { project_id: project, file_id: file, enabled: true, ..Default::default() };
        let inst = Instance { addons: vec![a(10, 100), a(20, 200)], ..Default::default() };
        let prev = Share {
            base: Base::Plain { game_version: "1.21.1".into(), loader: String::new() },
            name: None,
            loader: None,
            entries: vec![
                Entry::CurseFile { file: 200, enabled: false },
                // Updated here since: not matched, so never removed by it.
                Entry::CurseFile { file: 999, enabled: true },
                Entry::Off(Target::Named("Pack.jar".into())),
            ],
        };
        assert_eq!(
            seen_in(&inst, &prev),
            vec![seen(Who::Project(20), true, false), seen(Who::Named("pack.jar".into()), false, false)]
        );
    }

    #[test]
    fn round_trips() {
        let s = Share {
            base: Base::Curse { project: 1_032_178, file: 6_731_254 },
            name: Some("Our server ✨".into()),
            loader: Some("neoforge-21.1.256".into()),
            entries: vec![
                Entry::CurseFile { file: 6_000_001, enabled: true },
                Entry::CurseFile { file: 5_000_001, enabled: true },
                Entry::CurseFile { file: 6_000_002, enabled: false },
                Entry::ModrinthFile { version: "u8pXa1bx".into(), enabled: false },
                Entry::Remove(Target::Curse(12)),
                Entry::Remove(Target::Named("foo-1.0.jar".into())),
                Entry::Off(Target::Curse(99)),
                Entry::Off(Target::Named("bar.jar".into())),
            ],
        };
        let code = encode(&s);
        assert!(code.starts_with(PREFIX));
        // The code keeps entries grouped and sorted.
        let mut s = s;
        s.entries.swap(0, 1);
        assert_eq!(decode(&code).unwrap(), s);
        // Wrapped by a chat app, or pasted without the prefix.
        let wrapped = format!("  {}\n{} ", &code[..20], &code[20..]);
        assert_eq!(decode(&wrapped).unwrap(), s);
        assert_eq!(decode(&code[PREFIX.len()..]).unwrap(), s);

        // With a follow part: the code still reads, and the invite comes off.
        let followed = with_follow(&code, "a1b2c3d4");
        assert_eq!(decode(&followed).unwrap(), s);
        let wrapped = format!("{}\n{}", &followed[..30], &followed[30..]);
        assert_eq!(follow_part(&wrapped), (code.clone(), Some("A1B2C3D4".to_string())));
        assert_eq!(follow_part(&code), (code.clone(), None));
    }

    #[test]
    fn a_plain_pack_is_short() {
        let s = Share {
            base: Base::Curse { project: 1_032_178, file: 6_731_254 },
            name: None,
            loader: None,
            entries: vec![],
        };
        let code = encode(&s);
        assert!(code.len() < 24, "{code}");
        assert_eq!(s.summary(), "the pack as published");
    }

    #[test]
    fn rejects_damage() {
        let s = Share {
            base: Base::Plain { game_version: "1.21.1".into(), loader: "fabric-0.16.9".into() },
            name: None,
            loader: None,
            entries: vec![Entry::CurseFile { file: 2, enabled: true }],
        };
        let code = encode(&s);
        let mut bad: Vec<char> = code.chars().collect();
        let i = bad.len() - 5;
        bad[i] = if bad[i] == 'A' { 'B' } else { 'A' };
        let bad: String = bad.into_iter().collect();
        assert!(decode(&bad).is_err());
        assert!(decode(&code[..code.len() - 3]).is_err());
        assert!(decode("hello there").is_err());
        assert!(decode("").is_err());
    }

    fn lock(key: &str, version: &str, locked: bool) -> Entry {
        Entry::Lock { key: key.into(), version: version.into(), locked }
    }

    fn pinned() -> Entry {
        Entry::Source {
            pin: crate::sources::carry::Pin {
                file: "ezmod-1.0.jar".into(),
                source: crate::sources::ModSource { url: "owner/ezmod".into(), publisher: "owner/ezmod".into(), ..Default::default() },
            },
            enabled: true,
        }
    }

    fn plain_share(entries: Vec<Entry>) -> Share {
        Share { base: Base::Plain { game_version: "1.21.1".into(), loader: "neoforge".into() }, name: None, loader: None, entries }
    }

    /// The version byte and body of a code, as a reader sees them.
    fn raw(code: &str) -> (u8, Vec<u8>) {
        let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(&code[PREFIX.len()..]).unwrap();
        let b = &bytes[..bytes.len() - 2];
        let body = if b[0] & DEFLATED != 0 { inflate(&b[1..]).unwrap() } else { b[1..].to_vec() };
        (b[0] & !DEFLATED, body)
    }

    #[test]
    fn locks_round_trip_with_the_other_entries() {
        let s = plain_share(vec![
            Entry::CurseFile { file: 7, enabled: true },
            Entry::Off(Target::Curse(9)),
            pinned(),
            lock("p:3", "", true),
            lock("s:owner/ezmod#ezmod-#.jar", "ezmod-1.1.jar", false),
            lock("n:pack.jar", "pack-2.jar", true),
        ]);
        let back = decode(&encode(&s)).unwrap();
        // Entries come back grouped, in the order the code stores them.
        assert_eq!(back.entries.len(), 6);
        for e in &s.entries {
            assert!(back.entries.contains(e), "{e:?} lost: {back:?}");
        }
        assert_eq!(s.summary(), "2 mods, 1 turned off", "a lock is no mod in the summary");
    }

    /// An older Hopper reads each line of the code's sources list as a
    /// pinned source (`(pin, enabled)`) and skips what doesn't parse. A lock
    /// must be one of those lines, in a code of the version it knows.
    #[test]
    fn an_older_hopper_skips_the_locks_and_keeps_everything_else() {
        let s = plain_share(vec![Entry::CurseFile { file: 7, enabled: true }, pinned(), lock("p:3", "", true)]);
        let (version, body) = raw(&encode(&s));
        assert_eq!(version, VERSION_SOURCES, "the version an older Hopper reads");
        // The old reader, as it was before locks: the groups, then the lines.
        let mut r = Reader { b: &body, at: 0 };
        let flags = r.byte().unwrap();
        assert_eq!(flags & 3, PACK_NONE);
        r.str().unwrap();
        r.str().unwrap();
        let mask = r.byte().unwrap();
        assert_eq!(mask & 1, 1, "the CurseForge file group");
        r.sorted().unwrap();
        let lines = r.strs().unwrap();
        assert_eq!(r.at, body.len(), "nothing left over for an older reader to trip on");
        assert_eq!(lines.len(), 2);
        let old: Vec<(crate::sources::carry::Pin, bool)> =
            lines.iter().filter_map(|l| serde_json::from_str::<(crate::sources::carry::Pin, bool)>(l).ok()).collect();
        assert_eq!(old.len(), 1, "the pinned source is read, the lock line skipped without an error");
        assert_eq!(old[0].0.file, "ezmod-1.0.jar");
    }

    #[test]
    fn a_code_without_locks_is_the_same_as_before() {
        // No sources, no locks: version 1, as every older Hopper wrote it.
        let s = plain_share(vec![Entry::CurseFile { file: 7, enabled: true }]);
        assert_eq!(raw(&encode(&s)).0, VERSION);
        let back = decode(&encode(&s)).unwrap();
        assert_eq!(back, s);
        assert!(!back.entries.iter().any(|e| matches!(e, Entry::Lock { .. })));
        // With a pinned source and no lock: version 2 as before, no lock out of nowhere.
        let s = plain_share(vec![pinned()]);
        assert_eq!(raw(&encode(&s)).0, VERSION_SOURCES);
        assert_eq!(decode(&encode(&s)).unwrap(), s);
    }

    #[test]
    fn an_unknown_line_in_the_sources_list_is_skipped_not_an_error() {
        // What a newer Hopper may add: a line this one can't read.
        let g = Groups { sources: vec!["[\"newthing\",1,2,3]".into(), serde_json::to_string(&(LOCK_TAG, "p:1", "", true)).unwrap()], ..Default::default() };
        assert_eq!(g.entries(), [lock("p:1", "", true)]);
    }

    /// The locks of a made code are the mods locked here, and a plain follow
    /// or a new install doesn't take them.
    #[test]
    fn make_carries_the_locks_and_a_plain_follow_leaves_them() {
        let root = std::env::temp_dir().join(format!("hopper-share-locks-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("mods")).unwrap();
        let mk = |p: u64, f: u64| Addon { project_id: p, file_id: f, file_name: format!("m{p}.jar"), name: format!("M{p}"), enabled: true, class_id: cf::CLASS_MODS, ..Default::default() };
        let mut inst = Instance { root: root.clone(), name: "L".into(), game_version: "1.21.1".into(), loader: "fabric".into(), addons: vec![mk(1, 10), mk(2, 20), mk(3, 30)], ..Default::default() };
        inst.addons[0].locked = true;
        inst.addons[1].locked_version = "m2-2.0.jar".into();
        let jobs = crate::jobs::Jobs::default();
        let made = make(&inst, &jobs.start("make")).unwrap();
        let locks: Vec<&Entry> = made.share.entries.iter().filter(|e| matches!(e, Entry::Lock { .. })).collect();
        assert_eq!(locks, [&lock("p:1", "", true), &lock("p:2", "m2-2.0.jar", false)]);
        assert_eq!(decode(&made.code).unwrap().entries.iter().filter(|e| matches!(e, Entry::Lock { .. })).count(), 2);
        // Kept only on this PC: not shared, so neither is its lock.
        inst.only_here.insert("p:1".into(), crate::onlyhere::Kept { theirs: None, name: "M1".into() });
        let made = make(&inst, &jobs.start("make")).unwrap();
        assert_eq!(made.share.entries.iter().filter(|e| matches!(e, Entry::Lock { .. })).count(), 1);
        // A plain follow: the player's own locks stay as they are.
        let mut here = Instance { root: root.clone(), addons: vec![mk(1, 10)], ..Default::default() };
        here.addons[0].locked = false;
        let theirs = plain_share(vec![lock("p:1", "", true)]);
        let jobs = crate::jobs::Jobs::default();
        apply_existing(&mut here, &theirs, None, &jobs.start("apply")).unwrap();
        assert!(!here.addons[0].locked, "a lock is the player's own on a plain follow");
        let _ = std::fs::remove_dir_all(&root);
    }
}

#[cfg(test)]
mod real_tests {
    use super::*;

    /// `SHARE_FROM=<instance folder> SHARE_TO=<empty folder>`: makes a code
    /// for a real instance (read only) and, with SHARE_TO, installs it there
    /// and checks the mod list matches.
    #[test]
    #[ignore = "network: needs a real instance"]
    fn real_round_trip() {
        let from = std::env::var("SHARE_FROM").expect("SHARE_FROM");
        let jobs = crate::jobs::Jobs::default();
        let inst = crate::instances::load(Path::new(&from)).expect("instance");
        let made = make(&inst, &jobs.start("make")).unwrap();
        println!("{} chars: {}", made.code.len(), made.share.summary());
        println!("left out: {:?}", made.left_out);
        println!("{}", made.code);
        let Ok(to) = std::env::var("SHARE_TO") else { return };
        let job = jobs.start("install");
        let got = install(Path::new(&to), &made.code, &job).unwrap();
        for s in jobs.snapshot() {
            for n in s.notes {
                println!("note: {n}");
            }
        }
        let key = |i: &Instance| {
            let mut v: Vec<(String, bool)> = i
                .addons
                .iter()
                .map(|a| (a.file_name.to_lowercase(), a.enabled))
                .collect();
            v.sort();
            v
        };
        let (want, have) = (key(&inst), key(&got));
        // Website-only files wait in the browser-download list, as with
        // any pack install.
        let by_hand: HashSet<String> = crate::modpack::pending_downloads(&got)
            .into_iter()
            .map(|p| p.file_name.to_lowercase())
            .collect();
        let missing: Vec<_> = want
            .iter()
            .filter(|x| !have.contains(x) && !by_hand.contains(&x.0))
            .collect();
        let extra: Vec<_> = have.iter().filter(|x| !want.contains(x)).collect();
        println!("missing {missing:?}\nextra {extra:?}");
        assert_eq!(got.loader, inst.loader);
        assert!(missing.is_empty() && extra.is_empty());
    }

    /// A code without a pack: one CurseForge mod, one Modrinth mod turned
    /// off. `SHARE_TO=<empty folder>`.
    #[test]
    #[ignore = "network: downloads two mods"]
    fn plain_install() {
        let to = std::env::var("SHARE_TO").expect("SHARE_TO");
        let mc = "1.21.1";
        let jei = cf::files(238_222, mc, cf::Loader::Fabric).unwrap().remove(0);
        let sodium = modrinth::versions("AANobbMI", mc, cf::Loader::Fabric).unwrap().remove(0);
        let share = Share {
            base: Base::Plain { game_version: mc.into(), loader: "fabric-0.16.9".into() },
            name: Some("Share test".into()),
            loader: None,
            entries: vec![
                Entry::CurseFile { file: jei.id, enabled: true },
                Entry::ModrinthFile { version: sodium.id.clone(), enabled: false },
            ],
        };
        let code = encode(&share);
        println!("{code}");
        let jobs = crate::jobs::Jobs::default();
        let inst = install(Path::new(&to), &code, &jobs.start("install")).unwrap();
        for s in jobs.snapshot() {
            println!("notes: {:?}", s.notes);
        }
        assert_eq!(inst.name, "Share test");
        assert_eq!(inst.loader, "fabric-0.16.9");
        let j = inst.addons.iter().find(|a| a.project_id == 238_222).expect("JEI");
        assert!(j.enabled && inst.addon_path(j).exists());
        let s = inst.addons.iter().find(|a| a.mr_project == "AANobbMI").expect("Sodium");
        assert!(!s.enabled && inst.addon_path(s).exists(), "{}", inst.addon_path(s).display());
        // And back: the installed instance makes the same code.
        let again = make(&crate::instances::load(&inst.root).unwrap(), &jobs.start("make")).unwrap();
        assert_eq!(again.share, share);
    }

    /// A jar the sharer dropped into mods/ by hand (not tracked, on no mod
    /// site) isn't in the code, but its name goes along so friends know to
    /// ask for it; a tracked mod and a turned-off loose jar are handled too.
    #[test]
    fn a_hand_added_jar_is_named_for_friends() {
        let root = std::env::temp_dir().join(format!("hopper-share-loose-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("mods")).unwrap();
        for f in ["MyTweaks-1.0.jar", "Secret-2.jar.disabled", "jei-1.jar", "notes.txt"] {
            std::fs::write(root.join("mods").join(f), b"x").unwrap();
        }
        let inst = Instance {
            root: root.clone(),
            name: "Loose".into(),
            game_version: "1.21.1".into(),
            loader: "fabric".into(),
            addons: vec![Addon { project_id: 238_222, file_id: 5, file_name: "jei-1.jar".into(), name: "JEI".into(), enabled: true, class_id: cf::CLASS_MODS, ..Default::default() }],
            ..Default::default()
        };
        let jobs = crate::jobs::Jobs::default();
        let made = make(&inst, &jobs.start("make")).unwrap();
        let mut named = made.left_out.clone();
        named.sort();
        assert_eq!(named, ["MyTweaks-1.0.jar", "Secret-2.jar"]);
        assert_eq!(made.share.entries, [Entry::CurseFile { file: 5, enabled: true }]);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A follow is recorded from `made`, so `made` sees the saved instance
    /// with its id even when the install stops before its mods go in
    /// (here: cancelled); the instance is still there afterwards.
    #[test]
    fn made_runs_before_the_mods_go_in() {
        let root = std::env::temp_dir().join(format!("hopper-share-made-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let share = Share {
            base: Base::Plain { game_version: "1.21.1".into(), loader: "fabric".into() },
            name: Some("Made test".into()),
            loader: None,
            entries: vec![Entry::CurseFile { file: 1, enabled: true }],
        };
        let jobs = crate::jobs::Jobs::default();
        let job = jobs.start("install");
        job.cancel();
        let mut seen = None;
        let r = install_share_then(&root, &share, &job, |i| seen = Some((i.root.clone(), i.id.clone())));
        assert!(r.is_err(), "a cancelled install stops before the mods");
        let (at, id) = seen.expect("made ran");
        assert!(!id.is_empty());
        let disk = crate::instances::load(&at).expect("the instance stays");
        assert_eq!(disk.id, id);
        let _ = std::fs::remove_dir_all(&root);
    }

    // ---- what a saved code may claim ---------------------------------

    fn a_share(entries: Vec<Entry>) -> Share {
        Share { base: Base::Plain { game_version: "1.21.1".into(), loader: "neoforge".into() }, name: None, loader: None, entries }
    }

    fn a_pin() -> Entry {
        Entry::Source {
            pin: crate::sources::carry::Pin {
                file: "ezmod-1.0.jar".into(),
                source: crate::sources::ModSource { url: "owner/ezmod".into(), publisher: "owner/ezmod".into(), ..Default::default() },
            },
            enabled: true,
        }
    }

    fn on_disk_as(files: &[(u64, u64)]) -> Instance {
        let addons = files
            .iter()
            .map(|(p, f)| Addon { project_id: *p, file_id: *f, file_name: format!("mod{p}.jar"), ..Default::default() })
            .collect();
        Instance { addons, ..Default::default() }
    }

    fn cf_entry(file: u64) -> Entry {
        Entry::CurseFile { file, enabled: true }
    }

    #[test]
    fn a_code_is_kept_without_the_file_that_did_not_land() {
        // Three files; the install of the second failed and went on.
        let share = a_share(vec![cf_entry(11), cf_entry(21), cf_entry(31), Entry::Remove(Target::Curse(9)), Entry::Off(Target::Curse(8))]);
        let inst = on_disk_as(&[(1, 11), (3, 31)]);
        let l = landed(&inst, &share);
        let kept = decode(&l.code).unwrap();
        assert_eq!(
            kept.entries,
            vec![cf_entry(11), cf_entry(31), Entry::Remove(Target::Curse(9)), Entry::Off(Target::Curse(8))],
            "the other files stay, and what isn't a file to land (a removal, a switch) stays too"
        );
        assert_eq!(l.missing, vec![cf_entry(21)], "the skipped file is named");
        assert_eq!(entries_say(&l.missing), "a CurseForge mod (file 21)");
    }

    #[test]
    fn a_code_that_landed_whole_is_kept_whole() {
        let share = a_share(vec![cf_entry(11), cf_entry(21)]);
        let l = landed(&on_disk_as(&[(1, 11), (2, 21)]), &share);
        assert!(l.missing.is_empty());
        assert_eq!(l.code, encode(&share));
    }

    #[test]
    fn modrinth_files_and_mods_from_links_are_matched_like_the_apply_does() {
        let share = a_share(vec![Entry::ModrinthFile { version: "abc12345".into(), enabled: true }, a_pin()]);
        // Neither is here.
        let l = landed(&on_disk_as(&[]), &share);
        assert_eq!(l.missing.len(), 2);
        assert_eq!(entries_say(&l.missing), "a Modrinth mod (version abc12345) and ezmod");
        assert_eq!(decode(&l.code).unwrap().entries, Vec::<Entry>::new());
        // The Modrinth version is here.
        let mut inst = on_disk_as(&[]);
        inst.addons.push(Addon { project_id: 5, file_name: "m.jar".into(), mr_version: "abc12345".into(), ..Default::default() });
        let l = landed(&inst, &share);
        assert_eq!(l.missing, vec![a_pin()]);
    }

    #[test]
    fn pruned_code_only_answers_when_it_took_something_out() {
        let code = encode(&a_share(vec![cf_entry(11), cf_entry(21)]));
        assert!(pruned_code(&code, |_| false).is_none());
        let (without, gone) = pruned_code(&code, |e| *e == cf_entry(21)).unwrap();
        assert_eq!(gone, vec![cf_entry(21)]);
        assert_eq!(decode(&without).unwrap().entries, vec![cf_entry(11)]);
        assert!(pruned_code("not a code", |_| true).is_none());
    }
}
