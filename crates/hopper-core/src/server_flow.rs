//! Bringing a paired server along after its pack was updated: which screen
//! "Sync to server" opens, what each pick does, which of the player's
//! changes go along, and what to say afterwards. The steps themselves live
//! in [`crate::server_pack_update`] (the pack's files) and
//! [`crate::server_update`] (the mods).

use crate::instances::{Instance, PackRef};
use crate::jobs::Job;
use crate::model::{DiffAction, DiffEntry, ModInfo};
use crate::packdiff::{self, FileAction, ModAction, UpdatePlan};
use crate::packsections::Sections;
use crate::server::ServerInfo;
use crate::server_pack_update::{self as spu, Carry, CarryFile, OnServer, Picks, ServerPlan};
use anyhow::Context as _;
use std::collections::{HashMap, HashSet};
use std::path::Path;

/// The pack version a server is on, from what its folder records.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PackOn {
    pub project_id: u64,
    pub file_id: u64,
    /// "8.5", or "" when the record doesn't say.
    pub label: String,
}

impl PackOn {
    pub fn of(m: &spu::Marker) -> PackOn {
        PackOn { project_id: m.project_id, file_id: m.pack_file_id, label: crate::instance_ops::pack_version_label(&m.server_pack) }
    }
}

/// A server's pack version against its instance's.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Standing {
    Same,
    Behind,
    Ahead,
    /// No record, another pack, or a pack without server packs.
    Unknown,
}

/// The pack version `server`'s folder records: its server pack record, else
/// its pack link, else its own hopper.json. `Ok(None)` when it has none;
/// an error when the folder can't be read, which is not the same thing.
pub fn pack_on(server: &ServerInfo) -> anyhow::Result<Option<PackOn>> {
    use crate::hosting::pack_link::LINK;
    use crate::instances::HOPPER_FILE;
    let names = [spu::MARKER, LINK, HOPPER_FILE];
    let read: Box<dyn Fn(&str) -> anyhow::Result<Option<String>>> = match &server.remote {
        Some(r) => {
            let c = crate::hopperd::Client::for_remote(r)?;
            // Lists only the files that are there, so a missing one isn't
            // taken for a panel that doesn't answer.
            let there = c.hashes(&r.id, &names.map(String::from))?;
            let id = r.id.clone();
            Box::new(move |n| if there.contains_key(n) { c.read_text(&id, n).map(Some) } else { Ok(None) })
        }
        None => {
            let root = server.root.clone();
            std::fs::metadata(&root).with_context(|| format!("reading {}", root.display()))?;
            Box::new(move |n| match std::fs::read_to_string(root.join(n)) {
                Ok(t) => Ok(Some(t)),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
                Err(e) => Err(e).with_context(|| format!("reading {n}")),
            })
        }
    };
    for n in names {
        if let Some(on) = read(n)?.and_then(|t| parse_on(n, &t)) {
            return Ok(Some(on));
        }
    }
    Ok(None)
}

/// The pack version one of [`pack_on`]'s files names.
fn parse_on(name: &str, text: &str) -> Option<PackOn> {
    let on = if name == spu::MARKER {
        PackOn::of(&serde_json::from_str(text).ok()?)
    } else if name == crate::hosting::pack_link::LINK {
        let (project_id, file_id) = serde_json::from_str::<crate::hosting::pack_link::PackLink>(text).ok()?.ids().ok()?;
        PackOn { project_id, file_id, label: String::new() }
    } else {
        let v: serde_json::Value = serde_json::from_str(text).ok()?;
        let p: PackRef = serde_json::from_value(v.get("pack")?.clone()).ok()?;
        PackOn { project_id: p.project_id, file_id: p.file_id, label: p.version }
    };
    (on.project_id != 0 && on.file_id != 0).then_some(on)
}

/// Compares by the pack's own file ids, never by the version's text:
/// CurseForge's only grow, so a lower one is an older version. Modrinth's
/// say nothing about order, and it has no server packs.
pub fn standing(pack: Option<&PackRef>, on: Option<&PackOn>) -> Standing {
    let Some(p) = pack.filter(|p| p.project_id != 0 && p.file_id != 0 && !crate::modrinth::is_mr(p.project_id)) else {
        return Standing::Unknown;
    };
    match on.filter(|o| o.project_id == p.project_id && o.file_id != 0) {
        None => Standing::Unknown,
        Some(o) => match o.file_id.cmp(&p.file_id) {
            std::cmp::Ordering::Equal => Standing::Same,
            std::cmp::Ordering::Less => Standing::Behind,
            std::cmp::Ordering::Greater => Standing::Ahead,
        },
    }
}

