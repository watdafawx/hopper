//! The server update's screens: the update itself (clean, or keeping the
//! changes on the server and yours), "Only sync mods", and what the server
//! ended up with, where the changes still missing can be sent too.

use super::*;
use gpui_kit::component::checkbox::Checkbox;
use hopper::file_age::Age;
use hopper::model::{DiffAction, DiffEntry, ModInfo};
use hopper::packdiff::ModChange;
use hopper::packsections::{self as ps, Folder, Sections};
use hopper::server_flow::{self as sf, Left, ModTally, Outcome, PackOn, Side, Standing};
use hopper::server_pack_update::{self as spu, CarryFile, OnServer};

/// Why a comparison failed.
#[derive(Clone)]
pub(super) struct PlanFail {
    pub text: String,
    /// The pack version has no server pack: only the mods can go.
    pub no_pack: bool,
}

impl PlanFail {
    pub fn of(e: &anyhow::Error) -> PlanFail {
        PlanFail { text: format!("{e:#}"), no_pack: e.downcast_ref::<spu::NoServerPack>().is_some() }
    }
}

/// "The server couldn't be compared: <why>.", or the plain sentences for a
/// network error.
fn because(what: &str, e: &str) -> String {
    use hopper::plain_error::{is_raw, plain};
    if is_raw(e) { format!("{what}. {}", plain(e)) } else { format!("{what}: {}.", e.trim_end_matches('.')) }
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Screen {
    #[default]
    Update,
    ModsOnly,
    Done,
}

/// Picks for one pack version: put back after a failed try, or when the
/// player comes back from "Clean update".
#[derive(Clone, Default)]
pub(super) struct Saved {
    pack: u64,
    take: HashSet<String>,
    mine: HashSet<String>,
    keep_needed: HashSet<String>,
    reset_versions: bool,
}

/// How the player's pack and the server stand, read when the dialog opens.
/// It doesn't need the comparison, so "Only sync mods" works without one.
#[derive(Clone)]
struct Known {
    on: Option<PackOn>,
    standing: Standing,
    /// The files the player's own pack update kept, and how the server's
    /// copies compare.
    carry: Vec<CarryFile>,
    states: HashMap<String, OnServer>,
    client: Vec<ModInfo>,
    theirs: Vec<ModInfo>,
    /// (the server's, the pack's) NeoForge, when they differ.
    loader: Option<(String, String)>,
}

#[derive(Default)]
pub(super) struct Flow {
    screen: Screen,
    scrolls: [ScrollHandle; 4],
    /// Files that take the player's own copy.
    pub mine: HashSet<String>,
    /// "Bring my changes along".
    bring: bool,
    known: Option<Result<Known, String>>,
    asks: Sections,
    sides: HashMap<String, Vec<Side>>,
    /// The player's files the update writes to the server.
    goes: Vec<String>,
    /// The mod sync after the update.
    mods: Vec<DiffEntry>,
    saved: Option<Saved>,
    open: HashSet<&'static str>,
    outcome: Option<Outcome>,
    left: Option<Result<Left, String>>,
    tick_files: bool,
    tick_mods: bool,
    /// "Sync my changes", while it runs.
    sync_job: Option<u64>,
    _store: Option<Subscription>,
}

impl Flow {
    /// Whether `rel` can take side `v` (see `UpdatePreview::pick_of`).
    pub fn has_side(&self, rel: &str, v: usize) -> bool {
        self.options(rel).iter().any(|o| o.0 == v)
    }

    pub fn options(&self, rel: &str) -> Vec<(usize, &'static str)> {
        self.sides
            .get(rel)
            .into_iter()
            .flatten()
            .map(|s| match s {
                Side::Server => (0, "Server's"),
                Side::Mine => (3, "Mine"),
                Side::Pack => (1, "Pack's"),
            })
            .collect()
    }
}

/// Finished server updates by job, so the task list opens their last screen.
static OUTCOMES: std::sync::Mutex<Option<HashMap<u64, (ServerTarget, Outcome)>>> = std::sync::Mutex::new(None);

fn outcomes<T>(f: impl FnOnce(&mut HashMap<u64, (ServerTarget, Outcome)>) -> T) -> T {
    let mut g = OUTCOMES.lock().unwrap_or_else(|e| e.into_inner());
    f(g.get_or_insert_with(HashMap::new))
}

pub(super) fn has_outcome(id: u64) -> bool {
    outcomes(|m| m.contains_key(&id))
}

/// Opens the last screen of the server update job `id`, when it has one.
pub(super) fn reopen_outcome(store: &Entity<Store>, id: u64, window: &mut Window, cx: &mut App) -> bool {
    let Some((t, o)) = outcomes(|m| m.get(&id).cloned()) else { return false };
    let ticks = o.mods.is_none();
    show_with(store.clone(), t, None, Some((o, ticks)), window, cx);
    true
}

/// "8.7" of a pack version.
fn tag(f: &cf::File) -> String {
    ps::version_tag(&f.file_name, &f.display_name)
}

/// What the steps need from the settings, to take to a job.
struct Needs {
    host: String,
    anyway: HashSet<u64>,
    hidden: HashSet<String>,
    /// The server's own jars that may go (see [`sf::Ctx`]).
    removes: HashSet<String>,
    java: PathBuf,
    panel: Option<Box<dyn hopper::panel::ServerPanel>>,
}

impl Needs {
    /// `mods`: the mod sync the player sees.
    fn of(s: &Store, server: &ServerInfo, mods: &[DiffEntry]) -> Needs {
        let st = s.settings();
        let hidden = st.never_for(&server.root);
        Needs {
            host: st.server_host.clone(),
            anyway: st.sync_anyway.clone(),
            removes: hopper::server_update::removals(mods, &hidden),
            hidden,
            java: hopper::launch::installer_java(std::path::Path::new(&st.launcher_dir)),
            panel: hopper::panel::for_server(st, server),
        }
    }

    fn ctx(&self) -> sf::Ctx<'_> {
        sf::Ctx { host: &self.host, anyway: &self.anyway, hidden: &self.hidden, removes: &self.removes, java: &self.java, panel: self.panel.as_deref() }
    }
}

// ---- state ------------------------------------------------------------------------------------

impl UpdatePreview {
    /// Whether the server has a pack of the player's to bring changes from:
    /// through the web panel's own instance there's none.
    fn paired(&self) -> bool {
        self.server.as_ref().is_some_and(|t| t.inst.root != t.server.root)
    }

    fn known(&self) -> Option<&Known> {
        self.flow.known.as_ref()?.as_ref().ok()
    }

    /// The kept files, when they belong to the version the server goes to.
    fn carry(&self) -> &[CarryFile] {
        let same = self.server.as_ref().is_some_and(|t| {
            let pack = t.splan.as_ref().map(|p| p.pack.id);
            pack.is_some() && pack == t.inst.pack.as_ref().map(|p| p.file_id)
        });
        self.known().filter(|_| same).map_or(&[], |k| &k.carry)
    }

