//! The app's shared state: settings, instances, running games, background
//! jobs and cached images. Views read it and call its methods; worker
//! threads report back through `Msg`.

use gpui_kit::*;
use hopper::game::Running;
use hopper::install::Update;
use hopper::instances::Instance;
use hopper::jobs::Jobs;
use hopper::server::{ServerInfo, Status};
use hopper::settings::Settings;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

mod config_sync;
mod disk_sync;
mod downloads;
mod events;
mod friends;
mod game;
mod group_needs;
mod hosting;
mod images;
mod instance_list;
mod jar_share;
mod jobs;
mod mod_files;
pub(crate) use mod_files::is_pack;
mod modpack;
mod only_here;
mod node_heads;
mod panel_events;
mod panel_slow;
mod server_mods;
mod server_offer;
mod servers;
mod startup;
mod sync_engine;
mod sync_modes;
mod system;
mod updates;
// Invite and SyncStatus are for the Friends screen being rebuilt on top.
#[allow(unused_imports)]
pub use friends::{FollowReq, FollowTarget, Invite, RecipeApplied, SyncStatus, follow_pack, redeem};
pub use only_here::{LockedChange, and_list};
pub use group_needs::Ask;
pub use jar_share::{CardState, JarCard, JarDone, JarNotNow, size_text};
pub use server_offer::{Before, ServerOffer};
pub use game::{loader_label, played};
pub(crate) use game::sync_cf_loader;
pub(crate) use modpack::sync_cf_pack;
pub use modpack::{pack_offer_holds, PackDone, PackGo, PackPage};
pub use images::{Lane, view_key};
pub use jobs::{JobTicks, fresh, work_done};
pub use hosting::Making;
pub use system::{TrTick, open_folder, open_path, reveal_path};
pub(crate) use events::MsgTx;
use events::PollWake;
use game::StartedWith;
use hosting::MakingList;
use images::{Anim, Image, ImageQueue};
use jobs::{DiskStamp, Preloaded};
use updates::UpdateQueue;
pub use server_mods::{RemoteLoose, remote as on_hopper_server, remote_config_files, remote_config_reset, remote_removal, remote_remove, remote_undo_remove};

/// Results from worker threads.
/// Hopper's own update, as far as it has got.
#[derive(Clone, Debug, PartialEq)]
pub enum SelfUpdate {
    Checking,
    UpToDate,
    Available(hopper::selfupdate::Release),
    Installing(String),
    /// Installed; runs from the next start.
    Ready(String),
    Failed(String),
}

