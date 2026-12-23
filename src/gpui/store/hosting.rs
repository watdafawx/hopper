//! Making servers to host, and the rows of those being made.

use super::{Msg, Store};
use gpui_kit::*;
use std::collections::HashMap;
use std::path::PathBuf;

/// A server being made, for its row in the server list: the job making
/// it, and where it goes.
#[derive(Clone, Debug)]
pub struct Making {
    pub job: u64,
    pub name: String,
    /// None: this PC; else a paired Hopper Server's id.
    pub place: Option<String>,
    /// The node behind that Hopper Server it's made on, if any: its row
    /// shows in the node's group.
    pub node: Option<String>,
    /// Its folder once made (a Hopper Server's: as this PC lists it).
    pub root: Option<PathBuf>,
    /// Its id on the Hopper Server, once made there.
    pub panel_id: Option<String>,
    /// The player ticked "Start it when it's ready".
    pub start: bool,
}

/// [`Making`] rows, and where each job's server went (filled in by the
/// job's thread, which may finish before its row is listed).
#[derive(Default)]
pub(super) struct MakingList {
    rows: Vec<Making>,
    made: HashMap<u64, (PathBuf, Option<String>)>,
}

impl Store {
    /// Lists a server being made by job `m.job` in the server list.
    pub fn track_making(&self, m: Making) {
        let mut l = self.making.lock().unwrap_or_else(|e| e.into_inner());
        l.rows.retain(|r| r.job != m.job);
        l.rows.push(m);
    }

    /// The servers being made, with where each ended up once known.
    pub fn making(&self) -> Vec<Making> {
        let l = self.making.lock().unwrap_or_else(|e| e.into_inner());
        l.rows
            .iter()
            .map(|r| {
                let mut r = r.clone();
                if let Some((root, id)) = l.made.get(&r.job) {
                    r.root = Some(root.clone());
                    r.panel_id = id.clone();
                }
                r
            })
            .collect()
    }

    /// Takes a made server's row off the list (opened, started or dismissed).
    pub fn forget_making(&self, job: u64) {
        let mut l = self.making.lock().unwrap_or_else(|e| e.into_inner());
        l.rows.retain(|r| r.job != job);
        l.made.remove(&job);
    }