/// The instance's pack version as people say it.
pub fn pack_label(p: &PackRef) -> String {
    if p.version.trim().is_empty() { crate::packsections::version_tag(&p.file_name, &p.name) } else { p.version.trim().to_string() }
}

/// Whether "update paired servers" may send mods by itself after the
/// instance's pack went from file `was` to `to`: only when the version
/// stayed. New mods beside the old version's quests and scripts break more
/// than they fix, so a new version waits for the server's own update.
pub fn auto_sync(was: u64, to: u64) -> bool {
    was != 0 && was == to
}

/// "Your pack is on 8.7. DG is still on 8.5."
pub fn versions_line(server: &str, pack: &str, on: &str, s: Standing) -> String {
    match s {
        Standing::Unknown => format!("Your pack is on {pack}. Hopper doesn't know which version {server} is on."),
        Standing::Same => format!("Your pack and {server} are both on {pack}."),
        Standing::Behind if on.is_empty() => format!("Your pack is on {pack}. {server} is on an older version."),
        Standing::Ahead if on.is_empty() => format!("Your pack is on {pack}. {server} is on a newer version."),
        Standing::Behind => format!("Your pack is on {pack}. {server} is still on {on}."),
        Standing::Ahead => format!("Your pack is on {pack}. {server} is already on {on}."),
    }
}

// ---- picks ------------------------------------------------------------------------------------

/// Whose copy of a file the server ends with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    Server,
    Mine,
    Pack,
}

/// The files that ask for a pick: the ones the server and the pack both
/// changed, and the ones the server and the player changed (`mine`: the
/// files the player's own update kept), also where the pack's fits in.
pub fn asks(plan: &UpdatePlan, mine: &HashSet<String>) -> Sections {
    let (content, settings): (Vec<&str>, Vec<&str>) =
        plan.files.iter().filter(|f| !sides_of(plan, f, mine).is_empty()).map(|f| f.rel.as_str()).partition(|r| packdiff::pack_content(r));
    Sections { settings: settings.into_iter().map(str::to_string).collect(), content: crate::packsections::folder_groups(content) }
}

/// The copies to pick from for `rel`; none when it doesn't ask.
pub fn sides(plan: &UpdatePlan, rel: &str, mine: &HashSet<String>) -> Vec<Side> {
    plan.files.iter().find(|f| f.rel == rel).map_or_else(Vec::new, |f| sides_of(plan, f, mine))
}

fn sides_of(plan: &UpdatePlan, f: &packdiff::FileChange, mine: &HashSet<String>) -> Vec<Side> {
    let has = mine.contains(&f.rel);
    match f.action {
        FileAction::Conflict if has => vec![Side::Server, Side::Mine, Side::Pack],
        FileAction::Conflict => vec![Side::Server, Side::Pack],
        // Both fit together, but the player's own copy is a third one.
        FileAction::Merge if has => vec![Side::Server, Side::Mine, Side::Pack],
        // The pack left it alone: only the server's edit or the player's.
        FileAction::KeepYours if has && plan.your_edits.contains(&f.rel) => vec![Side::Server, Side::Mine],
        _ => Vec::new(),
    }
}

/// What the Lines view shows for `rel`: the server's copy against the
/// pack's (`pack`, as the plan words it), then against the player's
/// (`mine`). One the server lacks or that isn't text shows only the rest.
pub fn lines(server: &ServerInfo, rel: &str, pack: Option<String>, mine: Option<&str>) -> anyhow::Result<Option<String>> {
    let mut out: Vec<String> = pack.map(|p| p.replacen("--- yours\n+++ pack\n", "--- server's\n+++ pack's\n", 1)).into_iter().collect();
    if let Some(mine) = mine {
        let have = match &server.remote {
            Some(r) => crate::hopperd::Client::for_remote(r)?.read_text(&r.id, rel)?,
            None => std::fs::read_to_string(server.root.join(rel))?,
        };
        out.push(similar::TextDiff::from_lines(have.as_str(), mine).unified_diff().context_radius(3).header("server's", "mine").to_string());
    }
    out.retain(|d| !d.is_empty());
    Ok((!out.is_empty()).then(|| out.join("\n")))
}

/// The files that take the pack's copy unless picked otherwise. With the
/// server pack the server came from unknown, nobody can tell who changed
/// what: every file stays the server's.
pub fn suggested(plan: &UpdatePlan) -> HashSet<String> {
    if plan.base_known { plan.default_take() } else { HashSet::new() }
}