pub enum Msg {
    SelfUpdate(SelfUpdate),
    /// What the background check found; applies only if nothing newer did.
    SelfUpdateRecheck(SelfUpdate),
    /// A pack update is about to write: how its group is told about it.
    PackNote(PathBuf, hopper::synccore::PackMode, hopper::synccore::PackPicks),
    /// A pack update ended well: what it did, for the update panel.
    PackDone(PathBuf, Arc<PackDone>),
    /// An instance was deleted.
    Forget(PathBuf),
    /// The rig's servers, read off the UI thread (it's a network share).
    RigServers(Vec<ServerInfo>),
    /// A Hopper Server's servers (by panel id), or why it couldn't list them.
    PanelServers(String, Result<Vec<ServerInfo>, String>),
    /// A Hopper Server's nodes (`None`: it couldn't say; see `node_heads`).
    NodeHeads(String, Option<hopper::hopperd_nodes::NodeHeads>),
    /// Asked a panel to update a node: its nodes now, and why it refused.
    NodeUpdateAsked(String, Option<hopper::hopperd_nodes::NodeHeads>, Option<String>),
    /// An SFTP / FTP site's servers (and its SSH key, to pin), or why not.
    SiteServers(String, Result<(Vec<ServerInfo>, Option<String>), String>),
    /// What changed on a paired Hopper Server (see `panel_events`).
    PanelEvents(String, Vec<hopper::hopperd::PanelChange>),
    /// An instance changed on disk; reload it.
    InstanceChanged(PathBuf),
    /// Instances' worlds damaged (or repaired) after a power cut.
    WorldChecks(HashMap<PathBuf, hopper::worldcheck::Status>),
    /// Jars sent to a Hopper Server that it has a copy of: asked about
    /// (see `StoreEvent::ServerJarsAsk`).
    ServerJarsAsk(PathBuf, Vec<(PathBuf, hopper::hopperd::ModConflict)>, bool),
    /// A mod was added or updated by the player (`Msg::added`): the inner
    /// message, then, in a group copy, what the new jars need and the pack
    /// lacks is asked about (`before`: the jars the mods folder had).
    Added(Box<Msg>, Option<HashSet<String>>),
    /// A group copy's jars were read for required mods the pack lacks.
    GroupNeeds(Box<group_needs::Scanned>),
    /// A shared jar's thread answered (`jar_share`).
    Jar(Box<jar_share::JarMsg>),
    /// A group copy was checked against its mods folder, or made to match.
    /// A server's mods were synced while it ran (when it had started):
    /// its pages offer a restart. Then as [`Msg::ServersChanged`].
    SyncedLive(PathBuf, String),
    /// Folders changed outside Hopper (see [`hopper::disk_watch`]).
    Disk(Vec<hopper::disk_watch::Change>),
    /// An instance read again after a change outside Hopper, and which
    /// content folder changed (if that's what it was).
    DiskLoaded(PathBuf, Option<Box<Instance>>, Option<hopper::disk_watch::Area>),
    /// F5's instances, each with the files it was read from as they were.
    Refreshed(Vec<(DiskStamp, Instance)>),
    /// Jars were identified after an older copy went back: reload, then
    /// ask for updates again (the record now names the older file).
    Reidentified(PathBuf),
    /// A mod went back to an older version: the mark its updates get.
    Reverted(PathBuf, hopper::settings::UpdateHold),
    /// Mods were updated: the instance is read again, and only those
    /// projects leave its list of available updates (no full re-check).
    /// Pages to open in the browser (Hopper's download window couldn't).
    OpenUrls(Vec<String>),
    /// A followed recipe was applied; remember its code.
    RecipeApplied(Box<RecipeApplied>),
    /// Applying a followed recipe failed: the root, the code, why, and the
    /// failed task's id. Tried again later (see `hopper::recipe::Retry`).
    RecipeFailed(PathBuf, String, anyhow::Error, u64),
    /// Other group members' changes were taken into a copy of a group
    /// pack (or that failed: the copy's local id, why, the task's id).
    /// Changes from the group were applied (or put back) on a group copy.
    SyncApplied(Box<sync_engine::SyncApplied>),
    /// Shared mod settings were read and written in a group copy, or wait
    /// for its game to close (`config_sync`).
    ConfigTicked(Box<config_sync::CfgTicked>),
    ConfigHeld(Box<config_sync::CfgHeld>),
    /// A new instance was made by following a friend's pack: remember the
    /// recipe for its root (known only once it was made).
    Followed(Box<hopper::settings::FollowedRecipe>),
    /// The names of mods whose files failed to come in for the pack
    /// followed at this root (`hopper::leftout::lookup`).
    LeftOutNamed(PathBuf, HashMap<String, String>),
    /// That new instance exists and its mods are going in: the follow is
    /// recorded now, so an install that never finishes still has one.
    FollowMade(Box<hopper::settings::FollowedRecipe>),
    /// Projects updated, download pages to fetch, and the project whose
    /// install or update asked for them (its button shows their progress).
    Updated(PathBuf, Vec<u64>, Vec<String>, Option<u64>),
    /// One project's update is in place while the job still runs: its offer
    /// leaves the update list now, so the row and the counts don't wait for
    /// the later items of the queue (no reload: the job saves per batch).
    UpdateDone(PathBuf, u64),
    /// Download pages for the download window, from a job that waits for
    /// them itself (instance, pages, the project that asked).
    Fetch(PathBuf, Vec<String>, Option<u64>),
    /// A running task found a file only the website gives: instance, page,
    /// the mod's name (see `hopper::jobs::Job::web_file`).
    WebFile(PathBuf, String, String),
    Running(HashMap<PathBuf, Running>),
    /// Categories looked up for installed projects, by [`hopper::modmeta::key`].
    Categories(HashMap<String, Vec<String>>),
    /// Which of a long list of image keys are in the disk cache already
    /// (see [`Store::want_images_spread`]).
    ImagesProbed(Vec<(String, Option<PathBuf>)>),
    Image {
        url: String,
        path: Option<PathBuf>,
    },
    /// An animated image decoded for playback (`None`: show the still).
    Anim {
        key: String,
        clip: Option<Arc<crate::anim::Clip>>,
    },
    /// What each update would stop loading: project → (mod, the range it
    /// needs).
    Betas(PathBuf, Vec<Update>),
    Breaks(PathBuf, u64, HashMap<u64, Vec<(String, String)>>),
    /// Projects whose installed file the author archived.
    Archived(PathBuf, std::collections::HashSet<u64>),
    /// A mods folder's Revert offers (see [`Store::revert_offer`]).
    Reverts(PathBuf, crate::revert_ui::Cached),
    Updates {
        root: PathBuf,
        result: Result<Vec<Update>, String>,
        /// The list before this check, to keep what it found.
        prev: Vec<Update>,
    },
    Status {
        key: PathBuf,
        status: Status,
    },
    /// Re-read the servers folder (a server was updated).
    ServersChanged,
    /// A server was made here from an instance: list it and pair the two,
    /// so Sync and the server's pack don't hang on its name.
    ServerMade { server: PathBuf, instance: PathBuf },
    Javas(Vec<hopper::java::JavaInstall>),
    Link(String),
    /// Newer modpack files, by instance folder.
    PackUpdates(Vec<(PathBuf, hopper::cf::File)>),
    /// A modpack's project and description, by pack project.
    PackPage(u64, Result<(hopper::cf::Mod, Vec<hopper::richtext::Segment>, Vec<String>), String>),
    /// A play session was recorded for this instance.
    SessionSaved(PathBuf),
    /// What an instance's last game crash names (`None`: it ended fine).
    Crashed(PathBuf, Option<hopper::crashdetect::Crash>, bool),
    /// A saved crash read again with today's rules (no notification).
    CrashReread(PathBuf, hopper::crashdetect::Crash),
    /// Who History says changed an instance's files since its running game's
    /// content was last compared (see [`Store::note_content`]).
    Actors(PathBuf, HashMap<String, String>),
    /// A running game wrote a crash report and is still open (its error
    /// screen).
    LiveCrash(PathBuf, hopper::crashdetect::Crash),
    /// Mods whose mixins failed while a game runs.
    LiveWarnings(PathBuf, Vec<hopper::crashdetect::Suspect>),
    /// A game looks stuck while it starts (see `crate::stuck`).
    Stuck(PathBuf, hopper::stuckstart::StuckReport),
    /// Why the game that just ended couldn't join a server or open a
    /// world (`None`: it could). See `join_help`.
    JoinChecked(PathBuf, Option<hopper::joinfail::JoinProblem>),
    /// The pack compared with its paired server, before it plays (and the
    /// inputs' key it was compared for).
    PreJoin(PathBuf, PathBuf, u64, Option<crate::join_help::PreJoin>),
    /// A translation finished (see `crate::translation`).
    Translated,
    /// A translation model finished downloading (by language code).
    TrDownloaded(&'static str),
    /// A job that reports only through its own progress line.
    Nothing,
    /// A server's mod list, read from its folder or fetched from its panel.
    ServerMods(PathBuf, Result<Box<server_mods::Fetched>, String>),
    /// A Hopper Server's mod list as the last run left it, shown until the
    /// panel answers.
    ServerModsKept(PathBuf, Option<Box<server_mods::Fetched>>),
    /// A change on a Hopper Server failed: why (the list is fetched again).
    RemoteFailed(PathBuf, String),
    /// A Hopper Server's update offers: the list, the pack's own mods apart,
    /// archived files, and what each update would break.
    RemoteUpdates(PathBuf, Box<server_mods::RemoteUpdates>),
}

impl Msg {
    /// After an install or import into the instance at `root`: the
    /// website-only files it left to download (pages not in `before`) go
    /// to the download window, and the task waits for them. `by` is the
    /// project that asked, for its button.
    pub fn installed(root: PathBuf, before: &[String], by: Option<u64>) -> Msg {
        let pages: Vec<String> = hopper::modpack::pending_urls_at(&root).into_iter().filter(|u| !before.contains(u)).collect();
        if pages.is_empty() { Msg::InstanceChanged(root) } else { Msg::Updated(root, Vec::new(), pages, by) }
    }
}

/// What the store tells the window about.
pub enum StoreEvent {
    /// Dropped jars a Hopper Server has a copy of already: replace, keep
    /// both or skip each. `added`: others of the drop went in and are still
    /// to be identified.
    ServerJarsAsk { root: PathBuf, jars: Vec<(PathBuf, hopper::hopperd::ModConflict)>, added: bool },
    /// A game started (none was running).
    GameStarted,
    /// The last running game ended.
    GamesEnded,
    /// A curseforge:// link arrived (from the website or a second Hopper).
    Link(String),
    /// Another Hopper asks to pair.
    PairRequest(hopper::peer::PairRequest),
    /// An instance's game crashed: (its name, the mod Hopper suspects most,
    /// if any, whether the game is still open on its error screen).
    GameCrashed(String, Option<String>, bool, bool),
    /// An instance's game couldn't join a server or open a world: (its
    /// name, the card's title, why).
    JoinFailed(String, String, String),
    /// The hosted-server scheduler did something: (message, is a problem).
    Schedule(String, bool),
    /// A play session of this instance was saved.
    SessionSaved(PathBuf),
    /// Show a project's page beside an instance (a link in a changelog).
    Peek { root: PathBuf, project: u64 },
    /// Search Browse for a mod to install into `root`.
    Find { root: PathBuf, text: String },
    /// Show a project's page in Browse (a link in a description).
    Project(u64),
    /// Open a server's page (`compare`: on its Sync tab), from a menu
    /// that isn't on that page.
    ShowServer { root: PathBuf, compare: bool },
    /// Open an instance in the Library.
    ShowInstance(PathBuf),
    /// Open an instance's Settings tab (its Group sync block is at the top).
    ShowSettings(PathBuf),
    /// Open an instance's or a server's settings at its memory.
    ShowMemory(PathBuf),
    /// Files in an instance's content folder changed outside Hopper: the
    /// tab showing them reads them again.
    DiskContent(PathBuf, hopper::disk_watch::Area),
    /// Something about a server on a Hopper Server changed elsewhere: its
    /// open tab loads again. The areas are hopperd's (`mods`, `files`…).
    PanelChanged(PathBuf, Vec<String>),
    /// A server's crash reports were deleted or came back (its folder): every
    /// view that shows the server's last crash reads it again.
    CrashesChanged(PathBuf),
    /// A server's picture was just changed from here: show the new one.
    ServerIcon { root: PathBuf, png: Vec<u8> },
    /// Something to tell the user in a notice: (text, is a problem).
    Notice(String, bool),
    /// GitHub's rate limit for this PC is used up: one notice for every
    /// pack and retry it holds up, with a way to add a token.
    GitHubLimited(String),
    /// A friend's shared settings were written into a mod's files: the
    /// notice offers Undo.
    SettingsArrived { root: PathBuf, wrote: hopper::configsync::Wrote1, group: String },
    /// Shared settings were written into (or put back in) the instance at
    /// this root: an open settings view reads its files again.
    SettingsWritten(PathBuf),
    /// A friend started sharing a mod's settings: the notice offers Keep
    /// mine.
    SettingsShared { root: PathBuf, m: String, mod_name: String, who: String },
    /// A group kept in step has a pack this PC never followed: the notice
    /// asks Get (the Follow dialog) or Not now (`group`: the group's id).
    PackOffer { e: Box<hopper::mailbox::Event>, group: String, text: String },
    /// A mod the player added to a group's pack needs mods the pack lacks:
    /// the dialog asks whether to add them to the group too.
    GroupNeeds(Box<group_needs::Ask>),
    /// Open Browse on modpacks to host one (New server's Modpack tab):
    /// None on this PC, else on that paired Hopper Server.
    BrowsePacksFor(Option<String>),
}

impl EventEmitter<StoreEvent> for Store {}

/// Pending updates for one instance.
/// How long an instance's update list counts as current.
pub const UPDATES_MAX_AGE: Duration = Duration::from_secs(30 * 60);

/// How often a running Hopper looks for a newer release of itself
/// (GitHub allows 60 unauthenticated API calls an hour).
/// How often every server is pinged again.
pub const PING_EVERY: Duration = Duration::from_secs(30);

pub const SELF_UPDATE_EVERY: Duration = Duration::from_secs(30 * 60);

/// Pending updates for one instance: the last check's list stays up while
/// a new check runs or after one fails (see `hopper::update_list`).
pub use hopper::update_list::UpdateList as Updates;

pub struct Store {
    settings: Settings,
    instances: Vec<Instance>,
    /// Counts changes to `instances` and `server_insts` (every way in:
    /// `inst_mut`, `put_instance`, a list read again): a view that keeps
    /// something worked out from an instance works it out again when this
    /// moves, instead of on every redraw.
    inst_rev: u64,
    /// Instances handed out by [`Store::instance_shared`], as of `inst_rev`.
    shared: std::cell::RefCell<(u64, HashMap<PathBuf, Arc<Instance>>)>,
    /// Servers' mod lists shown in the Mods table (see `server_mods.rs`):
    /// found by `instance` like the Library's, never listed with them.
    server_insts: Vec<Instance>,
    /// Why a Hopper Server's list couldn't be fetched, by root.
    server_mods_err: HashMap<PathBuf, String>,
    /// A Hopper Server's untracked jars, by root.
    remote_loose: HashMap<PathBuf, Vec<RemoteLoose>>,
    /// Hopper Server lists being fetched, and those to fetch again after.
    server_fetching: std::collections::HashSet<PathBuf>,
    server_refetch: std::collections::HashSet<PathBuf>,
    /// Instances with something to say about a power cut.
    pub(crate) world_checks: HashMap<PathBuf, hopper::worldcheck::Status>,
    running: HashMap<PathBuf, Running>,
    /// Each instance's last game crash, read from its file once asked for.
    crashes: HashMap<PathBuf, Option<hopper::crashdetect::Crash>>,
    /// Crash reports already told while their game was still open.
    live_told: HashMap<PathBuf, PathBuf>,
    /// Games that look stuck while starting (`crate::stuck`).
    pub(crate) stuck: crate::stuck::StuckState,
    /// Join problems and the pre-join comparison (`join_help`).
    pub(crate) joins: crate::join_help::Joins,
    /// Mixin failures of each instance's current or last game.
    warnings: HashMap<PathBuf, Vec<hopper::crashdetect::Suspect>>,
    jobs: Jobs,
    /// Notified when only a running job's detail or progress moved, which
    /// the tasks button shows: observing the store would redraw whole pages
    /// up to 20 times a second through a download.
    job_ticks: Entity<JobTicks>,
    images: HashMap<String, Image>,
    anims: HashMap<String, Anim>,
    /// Ready clips' keys, oldest first.
    anims_ready: std::collections::VecDeque<String>,
    /// A [`Store::sweep_anims`] task is running.
    anim_sweep: bool,
    /// A coalesced `cx.notify()` for background image/anim arrivals is pending.
    image_notify_due: bool,
    /// Installed projects' categories (`None` until the disk cache is read);
    /// keys being fetched are in `cats_pending`.
    cats: Option<HashMap<String, Vec<String>>>,
    cats_pending: std::collections::HashSet<String>,
    updates: HashMap<PathBuf, Updates>,
    pub(crate) packs: HashMap<(PathBuf, u32), crate::pack_store::PackCatalog>,
    /// Per instance, the mods each update would stop loading (see
    /// [`Store::update_breaks`]).
    breaks: HashMap<PathBuf, HashMap<u64, Vec<(String, String)>>>,
    /// Per instance, newer betas of mods that take releases only (see
    /// [`install::check_betas`]).
    betas: HashMap<PathBuf, Vec<Update>>,
    /// Which run of the breaks scan is the latest per instance, so a slow
    /// older run can't overwrite a newer answer.
    breaks_gen: HashMap<PathBuf, u64>,
    /// Per Hopper Server, newer files of mods its pack ships (offered one
    /// at a time, never with Update all) and the pack's newer version.
    pack_offers: HashMap<PathBuf, (Vec<Update>, Option<String>)>,
    archived: HashMap<PathBuf, std::collections::HashSet<u64>>,
    /// Per instance or server folder, the mods an older version would fix
    /// (by jar), as of the mods folder's modified time; folders being read.
    reverts: HashMap<PathBuf, crate::revert_ui::Cached>,
    reverts_pending: HashSet<PathBuf>,
    /// When each instance's update check last started.
    updates_at: HashMap<PathBuf, Instant>,
    servers: Vec<ServerInfo>,
    /// Hopper's own Microsoft accounts (for launching directly).
    accounts: hopper::accounts::Accounts,
    /// The old single sign-in is saved but not yet in the list.
    legacy_login: bool,
    /// The newer modpack file each instance is offered.
    pack_updates: HashMap<PathBuf, hopper::cf::File>,
    pack_pages: HashMap<u64, PackPage>,
    /// Java installs on this PC, once detected.
    javas: Option<Vec<hopper::java::JavaInstall>>,
    javas_asked: bool,
    statuses: HashMap<PathBuf, Status>,
    /// Servers with a ping on its way.
    pinging: HashSet<PathBuf>,
    /// Each server's state in the server panel, when one is set up.
    panel_stats: HashMap<PathBuf, hopper::panel::PanelStats>,
    /// The servers folder's servers, before merging.
    folder_servers: Vec<ServerInfo>,
    /// Each Hopper Server's servers (by panel id), or why it couldn't list them.
    panel_servers: HashMap<String, Result<Vec<ServerInfo>, String>>,
    /// The list each Hopper Server last answered with: its servers stay
    /// listed (beside the error) while it can't be reached.
    panel_last: HashMap<String, Vec<ServerInfo>>,
    /// Paired panels asked for their list and not answered yet, since when.
    panel_asked: HashMap<String, std::time::Instant>,
    /// Each Hopper Server's nodes, by panel id (see `node_heads`).
    node_heads: HashMap<String, hopper::hopperd_nodes::NodeHeads>,
    /// Each SFTP / FTP site's servers (by site id), or why it couldn't list them.
    site_servers: HashMap<String, Result<Vec<ServerInfo>, String>>,
    /// Pack files that couldn't be downloaded automatically, per instance.
    pending: HashMap<PathBuf, Vec<hopper::modpack::Pending>>,
    /// Servers Hopper hosts on this PC, and the panel that runs them.
    local: Arc<hopper::hosting::LocalPanel>,
    /// Servers being made (New server, Browse's Make a server): a row in
    /// the server list each, with progress and Cancel, then Start or Open.
    making: Arc<Mutex<MakingList>>,
    /// Daily restarts, crash restarts and autostart for hosted servers.
    scheduler: Option<hopper::hosting::Scheduler>,
    /// What each running game started with, to tell whether its content
    /// changed since (see [`Store::changes_while_running`]).
    started_with: HashMap<PathBuf, StartedWith>,
    /// Servers synced while they ran, by folder: when the server had
    /// started then (the panel's word; empty when unknown). Gone once it
    /// stops or restarts.
    live_syncs: HashMap<PathBuf, (String, std::time::Instant)>,
    /// Instances jobs are changing: each one's line of jobs, the running
    /// one first and the rest waiting their turn.
    lanes: Arc<hopper::lanes::Lanes>,
    /// Instances jobs read again in their own thread as they ended
    /// ([`preload`]).
    preloaded: Preloaded,
    /// Instances whose game is being launched (the Play button says so).
    launching: Arc<std::sync::Mutex<std::collections::HashSet<PathBuf>>>,
    /// Mod updates of instances an update job is running on: the batch
    /// it's on and what waits for it.
    update_queue: Arc<Mutex<HashMap<PathBuf, UpdateQueue>>>,
    /// Mods updated by a job, by instance, until the mods table has shown
    /// them as Updated and let them go ([`Store::forget_updates`]).
    recent_updates: Arc<Mutex<HashMap<PathBuf, Vec<Update>>>>,
    /// [`Store::update_extras`].
    update_extras: Arc<Mutex<HashMap<PathBuf, (Vec<hopper::install::Added>, Vec<hopper::install::Need>)>>>,
    /// Java downloads by key ("java-21", "graalvm-25"): their jobs.
    java_jobs: HashMap<String, u64>,
    /// Pages for the download window, and whether it's open.
    fetch_queue: Arc<Mutex<(bool, Vec<String>)>>,
    /// Files the download window gets or got, with each one's step, for
    /// the buttons waiting on them ([`Store::fetch_view`]).
    fetching: Arc<Mutex<Vec<crate::fetch_progress::FetchFile>>>,
    /// Running pack updates by instance or server folder: (job, version it
    /// goes to). The update dialog closes on Update, so the row and header
    /// show its progress instead ([`Store::pack_job`]).
    pack_jobs: Arc<Mutex<HashMap<PathBuf, (u64, String)>>>,
    /// How far those were, in whole percent, when pages last redrew.
    pack_shown: Vec<(u64, Option<u32>)>,
    /// The last pack update of each instance since Hopper started.
    pack_done: HashMap<PathBuf, Arc<PackDone>>,
    /// An update panel asked for from outside the Library (a dialog, Tasks,
    /// Browse): the window shows it on its next look ([`Self::ask_pack`]).
    pack_ask: Option<(PathBuf, Option<(hopper::cf::File, bool)>)>,
    /// Image URLs waiting for the download workers.
    image_queue: Arc<(std::sync::Mutex<ImageQueue>, std::sync::Condvar)>,
    /// Hopper's own update, once checked.
    self_update: Option<SelfUpdate>,
    _panel_poll: Option<Task<()>>,
    /// Watches Downloads for files to download by hand.
    _download_watch: Option<Task<()>>,
    _update_watch: Option<Task<()>>,
    _ping_watch: Option<Task<()>>,
    _self_update_watch: Option<Task<()>>,
    /// Bumped whenever servers change on disk.
    server_rev: u64,
    /// Per server, bumped when its Hopper Server says its mods changed (the
    /// other servers' comparisons stand).
    server_revs: HashMap<PathBuf, u64>,
    /// Per instance, mods switched while the game holds their jar: what they
    /// turn into once it lets go (`hopper::locked::switches`).
    waiting: HashMap<PathBuf, HashMap<String, bool>>,
    peer_hub: Option<std::sync::Arc<hopper::peer::Hub>>,
    peer_error: Option<String>,
    /// What the hub last shared, to update it when instances change.
    shared_sig: u64,
    /// The pair request already shown.
    asked: Option<String>,
    /// Another Hopper asked to pair this run: a sign the user runs servers.
    pair_asked: bool,
    /// The mailbox (see `friends.rs`): the account, what's wrong with it in
    /// players' words, and whether the feed has answered yet.
    mailbox: Option<std::sync::Arc<hopper::mailbox::Mailbox>>,
    mailbox_error: Option<String>,
    mailbox_heard: bool,
    mailbox_seq: u64,
    mailbox_friends: Vec<hopper::mailbox::Friend>,
    /// The most friends the mailbox allows (0: it doesn't say).
    mailbox_max: usize,
    /// The latest code of each pack friends share with this PC.
    mailbox_recipes: Vec<hopper::mailbox::Event>,
    /// Groups this PC owns, is in or is invited to, as the relay sees them.
    mailbox_groups: Vec<hopper::mailbox::Group>,
    /// Read the groups on the next publish tick; when they were last read.
    groups_due: bool,
    groups_at: Option<Instant>,
    /// They are being read now.
    groups_reading: bool,
    /// When reading them failed last (none: the last read went well).
    groups_failed: Option<Instant>,
    /// When the friend list is read again (see `friends::FriendReads`).
    friend_reads: friends::FriendReads,
    /// Open invite codes, one per purpose (plain, or following a pack).
    mailbox_invites: Vec<friends::Invite>,
    /// What was last published to the mailbox, to publish on real changes.
    mailbox_sig: u64,
    /// A publish failed then; waits a minute before trying again.
    publish_failed_at: Option<Instant>,
    /// Each shared pack's look (by instance id) when it last went out, or
    /// when this run first saw it; a pack that differs has changes waiting.
    sent_sigs: HashMap<String, u64>,
    /// Whether `sent_sigs` has its first look at every shared pack.
    sent_seeded: bool,
    /// Names of the shared packs whose changes haven't gone out yet.
    unsent: Vec<String>,
    /// A publish is on its way to the mailbox.
    publishing: bool,
    /// "Share my changes: When I press Push": packs (instance ids) the
    /// player pressed Push for, until they go out; what each held-back
    /// pack has to send, as worked out for its look then (`share_sig`);
    /// and the packs being worked out now.
    push_now: HashSet<String>,
    to_push: HashMap<String, sync_modes::ToPush>,
    to_push_busy: HashSet<String>,
    /// The last failed send the player was told about, so a retry that
    /// fails the same way doesn't say it again.
    publish_said: Option<String>,
    /// Where each instance (by id) was last seen, to check a shared pack
    /// missing from the list is really gone before taking it back.
    instance_homes: HashMap<String, PathBuf>,
    /// A shared pack missing from the list was still on disk then (it
    /// failed to load once); looked at again a minute later.
    stale_held_at: Option<Instant>,
    /// Group packs ("from/inst") being installed to keep a group in step.
    auto_following: HashSet<String>,
    /// New group packs ("from/inst") offered this run with Get / Not now,
    /// so the offer isn't shown again while it's up or after it's closed.
    pack_offered: HashSet<String>,
    /// `--dialog given-up`'s sample line (empty otherwise).
    given_up_preview: Vec<(PathBuf, String)>,
    _mailbox_watch: Option<Task<()>>,
    _mailbox_publish: Option<Task<()>>,
    /// The player's answer about mods from other sources for a follow
    /// that waits for its instance (a task or the game) before it applies.
    pending_follow: HashMap<PathBuf, Option<Vec<hopper::sources::carry::Pin>>>,
    /// Follows being applied now, so the same code isn't started twice.
    follow_applying: HashSet<PathBuf>,
    /// Follows whose last automatic apply failed, by instance root.
    follow_retry: HashMap<PathBuf, hopper::recipe::Retry>,
    /// When each file that failed to come in was last asked a name for
    /// (`hopper::leftout::key`), so a list on screen never asks in a loop.
    left_out_asked: HashMap<String, std::time::Instant>,
    /// The friends sync core's engines, one per group copy.
    sync: sync_engine::SyncCore,
    /// Until when the GitHub rate-limit notice already told the player, so
    /// each pack and retry it holds up doesn't say it again.
    github_limit_told: Option<Instant>,
    /// Group copies (local ids) where Pull now is checking the group or
    /// taking its changes in (the value: whether the group answered), and the
    /// last answer it gave for each, with its text, whether it reads as a
    /// problem, and when.
    group_pulling: HashMap<String, bool>,
    group_pulled: HashMap<String, (String, bool, Instant)>,
    /// When this PC last heard from the group's server (unix seconds).
    mailbox_checked: Option<u64>,
    /// `--dialog sync-chip`: the hero shows these made-up sync chips (a
    /// state name, see `sync_chip::preview`) instead of the real ones.
    pub sync_chip_preview: Option<String>,
    /// Required mods the group copies' packs lack (`group_needs`).
    group_needs: group_needs::State,
    /// Sharing a jar that is on no mod site (`jar_share`).
    jar: jar_share::JarShare,
    /// Members' copies that came before this PC's copy of the pack was
    /// set up, by sender and pack; the newest of each.
    group_strays: HashMap<(String, String), hopper::mailbox::Event>,
    /// Shared mod settings in group copies.
    cfg: config_sync::CfgState,
    /// Modpacks (project ids) whose server files were downloaded this run.
    server_files_got: std::collections::HashSet<u64>,
    /// Instance roots the game watcher looks for.
    watched: Arc<Mutex<Vec<PathBuf>>>,
    /// Translated changelogs and descriptions.
    translations: crate::translation::Translations,
    /// Notified when a translation finishes, for views that are cached.
    tr_tick: Entity<TrTick>,
    tx: MsgTx,
    wake: hopper::waker::Waker,
    /// Settings as last written, to save only real changes.
    saved_settings: String,
    /// Notices instances changing outside Hopper.
    disk: hopper::disk_watch::DiskWatch,
    /// Changes outside Hopper that came while a job was writing: tried
    /// again once it's done.
    disk_later: Vec<hopper::disk_watch::Change>,
    _poll: Task<()>,
}