    /// A `done` for `create_hosted*`: records where job `job`'s server went
    /// and, when the player asked, starts it.
    pub fn made_here(&self, start: bool) -> impl Fn(u64, PathBuf) + Send + Sync + 'static {
        let (making, local) = (self.making.clone(), self.local.clone());
        move |job, root| {
            if start && let Err(e) = local.add(&root).start() {
                log::warn!("starting {}: {e:#}", root.display());
            }
            making.lock().unwrap_or_else(|e| e.into_inner()).made.insert(job, (root, None));
        }
    }

    /// Records where a server made on a Hopper Server went: its root as
    /// this PC lists it, and its id there.
    pub fn made_on_panel(&self, job: u64, root: PathBuf, id: Option<String>) {
        self.making.lock().unwrap_or_else(|e| e.into_inner()).made.insert(job, (root, id));
    }

    /// Starts a server that was just made (its row's Start button).
    pub fn start_made(&self, m: &Making, cx: &mut Context<Self>) {
        let Some(root) = m.root.clone() else { return };
        let action: Box<dyn FnOnce() -> anyhow::Result<()> + Send> = match &m.place {
            None => {
                let local = self.local.clone();
                Box::new(move || local.add(&root).start())
            }
            Some(panel) => {
                let client = self.settings.hopper_panels_on().find(|p| &p.id == panel).and_then(hopper::hopperd::Client::for_panel);
                let id = m.panel_id.clone();
                Box::new(move || {
                    let (Some(c), Some(id)) = (client, id) else { anyhow::bail!("The panel isn't connected.") };
                    use hopper::panel::ServerPanel as _;
                    hopper::panel::HopperServer::from_client(c).act(&id, hopper::panel::PanelAction::Start)
                })
            }
        };
        let name = m.name.clone();
        cx.spawn(async move |this, cx| {
            let r = cx.background_spawn(async move { action() }).await;
            if let Err(e) = r {
                log::warn!("starting {name}: {e:#}");
            }
            this.update(cx, |s, cx| {
                s.rediscover_servers();
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Makes a server to host here (from an instance or from scratch), then
    /// lists it.
    pub fn create_hosted(
        &self,
        opts: hopper::hosting::CreateOptions,
        from: Option<PathBuf>,
        server_pack: bool,
        done: impl FnOnce(u64, PathBuf) + Send + 'static,
    ) -> u64 {
        let inst = from.and_then(|r| self.instance(&r).cloned());
        let paired = inst.as_ref().map(|i| i.root.clone());
        let anyway = self.settings.sync_anyway.clone();
        let hidden = self.settings.sync_blacklist.clone();
        let title = format!("Creating {}", opts.name);
        let meta = opts.hosted_meta();
        self.spawn_job_id(title, move |job| {
            let root = match inst {
                // The pack author's own server pack: exactly their mod set.
                Some(i) if server_pack => {
                    let r = hopper::hosting::create_from_server_pack(&i, &opts, job)?;
                    job.detail(r.ready_line());
                    if !r.server_pack.is_empty() && r.website_only.is_none() && !r.used_server_pack_mods {
                        job.note("The mods came from your instance: the server pack downloads its own when it first starts.");
                    }
                    if let Some(n) = r.create.note.clone() {
                        job.note(n);
                    }
                    for n in r.create.missing_notes() {
                        job.note(n);
                    }
                    r.create.root
                }
                Some(i) => {
                    let r = hopper::hosting::create_from_instance(&i, &opts, &anyway, &hidden, job)?;
                    job.detail(r.ready_line());
                    for n in r.missing_notes() {
                        job.note(n);
                    }
                    r.root
                }
                None => {
                    let root = hopper::hosting::create_server(&opts, job)?;
                    job.detail("Ready");
                    root
                }
            };
            let _ = meta.save(&root);
            done(job.id(), root.clone());
            Ok(match paired {
                Some(instance) => Msg::ServerMade { server: root, instance },
                None => Msg::ServersChanged,
            })
        })
    }

    /// Makes a server to host here straight from a pack's server files
    /// (found in Browse, no instance needed), then lists it. The pack's
    /// Minecraft and loader replace whatever `opts` holds.
    pub fn create_hosted_from_files(
        &self,
        mut opts: hopper::hosting::CreateOptions,
        files: hopper::browse::ServerFiles,
        done: impl FnOnce(u64, PathBuf) + Send + 'static,
    ) -> u64 {
        let title = format!("Creating {}", opts.name);
        self.spawn_job_id(title, move |job| {
            let t = hopper::hosting::pack_target(&files, job)?;
            opts.mc_version = t.mc_version;
            opts.loader = hopper::hosting::ServerLoader::from_instance(&t.loader)?;
            // Memory left on the default (0): the pack's recommendation.
            if opts.memory_mb == 0 {
                opts.memory_mb = hopper::hosting::default_memory_mb(opts.loader.is_modded(), t.recommended_mb);
            }
            let r = hopper::hosting::create_from_server_files(&files, &opts, job)?;
            if r.website_only.is_some() {
                job.note(hopper::hosting::BUILT_FROM_PACK);
            }
            job.detail(r.ready_line());
            for n in r.create.missing_notes() {
                job.note(n);
            }
            let _ = opts.hosted_meta().save(&r.create.root);
            done(job.id(), r.create.root);
            Ok(Msg::ServersChanged)
        })
    }

    /// Makes a server to host here from a zip the player downloaded from
    /// CurseForge (a website-only pack or server pack), then lists it. A
    /// client pack zip brings its own Minecraft and loader; a server pack
    /// zip that doesn't say takes them from `files`' pack.
    pub fn create_hosted_from_zip(
        &self,
        mut opts: hopper::hosting::CreateOptions,
        zip: PathBuf,
        files: Option<hopper::browse::ServerFiles>,
        done: impl FnOnce(u64, PathBuf) + Send + 'static,
    ) -> u64 {
        let title = format!("Creating {}", opts.name);
        self.spawn_job_id(title, move |job| {
            job.detail("Reading the zip");
            let info = hopper::hosting::zip_import::inspect(&zip)?;
            let recommended = info.target.as_ref().map_or(0, |t| t.recommended_mb);
            if info.kind == hopper::hosting::zip_import::ZipKind::ServerPack {
                let t = match (info.target, &files) {
                    (Some(t), _) => t,
                    (None, Some(f)) => hopper::hosting::pack_target(f, job)?,
                    (None, None) => anyhow::bail!("Hopper can't tell which Minecraft and loader this zip is for."),
                };
                opts.mc_version = t.mc_version;
                opts.loader = hopper::hosting::ServerLoader::from_instance(&t.loader)?;
            }
            if opts.memory_mb == 0 {
                opts.memory_mb = hopper::hosting::default_memory_mb(true, recommended);
            }
            let (r, used, note) = hopper::hosting::zip_import::create_from_local_zip(&zip, &opts, job)?;
            job.detail(r.ready_line());
            if let Some(n) = note {
                job.note(n);
            }
            for n in r.missing_notes() {
                job.note(n);
            }
            let _ = used.hosted_meta().save(&r.root);
            done(job.id(), r.root);
            Ok(Msg::ServersChanged)
        })
    }

    /// Makes a server to host here from a modpack that has no server
    /// files, built from its client pack (see
    /// `hosting::create_from_client_pack`), then lists it. The mods left
    /// out as client-only are listed in the task and in
    /// `left-out-client-mods.txt` in the server folder.
    pub fn create_hosted_from_folder(
        &self,
        opts: hopper::hosting::CreateOptions,
        src: PathBuf,
        done: impl FnOnce(u64, PathBuf) + Send + 'static,
    ) -> u64 {
        let title = format!("Copying {}", opts.name);
        self.spawn_job_id(title, move |job| {
            let dest = opts.folder();
            anyhow::ensure!(!dest.exists(), "A server called {} already exists here. Pick another name.", opts.name);
            job.detail(format!("Copying {}", src.display()));
            if let Err(e) = hopper::hosting::create::copy_tree(&src, &dest) {
                let _ = std::fs::remove_dir_all(&dest);
                return Err(e);
            }
            // The form's port, line in the server list and memory; the
            // folder keeps everything else, its start script included.
            let path = dest.join("server.properties");
            let mut p = hopper::hosting::Properties::load(&path)?;
            p.set("server-port", opts.port.to_string());
            if !opts.motd.trim().is_empty() {
                p.set("motd", opts.motd.trim());
            }
            p.save(&path)?;
            if let Err(e) = hopper::hosting::script::set_script_memory(&dest, opts.memory_mb) {
                log::warn!("setting {}'s memory: {e:#}", dest.display());
            }
            hopper::hosting::rcon::set_up_new_or_log(&dest);
            job.detail(match hopper::hosting::script::folder_problem(&dest) {
                Some(p) => p,
                None => "Ready".to_string(),
            });
            done(job.id(), dest);
            Ok(Msg::ServersChanged)
        })
    }

    pub fn create_hosted_from_client_pack(
        &self,
        mut opts: hopper::hosting::CreateOptions,
        pack: hopper::cf::Mod,
        file: hopper::cf::File,
        done: impl FnOnce(u64, PathBuf) + Send + 'static,
    ) -> u64 {
        let title = format!("Creating {}", opts.name);
        if opts.memory_mb == 0 {
            opts.memory_mb = hopper::hosting::default_memory_mb(true, 0);
        }
        self.spawn_job_id(title, move |job| {
            let (r, used) = hopper::hosting::create_from_client_pack(&pack, &file, &opts, job)?;
            // The list of client-only mods left out is in
            // left-out-client-mods.txt in the server folder.
            job.detail(r.ready_line());
            for n in r.missing_notes() {
                job.note(n);
            }
            if let Some(n) = r.note.clone() {
                job.note(n);
            }
            let _ = used.hosted_meta().save(&r.root);
            done(job.id(), r.root);
            Ok(Msg::ServersChanged)
        })
    }
}