/// What the update is sent: `take` (the pack's copy wins) and `mine` (the
/// player's) as picked, and the player's other kept files when `bring`.
pub fn picks(take: &HashSet<String>, mine: &HashSet<String>, bring: bool, carry: &[CarryFile]) -> Picks {
    // The player's copy is written after the pack's, so it must not be sent
    // for a file where the pack's was picked.
    let pack_wins: HashSet<&String> = take.difference(mine).collect();
    Picks {
        take: take.union(mine).cloned().collect(),
        carry: carry.iter().filter(|c| mine.contains(&c.rel) || (bring && !pack_wins.contains(&c.rel))).cloned().collect(),
        ..Default::default()
    }
}

/// The player's files that get written to the server with `picks`, as it
/// stands now (`on`; a file it doesn't list counts as different).
pub fn goes_along(plan: &UpdatePlan, picks: &Picks, on: &HashMap<String, OnServer>) -> Vec<String> {
    picks
        .carry
        .iter()
        .filter(|c| spu::forecast(plan, &picks.take, &c.rel, on.get(&c.rel).copied().unwrap_or(OnServer::Differs)) == Carry::Write)
        .map(|c| c.rel.clone())
        .collect()
}

/// The player's files that still differ after `plan` went in with `take`
/// and nothing carried: what a clean update offers afterwards.
pub fn left_after(plan: &UpdatePlan, take: &HashSet<String>, carry: &[CarryFile], on: &HashMap<String, OnServer>) -> Vec<String> {
    carry
        .iter()
        .filter(|c| spu::forecast(plan, take, &c.rel, on.get(&c.rel).copied().unwrap_or(OnServer::Differs)) != Carry::Same)
        .map(|c| c.rel.clone())
        .collect()
}

/// Files only the server changed that stay as they are without asking.
pub fn quiet_edits(plan: &UpdatePlan, mine: &HashSet<String>) -> Vec<String> {
    let edits: HashSet<&String> = plan.your_edits.iter().collect();
    plan.files
        .iter()
        .filter(|f| match f.action {
            FileAction::KeepYours => edits.contains(&f.rel) && !mine.contains(&f.rel),
            FileAction::KeepDropped => true,
            _ => false,
        })
        .map(|f| f.rel.clone())
        .collect()
}

/// Files where the server's and the pack's changes both end up in the file
/// without asking.
pub fn merged(plan: &UpdatePlan, mine: &HashSet<String>) -> Vec<String> {
    plan.files.iter().filter(|f| f.action == FileAction::Merge && !mine.contains(&f.rel)).map(|f| f.rel.clone()).collect()
}

/// The footer's "After update" line: "2 the server's · 12 yours · the rest
/// the pack's".
pub fn after_line(servers: usize, yours: usize) -> String {
    let mut parts = Vec::new();
    if servers > 0 {
        parts.push(format!("{servers} the server's"));
    }
    if yours > 0 {
        parts.push(format!("{yours} yours"));
    }
    if parts.is_empty() {
        return "all the pack's · undo from History".into();
    }
    parts.push("the rest the pack's".into());
    parts.join(" · ")
}

// ---- mods -------------------------------------------------------------------------------------

/// What a mod sync does to the server, counted.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ModTally {
    pub added: usize,
    pub updated: usize,
    pub removed: usize,
    /// Turned on or off there.
    pub switched: usize,
    /// Of `updated`: the server's copy is the older one.
    pub older: usize,
}

impl ModTally {
    pub fn of(diff: &[DiffEntry]) -> ModTally {
        let mut t = ModTally::default();
        for d in diff {
            match d.action {
                DiffAction::Skip => {}
                DiffAction::CopyToServer if d.server.is_none() => t.added += 1,
                DiffAction::CopyToServer => {
                    t.updated += 1;
                    t.older += usize::from(d.status == crate::model::DiffStatus::ClientNewer);
                }
                DiffAction::DeleteFromServer => t.removed += 1,
                DiffAction::DisableOnServer | DiffAction::EnableOnServer => t.switched += 1,
            }
        }
        t
    }

    /// What a sync that ran did.
    pub fn done(r: &crate::server_update::Report) -> ModTally {
        let c = &r.changes;
        // The report's own count of removed files has the old jars of
        // updated mods in it.
        ModTally { added: c.added.len(), updated: c.updated.len(), removed: c.removed.len(), switched: r.turned_off + r.turned_on, older: 0 }
    }