    /// Reads how the player's pack and the server stand, beside the
    /// comparison.
    fn load_known(&mut self, cx: &mut Context<Self>) {
        self.flow.known = None;
        let Some(t) = &self.server else { return };
        let (server, inst) = (t.server.clone(), t.inst.clone());
        let anyway = self.store.read(cx).settings().sync_anyway.clone();
        let paired = self.paired();
        cx.spawn(async move |this, cx| {
            let r = cx
                .background_spawn(async move {
                    let on = sf::pack_on(&server)?;
                    let standing = sf::standing(inst.pack.as_ref(), on.as_ref());
                    let mut k = Known {
                        on,
                        standing,
                        carry: Vec::new(),
                        states: HashMap::new(),
                        client: Vec::new(),
                        theirs: Vec::new(),
                        loader: None,
                    };
                    if paired {
                        k.carry = spu::carry_for(&inst.root, inst.pack.as_ref().map_or(0, |p| p.file_id));
                        k.states = spu::on_server(&server, &k.carry)?;
                        k.client = hopper::rigsync::client_mods(&inst, &anyway)?.0;
                        k.theirs = hopper::rigsync::server_mods_with_off(&server)?;
                        k.loader = hopper::server_update::server_neoforge(&server.root)
                            .zip(inst.loader.strip_prefix("neoforge-").map(str::to_string))
                            .filter(|(a, b)| a != b);
                    }
                    anyhow::Ok(k)
                })
                .await
                .map_err(|e| format!("{e:#}"));
            this.update(cx, |this, cx| {
                this.flow.known = Some(r);
                this.flow_sections();
                this.flow_mods(cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// The comparison is in: the picks the player had, then the lists.
    pub(super) fn server_loaded(&mut self, cx: &mut Context<Self>) {
        // Switched while it was still comparing, to what this server can't
        // do from that comparison.
        if self.needs_other_plan() {
            self.compare = !self.compare;
            self.plan_server(cx);
            return;
        }
        self.flow.mine.clear();
        self.flow.open.clear();
        let pack = self.server.as_ref().and_then(|t| t.splan.as_ref()).map(|p| p.pack.id);
        if !self.clean
            && let Some(s) = self.flow.saved.take().filter(|s| Some(s.pack) == pack)
        {
            self.take = s.take;
            self.flow.mine = s.mine;
            self.keep_needed = s.keep_needed;
            if s.reset_versions != self.reset_versions {
                self.pick_versions(s.reset_versions, cx);
            }
        }
        self.flow_sections();
        self.flow_mods(cx);
    }

    fn save_picks(&self) -> Option<Saved> {
        let pack = self.server.as_ref()?.splan.as_ref()?.pack.id;
        Some(Saved {
            pack,
            take: self.take.clone(),
            mine: self.flow.mine.clone(),
            keep_needed: self.keep_needed.clone(),
            reset_versions: self.reset_versions,
        })
    }

    /// The files that ask, and the copies each can take.
    fn flow_sections(&mut self) {
        let Some(Ok(plan)) = &self.plan else { return };
        // One the server has already is nothing to pick.
        let same = |rel: &String| self.known().is_some_and(|k| k.states.get(rel) == Some(&OnServer::Same));
        let rels: HashSet<String> = self.carry().iter().map(|c| c.rel.clone()).filter(|r| !same(r)).collect();
        let asks = sf::asks(plan, &rels);
        let sides = asks.settings.iter().chain(asks.content_rels()).map(|r| (r.clone(), sf::sides(plan, r, &rels))).collect();
        self.flow.asks = asks;
        self.flow.sides = sides;
        self.flow_changed();
    }

    /// The picks as the update gets them.
    fn server_picks(&self) -> Option<spu::Picks> {
        let Some(Ok(_)) = &self.plan else { return None };
        let mut p = if self.clean {
            spu::Picks { take: self.take.clone(), ..Default::default() }
        } else {
            sf::picks(&self.take, &self.flow.mine, self.flow.bring && self.paired(), self.carry())
        };
        p.keep = self.keep_needed.clone();
        p.reset_versions = self.reset_versions;
        Some(p)
    }

    /// A file's pick changed: which of the player's files go along.
    pub(super) fn flow_changed(&mut self) {
        if self.server.is_none() {
            return;
        }
        let Some(picks) = self.server_picks() else { return };
        let (Some(Ok(plan)), Some(k)) = (&self.plan, self.known()) else { return };
        self.flow.goes = sf::goes_along(plan, &picks, &k.states);
    }

    /// The mod sync that would follow: from what the server has once the
    /// update is in.
    pub(super) fn flow_mods(&mut self, cx: &mut Context<Self>) {
        let Some(t) = &self.server else { return };
        let hidden = &self.store.read(cx).settings().never_for(&t.server.root);
        let (Some(k), Some(picks)) = (self.known(), self.server_picks()) else { return };
        let Some(p) = self.server.as_ref().and_then(|t| t.splan.as_ref()) else { return };
        let after = sf::mods_after(&p.picked(&picks).plan, &k.theirs, &k.client);
        let mods = work(hopper::server_update::sync_diff(&k.client, &after, hidden));
        self.diff_icons(&mods, cx);
        self.flow.mods = mods;
    }

    fn diff_icons(&self, mods: &[DiffEntry], cx: &mut Context<Self>) {
        self.store.update(cx, |s, _| {
            for m in mods.iter().filter_map(|d| d.client.as_ref()).filter(|m| !m.icon.is_empty()) {
                s.want_image(&m.icon);
            }
        });
    }

    /// Whether the comparison isn't one the picked way of updating can use.
    fn needs_other_plan(&self) -> bool {
        let quick = self.clean && self.server.as_ref().is_some_and(|t| t.clean_quick);
        self.compare == quick
    }

    /// Both ways use the same comparison (but for an older Hopper Server);
    /// the picks made so far wait for the way back.
    fn server_clean(&mut self, on: bool, cx: &mut Context<Self>) {
        if self.clean == on {
            return;
        }
        if on && let Some(s) = self.save_picks() {
            self.flow.saved = Some(s);
        }
        self.clean = on;
        self.flow.scrolls[1].set_offset(Default::default());
        let plan = self.server.as_ref().and_then(|t| t.splan.as_ref()).map(|p| p.plan.clone());
        if let Some(p) = plan {
            if self.needs_other_plan() {
                self.drop_comparison(cx);
            }
            self.reset_versions = false;
            self.plan = Some(Ok(p.clone()));
            self.loaded(&p, cx);
        }
        cx.notify();
    }

    /// The comparison this dialog followed isn't wanted any more.
    fn drop_comparison(&mut self, cx: &mut Context<Self>) {
        if let Some(old) = self.server.as_mut().and_then(|t| t.job.take()) {
            server_reviews(|m| m.remove(&old));
            self.store.read(cx).jobs().cancel(old);
        }
    }

    /// "Try again" or "Compare again": both reads from the start.
    fn server_again(&mut self, cx: &mut Context<Self>) {
        self.drop_comparison(cx);
        if let Some(s) = self.save_picks() {
            self.flow.saved = Some(s);
        }
        self.plan_server(cx);
        self.load_known(cx);
        cx.notify();
    }

    /// A file's lines: the server's copy against the pack's (a Hopper
    /// Server's plan lives there, so it is asked) and the player's. Whether
    /// this took care of it.
    pub(super) fn server_diff(&mut self, rel: &str, cx: &mut Context<Self>) -> bool {
        let Some(t) = &self.server else { return false };
        let server = t.via.as_ref().unwrap_or(&t.server).clone();
        let plan_id = t.splan.as_ref().and_then(|p| p.plan_id.clone());
        let plan = match &self.plan {
            Some(Ok(p)) if server.remote.is_none() => Some(p.clone()),
            _ => None,
        };
        let rel = rel.to_string();
        let pack = self.flow.has_side(&rel, 1);
        let mine = self.flow.has_side(&rel, 3).then(|| self.carry().iter().find(|c| c.rel == rel).map(|c| c.text.clone())).flatten();
        self.diffs.insert(rel.clone(), Some("Reading the lines…".into()));
        cx.notify();
        let r2 = rel.clone();
        cx.spawn(async move |this, cx| {
            let d = cx
                .background_spawn(async move {
                    let pack = match (&server.remote, plan_id, plan) {
                        _ if !pack => None,
                        (Some(r), Some(id), _) => hopper::hopperd::Client::for_remote(r)?.pack_diff(&r.id, &id, &r2)?,
                        (Some(_), None, _) => return Ok(Some("This server needs a newer Hopper Server to show the lines.".into())),
                        (None, _, Some(p)) => p.diff(&server.root, &r2)?,
                        _ => None,
                    };
                    sf::lines(&server, &r2, pack, mine.as_deref())
                })
                .await
                .unwrap_or_else(|e: anyhow::Error| Some(because("The lines couldn't be read", &format!("{e:#}"))));
            this.update(cx, |this, cx| {
                // Closed meanwhile: it stays closed.
                if let Some(slot) = this.diffs.get_mut(&rel) {
                    *slot = d;
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
        true
    }

    /// The update job runs (its progress takes the dialog's place).
    fn updating(&self, cx: &App) -> Option<hopper::jobs::JobState> {
        let id = self.server.as_ref()?.apply?;
        self.store.read(cx).job_state(id).filter(|j| !j.done)
    }

    /// NeoForge and the pack's files can't change under a running server.
    fn running(&self, cx: &App) -> bool {
        self.server.as_ref().is_some_and(|t| crate::rigsync::server_online(self.store.read(cx), None, &t.server.root))
    }

    /// Whether "Update server" can go.
    fn ready(&self, cx: &App) -> bool {
        let known = !self.paired() || self.clean || !self.flow.bring || matches!(self.flow.known, Some(Ok(_)));
        known && matches!(self.plan, Some(Ok(_))) && self.server.as_ref().is_some_and(|t| t.splan.is_some() && t.apply.is_none()) && !self.running(cx)
    }

    // ---- running it -----------------------------------------------------------------------------

    /// Starts the update. The dialog stays, shows how far it is, then what
    /// came of it; closed, the task list opens it again.
    fn apply_server(view: &Entity<Self>, cx: &mut App) {
        let v = view.read(cx);
        if !v.ready(cx) {
            return;
        }
        let (Some(t), Some(picks), Some(saved)) = (&v.server, v.server_picks(), v.save_picks()) else { return };
        let Some(p) = t.splan.clone() else { return };
        if let Some(id) = t.job {
            server_reviews(|m| m.remove(&id));
        }
        let shown = ServerTarget { retry: None, ..t.clone() };
        // Applied where it was compared.
        let server = t.via.clone().unwrap_or_else(|| t.server.clone());
        let paired = v.paired();
        let (clean, bring) = (v.clean, v.flow.bring);
        let goes = if clean { Vec::new() } else { v.flow.goes.clone() };
        let along = paired && bring && !clean;
        // What stayed or went without being in the report.
        let stayed: Vec<String> = if clean {
            Vec::new()
        } else {
            let a = &v.flow.asks;
            a.settings.iter().chain(a.content_rels()).filter(|r| v.pick_of(r) == 0).cloned().collect()
        };
        let replaced: Vec<String> =
            if clean { p.plan.replaced_edits(&picks.take) } else { Vec::new() };
        let again = Retry { picks: saved, clean, bring, job: 0, error: String::new() };
        let s = v.store.read(cx);
        let needs = Needs::of(s, &server, &v.flow.mods);
        let (shown_root, to_v) = (shown.server.root.clone(), hopper::instance_ops::pack_version_label(&p.plan.file.file_name));
        let failed = ServerTarget { apply: None, ..shown.clone() };
        let name = shown.server.name.clone();
        let id = s.spawn_job_id(format!("{} → {}", server.name, p.plan.file.display_name), move |job| {
            job.announce();
            let to = hopper::instance_ops::pack_version_label(&p.plan.file.file_name);
            let done_title = hopper::jobs::pack_done_title(&name, &to, p.from_file_id, p.plan.file.id);
            job.toast(done_title, format!("{name} didn't update"));
            let inst = failed.inst.clone();
            let r = sf::run(&server, &inst, &p, &picks, &goes, along, &needs.ctx(), job);
            applying(|m| m.remove(&job.id()));
            let (r, mut out) = match r {
                Ok(r) => r,
                // The same plan and picks wait for the next try.
                Err(e) => {
                    let error = format!("{e:#}");
                    let retry = Some(Retry { job: job.id(), error, ..again });
                    retries(|m| m.insert(failed.server.root.clone(), ServerTarget { retry, ..failed }));
                    return Err(e);
                }
            };
            retries(|m| m.remove(&failed.server.root));
            for rel in stayed {
                if !out.kept_server.contains(&rel) {
                    out.kept_server.push(rel);
                }
            }
            (out.replaced, out.edits_known) = (replaced, p.plan.base_known);
            let trouble = out.trouble();
            if paired && inst.pack.as_ref().is_some_and(|i| i.file_id == p.pack.id) {
                spu::set_left_out(&inst.root, &failed.server.root, p.pack.id, !along || trouble.is_some());
            }
            job.detail(r.summary());
            match &trouble {
                // Never a plain "updated" when part of it didn't get there.
                Some(_) => job.toast_info(out.headline(&name), ""),
                None => {}
            }
            job.toast_body(format!("{}.", r.summary().trim_end_matches('.')), None);
            if let Some(b) = &r.backups {
                job.note(format!("Replaced and removed files: {}", b.display()));
            }
            job_notes(&out, job);
            outcomes(|m| {
                // One per server: an older update's screen is out of date.
                m.retain(|_, (t, _)| t.server.root != failed.server.root);
                m.insert(job.id(), (ServerTarget { job: None, ..failed }, out))
            });
            Ok(crate::store::Msg::ServersChanged)
        });
        s.note_pack_job(&shown_root, id, if to_v.is_empty() { "Updating".into() } else { format!("Updating to {to_v}") });
        applying(|m| m.insert(id, ServerTarget { apply: Some(id), ..shown }));
        view.update(cx, |v, cx| {
            if let Some(t) = v.server.as_mut() {
                t.apply = Some(id);
                t.retry = None;
            }
            v.follow_apply(cx);
        });
    }

    /// Redraws while the update runs, then shows how it ended.
    fn follow_apply(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.server.as_ref().and_then(|t| t.apply) else { return };
        self.when_done(id, cx, move |this, cx| {
            if let Some((_, o)) = outcomes(|m| m.get(&id).cloned()) {
                let ticks = o.mods.is_none() && this.flow_wants_rest();
                this.show_outcome(o, ticks, cx);
            } else {
                // Not through: the same picks, ready for the next try.
                let retry = retry_of(id).and_then(|t| t.retry);
                if let Some(t) = this.server.as_mut() {
                    t.apply = None;
                    t.retry = retry;
                }
                // Why is told at the top.
                this.flow.scrolls[1].set_offset(Default::default());
            }
            cx.notify();
        });
    }

    /// After a clean update the rest is offered ticked; the player who had
    /// unticked "Bring my changes along" already said no.
    fn flow_wants_rest(&self) -> bool {
        self.clean || self.flow.bring
    }

    /// Redraws until job `id` ends, then runs `then`.
    fn when_done(&mut self, id: u64, cx: &mut Context<Self>, then: impl FnOnce(&mut Self, &mut Context<Self>) + 'static) {
        cx.spawn(async move |this, cx| {
            loop {
                let done = this.update(cx, |this, cx| {
                    cx.notify();
                    this.store.read(cx).job_state(id).is_none_or(|j| j.done)
                });
                match done {
                    Ok(false) => cx.background_executor().timer(std::time::Duration::from_millis(300)).await,
                    Ok(true) => break,
                    Err(_) => return,
                }
            }
            this.update(cx, then).ok();
        })
        .detach();
    }

    fn show_outcome(&mut self, o: Outcome, ticks: bool, cx: &mut Context<Self>) {
        let rest = self.paired() && o.mods.is_none();
        self.peek = None;
        self.flow.screen = Screen::Done;
        self.flow.open.clear();
        self.flow.outcome = Some(o);
        self.flow.sync_job = None;
        (self.flow.tick_files, self.flow.tick_mods) = (ticks, ticks);
        if rest {
            self.load_left(cx);
        }
        cx.notify();
    }

    /// What still differs from the player's pack, worked out afresh.
    fn load_left(&mut self, cx: &mut Context<Self>) {
        self.flow.left = None;
        let Some(t) = &self.server else { return };
        let (server, inst) = (t.server.clone(), t.inst.clone());
        let st = self.store.read(cx).settings();
        let (anyway, hidden) = (st.sync_anyway.clone(), st.never_for(&server.root));
        cx.spawn(async move |this, cx| {
            let r = cx
                .background_spawn(async move {
                    let left = sf::still_different(&server, &inst, &anyway, &hidden)?;
                    if left.files.is_empty() && left.mods.is_empty() {
                        spu::set_left_out(&inst.root, &server.root, inst.pack.as_ref().map_or(0, |p| p.file_id), false);
                    }
                    anyhow::Ok(left)
                })
                .await
                .map_err(|e| format!("{e:#}"));
            this.update(cx, |this, cx| {
                if let Ok(l) = &r {
                    this.diff_icons(&l.mods, cx);
                }
                this.flow.left = Some(r);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Sends the player's `files` and (`mods`) the mods to the updated
    /// server: "Sync my changes", or again what didn't get there.
    fn sync_rest(&mut self, files: Vec<CarryFile>, mods: bool, cx: &mut Context<Self>) {
        let Some(t) = self.server.clone() else { return };
        let Some(before) = self.flow.outcome.clone() else { return };
        let s = self.store.read(cx);
        let needs = match &self.flow.left {
            Some(Ok(l)) => Needs::of(s, &t.server, &l.mods),
            // Trying again: what the first try was allowed to remove.
            _ => Needs { removes: before.removes.clone(), ..Needs::of(s, &t.server, &[]) },
        };
        let id = s.spawn_job_id(format!("Syncing your changes to {}", t.server.name), move |job| {
            job.announce();
            let name = t.server.name.clone();
            let mut out = Outcome { removes: needs.removes.clone(), ..before };
            if !files.is_empty() {
                job.detail("Sending your settings");
                let (sent, failed) = sf::send_files(&t.server, &t.inst.root, &files);
                out.files.retain(|f| !sent.contains(f));
                out.files.extend(sent);
                out.kept_server.retain(|r| !out.files.contains(r));
                out.files_failed = failed;
            }
            if mods {
                out.mods = Some(sf::sync_mods(&t.server, &t.inst, &needs.ctx(), job));
            }
            let trouble = out.trouble();
            let pack = t.inst.pack.as_ref().map_or(0, |p| p.file_id);
            spu::set_left_out(&t.inst.root, &t.server.root, pack, trouble.is_some());
            job.toast(out.headline(&name), format!("{name} didn't get your changes"));
            job_notes(&out, job);
            if let Some(Ok(r)) = &out.mods {
                job.detail(r.summary());
            }
            outcomes(|m| {
                m.retain(|_, (o, _)| o.server.root != t.server.root);
                m.insert(job.id(), (t, out))
            });
            Ok(crate::store::Msg::ServersChanged)
        });
        self.flow.sync_job = Some(id);
        self.when_done(id, cx, move |this, cx| {
            this.flow.sync_job = None;
            if let Some((_, o)) = outcomes(|m| m.get(&id).cloned()) {
                this.show_outcome(o, false, cx);
            }
        });
        cx.notify();
    }
}

/// What a finished update says in the task list.
fn job_notes(out: &Outcome, job: &hopper::jobs::Job) {
    if !out.files.is_empty() {
        job.note(format!("Your settings on the server now: {}.", spu::file_names(&out.files)));
    }
    if !out.kept_server.is_empty() {
        job.note(format!("Stayed the server's: {}.", spu::file_names(&out.kept_server)));
    }
    for f in &out.files_failed {
        job.note(f.clone());
    }
    match &out.mods {
        Some(Ok(r)) => {
            job.note(format!("Mods: {}", r.summary()));
            for f in &r.failed {
                job.note(f.clone());
            }
        }
        Some(Err(e)) => job.note(format!("Your mods didn't sync: {e}")),
        None => {}
    }
}

/// The rows of a mod sync that do something.
fn work(mut d: Vec<DiffEntry>) -> Vec<DiffEntry> {
    d.retain(|d| d.action != DiffAction::Skip);
    d
}

// ---- what it looks like -----------------------------------------------------------------------

impl UpdatePreview {
    /// A line with a note under it, and a list it opens.
    #[allow(clippy::too_many_arguments)]
    fn fold(
        &self,
        key: &'static str,
        icon: IconName,
        color: Hsla,
        title: String,
        note: Option<String>,
        list: Option<&dyn Fn(&Self, &mut Context<Self>) -> AnyElement>,
        cx: &mut Context<Self>,
    ) -> Div {
        let open = list.is_some().then(|| self.flow.open.contains(key));
        let body = v_flex().w_full().min_w_0().child(div().child(title)).children(note.map(|n| widgets::fine_print(n, cx)));
        let row = widgets::summary_row(SharedString::from(format!("sf-{key}")), icon, color, body, open, cx).when(open.is_some(), |r| {
            r.on_click(cx.listener(move |this, _, _, cx| {
                if !this.flow.open.remove(key) {
                    this.flow.open.insert(key);
                }
                cx.notify();
            }))
        });
        let list = list.filter(|_| open == Some(true)).map(|l| l(self, cx));
        v_flex().child(row).children(list)
    }

    /// The mods a sync sends, removes or switches.
    fn diff_list(&self, id: &str, mods: &[DiffEntry], cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let (success, info, danger, muted) = (theme.success, theme.info, theme.danger, theme.muted_foreground);
        let mut rows: Vec<_> = mods
            .iter()
            .filter_map(|d| {
                let file = |m: &Option<ModInfo>| m.as_ref().map_or(String::new(), |m| m.file_name.clone());
                let (mine, theirs) = (file(&d.client), file(&d.server));
                let (order, chip, detail) = match d.action {
                    DiffAction::Skip => return None,
                    DiffAction::CopyToServer if d.server.is_none() => (0, ("New", success), mine.clone()),
                    DiffAction::CopyToServer => (1, ("Updated", info), format!("{theirs}  →  {mine}")),
                    DiffAction::DeleteFromServer => (2, ("Removed", danger), theirs.clone()),
                    DiffAction::DisableOnServer => (3, ("Turned off", muted), theirs.clone()),
                    DiffAction::EnableOnServer => (3, ("Turned on", muted), theirs.clone()),
                };
                let known = d.client.as_ref().or(d.server.as_ref());
                let m = ModChange {
                    name: d.mod_name.clone(),
                    from: theirs,
                    to: mine,
                    project: known.map_or(0, |m| m.project_id),
                    icon: known.map_or(String::new(), |m| m.icon.clone()),
                    ..Default::default()
                };
                Some((order, (m, chip, detail)))
            })
            .collect();
        rows.sort_by_key(|(o, r)| (*o, r.0.name.to_lowercase()));
        widgets::expand_area(cx).child(self.mod_rows(id, rows.into_iter().map(|r| r.1).collect(), cx)).into_any_element()
    }

    /// A yellow line with the warning triangle.
    fn warn(text: impl Into<SharedString>, cx: &App) -> Div {
        let warning = cx.theme().warning;
        h_flex()
            .items_start()
            .gap_2()
            .text_sm()
            .text_color(crate::theme::ink(warning))
            .child(Icon::new(IconName::TriangleAlert).small().flex_none().mt_0p5())
            .child(div().flex_1().min_w_0().child(text.into()))
    }

    fn heading(text: &'static str) -> Div {
        div().text_sm().font_semibold().child(text)
    }

    fn boxed(cx: &App) -> Div {
        let theme = cx.theme();
        v_flex().px_3().py_2p5().rounded(theme.radius).border_1().border_color(theme.border)
    }

    fn waiting(text: &'static str, cx: &App) -> Div {
        h_flex().gap_2().py_1().child(Spinner::new().small()).child(widgets::caption(text, cx))
    }

    fn server_name(&self) -> String {
        self.server.as_ref().map_or(String::new(), |t| t.server.name.clone())
    }

    /// The version the server goes to, as people say it.
    fn going_to(&self) -> Option<(u64, String)> {
        let t = self.server.as_ref()?;
        if let Some(p) = &t.splan {
            return Some((p.pack.id, tag(&p.pack)));
        }
        let picked = t.targets.get(t.pick).or(t.latest.as_ref().filter(|_| t.pick == 0));
        match (picked, &t.inst.pack) {
            (Some(f), _) => Some((f.id, tag(f))),
            (None, Some(p)) => Some((p.file_id, sf::pack_label(p))),
            _ => None,
        }
    }

    fn server_title(&self) -> String {
        let name = self.server_name();
        match self.flow.screen {
            Screen::Done => self.flow.outcome.as_ref().map_or(name.clone(), |o| o.headline(&name)),
            Screen::ModsOnly => format!("Only sync mods to {name}?"),
            Screen::Update => {
                let Some((id, to)) = self.going_to().filter(|g| !g.1.is_empty()) else { return format!("Update {name}") };
                match self.known().and_then(|k| k.on.as_ref()).map(|o| Age::of_id(id).cmp(&Age::of_id(o.file_id))) {
                    Some(std::cmp::Ordering::Less) => format!("Roll {name} back to {to}"),
                    _ => format!("Update {name} to {to}"),
                }
            }
        }
    }

    /// "Your pack is on 8.7. DG is still on 8.5."
    fn versions_text(&self) -> String {
        let Some(t) = &self.server else { return String::new() };
        let (name, k) = (&t.server.name, self.known());
        let on = k.and_then(|k| k.on.as_ref()).map_or(String::new(), |o| o.label.clone());
        let pack = t.inst.pack.as_ref().map(sf::pack_label).unwrap_or_default();
        if !self.paired() {
            let on = if on.is_empty() { pack } else { on };
            return if on.is_empty() { String::new() } else { format!("{name} is on {on}.") };
        }
        match k {
            None => format!("Your pack is on {pack}."),
            Some(_) if self.flow.screen == Screen::ModsOnly && !on.is_empty() => format!("Your pack is on {pack}. {name} stays on {on}."),
            Some(k) => sf::versions_line(name, &pack, &on, k.standing),
        }
    }

    /// [`Self::versions_text`], wrapped: the version the server is on comes
    /// after its name, so a long name must not cut it off.
    fn versions_line(&self, cx: &App) -> Div {
        div().text_sm().text_color(cx.theme().muted_foreground).child(self.versions_text())
    }

    pub(super) fn render_server(&mut self, total_h: Pixels, cx: &mut Context<Self>) -> AnyElement {
        let peek = self.peek_column(total_h, cx);
        let (ix, head, body) = match self.flow.screen {
            Screen::Update if self.updating(cx).is_some() => (0, None, self.busy_body(cx)),
            Screen::Update => (1, Some(self.update_head(cx)), self.update_body(cx)),
            Screen::ModsOnly => (2, None, self.mods_only_body(cx)),
            Screen::Done => (3, None, self.done_body(cx)),
        };
        let scroll = &self.flow.scrolls[ix];
        let main = v_flex()
            .flex_1()
            .min_w_0()
            // As tall as what it shows; past the window the list scrolls.
            .max_h(total_h)
            .gap_3()
            .children(head)
            // Not `overflow_y_scrollbar`: that one fills its parent, which has
            // no height of its own here.
            .child(
                // The scrollbar is in the dialog's own side margin, off the
                // rows' arrows.
                v_flex()
                    .relative()
                    .min_h_0()
                    .mr(rems(-0.875))
                    .child(div().id(("sf-body", ix)).min_h_0().pr(rems(0.875)).overflow_y_scroll().track_scroll(scroll).child(body))
                    .vertical_scrollbar(scroll),
            );
        h_flex().items_start().gap_4().child(main).children(peek).into_any_element()
    }

    fn update_head(&self, cx: &mut Context<Self>) -> AnyElement {
        let seg = widgets::Segmented::new("server-mode")
            .selected_index(if self.clean { 0 } else { 1 })
            .child(widgets::SegItem::new().label("Clean update"))
            .child(widgets::SegItem::new().label("Keep changes"))
            .on_click(cx.listener(|this, ix: &usize, _, cx| this.server_clean(*ix == 0, cx)));
        v_flex()
            .flex_none()
            .gap_3()
            .child(
                h_flex()
                    .gap_3()
                    .child(self.versions_line(cx).flex_1().min_w_0())
                    .child(div().flex_none().child(seg)),
            )
            .child(self.tabs(cx))
            .into_any_element()
    }

    /// A job's progress in place of the lists.
    fn progress(id: u64, text: String, p: Option<f32>, foot: &'static str, cx: &App) -> AnyElement {
        v_flex()
            .gap_2()
            .py_3()
            .child(h_flex().gap_2().child(Spinner::new().small()).child(div().text_sm().min_w_0().truncate().child(text)))
            .child(
                gpui_kit::component::progress::Progress::new(ElementId::Name(format!("server-pack-bar-{id}").into()))
                    .loading(p.is_none())
                    .value(p.unwrap_or(0.) * 100.),
            )
            .child(
                h_flex()
                    .items_start()
                    .gap_2()
                    .pt_1()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child(Icon::new(IconName::Info).xsmall().flex_none().mt_0p5())
                    .child(div().flex_1().min_w_0().child(foot)),
            )
            .into_any_element()
    }

    fn busy_body(&self, cx: &App) -> AnyElement {
        let j = self.updating(cx);
        let id = j.as_ref().map_or(0, |j| j.id);
        let (text, p) = j.map_or((String::new(), None), |j| (j.busy_detail(), j.progress));
        let foot = "You can close this window: the update keeps going. Open it again from the task list (the download icon, top right).";
        Self::progress(id, text, p, foot, cx)
    }

    fn update_body(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = self.server.as_ref();
        let plan = match &self.plan {
            _ if self.tab == 0 => return self.whats_new(cx),
            None => {
                let (text, p) = t.and_then(|t| t.status.clone()).unwrap_or_else(|| ("Finding the server pack".into(), None));
                let foot = "You can close this window: comparing keeps going. Open it again from the task list (the download icon, top right).";
                return Self::progress(t.and_then(|t| t.job).unwrap_or(0), text, p, foot, cx);
            }
            Some(Err(e)) => return self.failed_body(e, cx),
            Some(Ok(p)) => p,
        };
        let body = if self.clean { self.clean_body(plan, cx) } else { self.keep_body(plan, cx) };
        v_flex().gap_3p5().children(self.notes(cx)).child(body).into_any_element()
    }

    /// No comparison: why, and what can still be done.
    fn failed_body(&self, e: &str, cx: &mut Context<Self>) -> AnyElement {
        let no_pack = self.server.as_ref().is_some_and(|t| t.no_pack);
        let warning = cx.theme().warning;
        if no_pack {
            let to = self.going_to().map_or("this version".into(), |g| g.1);
            let paired = self.paired();
            let text = format!(
                "The author hasn't published a server pack for {to} yet.{}",
                if paired { " You can only sync mods for now." } else { "" }
            );
            return widgets::notice_bar(warning, IconName::TriangleAlert, cx)
                .child(widgets::notice_text(text))
                .when(paired, |b| {
                    b.child(
                        Button::new("sf-mods-go")
                            .small()
                            .outline()
                            .label("Only sync mods")
                            .on_click(cx.listener(|this, _, _, cx| this.go_mods_only(cx))),
                    )
                })
                .into_any_element();
        }
        widgets::notice_bar(warning, IconName::TriangleAlert, cx)
            .child(widgets::notice_text(because("The server couldn't be compared", e)))
            .child(Button::new("sf-again").small().outline().label("Try again").on_click(cx.listener(|this, _, _, cx| this.server_again(cx))))
            .into_any_element()
    }

    fn go_mods_only(&mut self, cx: &mut Context<Self>) {
        self.flow.screen = Screen::ModsOnly;
        self.flow.open.clear();
        self.peek = None;
        cx.notify();
    }

    /// What to know before updating: an earlier try, the version, the
    /// loader, and why something is missing.
    fn notes(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let t = self.server.as_ref()?;
        let name = &t.server.name;
        let inst_file = t.inst.pack.as_ref().map_or(0, |p| p.file_id);
        let mut out: Vec<AnyElement> = Vec::new();
        if self.running(cx) {
            out.push(Self::warn(format!("{name} is running. Stop it first, then update it."), cx).into_any_element());
        }
        if let Some(r) = &t.retry {
            out.push(
                Self::warn(
                    format!("The last try didn't finish: {}. Your picks are as you left them.", hopper::plain_error::plain(&r.error).trim_end_matches('.')),
                    cx,
                )
                .child(
                    Button::new("sf-compare-again")
                        .flex_none()
                        .xsmall()
                        .outline()
                        .label("Compare again")
                        .on_click(cx.listener(|this, _, _, cx| this.server_again(cx))),
                )
                .into_any_element(),
            );
        }
        if let Some(Err(e)) = self.flow.known.as_ref().filter(|_| !self.clean && self.flow.bring) {
            out.push(
                Self::warn(because("Your own pack couldn't be compared with the server", e), cx)
                    .child(
                        Button::new("sf-known-again")
                            .flex_none()
                            .xsmall()
                            .outline()
                            .label("Try again")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.load_known(cx);
                                cx.notify();
                            })),
                    )
                    .into_any_element(),
            );
        }
        if t.targets.len() > 1 && !t.to_mine {
            let labels: Vec<String> =
                t.targets.iter().map(|f| format!("{} ({})", tag(f), if f.id == inst_file { "your pack" } else { "latest" })).collect();
            out.push(
                h_flex()
                    .gap_3()
                    .child(div().text_sm().child("Pack version"))
                    .child(
                        widgets::Segmented::new("server-target")
                            .xsmall()
                            .selected_index(t.pick)
                            .children(labels.into_iter().map(|l| widgets::SegItem::new().label(l)))
                            .on_click(cx.listener(|this, ix: &usize, _, cx| this.pick_target(*ix, cx))),
                    )
                    .into_any_element(),
            );
        }
        if let Some(f) = t.targets.get(t.pick).filter(|f| self.paired() && f.id != inst_file) {
            out.push(Self::warn(format!("Your pack is on another version. Players need {} to join: update your pack too.", tag(f)), cx).into_any_element());
        }
        if let Some(p) = &t.splan {
            if let Some((from, to)) = &p.loader {
                out.push(
                    h_flex()
                        .gap_2()
                        .text_sm()
                        .child(Icon::new(IconName::ServerCog).small().flex_none().text_color(cx.theme().info))
                        .child(div().flex_1().min_w_0().child(format!("The server's NeoForge goes from {from} to {to}.")))
                        .into_any_element(),
                );
            }
            if let Some(n) = &p.mods_note {
                out.push(Self::warn(n.clone(), cx).into_any_element());
            }
            if p.plan.base_known && p.base_assumed {
                let base = p.base.clone().unwrap_or_default();
                let text = format!("Hopper has no record of where this server came from, so it's compared with {base} (your pack's version).");
                out.push(widgets::fine_print(text, cx).into_any_element());
            }
        }
        (!out.is_empty()).then(|| v_flex().gap_2().children(out).into_any_element())
    }

    /// One pick for a whole section.
    fn section_pick(&self, id: SharedString, rels: &[String], suggested: bool, cx: &mut Context<Self>) -> widgets::Segmented {
        let picks: Vec<(Pick, &'static str)> = [(Pick::Suggested, "Suggested"), (Pick::Mine, "Server's"), (Pick::Pack, "Pack's")]
            .into_iter()
            .skip(usize::from(!suggested))
            .collect();
        let kinds: Vec<Pick> = picks.iter().map(|p| p.0).collect();
        let quick = matches!(&self.plan, Some(Ok(p)) if !p.base_known);
        let now = self.picked(quick, rels, &kinds);
        let rels = rels.to_vec();
        widgets::Segmented::new(id)
            .xsmall()
            .when_some(now, |s, i| s.selected_index(i))
            .children(picks.iter().map(|p| widgets::SegItem::new().label(p.1)))
            .on_click(cx.listener(move |this, ix: &usize, _, cx| {
                if let Some(p) = kinds.get(*ix) {
                    this.pick_all(&rels, *p, cx);
                }
            }))
    }

    /// Keep changes: what asks for a pick, what goes along, and what the
    /// update does by itself.
    fn keep_body(&self, plan: &UpdatePlan, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let (info, success, muted, danger) = (theme.info, theme.success, theme.muted_foreground, theme.danger);
        let known = plan.base_known;
        let asks = &self.flow.asks;
        let n = asks.settings.len() + asks.content_rels().count();
        let only = ps::pack_only(plan);
        let only_n: usize = only.iter().map(|g| g.rels.len()).sum();

        let mut out = v_flex().gap_3p5();
        if !known && n > 0 {
            let all = if n == 1 { "the 1 file that differs".to_string() } else { format!("all {n} files that differ") };
            let text = format!("Hopper can't tell who changed these, so it lists {all}. They stay the server's unless you pick the pack's.");
            out = out.child(Self::boxed(cx).child(Self::warn(text, cx)));
        }
        let goes = self.flow.goes.len();
        let second = if goes > 0 && self.flow.bring {
            Self::tile(goes, "you kept in your pack · go along", cx)
        } else {
            Self::tile(only_n, "only the pack changed · they update", cx)
        };
        out = out.child(
            h_flex()
                .gap_2()
                .items_stretch()
                .child(Self::tile(n, if known { "changed on the server · you pick" } else { "differ · you pick" }, cx))
                .child(second)
                .child(Self::tile(plan.mods.len(), if plan.mods.len() == 1 { "mod updates" } else { "mods update" }, cx)),
        );
        if !asks.settings.is_empty() {
            let rels = asks.settings.clone();
            let seg = self.section_pick("settings-pick".into(), &rels, known, cx);
            let title = if known { "Settings changed on the server" } else { "Settings that differ" };
            out = out.child(
                v_flex()
                    .gap_1()
                    .child(Self::section_head(title, rels.len(), None, Some(seg), cx))
                    .child(self.conflicts("settings", rels, RowCtx::Settings, cx)),
            );
        }
        for g in &asks.content {
            let (edited, differ) = match g.folder {
                Folder::FtbQuests => ("Quests edited on the server", "Quests that differ"),
                Folder::Heracles => ("Heracles quests edited on the server", "Heracles quests that differ"),
                Folder::KubeJs => ("Scripts edited on the server", "Scripts that differ"),
                Folder::CraftTweaker => ("CraftTweaker scripts edited on the server", "CraftTweaker scripts that differ"),
                Folder::DefaultConfigs => ("Default configs edited on the server", "Default configs that differ"),
                Folder::Other => ("Other files edited on the server", "Other files that differ"),
            };
            let group = Group::Folder(g.folder);
            let open = self.open.contains(&group);
            let both = known && g.rels.iter().all(|r| self.flow.has_side(r, 1));
            let seg = self.section_pick(SharedString::from(format!("folder-pick:{}", g.key)), &g.rels, false, cx);
            out = out.child(
                v_flex()
                    .gap_1()
                    .child(
                        Self::section_head(if known { edited } else { differ }, g.rels.len(), both.then(|| "The pack changed these too".into()), None, cx)
                            .child(
                                Button::new(SharedString::from(format!("folder-show:{}", g.key)))
                                    .xsmall()
                                    .ghost()
                                    .label(if open { "Hide" } else { "Show" })
                                    .on_click(cx.listener(move |this, _, _, cx| this.toggle(group, cx))),
                            )
                            .child(seg),
                    )
                    .when(open, |c| c.child(self.conflicts(g.key, g.rels.clone(), RowCtx::InGroup, cx))),
            );
        }
        // With the player's mods going along, the server ends with theirs.
        if !self.paired() || !self.flow.bring {
            out = out.children(self.versions_card(cx));
        }
        if self.paired() {
            out = out.child(self.bring_box(cx));
        }
        let needed: Vec<AnyElement> = plan.needed.iter().map(|n| self.needed_card(n, cx)).collect();
        out = out.children(needed);

        let mut rest = v_flex().gap_0p5();
        let mut any = false;
        if !plan.mods.is_empty() {
            any = true;
            let count = |a| plan.mods.iter().filter(|m| m.action == a).count();
            let note = [(ModAction::Add, "added"), (ModAction::Update, "updated"), (ModAction::Remove, "dropped")]
                .into_iter()
                .map(|(a, w)| (count(a), w))
                .filter(|c| c.0 > 0)
                .map(|(n, w)| format!("{n} {w}"))
                .collect::<Vec<_>>()
                .join(", ");
            let title = format!("{} from the server pack", hopper::words::count_as(plan.mods.len(), "mod change", "mod changes"));
            let list = |this: &Self, cx: &mut Context<Self>| {
                let rows = this.change_rows(plan, None, cx);
                widgets::expand_area(cx).child(this.mod_rows("chg", rows, cx)).into_any_element()
            };
            rest = rest.child(self.fold("pack-mods", IconName::Package, info, title, Some(note), Some(&list), cx));
        }
        if only_n > 0 {
            any = true;
            let rels: Vec<String> = only.iter().flat_map(|g| g.rels.iter().cloned()).collect();
            let title = format!("{} only the pack changed", hopper::words::count(only_n, "file"));
            let note = format!("{}. They take the pack's copy.", ps::breakdown(&only));
            rest = rest.child(self.files_fold("pack-only", IconName::FileText, muted, title, Some(note), &rels, cx));
        }
        let of = |a| plan.files.iter().filter(|f| f.action == a).map(|f| f.rel.clone()).collect::<Vec<String>>();
        // Flow's own idea of kept files: one the server has already asks nothing.
        let mine: HashSet<String> = self.flow.sides.keys().filter(|r| self.flow.has_side(r, 3)).cloned().collect();
        for (key, icon, color, rels, what, note) in [
            ("new", IconName::Plus, success, of(FileAction::Add), "new in the pack", "New settings, quests and scripts for the server."),
            (
                "merged",
                IconName::FileText,
                info,
                sf::merged(plan, &mine),
                "with the server's and the pack's changes",
                "Changed in different places, so both changes stay.",
            ),
            (
                "quiet",
                IconName::Check,
                success,
                sf::quiet_edits(plan, &mine),
                "changed only on the server",
                "Kept as on the server.",
            ),
            ("dropped", IconName::Archive, danger, of(FileAction::Remove), "the pack dropped", "Never edited on the server, so removed. Undo from History."),
        ] {
            if !rels.is_empty() {
                any = true;
                let title = format!("{} {what}", hopper::words::count(rels.len(), "file"));
                rest = rest.child(self.files_fold(key, icon, color, title, Some(note.into()), &rels, cx));
            }
        }
        out.when(any, |c| c.child(rest)).into_any_element()
    }

    #[allow(clippy::too_many_arguments)]
    fn files_fold(
        &self,
        key: &'static str,
        icon: IconName,
        color: Hsla,
        title: String,
        note: Option<String>,
        rels: &[String],
        cx: &mut Context<Self>,
    ) -> Div {
        let list = |this: &Self, cx: &mut Context<Self>| this.plain_rows(key, rels.to_vec(), cx);
        self.fold(key, icon, color, title, note, (!rels.is_empty()).then_some(&list as _), cx)
    }

    /// "Bring my changes along": the settings the player kept, then the
    /// mods.
    fn bring_box(&self, cx: &mut Context<Self>) -> AnyElement {
        let (info, success) = (cx.theme().info, cx.theme().success);
        let on = self.flow.bring;
        let mut rows = v_flex().pl(rems(1.5)).gap_0p5();
        match &self.flow.known {
            None => rows = rows.child(Self::waiting("Comparing your own pack with the server", cx)),
            Some(Err(_)) => rows = rows.child(widgets::fine_print("What would go along isn't known yet.", cx)),
            Some(Ok(_)) if !on => {
                rows = rows.child(widgets::fine_print("The settings you kept and your mods stay here. You can send them later from Server sync.", cx));
            }
            Some(Ok(_)) => {
                let (goes, total) = (&self.flow.goes, self.carry().len());
                if !goes.is_empty() {
                    let title = format!("{} you kept when you updated your pack", hopper::words::count(goes.len(), "settings file"));
                    rows = rows.child(self.files_fold("goes", IconName::FileText, info, title, Some(spu::file_names(goes)), goes, cx));
                } else if total > 0 {
                    rows = rows.child(self.fold("goes", IconName::FileText, info, "None of the settings you kept go along".into(), None, None, cx));
                }
                let t = ModTally::of(&self.flow.mods);
                let (title, mut note) = if t.total() == 0 {
                    ("Your mods are the same as the server's then".to_string(), None)
                } else {
                    let no_mods = self.server.as_ref().and_then(|t| t.splan.as_ref()).is_some_and(|p| p.mods_note.is_some());
                    let older = (t.older > 0 && !no_mods).then(|| {
                        if t.older == 1 { "The server pack has an older version of 1 of them. ".to_string() } else { format!("The server pack has older versions of {} of them. ", t.older) }
                    });
                    (format!("Then your mods: {}", t.line()), Some(format!("{}Proxy mods stay.", older.unwrap_or_default())))
                };
                let list = |this: &Self, cx: &mut Context<Self>| this.diff_list("bring", &this.flow.mods, cx);
                if t.total() == 0 {
                    note = None;
                }
                rows = rows.child(self.fold("bring-mods", IconName::Package, success, title, note, (t.total() > 0).then_some(&list as _), cx));
            }
        }
        Self::boxed(cx)
            .gap_1()
            .child(
                Checkbox::new("bring")
                    .label("Bring my changes along")
                    .font_semibold()
                    .checked(on)
                    .on_change(cx.listener(|this, v: &bool, _, cx| {
                        this.flow.bring = *v;
                        this.flow_changed();
                        cx.notify();
                    })),
            )
            .child(rows)
            .into_any_element()
    }

    /// Clean update: what is replaced, what isn't sent yet, what stays.
    fn clean_body(&self, plan: &UpdatePlan, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let (warning, info, success) = (crate::theme::ink(theme.warning), theme.info, theme.success);
        let surface = theme.muted.opacity(widgets::alpha::HOVER);
        let mut out = v_flex().gap_3p5().child(
            Self::boxed(cx)
                .bg(surface)
                .gap_0p5()
                .child(Self::heading("The server takes the pack's files as they are"))
                .when(self.paired(), |b| b.child(widgets::fine_print("You can sync your own changes right after, on the next screen.", cx))),
        );
        let replaced = plan.replaced_edits(&self.take);
        if !replaced.is_empty() {
            // Without the old server pack nobody can tell an edit from an
            // old pack file.
            let edited = plan.base_known;
            let title = format!(
                "{} {}",
                hopper::words::count(replaced.len(), "file"),
                match (edited, replaced.len()) {
                    (true, _) => "edited on the server",
                    (_, 1) => "that differs from the pack's",
                    _ => "that differ from the pack's",
                }
            );
            let note = format!("{}. Undo from History.", spu::file_names(&replaced));
            out = out.child(
                v_flex()
                    .gap_0p5()
                    .child(Self::heading("Replaced"))
                    .child(self.files_fold("replaced", IconName::TriangleAlert, warning, title, Some(note), &replaced, cx)),
            );
        }
        let needed: Vec<AnyElement> = plan.needed.iter().map(|n| self.needed_card(n, cx)).collect();
        out = out.children(needed);
        if self.paired() {
            let mut rows = v_flex().gap_0p5().child(Self::heading("Not sent yet"));
            let mut any = true;
            match &self.flow.known {
                None => rows = rows.child(Self::waiting("Comparing your own pack with the server", cx)),
                // The next screen compares again, so this doesn't hold it up.
                Some(Err(_)) => rows = rows.child(widgets::fine_print("Your own pack couldn't be compared with the server. It is tried again after the update.", cx)),
                Some(Ok(k)) => {
                    let files = sf::left_after(plan, &self.take, self.carry(), &k.states);
                    let mods = ModTally::of(&self.flow.mods).total();
                    any = !files.is_empty() || mods > 0;
                    let later = Some("Offered after the update".to_string());
                    if !files.is_empty() {
                        let title = format!("{} you kept in your pack", hopper::words::count(files.len(), "settings file"));
                        rows = rows.child(self.files_fold("unsent", IconName::FileText, info, title, later.clone(), &files, cx));
                    }
                    if mods > 0 {
                        let title = format!("{} from your pack", hopper::words::count_as(mods, "mod that differs", "mods that differ"));
                        let list = |this: &Self, cx: &mut Context<Self>| this.diff_list("unsent", &this.flow.mods, cx);
                        rows = rows.child(self.fold("unsent-mods", IconName::Package, info, title, later, Some(&list), cx));
                    }
                }
            }
            out = out.when(any, |c| c.child(rows));
        }
        let own = &plan.your_mods;
        let muted = cx.theme().muted_foreground;
        let list = |this: &Self, cx: &mut Context<Self>| {
            let rows = own.iter().map(|m| (m.clone(), ("Stays", muted), m.from.clone())).collect();
            widgets::expand_area(cx).child(this.mod_rows("own", rows, cx)).into_any_element()
        };
        out.child(v_flex().gap_0p5().child(Self::heading("Stays")).child(self.fold(
            "stays",
            IconName::Check,
            success,
            "Worlds, server.properties, players and proxy mods".into(),
            None,
            (!own.is_empty()).then_some(&list as _),
            cx,
        )))
        .into_any_element()
    }

    /// What "Only sync mods" does to the server as it is now.
    fn only_mods(&self, cx: &App) -> Option<Vec<DiffEntry>> {
        let k = self.known()?;
        let hidden = self.store.read(cx).settings().never_for(&self.server.as_ref()?.server.root);
        Some(work(hopper::server_update::sync_diff(&k.client, &k.theirs, &hidden)))
    }

    fn mods_only_body(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let (warning, success, danger, info) = (theme.warning, theme.success, theme.danger, theme.info);
        let mut out = v_flex().gap_3p5().child(self.versions_line(cx));
        let k = match &self.flow.known {
            None => return out.child(Self::waiting("Comparing your mods with the server's", cx)).into_any_element(),
            Some(Err(e)) => {
                return out
                    .child(
                        widgets::notice_bar(warning, IconName::TriangleAlert, cx)
                            .child(widgets::notice_text(because("The server couldn't be compared", e)))
                            .child(Button::new("sf-known-again2").small().outline().label("Try again").on_click(cx.listener(|this, _, _, cx| {
                                this.load_known(cx);
                                cx.notify();
                            }))),
                    )
                    .into_any_element();
            }
            Some(Ok(k)) => k,
        };
        if k.standing != Standing::Same {
            let on = k.on.as_ref().map(|o| o.label.clone()).filter(|l| !l.is_empty()).unwrap_or_else(|| "the old version".into());
            out = out.child(
                v_flex()
                    .px_3()
                    .py_2p5()
                    .gap_0p5()
                    .rounded(cx.theme().radius)
                    .border_1()
                    .border_color(warning.opacity(0.5))
                    .bg(warning.opacity(0.08))
                    .child(
                        h_flex()
                            .gap_2()
                            .child(Icon::new(IconName::TriangleAlert).small().flex_none().text_color(crate::theme::ink(warning)))
                            .child(div().flex_1().min_w_0().text_sm().font_semibold().child(format!("The server's quests, scripts and settings stay on {on}"))),
                    )
                    .child(widgets::fine_print("Recipes or quests can be wrong or missing until you update the server too.", cx)),
            );
        }
        let mods = self.only_mods(cx).unwrap_or_default();
        let t = ModTally::of(&mods);
        let part = |want: &dyn Fn(DiffAction) -> bool| -> Vec<DiffEntry> { mods.iter().filter(|d| want(d.action)).cloned().collect() };
        let sent = part(&|a| a == DiffAction::CopyToServer);
        let gone = part(&|a| a == DiffAction::DeleteFromServer);
        let switched = part(&|a| matches!(a, DiffAction::DisableOnServer | DiffAction::EnableOnServer));
        let mut rows = v_flex().gap_1();
        if t.total() == 0 {
            rows = rows.child(self.fold("same", IconName::Check, success, "The server already has your mods".into(), None, None, cx));
        }
        if t.sent() > 0 {
            let note = [(t.added, "new"), (t.updated, "updated")].into_iter().filter(|x| x.0 > 0).map(|(n, w)| format!("{n} {w}")).collect::<Vec<_>>().join(", ");
            let list = |this: &Self, cx: &mut Context<Self>| this.diff_list("only-sent", &sent, cx);
            rows = rows.child(self.fold(
                "only-sent",
                IconName::ArrowUp,
                success,
                format!("{} sent", hopper::words::count(t.sent(), "mod")),
                Some(note),
                Some(&list),
                cx,
            ));
        }
        if t.removed > 0 {
            let list = |this: &Self, cx: &mut Context<Self>| this.diff_list("only-gone", &gone, cx);
            rows = rows.child(self.fold(
                "only-gone",
                IconName::Close,
                danger,
                format!("{} removed", hopper::words::count(t.removed, "mod")),
                Some("Not in your pack. Proxy mods stay.".into()),
                Some(&list),
                cx,
            ));
        }
        if t.switched > 0 {
            let list = |this: &Self, cx: &mut Context<Self>| this.diff_list("only-switched", &switched, cx);
            let title = format!("{} turned on or off", hopper::words::count(t.switched, "mod"));
            rows = rows.child(self.fold("only-switched", IconName::Check, info, title, Some("The same as in your pack.".into()), Some(&list), cx));
        }
        out = out.child(rows);
        if let Some((from, to)) = &k.loader {
            let text = format!("The server's NeoForge goes from {from} to {to} too.");
            out = out.child(if self.running(cx) {
                Self::warn(format!("{text} {} has to be stopped for that.", self.server_name()), cx)
            } else {
                div().child(widgets::fine_print(text, cx))
            });
        }
        out.into_any_element()
    }

    /// Whether "Sync N mods" can go.
    fn can_sync_only(&self, cx: &App) -> bool {
        let Some(k) = self.known() else { return false };
        (k.loader.is_none() || !self.running(cx)) && (k.loader.is_some() || self.only_mods(cx).is_some_and(|m| !m.is_empty()))
    }

    /// How it ended, and what still differs.
    fn done_body(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(o) = &self.flow.outcome else { return div().into_any_element() };
        let theme = cx.theme();
        let (success, info, danger, muted) = (theme.success, theme.info, theme.danger, theme.muted_foreground);
        let stopped = if self.running(cx) { "" } else { "The server is still stopped." };
        let synced = o.mods.is_some() || !o.files.is_empty() || !o.files_failed.is_empty();
        let top = if synced { stopped.to_string() } else { format!("Updated from the server pack. {stopped}") };
        let mut out = v_flex().gap_3p5().when(!top.is_empty(), |c| c.child(widgets::caption(top.trim().to_string(), cx)));
        if let Some(id) = self.flow.sync_job
            && let Some(j) = self.store.read(cx).job_state(id).filter(|j| !j.done)
        {
            let foot = "You can close this window: it keeps going. Open it again from the task list (the download icon, top right).";
            return out.child(Self::progress(id, j.busy_detail(), j.progress, foot, cx)).into_any_element();
        }
        let mut rows = v_flex().gap_1();
        let mut any = false;
        if !o.files.is_empty() {
            any = true;
            let title = format!("{} of your settings files went along", o.files.len());
            rows = rows.child(self.files_fold("went", IconName::Check, success, title, None, &o.files, cx));
        }
        for f in o.files_failed.iter().take(6) {
            any = true;
            rows = rows.child(self.fold("file-failed", IconName::TriangleAlert, danger, format!("Didn't go: {f}"), None, None, cx));
        }
        match &o.mods {
            Some(Ok(r)) => {
                any = true;
                let t = ModTally::done(r);
                let c = r.changes.clone();
                let title = if t.total() == 0 { "Your mods were already there".to_string() } else { format!("{} synced", hopper::words::count(t.total(), "mod")) };
                let list = |this: &Self, cx: &mut Context<Self>| {
                    let theme = cx.theme();
                    let (success, info, danger, muted) = (theme.success, theme.info, theme.danger, theme.muted_foreground);
                    let rows = [
                        (&c.added, "New", success),
                        (&c.updated, "Updated", info),
                        (&c.removed, "Removed", danger),
                        (&c.turned_off, "Turned off", muted),
                        (&c.turned_on, "Turned on", muted),
                    ]
                    .into_iter()
                    .flat_map(|(names, w, col)| names.iter().map(move |n| (this.named_mod(n), (w, col), String::new())))
                    .collect();
                    widgets::expand_area(cx).child(this.mod_rows("synced", rows, cx)).into_any_element()
                };
                let note = (t.total() > 0).then(|| t.line());
                rows = rows.child(self.fold("synced", IconName::Check, success, title, note, (t.total() > 0).then_some(&list as _), cx));
                if let Some(kept) = r.kept_line() {
                    rows = rows.child(self.fold("mods-kept", IconName::Server, info, kept, None, None, cx));
                }
                if !r.failed.is_empty() {
                    let title = format!("{} didn't sync", hopper::words::count(r.failed.len(), "mod"));
                    let failed: Vec<String> = r.failed.iter().map(hopper::plain_error::plain).collect();
                    let list = |_: &Self, cx: &mut Context<Self>| {
                        widgets::expand_area(cx).children(failed.iter().map(|f| widgets::fine_print(f.clone(), cx))).into_any_element()
                    };
                    rows = rows.child(self.fold("mods-failed", IconName::TriangleAlert, danger, title, failed.first().cloned(), Some(&list), cx));
                }
            }
            Some(Err(e)) => {
                any = true;
                rows = rows.child(self.fold("mods-failed", IconName::TriangleAlert, danger, "Your mods didn't sync".into(), Some(hopper::plain_error::plain(e)), None, cx));
            }
            None => {}
        }
        if !o.kept_server.is_empty() {
            any = true;
            let title = format!("{} stayed the server's", hopper::words::count(o.kept_server.len(), "file"));
            rows = rows.child(self.files_fold("kept", IconName::Server, info, title, Some(spu::file_names(&o.kept_server)), &o.kept_server, cx));
        }
        if any {
            out = out.child(rows);
        }
        if self.paired() && o.mods.is_none() {
            out = match &self.flow.left {
                None => out.child(Self::waiting("Looking at what still differs from your pack", cx)),
                Some(Err(e)) => out.child(
                    Self::warn(because("What still differs couldn't be read", e), cx).child(
                        Button::new("sf-left-again").flex_none().xsmall().outline().label("Try again").on_click(cx.listener(|this, _, _, cx| {
                            this.load_left(cx);
                            cx.notify();
                        })),
                    ),
                ),
                Some(Ok(l)) if l.files.is_empty() && l.mods.is_empty() => {
                    out.child(self.fold("nothing-left", IconName::Check, success, "Nothing else differs from your pack".into(), None, None, cx))
                }
                Some(Ok(l)) => out.child(self.left_cards(l, cx)),
            };
        }
        if !o.replaced.is_empty() {
            let n = o.replaced.len();
            let what = if o.edits_known { "edited on the server" } else { "that differed from the pack's" };
            let text = format!("{} {what} {} replaced.", hopper::words::count(n, "file"), if n == 1 { "was" } else { "were" });
            out = out.child(
                h_flex()
                    .gap_2()
                    .text_sm()
                    .text_color(muted)
                    .child(Icon::new(IconName::Clock).small().flex_none())
                    .child(text)
                    .child(Button::new("sf-history").link().small().label("Open History").on_click(cx.listener(move |this, _, window, cx| {
                        let Some(s) = this.server.as_ref().map(|t| t.server.clone()) else { return };
                        let store = this.store.clone();
                        // The server's own History: the Sync tab's has only
                        // what a sync copied.
                        match s.remote.map(crate::panel_tabs::Target::new) {
                            None => crate::backups_view::open(store, s.root, window, cx),
                            Some(Ok(t)) => crate::backups_view::open_panel(store, s.root, t, window, cx),
                            Some(Err(e)) => window.push_notification(gpui_kit::component::notification::Notification::error(format!("{e:#}")), cx),
                        }
                    }))),
            );
        }
        out.into_any_element()
    }

    /// A mod a sync names, as the player's pack knows it.
    fn named_mod(&self, name: &str) -> ModChange {
        let a = self.server.as_ref().and_then(|t| t.inst.addons.iter().find(|a| a.name == name));
        ModChange { name: name.into(), project: a.map_or(0, |a| a.project_id), icon: a.map_or(String::new(), |a| a.icon.clone()), ..Default::default() }
    }

    /// "Still different from your pack": the kept settings and the mods,
    /// each with its tick.
    fn left_cards(&self, l: &Left, cx: &mut Context<Self>) -> AnyElement {
        let muted = cx.theme().muted_foreground;
        let card = |key: &'static str, on: bool, title: String, note: String, list: &dyn Fn(&Self, &mut Context<Self>) -> AnyElement, cx: &mut Context<Self>| {
            let open = self.flow.open.contains(key);
            let list = open.then(|| list(self, cx));
            Self::boxed(cx)
                .child(
                    h_flex()
                        .items_start()
                        .gap_2()
                        .child(
                            Checkbox::new(SharedString::from(format!("left-{key}"))).checked(on).label(title).font_semibold().flex_1().on_change(cx.listener(
                                move |this, v: &bool, _, cx| {
                                    if key == "left-files" {
                                        this.flow.tick_files = *v;
                                    } else {
                                        this.flow.tick_mods = *v;
                                    }
                                    cx.notify();
                                },
                            )),
                        )
                        .child(
                            Button::new(SharedString::from(format!("{key}-show"))).xsmall().ghost().label(if open { "Hide" } else { "Show" }).on_click(
                                cx.listener(move |this, _, _, cx| {
                                    if !this.flow.open.remove(key) {
                                        this.flow.open.insert(key);
                                    }
                                    cx.notify();
                                }),
                            ),
                        ),
                )
                .child(widgets::fine_print(note, cx).pl(rems(1.5)))
                .children(list)
        };
        let mut out = v_flex().gap_2p5().child(
            h_flex()
                .flex_wrap()
                .gap_x_2()
                .child(Self::heading("Still different from your pack"))
                .child(div().text_xs().text_color(muted).child("Untick what should stay as it is")),
        );
        if !l.files.is_empty() {
            let rels: Vec<String> = l.files.iter().map(|f| f.rel.clone()).collect();
            let title = format!("{} you kept", hopper::words::count(rels.len(), "settings file"));
            let list = |this: &Self, cx: &mut Context<Self>| this.plain_rows("left-files", rels.clone(), cx);
            out = out.child(card("left-files", self.flow.tick_files, title, spu::file_names(&rels), &list, cx));
        }
        if !l.mods.is_empty() {
            let t = ModTally::of(&l.mods);
            let list = |this: &Self, cx: &mut Context<Self>| this.diff_list("left", &l.mods, cx);
            let title = hopper::words::count(t.total(), "mod");
            out = out.child(card("left-mods", self.flow.tick_mods, title, format!("{}. Proxy mods stay.", t.line()), &list, cx));
        }
        out.into_any_element()
    }

    /// What "Sync my changes" would send now: the ticked files, and whether
    /// the mods go.
    fn ticked(&self) -> (Vec<CarryFile>, bool) {
        match &self.flow.left {
            Some(Ok(l)) => (if self.flow.tick_files { l.files.clone() } else { Vec::new() }, self.flow.tick_mods && !l.mods.is_empty()),
            _ => (Vec::new(), false),
        }
    }

    /// Sends again what didn't get there.
    fn try_rest_again(&mut self, cx: &mut Context<Self>) {
        let Some(o) = &self.flow.outcome else { return };
        let mods = match &o.mods {
            Some(Ok(r)) => !r.failed.is_empty(),
            Some(Err(_)) => true,
            None => false,
        };
        let pack = self.server.as_ref().and_then(|t| Some((t.inst.root.clone(), t.inst.pack.as_ref()?.file_id)));
        let failed = o.files_failed.clone();
        let files = pack.filter(|_| !failed.is_empty()).map_or_else(Vec::new, |(root, id)| {
            spu::carry_for(&root, id).into_iter().filter(|c| failed.iter().any(|f| f.starts_with(&format!("{}: ", c.rel)))).collect()
        });
        self.sync_rest(files, mods, cx);
    }

    /// The footer: what it says at the start, and the buttons.
    fn server_footer(view: &Entity<Self>, cx: &App) -> DialogFooter {
        let v = view.read(cx);
        let muted = cx.theme().muted_foreground;
        let link = |id: &'static str, label: &'static str, f: fn(&mut Self, &mut Context<Self>)| {
            let view = view.clone();
            h_flex()
                .child(Button::new(id).link().small().px_0().label(label).on_click(move |_, _, cx| view.update(cx, f)))
                .into_any_element()
        };
        let say = |t: &'static str| div().text_sm().text_color(muted).child(t).into_any_element();
        let cancel = |label: &'static str| DialogClose::new().child(Button::new("supd-cancel").outline().label(label)).into_any_element();
        let mut left: Vec<AnyElement> = Vec::new();
        let buttons: Vec<AnyElement> = match v.flow.screen {
            Screen::Update => {
                if let Some(j) = v.updating(cx) {
                    vec![cancel("Close"), job_button("supd-go", IconName::Server, Some(&j), "Updated", cx)]
                } else {
                    if let Some(l) = v.after_text() {
                        left.push(
                            h_flex()
                                .items_start()
                                .gap_1p5()
                                .text_sm()
                                .child(div().flex_none().font_semibold().child("After update"))
                                .child(div().flex_1().min_w_0().text_color(muted).child(l))
                                .into_any_element(),
                        );
                    }
                    // Without a server pack the notice has this button.
                    if v.paired() && !v.server.as_ref().is_some_and(|t| t.no_pack) {
                        left.push(link("supd-mods", "Only sync mods", Self::go_mods_only));
                    }
                    let go = Button::new("supd-go").primary().icon(IconName::Server).label("Update server").disabled(!v.ready(cx));
                    vec![cancel("Cancel"), DialogAction::new().child(go).into_any_element()]
                }
            }
            Screen::ModsOnly => {
                left.push(link("supd-back", "Back to the server update", |this, cx| {
                    this.flow.screen = Screen::Update;
                    this.flow.open.clear();
                    this.peek = None;
                    cx.notify();
                }));
                let n = v.only_mods(cx).map_or(0, |m| m.len());
                let label = if n == 0 { "Sync mods".to_string() } else { format!("Sync {}", hopper::words::count(n, "mod")) };
                let go = Button::new("supd-sync").primary().icon(IconName::ArrowUp).label(label).disabled(!v.can_sync_only(cx));
                vec![cancel("Cancel"), DialogAction::new().child(go).into_any_element()]
            }
            Screen::Done => {
                let busy = v.flow.sync_job.and_then(|id| v.store.read(cx).job_state(id)).filter(|j| !j.done);
                let trouble = v.flow.outcome.as_ref().is_some_and(|o| o.trouble().is_some());
                let left_some = v.paired()
                    && v.flow.outcome.as_ref().is_some_and(|o| o.mods.is_none())
                    && !matches!(&v.flow.left, Some(Ok(l)) if l.files.is_empty() && l.mods.is_empty());
                let start = || {
                    let t = v.server.as_ref()?;
                    let s = v.store.read(cx);
                    if v.running(cx) || crate::mcp_servers::panel_for(s, &t.server).is_none() {
                        return None;
                    }
                    let (store, root) = (v.store.clone(), t.server.root.clone());
                    Some(
                        Button::new("supd-start")
                            .success()
                            .icon(IconName::Play)
                            .label("Start server")
                            .on_click(move |_, window, cx| {
                                window.close_dialog(cx);
                                crate::server_power::request(store.clone(), root.clone(), hopper::panel::PanelAction::Start, window, cx);
                            })
                            .into_any_element(),
                    )
                };
                let press = |id: &'static str, icon, label: &'static str, off: bool, f: fn(&mut Self, &mut Context<Self>)| {
                    let view = view.clone();
                    Button::new(id).primary().icon(icon).label(label).disabled(off).on_click(move |_, _, cx| view.update(cx, f)).into_any_element()
                };
                if let Some(j) = busy {
                    vec![cancel("Close"), job_button("supd-rest", IconName::ArrowUp, Some(&j), "Synced", cx)]
                } else if trouble {
                    left.push(say("The pack update itself went through."));
                    let o = v.flow.outcome.as_ref();
                    let label = if o.is_some_and(|o| o.files_failed.is_empty()) { "Try the mods again" } else { "Try again" };
                    vec![cancel("Close"), press("supd-again", IconName::RotateCcw, label, false, Self::try_rest_again)]
                } else if left_some {
                    left.push(say("You can also do this later from Server sync."));
                    let (files, mods) = v.ticked();
                    let none = files.is_empty() && !mods;
                    vec![
                        cancel("Not now"),
                        press("supd-rest", IconName::ArrowUp, "Sync my changes", none, |this, cx| {
                            let (files, mods) = this.ticked();
                            this.sync_rest(files, mods, cx);
                        }),
                    ]
                } else {
                    left.push(say("Undo from History."));
                    std::iter::once(cancel("Close")).chain(start()).collect()
                }
            }
        };
        DialogFooter::new()
            .child(v_flex().flex_1().min_w_0().gap_0p5().children(left))
            // As wide as their labels: the dialog's own wrappers fill the row.
            .child(h_flex().flex_none().gap_2().children(buttons.into_iter().map(|b| div().flex_none().child(b))))
    }

    /// "2 the server's · 12 yours · the rest the pack's".
    fn after_text(&self) -> Option<String> {
        let Some(Ok(_)) = &self.plan else { return None };
        if self.clean {
            return Some(sf::after_line(0, 0));
        }
        let a = &self.flow.asks;
        let servers = a.settings.iter().chain(a.content_rels()).filter(|r| self.pick_of(r) == 0).count();
        Some(sf::after_line(servers, self.flow.goes.len()))
    }

    /// Enter, or the main button. Whether the dialog closes.
    fn server_ok(view: &Entity<Self>, cx: &mut App) -> bool {
        match view.read(cx).flow.screen {
            Screen::Update => {
                Self::apply_server(view, cx);
                false
            }
            Screen::ModsOnly => {
                let v = view.read(cx);
                let (true, Some(t)) = (v.can_sync_only(cx), &v.server) else { return false };
                let (store, server, inst) = (v.store.clone(), t.server.clone(), t.inst.clone());
                let hidden = store.read(cx).settings().never_for(&server.root);
                let removes = hopper::server_update::removals(&v.only_mods(cx).unwrap_or_default(), &hidden);
                crate::rigsync::start_update(&store, server, inst, Some(removes), false, cx);
                true
            }
            Screen::Done => false,
        }
    }
}

// ---- opening it -------------------------------------------------------------------------------

fn target(server: ServerInfo, inst: Instance, latest: Option<cf::File>, targets: Vec<cf::File>, to_mine: bool) -> ServerTarget {
    ServerTarget {
        server,
        inst,
        latest,
        targets,
        pick: 0,
        splan: None,
        via: None,
        job: None,
        status: None,
        apply: None,
        retry: None,
        clean: false,
        clean_quick: false,
        to_mine,
        no_pack: false,
    }
}

/// Previews updating `server` (which runs `inst`) from the pack's server
/// pack, then updates it.
pub fn open_server(store: Entity<Store>, server: ServerInfo, inst: Instance, window: &mut Window, cx: &mut App) {
    open_server_to(store, server, inst, None, window, cx)
}

/// [`open_server`] for a server whose pack was updated without it: to the
/// player's own version, which is the one they need to join with.
pub fn open_behind(store: Entity<Store>, server: ServerInfo, inst: Instance, window: &mut Window, cx: &mut App) {
    if reopen_running(&store, &server, inst.pack.as_ref().map(|p| p.file_id), window, cx) {
        return;
    }
    let t = target(server, inst, None, Vec::new(), true);
    show_server(store, t, None, window, cx);
}

/// [`open_server`] for one pack version picked in Versions and changelogs
/// (`None`: the newest, or the instance's).
pub fn open_server_to(store: Entity<Store>, server: ServerInfo, inst: Instance, file: Option<cf::File>, window: &mut Window, cx: &mut App) {
    if reopen_running(&store, &server, file.as_ref().map(|f| f.id), window, cx) {
        return;
    }
    let latest = store.read(cx).pack_update(&inst).cloned();
    // "Clean update" picked beside the version list counts here too.
    let t = target(server, inst, latest, file.into_iter().collect(), false);
    show_server(store, t, None, window, cx);
}

/// Opens what already runs or waits for `server`: an update, one that
/// failed (the same plan and picks, unless another version `want` was asked
/// for), or a comparison still downloading.
fn reopen_running(store: &Entity<Store>, server: &ServerInfo, want: Option<u64>, window: &mut Window, cx: &mut App) -> bool {
    let fits = |t: &ServerTarget| want.is_none_or(|id| t.splan.as_ref().is_some_and(|p| p.pack.id == id));
    let retry = retries(|m| m.get(&server.root).cloned()).filter(fits);
    if let Some(t) = applying(|m| m.values().find(|t| t.server.root == server.root).cloned()).or(retry) {
        show_server(store.clone(), t, None, window, cx);
        return true;
    }
    // A finished one may be stale: compare anew.
    let running = server_reviews(|m| {
        m.iter()
            .filter(|(_, (t, r))| t.server.root == server.root && r.is_none())
            .filter(|(_, (t, _))| want.is_none_or(|id| t.targets.get(t.pick).map_or(t.to_mine && t.inst.pack.as_ref().is_some_and(|p| p.file_id == id), |f| f.id == id)))
            .max_by_key(|(id, _)| **id)
            .map(|(id, (t, _))| (*id, t.clone()))
    });
    if let Some((id, t)) = running {
        show_server(store.clone(), t, Some(id), window, cx);
        return true;
    }
    false
}

/// What a clean update left out, from Server sync: the screen it ended on,
/// with what differs now.
pub fn open_left(store: Entity<Store>, server: ServerInfo, inst: Instance, window: &mut Window, cx: &mut App) {
    let to = inst.pack.as_ref().map(sf::pack_label).unwrap_or_default();
    let t = target(server, inst, None, Vec::new(), true);
    show_with(store, t, None, Some((Outcome { to, ..Default::default() }, true)), window, cx);
}

/// The server pack dialog for `t`: following its update when one runs,
/// else comparison `job`, or starting one when `None`.
pub(super) fn show_server(store: Entity<Store>, t: ServerTarget, job: Option<u64>, window: &mut Window, cx: &mut App) {
    show_with(store, t, job, None, window, cx)
}

/// `done`: opens on the last screen instead, its ticks on or off.
fn show_with(store: Entity<Store>, t: ServerTarget, job: Option<u64>, done: Option<(Outcome, bool)>, window: &mut Window, cx: &mut App) {
    let root = t.server.root.clone();
    let view = cx.new(|cx| {
        let applying = t.apply.is_some();
        let retry = t.retry.clone().filter(|_| !applying && t.splan.is_some());
        let job = if applying { t.job } else { job };
        let clean = retry.as_ref().map_or(t.clean, |r| r.clean);
        let t_compared = t.splan.as_ref().is_none_or(|p| p.plan.compared);
        let mut v = UpdatePreview::new(store.clone(), root, Some(ServerTarget { job, ..t }), String::new());
        // Its state decides what can be pressed: redraw when it changes.
        v.flow._store = Some(cx.observe(&store, |_, _, cx| cx.notify()));
        v.tab = 1;
        v.clean = clean;
        // Compared either way; a server that can't use that for a clean
        // update says so with the result.
        v.compare = t_compared;
        v.flow.bring = retry.as_ref().is_none_or(|r| r.bring);
        if let Some((o, ticks)) = done {
            v.show_outcome(o, ticks, cx);
            return v;
        }
        if applying || retry.is_some() {
            // Shows the plan being applied, or the one that failed, without
            // comparing again.
            let t = v.server.as_ref().and_then(|t| {
                let on = t.via.clone().unwrap_or_else(|| t.server.clone());
                t.splan.clone().map(|p| (t.targets.clone(), p, on, t.clean_quick))
            });
            if let Some(r) = retry {
                v.take = r.picks.take.clone();
                v.flow.saved = Some(r.picks);
            }
            if let Some(r) = t {
                v.take_result(0, Ok(r));
                if let Some(Ok(p)) = v.plan.clone() {
                    v.loaded(&p, cx);
                }
            }
            v.follow_apply(cx);
        } else {
            match job {
                Some(_) => v.follow(cx),
                None => v.plan_server(cx),
            }
        }
        v.load_known(cx);
        v.load_log(cx);
        v
    });
    window.open_dialog(cx, move |dialog, window, cx| {
        let v2 = view.clone();
        let v = view.read(cx);
        let title = v.server_title();
        let wide = v.peek.is_some();
        dialog
            .title(title)
            .w(widgets::dialog_width(window, cx, if wide { 80. } else { 48.5 }))
            .margin_top(rems(DIALOG_TOP).to_pixels(window.rem_size()))
            .child(view.clone())
            .footer(UpdatePreview::server_footer(&view, cx))
            .on_ok(move |_, _, cx| UpdatePreview::server_ok(&v2, cx))
    });
}