    pub fn sent(&self) -> usize {
        self.added + self.updated
    }

    pub fn total(&self) -> usize {
        self.sent() + self.removed + self.switched
    }

    /// "43 sent, 2 removed"
    pub fn line(&self) -> String {
        [(self.sent(), "sent"), (self.removed, "removed"), (self.switched, "turned on or off")]
            .into_iter()
            .filter(|(n, _)| *n > 0)
            .map(|(n, w)| format!("{n} {w}"))
            .collect::<Vec<_>>()
            .join(", ")
    }
}

/// The server's mods once `plan` is in, from the ones it has now: the pack's
/// jars that the player has too are known from there, the others by name.
pub fn mods_after(plan: &UpdatePlan, server: &[ModInfo], client: &[ModInfo]) -> Vec<ModInfo> {
    let bare = |f: &str| f.strip_suffix(".disabled").unwrap_or(f).to_lowercase();
    let mut out: Vec<ModInfo> = server.to_vec();
    for m in &plan.mods {
        let had = (!m.from.is_empty() && m.action != ModAction::Add)
            .then(|| out.iter().position(|s| bare(&s.file_name) == bare(&m.from)))
            .flatten()
            .map(|i| out.remove(i));
        if m.to.is_empty() {
            continue;
        }
        let mut new = match client.iter().find(|c| bare(&c.file_name) == bare(&m.to)) {
            Some(c) => c.clone(),
            None => ModInfo {
                version: String::new(),
                file_size: 0,
                ..had.clone().unwrap_or_else(|| ModInfo { mod_name: m.name.clone(), ..Default::default() })
            },
        };
        new.file_name = m.to.clone();
        new.off = had.is_some_and(|h| h.off);
        out.push(new);
    }
    out
}

// ---- running it ---------------------------------------------------------------------------------

/// What the steps need from the settings.
pub struct Ctx<'a> {
    pub host: &'a str,
    pub anyway: &'a HashSet<u64>,
    pub hidden: &'a HashSet<String>,
    /// The server's own jars the mod sync may remove, as the player saw them
    /// ([`crate::server_update::removals`]).
    pub removes: &'a HashSet<String>,
    pub java: &'a Path,
    pub panel: Option<&'a dyn crate::panel::ServerPanel>,
}

/// How a server update ended.
#[derive(Clone, Debug, Default)]
pub struct Outcome {
    /// The pack version the server is on now.
    pub to: String,
    /// The server's own jars the mod sync could remove, to try it again.
    pub removes: HashSet<String>,
    /// The player's files that went to the server.
    pub files: Vec<String>,
    /// The ones that didn't go, and why.
    pub files_failed: Vec<String>,
    /// Edited files that stayed the server's.
    pub kept_server: Vec<String>,
    /// A clean update: files edited on the server that took the pack's copy.
    pub replaced: Vec<String>,
    /// Those are known edits. Without the old server pack they are only the
    /// files that differed from the pack's.
    pub edits_known: bool,
    /// The mod sync after it: `None` when it wasn't asked for.
    pub mods: Option<Result<crate::server_update::Report, String>>,
}

impl Outcome {
    /// What went wrong after the pack update itself, if anything.
    pub fn trouble(&self) -> Option<String> {
        if let Some(Err(_)) = &self.mods {
            return Some("your mods didn't sync".into());
        }
        let failed = self.mods.as_ref().and_then(|m| m.as_ref().ok()).map_or(0, |r| r.failed.len());
        if failed > 0 {
            return Some(format!("{} didn't sync", crate::words::count(failed, "mod")));
        }
        match self.files_failed.len() {
            0 => None,
            1 => Some("1 of your settings files didn't go".into()),
            n => Some(format!("{n} of your settings files didn't go")),
        }
    }

    /// "DG is on 8.7 with your changes": only when they all got there.
    pub fn headline(&self, server: &str) -> String {
        let to = &self.to;
        match self.trouble() {
            Some(t) => format!("{server} is on {to}, but {t}"),
            None if self.mods.is_some() || !self.files.is_empty() => format!("{server} is on {to} with your changes"),
            None => format!("{server} is on {to}"),
        }
    }
}

/// Updates `server` as `plan` with `picks` says, then (`mods`) its mods to
/// the instance's. An error means the pack update itself didn't go through;
/// anything after it is in the [`Outcome`]. `expect`: the player's files
/// that should get there ([`goes_along`]); an older Hopper Server leaves
/// some out, so those are sent the way Server sync sends a config.
#[allow(clippy::too_many_arguments)]
pub fn run(
    server: &ServerInfo,
    inst: &Instance,
    plan: &ServerPlan,
    picks: &Picks,
    expect: &[String],
    mods: bool,
    ctx: &Ctx,
    job: &Job,
) -> anyhow::Result<(spu::Report, Outcome)> {
    let report = spu::apply(server, plan, picks, ctx.host, ctx.java, ctx.panel, job)?;
    let to = crate::packsections::version_tag(&plan.pack.file_name, &plan.pack.display_name);
    let mut out = Outcome { to, files: report.carried.clone(), kept_server: report.kept_server.clone(), removes: ctx.removes.clone(), ..Default::default() };
    let missed: Vec<CarryFile> = picks.carry.iter().filter(|c| expect.contains(&c.rel) && !report.carried.contains(&c.rel)).cloned().collect();
    if !missed.is_empty() {
        job.detail("Sending your settings");
        out.kept_server.retain(|r| !missed.iter().any(|m| m.rel == *r));
        let (sent, failed) = send_files(server, &inst.root, &missed);
        out.files.extend(sent);
        out.files_failed = failed;
    }
    if mods {
        out.mods = Some(sync_mods(server, inst, ctx, job));
    }
    Ok((report, out))
}

/// The mod sync of [`run`], also on its own to try it again.
pub fn sync_mods(server: &ServerInfo, inst: &Instance, ctx: &Ctx, job: &Job) -> Result<crate::server_update::Report, String> {
    job.progress(0, 0);
    crate::server_update::update_server(server, inst, ctx.host, ctx.anyway, ctx.hidden, Some(ctx.removes), ctx.java, ctx.panel, job).map_err(|e| format!("{e:#}"))
}

/// Copies the player's `files` to the server where they differ, kept in
/// History like any config sync. Returns the ones that are there now, and
/// what went wrong with the others.
pub fn send_files(server: &ServerInfo, inst_root: &Path, files: &[CarryFile]) -> (Vec<String>, Vec<String>) {
    if let Some(r) = &server.remote {
        crate::hopperd::register(&server.root, r);
    }
    let on = match spu::on_server(server, files) {
        Ok(on) => on,
        Err(e) => return (Vec::new(), files.iter().map(|f| format!("{}: {e:#}", f.rel)).collect()),
    };
    let (same, go): (Vec<&CarryFile>, Vec<&CarryFile>) = files.iter().partition(|f| on.get(&f.rel) == Some(&OnServer::Same));
    let mut sent: Vec<String> = same.into_iter().map(|f| f.rel.clone()).collect();
    let mut failed = Vec::new();
    let ops = go.iter().map(|f| crate::model::SyncOp::Copy { src: inst_root.join(&f.rel), dst: server.root.join(&f.rel) }).collect();
    let results = crate::sync::execute(ops, &server.root);
    crate::history::record(&server.root, "server", &server.root, &results);
    for dir in go.iter().filter_map(|f| f.rel.split('/').next()).collect::<HashSet<_>>() {
        crate::configdiff::forget_walk(&server.root.join(dir));
    }
    for (f, r) in go.iter().zip(&results) {
        if r.ok {
            sent.push(f.rel.clone());
        } else {
            failed.push(format!("{}: {}", f.rel, r.error.clone().unwrap_or_default()));
        }
    }
    (sent, failed)
}

/// What on the server still differs from the instance, for "Sync my
/// changes": the player's kept files and the mods.
#[derive(Clone, Debug, Default)]
pub struct Left {
    pub files: Vec<CarryFile>,
    pub mods: Vec<DiffEntry>,
}

/// Works out [`Left`] afresh, so it is right however long ago the update was.
pub fn still_different(server: &ServerInfo, inst: &Instance, anyway: &HashSet<u64>, hidden: &HashSet<String>) -> anyhow::Result<Left> {
    let mut files = spu::carry_for(&inst.root, inst.pack.as_ref().map_or(0, |p| p.file_id));
    let on = spu::on_server(server, &files)?;
    files.retain(|f| on.get(&f.rel) != Some(&OnServer::Same));
    let (client, _) = crate::rigsync::client_mods(inst, anyway)?;
    let theirs = crate::rigsync::server_mods_with_off(server)?;
    let mut mods = crate::server_update::sync_diff(&client, &theirs, hidden);
    mods.retain(|d| d.action != DiffAction::Skip);
    Ok(Left { files, mods })
}

#[cfg(test)]
#[path = "server_flow_tests.rs"]
mod tests;
