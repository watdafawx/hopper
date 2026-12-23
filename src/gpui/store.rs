//! The app's shared state: settings, instances, running games, background
//! jobs and cached images. Views read it and call its methods; worker
//! threads report back through `Msg`.

use gpui_kit::*;
use hopper::file_age::Age;
use hopper::game::Running;
use hopper::install::{self, Update};
use hopper::instances::{self, Instance};
use hopper::jobs::{Job, Jobs};
use hopper::server::{ServerInfo, Status};
use hopper::settings::Settings;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

mod config_sync;
mod disk_sync;
mod friends;
mod group_needs;
mod jar_share;
mod only_here;
mod node_heads;
mod panel_events;
mod panel_slow;
mod server_mods;
mod server_offer;
mod sync_engine;
mod sync_modes;
// Invite and SyncStatus are for the Friends screen being rebuilt on top.
#[allow(unused_imports)]
pub use friends::{FollowReq, FollowTarget, Invite, RecipeApplied, SyncStatus, follow_pack, redeem};
pub use only_here::{LockedChange, and_list};
pub use group_needs::Ask;
pub use jar_share::{CardState, JarCard, JarDone, JarNotNow, JarService, size_text};
pub use server_offer::{Before, ServerOffer};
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

/// A pack update the player started ([`Store::update_pack`]).
pub struct PackGo {
    pub plan: hopper::packdiff::UpdatePlan,
    /// To an older version.
    pub back: bool,
    /// "Wipe my changes": the instance ends as a fresh install of the pack.
    pub wipe: bool,
    pub backup_worlds: bool,
}

/// What a pack update did, for the update panel's last page.
pub struct PackDone {
    /// Its job, for its toast's Show.
    pub job: u64,
    pub plan: hopper::packdiff::UpdatePlan,
    /// The version it went to, as shown.
    pub to: String,
    pub file_id: u64,
    /// When it started: its History entry is the first one since.
    pub since: u64,
    /// It went to an older version.
    pub back: bool,
    /// The installed version put on again.
    pub again: bool,
    pub wiped: bool,
}

pub enum Msg {
    SelfUpdate(SelfUpdate),
    /// What the background check found; applies only if nothing newer did.
    SelfUpdateRecheck(SelfUpdate),
    /// Look for pack updates again (after a failed update took the offer).
    RecheckPacks,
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
    /// Newer modpack files, by pack project.
    PackUpdates(Vec<(u64, hopper::cf::File)>),
    /// A modpack's project and description, by pack project.
    PackPage(u64, Result<(hopper::cf::Mod, Vec<hopper::richtext::Segment>, Vec<String>), String>),
    /// A play session was recorded for this instance.
    SessionSaved(PathBuf),
    /// What an instance's last game crash names (`None`: it ended fine).
    Crashed(PathBuf, Option<hopper::crashdetect::Crash>),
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
    GameCrashed(String, Option<String>, bool),
    /// An instance's game couldn't join a server or open a world: (its
    /// name, the card's title, why).
    JoinFailed(String, String, String),
    /// The hosted-server scheduler did something: (message, is a problem).
    Schedule(String, bool),
    /// A play session of this instance was saved.
    SessionSaved(PathBuf),
    /// Show a project's page beside an instance (a link in a changelog).
    Peek { root: PathBuf, project: u64 },
    /// Show a project's page in Browse (a link in a description).
    Project(u64),
    /// Open a server's page (`compare`: on its Sync tab), from a menu
    /// that isn't on that page.
    ShowServer { root: PathBuf, compare: bool },
    /// Open an instance in the Library.
    ShowInstance(PathBuf),
    /// Open an instance's Settings tab (its Group sync block is at the top).
    ShowSettings(PathBuf),
    /// Files in an instance's content folder changed outside Hopper: the
    /// tab showing them reads them again.
    DiskContent(PathBuf, hopper::disk_watch::Area),
    /// Something about a server on a Hopper Server changed elsewhere: its
    /// open tab loads again. The areas are hopperd's (`mods`, `files`…).
    PanelChanged(PathBuf, Vec<String>),
    /// A server's crash reports were deleted or came back (its folder): every
    /// view that shows the server's last crash reads it again.
    CrashesChanged(PathBuf),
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

/// A modpack's page from CurseForge or Modrinth, for the Overviews.
pub enum PackPage {
    Loading,
    /// The project, its description (`richtext::to_segments`) and the
    /// description's image keys (see `imgcache::split_width`).
    Ready(hopper::cf::Mod, Vec<hopper::richtext::Segment>, Vec<String>),
    Failed(String),
}

/// A cached remote image.
#[derive(Clone)]
enum Image {
    Loading,
    Ready(PathBuf),
    Failed,
}

/// How soon a wanted image is fetched: what is on screen first, then what
/// is about to be, then guesses at what will be opened next.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Lane {
    /// On screen now: a peek's gallery strip, the picture in the viewer.
    Now,
    /// Shows soon: a description's pictures, icons in lists.
    Soon,
    /// Warmed ahead in case it's opened (full-size gallery images): only
    /// [`LATER_WORKERS`] at a time, so they never hold up the others.
    Later,
}

/// Image workers; at most [`LATER_WORKERS`] of them on [`Lane::Later`].
const IMAGE_WORKERS: usize = 6;
const LATER_WORKERS: usize = 2;

/// Images waiting for a worker, by lane.
#[derive(Default)]
struct ImageQueue {
    lanes: [std::collections::VecDeque<String>; 3],
    later_running: usize,
}

impl ImageQueue {
    fn lane_ix(l: Lane) -> usize {
        match l {
            Lane::Now => 0,
            Lane::Soon => 1,
            Lane::Later => 2,
        }
    }

    /// The next image a free worker takes, and whether it's a warm-up.
    fn take(&mut self) -> Option<(String, bool)> {
        for i in 0..2 {
            if let Some(u) = self.lanes[i].pop_front() {
                return Some((u, false));
            }
        }
        if self.later_running < LATER_WORKERS {
            let u = self.lanes[2].pop_front()?;
            self.later_running += 1;
            return Some((u, true));
        }
        None
    }

    /// Moves `url`, still waiting in a slower lane, up to `lane`.
    fn promote(&mut self, url: &str, lane: Lane) {
        let to = Self::lane_ix(lane);
        for i in to + 1..3 {
            if let Some(at) = self.lanes[i].iter().position(|u| u == url) {
                self.lanes[i].remove(at);
                self.lanes[to].push_back(url.to_string());
                return;
            }
        }
    }

    /// Takes the waiting ones of `urls` off the queue; returns those taken.
    fn cancel(&mut self, urls: &std::collections::HashSet<&str>) -> Vec<String> {
        let mut gone = Vec::new();
        for lane in &mut self.lanes {
            lane.retain(|u| {
                let keep = !urls.contains(u.as_str());
                if !keep {
                    gone.push(u.clone());
                }
                keep
            });
        }
        gone
    }
}

/// An image key wanted animated (see [`Store::want_anim`]).
enum Anim {
    /// Waiting for the image itself to be cached.
    Waiting,
    Decoding,
    Ready(Arc<crate::anim::Clip>),
    /// One frame, too big, or failed: the still is shown.
    Still,
}

/// Decoded clips kept at once; the oldest goes (and frees its GPU copies).
const ANIMS_KEPT: usize = 12;

/// Small clips (logos, see `logos.rs`) kept at once, counted apart: a page
/// of results shows a dozen or two, and each is a few hundred KB.
const SMALL_ANIMS_KEPT: usize = 40;

/// Bytes of decoded page GIFs kept at once, and of logos. Each byte is held
/// twice once drawn (the frames here and their GPU copies), and a count alone
/// let a dozen long GIFs keep over a GB after a run of description pages.
const ANIMS_BUDGET: usize = 64 << 20;
const SMALL_ANIMS_BUDGET: usize = 16 << 20;

/// A clip no page has drawn for this long goes: a page that shows it again
/// decodes it again, which is far cheaper than keeping every GIF met.
const ANIM_LINGER: Duration = Duration::from_secs(20);

/// A clip drawn this recently is on screen, and never goes to make room:
/// it would only be decoded again on the next frame.
const ANIM_GRACE: Duration = Duration::from_secs(2);

/// How often ready clips are checked against [`ANIM_LINGER`].
const ANIM_SWEEP: Duration = Duration::from_secs(5);

/// Which ready clips go, given each one's key, bytes and how long since a
/// page drew it: any unseen for `linger`, then the longest unseen until at
/// most `kept` clips and `budget` bytes are left. None seen within `grace`.
fn anims_to_drop(
    clips: &[(String, usize, Duration)],
    kept: usize,
    budget: usize,
    grace: Duration,
    linger: Duration,
) -> Vec<String> {
    let (mut gone, mut left): (Vec<_>, Vec<_>) = clips.iter().partition(|c| c.2 >= linger);
    left.sort_by_key(|c| std::cmp::Reverse(c.2));
    let (mut count, mut bytes) = (left.len(), left.iter().map(|c| c.1).sum::<usize>());
    for c in left {
        if (count <= kept && bytes <= budget) || c.2 < grace {
            break;
        }
        gone.push(c);
        count -= 1;
        bytes -= c.1;
    }
    gone.into_iter().map(|c| c.0.clone()).collect()
}

/// Whether clip `key` is a small one (a logo), see [`SMALL_ANIMS_KEPT`].
fn small_anim(key: &str) -> bool {
    matches!(anim_parts(key).1, Some(w) if w <= crate::anim::LOGO.max_width)
}

/// Marks the key of a clip decoded big for the image viewer (see
/// [`Store::want_anim_view`]), apart from the page's copy of the same image.
const VIEW_SUFFIX: &str = "#view";

thread_local! {
    /// Set on a job's thread when the job waited for another one on the
    /// same instance (see [`fresh`]).
    static WAITED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// What a [`Store::queue_work`] job handed back, once its thread let go of
/// it: `None` when it ended without running (cancelled while it waited).
pub async fn work_done<T>(exec: gpui::BackgroundExecutor, slot: Arc<std::sync::Mutex<Option<T>>>) -> Option<T> {
    // The job holds the other handle until its work ran or was dropped.
    // Looked at often: a removal's toast says "Removing…" till then.
    while Arc::strong_count(&slot) > 1 {
        exec.timer(Duration::from_millis(30)).await;
    }
    slot.lock().unwrap_or_else(|e| e.into_inner()).take()
}

/// What a [`Store::queue_remove`] task did.
pub struct RemoveDone {
    /// Each file that went to History, by where it was, with where it is
    /// (a file the game holds is only queued to go, and has none yet).
    pub kept: Vec<(PathBuf, PathBuf)>,
    /// Their projects, to drop from the update list.
    ids: Vec<u64>,
    /// Whether any was a file the instance doesn't track.
    loose: bool,
    /// Why it stopped early (what went before it stays gone).
    pub error: Option<String>,
}

/// A job's copy of its instance, read again from disk when the job waited
/// its turn behind another: it was taken when the job was asked for, and
/// the job before it has changed the instance since.
pub fn fresh(inst: &mut Instance) {
    if WAITED.with(|w| w.get()) {
        hopper::instances::reload(inst);
    }
}

/// The key of image `url`'s big clip for the image viewer.
pub fn view_key(url: &str) -> String {
    format!("{url}{VIEW_SUFFIX}")
}

/// What a clip key decodes: the URL, the width to show it at, and how big
/// it may get.
fn anim_parts(key: &str) -> (&str, Option<u32>, crate::anim::Limits) {
    match key.strip_suffix(VIEW_SUFFIX) {
        Some(url) => (url, None, crate::anim::VIEWER),
        None => {
            let (url, width) = hopper::imgcache::split_width(key);
            let small = width.is_some_and(|w| w <= crate::anim::LOGO.max_width);
            (url, width, if small { crate::anim::LOGO } else { crate::anim::PAGE })
        }
    }
}

/// A running game's content when it started, and what changed since.
struct StartedWith {
    stamp: std::collections::BTreeSet<(String, u64)>,
    /// What was known of those files then, to name an update as the mod it was.
    known: Vec<hopper::restart_list::Known>,
    /// When the stamp was taken (unix seconds): History is read from here, so
    /// nobody is named for a change from before Hopper looked.
    at: i64,
    /// One row per mod or pack that loads differently now; empty when nothing does.
    rows: Vec<hopper::restart_list::Row>,
    /// Who History says changed each file since `at`, by file name. It may
    /// arrive after the rows ([`Msg::Actors`]).
    who: HashMap<String, String>,
    dismissed: bool,
}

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
struct MakingList {
    rows: Vec<Making>,
    made: HashMap<u64, (PathBuf, Option<String>)>,
}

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
    pack_updates: HashMap<u64, hopper::cf::File>,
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
    live_syncs: HashMap<PathBuf, String>,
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

/// What wakes the store's poll loop when there is work. A worker thread that
/// wants a full redraw calls [`PollWake::full`], one that only moved a job's
/// progress calls [`PollWake::tick`]. Both set an [`AtomicBool`] so a burst of
/// updates collapses into one redraw, and push one token into an unbounded
/// channel the loop blocks on, so an idle Hopper never ticks.
struct PollWake {
    dirty: Arc<AtomicBool>,
    ticked: Arc<AtomicBool>,
    signal: async_channel::Sender<()>,
}

impl PollWake {
    fn new() -> (Self, async_channel::Receiver<()>) {
        let (signal, rx) = async_channel::unbounded();
        // The store starts dirty so its first pass refreshes and draws;
        // one token lets the loop's first wait return at once.
        let _ = signal.try_send(());
        (
            Self {
                dirty: Arc::new(AtomicBool::new(true)),
                ticked: Arc::new(AtomicBool::new(false)),
                signal,
            },
            rx,
        )
    }

    /// The waker for a full redraw (a job started or finished, a file
    /// changed, a message landed).
    fn full(&self) -> hopper::waker::Waker {
        let dirty = self.dirty.clone();
        let signal = self.signal.clone();
        Arc::new(move || {
            dirty.store(true, Ordering::Relaxed);
            let _ = signal.try_send(());
        })
    }

    /// The waker for job progress only (the tasks list redraws; the rest
    /// of the UI needn't).
    fn tick(&self) -> hopper::waker::Waker {
        let ticked = self.ticked.clone();
        let signal = self.signal.clone();
        Arc::new(move || {
            ticked.store(true, Ordering::Relaxed);
            let _ = signal.try_send(());
        })
    }

    fn dirty(&self) -> &Arc<AtomicBool> {
        &self.dirty
    }

    fn ticked(&self) -> &Arc<AtomicBool> {
        &self.ticked
    }

    /// The signal sender, for [`MsgTx`] to wake the loop when a message is
    /// sent (a message doesn't go through [`PollWake::full`] / [`PollWake::tick`]).
    fn signal(&self) -> async_channel::Sender<()> {
        self.signal.clone()
    }
}

/// Sends a [`Msg`] to the store and wakes its poll loop, so a message is
/// always drained at once — never left to whatever else happens to wake the
/// loop. Every worker that reports back clones one of these instead of a bare
/// [`Sender`], so a send can't forget to wake.
#[derive(Clone)]
pub(crate) struct MsgTx {
    tx: Sender<Msg>,
    signal: async_channel::Sender<()>,
}

impl MsgTx {
    fn new(tx: Sender<Msg>, signal: async_channel::Sender<()>) -> Self {
        Self { tx, signal }
    }

    /// Queues `msg` and wakes the poll loop. The wake fires even when the
    /// store is gone (the loop is shutting down too), so the send's result is
    /// the only thing worth reporting.
    pub(crate) fn send(&self, msg: Msg) -> Result<(), std::sync::mpsc::SendError<Msg>> {
        let r = self.tx.send(msg);
        let _ = self.signal.try_send(());
        r
    }
}

#[cfg(test)]
mod poll_wake_tests {
    use super::PollWake;
    use std::sync::atomic::Ordering;

    #[test]
    fn full_and_tick_set_their_flag_and_signal_once() {
        let (w, rx) = PollWake::new();
        // The seed token from new(): lets the first wait return at once.
        assert!(rx.try_recv().is_ok());
        assert!(rx.try_recv().is_err());

        let full = w.full();
        full();
        assert!(w.dirty().swap(false, Ordering::Relaxed), "full() must set dirty");
        assert!(rx.try_recv().is_ok(), "full() must signal");
        assert!(rx.try_recv().is_err());

        let tick = w.tick();
        tick();
        assert!(w.ticked().swap(false, Ordering::Relaxed), "tick() must set ticked");
        assert!(!w.dirty().swap(false, Ordering::Relaxed), "tick() must not set dirty");
        assert!(rx.try_recv().is_ok(), "tick() must signal");
        assert!(rx.try_recv().is_err());
    }
}

#[cfg(test)]
mod msg_tx_tests {
    use super::MsgTx;
    use std::sync::mpsc::channel;

    #[test]
    fn send_delivers_the_message_and_signals_the_poll_loop() {
        let (tx, rx) = channel();
        let (signal_tx, signal_rx) = async_channel::unbounded();
        let msg_tx = MsgTx::new(tx, signal_tx);

        msg_tx.send(super::Msg::RecheckPacks).unwrap();

        // The message lands in the worker channel.
        assert!(matches!(rx.try_recv().unwrap(), super::Msg::RecheckPacks));
        // And the poll loop got exactly one wake-up for it.
        assert!(signal_rx.try_recv().is_ok());
        assert!(signal_rx.try_recv().is_err());
    }
}

impl Store {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let mut settings = Settings::load_or_default();
        // Signed in before sign-in switched this: start games directly.
        if !settings.launch_native
            && !settings.launch_picked
            && hopper::msauth::client_id().is_some()
            && !crate::accounts::mock()
            && hopper::msauth::has_saved_login()
        {
            settings.launch_native = true;
            if let Err(e) = settings.save() {
                log::warn!("saving settings: {e:#}");
            }
        }
        let (tx, rx) = channel();
        let (poll_wake, wake_rx) = PollWake::new();
        let tx = MsgTx::new(tx, poll_wake.signal());
        let dirty = poll_wake.dirty().clone();
        let ticked = poll_wake.ticked().clone();
        let wake: hopper::waker::Waker = poll_wake.full();
        crate::fetch_progress::set_waker(wake.clone());
        let tick: hopper::waker::Waker = poll_wake.tick();
        let watched = Arc::new(Mutex::new(Vec::new()));
        let stuck = crate::stuck::StuckState::default();
        hopper::stuckstart::set_secs(settings.stuck_start_secs);
        {
            let (watched, tx, wake) = (watched.clone(), tx.clone(), wake.clone());
            let (tx2, wake2) = (tx.clone(), wake.clone());
            // Running games' files: a crash report while the game is still
            // open, and mixin failures as they're logged.
            let live = Mutex::new(hopper::crashdetect::LiveWatch::default());
            let stuck_games = stuck.games.clone();
            hopper::game::watch(
                move || watched.lock().map(|w| w.clone()).unwrap_or_default(),
                move |r| {
                    let _ = tx.send(Msg::Running(r));
                    wake();
                },
                move |running| {
                    crate::stuck::look(&stuck_games, running, &tx2);
                    let mut live = live.lock().unwrap_or_else(|e| e.into_inner());
                    live.retain(&running.keys().cloned().collect::<Vec<_>>());
                    for (root, r) in running {
                        let dir = root.join("mods");
                        let mods: Vec<String> = std::fs::read_dir(&dir)
                            .into_iter()
                            .flatten()
                            .flatten()
                            .map(|e| e.file_name().to_string_lossy().into_owned())
                            .filter(|n| n.ends_with(".jar") || n.ends_with(".jar.disabled"))
                            .collect();
                        let news = live.look(root, r.started as i64, &mods, |f| hopper::deps::own_ids(&dir.join(f)).0);
                        if let Some(c) = news.crash {
                            let _ = tx2.send(Msg::LiveCrash(root.clone(), c));
                            wake2();
                        }
                        if !news.warnings.is_empty() {
                            let _ = tx2.send(Msg::LiveWarnings(root.clone(), news.warnings));
                            wake2();
                        }
                    }
                },
            );
        }
        {
            let (tx, wake) = (tx.clone(), wake.clone());
            hopper::links::listen(move |url| {
                let _ = tx.send(Msg::Link(url));
                wake();
            });
        }
        crate::hero_drift::set_still(settings.still_header);
        crate::smooth_scroll::set_enabled(settings.smooth_scroll);
        crate::clip_watch::set_enabled(settings.clip_links);
        let mut store = Self {
            saved_settings: serde_json::to_string(&settings).unwrap_or_default(),
            settings,
            instances: Vec::new(),
            inst_rev: 0,
            shared: Default::default(),
            server_insts: Vec::new(),
            server_mods_err: HashMap::new(),
            remote_loose: HashMap::new(),
            server_fetching: Default::default(),
            server_refetch: Default::default(),
            running: HashMap::new(),
            crashes: HashMap::new(),
            live_told: HashMap::new(),
            stuck,
            joins: Default::default(),
            warnings: HashMap::new(),
            jobs: {
                let jobs = Jobs::with_ticker(wake.clone(), tick);
                // A task that finds a website-only file tells the store at once.
                let tx = tx.clone();
                jobs.on_web_file(Arc::new(move |root, url, name| {
                    let _ = tx.send(Msg::WebFile(root.to_path_buf(), url.to_string(), name.to_string()));
                }));
                jobs
            },
            job_ticks: cx.new(|_| JobTicks),
            images: HashMap::new(),
            anims: HashMap::new(),
            anims_ready: Default::default(),
            anim_sweep: false,
            image_notify_due: false,
            cats: None,
            cats_pending: Default::default(),
            updates: HashMap::new(),
            packs: HashMap::new(),
            breaks: HashMap::new(),
            betas: HashMap::new(),
            breaks_gen: HashMap::new(),
            pack_offers: HashMap::new(),
            archived: HashMap::new(),
            reverts: HashMap::new(),
            reverts_pending: HashSet::new(),
            updates_at: HashMap::new(),
            servers: Vec::new(),
            accounts: Default::default(),
            legacy_login: false,
            pack_updates: HashMap::new(),
            pack_pages: HashMap::new(),
            javas: None,
            javas_asked: false,
            statuses: HashMap::new(),
            pinging: HashSet::new(),
            panel_stats: HashMap::new(),
            folder_servers: Vec::new(),
            panel_servers: HashMap::new(),
            panel_asked: HashMap::new(),
            node_heads: HashMap::new(),
            site_servers: HashMap::new(),
            started_with: HashMap::new(),
            live_syncs: HashMap::new(),
            lanes: Default::default(),
            preloaded: Default::default(),
            launching: Default::default(),
            update_queue: Default::default(),
            recent_updates: Default::default(),
            java_jobs: HashMap::new(),
            translations: crate::translation::Translations::new({
                let (tx, wake) = (tx.clone(), wake.clone());
                Arc::new(move || {
                    let _ = tx.send(Msg::Translated);
                    wake();
                })
            }),
            tr_tick: cx.new(|_| TrTick),
            fetch_queue: Default::default(),
            fetching: Default::default(),
            pack_jobs: Default::default(),
            pack_shown: Vec::new(),
            pack_done: HashMap::new(),
            pack_ask: None,
            pending: HashMap::new(),
            local: Arc::new(hopper::hosting::LocalPanel::new()),
            making: Default::default(),
            scheduler: None,
            image_queue: Default::default(),
            self_update: None,
            _panel_poll: None,
            _download_watch: None,
            _update_watch: None,
            _ping_watch: None,
            _self_update_watch: None,
            server_rev: 0,
            waiting: HashMap::new(),
            peer_hub: None,
            peer_error: None,
            shared_sig: 0,
            asked: None,
            pair_asked: false,
            mailbox: None,
            mailbox_error: None,
            mailbox_heard: false,
            mailbox_seq: 0,
            mailbox_friends: Vec::new(),
            mailbox_max: 0,
            mailbox_recipes: Vec::new(),
            mailbox_groups: Vec::new(),
            groups_due: true,
            groups_at: None,
            groups_reading: false,
            friend_reads: Default::default(),
            mailbox_invites: Vec::new(),
            mailbox_sig: 0,
            publish_failed_at: None,
            sent_sigs: HashMap::new(),
            sent_seeded: false,
            unsent: Vec::new(),
            publishing: false,
            publish_said: None,
            instance_homes: HashMap::new(),
            stale_held_at: None,
            auto_following: HashSet::new(),
            pack_offered: HashSet::new(),
            given_up_preview: Vec::new(),
            _mailbox_watch: None,
            _mailbox_publish: None,
            pending_follow: Default::default(),
            follow_applying: Default::default(),
            follow_retry: Default::default(),
            left_out_asked: Default::default(),
            sync: Default::default(),
            github_limit_told: None,
            group_pulling: Default::default(),
            group_pulled: Default::default(),
            push_now: Default::default(),
            to_push: Default::default(),
            to_push_busy: Default::default(),
            mailbox_checked: None,
            sync_chip_preview: None,
            group_needs: Default::default(),
            jar: Default::default(),
            group_strays: Default::default(),
            cfg: Default::default(),
            server_files_got: Default::default(),
            watched,
            disk: disk_sync::start(tx.clone()),
            disk_later: Vec::new(),
            tx,
            wake,
            _poll: Self::poll(rx, wake_rx, dirty, ticked, cx),
        };
        // Panels turned off are refused before anything asks them.
        hopper::panel::set_off(&store.settings);
        // Before refresh: its update checks skip mods from links while
        // this is off.
        hopper::sources::set_enabled(store.settings.allow_sources);
        hopper::time::timed("start-up: refresh", || store.refresh());
        // Note which instances have old backups to clean up (nothing goes
        // by itself at start).
        hopper::retention::set_policy(store.settings.backup_retention);
        hopper::retention::check_all_later(store.instances.iter().map(|i| i.root.clone()).collect());
        hopper::time::timed("start-up: accounts", || store.reload_accounts());
        // The panel poll and the Downloads watch run only while something
        // needs them; each store update re-checks (see `sync_timers`).
        store.sync_timers(cx);
        let me = cx.entity();
        cx.observe(&me, |this, _, cx| this.sync_timers(cx)).detach();
        store._update_watch = Some(Self::update_watch(cx));
        store._ping_watch = Some(Self::ping_watch(cx));
        // Hosted servers were found by refresh(): start their scheduler.
        let scheduler = hopper::time::timed("start-up: server scheduler", || {
            let s = hopper::hosting::Scheduler::start(store.local.clone());
            s.start_autostart(&store.local);
            s
        });
        store.scheduler = Some(scheduler);
        store.start_image_workers();
        hopper::selfupdate::clean_up();
        // Debug builds are dev copies: they don't nag about releases.
        if !cfg!(debug_assertions) {
            store.check_self_update();
        }
        store._self_update_watch = Self::self_update_watch(cx);
        store.jar_start(cx);
        if store.settings.peer_sync {
            store.start_peers();
            store.start_mailbox(cx);
        }
        // Packs kept from updates that weren't used for a while go.
        let keep = store.settings.pack_keep_days;
        std::thread::spawn(move || hopper::modpack::prune_packs_older_than(keep));
        // What waited its week in Recently deleted goes for good: now, then
        // every few hours while Hopper stays open.
        let beside = store.deleted_beside();
        std::thread::spawn(move || loop {
            let places = hopper::recently_deleted::known_places(&beside);
            let s = hopper::recently_deleted::sweep(&places, hopper::recently_deleted::now(), false);
            if s.count > 0 {
                log::info!("recently deleted: removed {} for good ({})", s.count, hopper::instance_ops::human_bytes(s.bytes));
            }
            std::thread::sleep(Duration::from_secs(6 * 3600));
        });
        store
    }

    /// Checks mod updates again for every instance whose list is older than
    /// [`UPDATES_MAX_AGE`], so counts and buttons catch files released
    /// while Hopper stays open.
    fn update_watch(cx: &mut Context<Self>) -> Task<()> {
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(60)).await;
                let ok = this.update(cx, |s, cx| {
                    let stale: Vec<PathBuf> = s
                        .updates
                        .keys()
                        .filter(|r| s.updates_stale(r) && !s.is_busy(r))
                        .cloned()
                        .collect();
                    for r in &stale {
                        s.check_updates(r, false);
                    }
                    if !stale.is_empty() {
                        cx.notify();
                    }
                });
                if ok.is_err() {
                    return;
                }
            }
        })
    }

    /// Pings every server again every [`PING_EVERY`], so the state dots and
    /// ping bars stay current while Hopper stays open.
    fn ping_watch(cx: &mut Context<Self>) -> Task<()> {
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(PING_EVERY).await;
                let ok = this.update(cx, |s, _| {
                    for srv in s.servers.clone() {
                        s.ping(&srv);
                    }
                });
                if ok.is_err() {
                    return;
                }
            }
        })
    }

    /// Looks for a newer Hopper every [`SELF_UPDATE_EVERY`] while Hopper
    /// stays open, so a release cut mid-session shows up in the title bar.
    /// `HOPPER_SELF_UPDATE_EVERY` (seconds) overrides the interval and also
    /// turns it on in debug builds, for testing.
    fn self_update_watch(cx: &mut Context<Self>) -> Option<Task<()>> {
        let every = std::env::var("HOPPER_SELF_UPDATE_EVERY")
            .ok()
            .and_then(|v| v.parse().ok())
            .map(Duration::from_secs);
        if every.is_none() && cfg!(debug_assertions) {
            return None;
        }
        let every = every.unwrap_or(SELF_UPDATE_EVERY);
        Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(every).await;
                if this.update(cx, |s, _| s.recheck_self_update()).is_err() {
                    return;
                }
            }
        }))
    }

    /// Starts the timers that only some setups need, when they are needed.
    /// Each stops itself once nothing needs it, so an idle Hopper wakes for
    /// neither: the panel poll runs with a paired panel, a Hopper Server or a
    /// hosted server; the Downloads watch with files to download by hand.
    /// Called on every store update, so turning one on starts it at once.
    fn sync_timers(&mut self, cx: &mut Context<Self>) {
        if self._panel_poll.is_none() && self.wants_panel_poll() {
            self._panel_poll = Some(Self::panel_poll(cx));
        }
        if self._download_watch.is_none() && !self.pending.is_empty() {
            self._download_watch = Some(Self::download_watch(cx));
        }
    }

    /// Whether anything is there for the panel poll to ask.
    fn wants_panel_poll(&self) -> bool {
        !hopper::panel::panels(&self.settings).is_empty()
            || self.settings.hopper_panels_on().next().is_some()
            || self.servers.iter().any(|x| x.remote.is_some() || self.is_hosted(&x.root))
    }

    /// While any instance waits on files to download by hand, looks in
    /// Downloads every few seconds and puts each one in place as it lands
    /// (like Prism), then deletes it from Downloads.
    fn download_watch(cx: &mut Context<Self>) -> Task<()> {
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(3)).await;
                crate::wakes::hit(&crate::wakes::DOWNLOADS);
                let Ok(roots) = this.update(cx, |s, _| {
                    if s.pending.is_empty() {
                        // Nothing waits any more: stop (sync_timers starts
                        // it again when something does).
                        s._download_watch = None;
                        return Vec::new();
                    }
                    s.pending
                        .keys()
                        .filter(|r| s.hold_reason(r).is_none() && !s.is_busy(r))
                        .cloned()
                        .collect::<Vec<_>>()
                }) else {
                    return;
                };
                if roots.is_empty() {
                    if this.update(cx, |s, _| s._download_watch.is_none()).unwrap_or(true) {
                        return;
                    }
                    continue;
                }
                let ready = cx
                    .background_spawn(async move {
                        let dirs = hopper::modpack::landing_dirs();
                        roots
                            .into_iter()
                            .filter(|r| dirs.iter().any(|d| !hopper::modpack::ready_downloads(r, d).is_empty()))
                            .collect::<Vec<_>>()
                    })
                    .await;
                if ready.is_empty() {
                    continue;
                }
                let ok = this.update(cx, |s, _| {
                    for root in ready {
                        let Some(mut inst) = s.instance(&root).cloned() else { continue };
                        s.spawn_instance_job(&root, format!("Adding downloaded files to {}", inst.name), move |job| {
                            fresh(&mut inst);
                            let mut placed = Vec::new();
                            for d in hopper::modpack::landing_dirs() {
                                placed.extend(hopper::modpack::place_downloads(&mut inst, &d)?);
                            }
                            let left = hopper::modpack::pending_downloads(&inst).len();
                            job.detail(if left == 0 {
                                format!("Added {}. Every file is in place", placed.join(", "))
                            } else {
                                format!("Added {}. {left} still to download", placed.join(", "))
                            });
                            Ok(Msg::InstanceChanged(inst.root.clone()))
                        });
                    }
                });
                if ok.is_err() {
                    return;
                }
            }
        })
    }

    fn panel_poll(cx: &mut Context<Self>) -> Task<()> {
        use hopper::panel::{PanelServer, ServerPanel};
        cx.spawn(async move |this, cx| {
            // Each panel's server list, re-read every minute or when its
            // settings change (by panel id: setup key, when, list).
            let mut listed: HashMap<String, (String, std::time::Instant, Vec<PanelServer>)> = HashMap::new();
            loop {
                crate::wakes::hit(&crate::wakes::PANEL);
                let Ok(setup) = this.update(cx, |s, _| {
                    let panels: Vec<(String, String, Arc<dyn ServerPanel>)> = hopper::panel::panels(&s.settings)
                        .iter()
                        .filter_map(|p| Some((p.id.clone(), hopper::panel::setup_key(p), hopper::panel::open(p)?.into())))
                        .collect();
                    // Servers on a Hopper Server are asked their own panel.
                    let servers: Vec<ServerInfo> = s.servers.iter().filter(|x| x.remote.is_none()).cloned().collect();
                    (!panels.is_empty()).then_some((panels, servers))
                }) else {
                    return;
                };
                let remotes: Vec<(hopper::hopperd::Remote, Vec<(String, PathBuf)>)> = this
                    .update(cx, |s, _| {
                        let mut by: Vec<(hopper::hopperd::Remote, Vec<(String, PathBuf)>)> = Vec::new();
                        for x in &s.servers {
                            let Some(r) = &x.remote else { continue };
                            match by.iter_mut().find(|(k, _)| k.panel == r.panel) {
                                Some((_, v)) => v.push((r.id.clone(), x.root.clone())),
                                None => by.push((r.clone(), vec![(r.id.clone(), x.root.clone())])),
                            }
                        }
                        by
                    })
                    .unwrap_or_default();
                let remote_found: Vec<(PathBuf, hopper::panel::PanelStats)> = cx
                    .background_spawn(async move {
                        let mut out = Vec::new();
                        for (r, ids) in remotes {
                            let Ok(c) = hopper::hopperd::Client::for_remote(&r) else { continue };
                            let Ok(all) = hopper::panel::HopperServer::from_client(c).all_stats() else { continue };
                            for (id, root) in ids {
                                if let Some((_, st)) = all.iter().find(|(i, _)| *i == id) {
                                    out.push((root, st.clone()));
                                }
                            }
                        }
                        out
                    })
                    .await;
                let found = match setup {
                    None => Vec::new(),
                    Some((panels, servers)) => {
                        let known: Vec<Option<Vec<PanelServer>>> = panels
                            .iter()
                            .map(|(id, key, _)| {
                                listed
                                    .get(id)
                                    .filter(|(k, at, _)| k == key && at.elapsed() <= Duration::from_secs(60))
                                    .map(|l| l.2.clone())
                            })
                            .collect();
                        let jobs: Vec<_> = panels.iter().cloned().zip(known).collect();
                        let (lists, stats) = cx
                            .background_spawn(async move {
                                let lists: Vec<(String, String, Option<Vec<PanelServer>>, Vec<PanelServer>)> = jobs
                                    .iter()
                                    .map(|((id, key, panel), known)| {
                                        let fresh = known.is_none();
                                        let list = match known {
                                            Some(l) => l.clone(),
                                            None => panel.servers().unwrap_or_default(),
                                        };
                                        (id.clone(), key.clone(), fresh.then(|| list.clone()), list)
                                    })
                                    .collect();
                                // Each server on the first panel that has it.
                                let stats: Vec<(PathBuf, hopper::panel::PanelStats)> = servers
                                    .iter()
                                    .filter_map(|srv| {
                                        let (ix, hit) = lists
                                            .iter()
                                            .enumerate()
                                            .find_map(|(ix, l)| Some((ix, hopper::panel::match_server(&l.3, srv)?)))?;
                                        hopper::panel::remember(&srv.root, &lists[ix].0);
                                        Some((srv.root.clone(), jobs[ix].0.2.stats(&hit.id).ok()?))
                                    })
                                    .collect();
                                (lists, stats)
                            })
                            .await;
                        listed.retain(|id, _| panels.iter().any(|(p, _, _)| p == id));
                        for (id, key, fresh, _) in lists {
                            if let Some(list) = fresh {
                                listed.insert(id, (key, std::time::Instant::now(), list));
                            }
                        }
                        stats
                    }
                };
                // Hosted servers: straight from the local panel, no network.
                let local = this
                    .update(cx, |s, _| {
                        let l = s.local.clone();
                        s.servers
                            .iter()
                            .filter(|x| s.is_hosted(&x.root))
                            .filter_map(|x| {
                                let id = x.root.to_string_lossy().to_string();
                                hopper::panel::ServerPanel::stats(&*l, &id)
                                    .ok()
                                    .map(|st| (x.root.clone(), st))
                            })
                            .collect::<Vec<_>>()
                    })
                    .unwrap_or_default();
                let found: Vec<_> = found.into_iter().chain(local).chain(remote_found).collect();
                let alive = this.update(cx, |s, cx| {
                    s.save_learned_pins(cx);
                    let events = s.scheduler.as_ref().map(|x| x.events()).unwrap_or_default();
                    for e in events {
                        use hopper::hosting::ScheduleEvent as E;
                        let bad = matches!(e, E::GaveUp { .. } | E::Failed { .. } | E::CrashRestarted { .. } | E::BackupWarning { .. });
                        cx.emit(StoreEvent::Schedule(e.message(), bad));
                    }
                    let next: HashMap<_, _> = found.into_iter().collect();
                    if next != s.panel_stats {
                        // A join address showed up (or changed): ping that.
                        let moved: Vec<ServerInfo> = s
                            .servers
                            .iter()
                            .filter(|x| {
                                x.remote.is_some()
                                    && next.get(&x.root).map(|p| p.addresses.first())
                                        != s.panel_stats.get(&x.root).map(|p| p.addresses.first())
                            })
                            .cloned()
                            .collect();
                        s.panel_stats = next;
                        for x in &moved {
                            s.ping(x);
                        }
                        // Mods changed on the server's own page, or it
                        // restarted: compare the packs paired with it again.
                        s.refresh_pre_joins();
                        cx.notify();
                    }
                });
                if alive.is_err() {
                    return;
                }
                // Nothing left to ask (the panel was removed): that last
                // pass cleared its stats; stop until something needs it.
                let keep = this
                    .update(cx, |s, _| {
                        let keep = s.wants_panel_poll();
                        if !keep {
                            s._panel_poll = None;
                        }
                        keep
                    })
                    .unwrap_or(false);
                if !keep {
                    return;
                }
                cx.background_executor()
                    .timer(Duration::from_secs(5))
                    .await;
            }
        })
    }

    /// Drains worker messages and redraws when anything changed. It blocks on
    /// [`PollWake`]'s channel instead of ticking on a timer, so an idle Hopper
    /// never wakes; each signal drains everything that arrived, so a burst of
    /// ticks is one redraw, as the old 50 ms timer made it.
    fn poll(
        rx: Receiver<Msg>,
        wake_rx: async_channel::Receiver<()>,
        dirty: Arc<AtomicBool>,
        ticked: Arc<AtomicBool>,
        cx: &mut Context<Self>,
    ) -> Task<()> {
        cx.spawn(async move |this, cx| {
            loop {
                // Wait for work: a message, a full redraw, or a job tick. All
                // senders live as long as the store does, so this only ends
                // when the window closes (and `this.update` fails anyway).
                if wake_rx.recv().await.is_err() {
                    break;
                }
                // A burst of ticks: drain them so one redraw covers them all.
                while wake_rx.try_recv().is_ok() {}
                crate::wakes::hit(&crate::wakes::STORE_POLL);
                let msgs: Vec<Msg> = rx.try_iter().collect();
                let was_dirty = dirty.swap(false, Ordering::Relaxed);
                if msgs.is_empty() && !was_dirty {
                    if ticked.swap(false, Ordering::Relaxed) {
                        let alive = this.update(cx, |s, cx| {
                            s.job_ticks.update(cx, |_, cx| cx.notify());
                            // The instance's row and header say a pack
                            // update's percent: pages redraw when it changes.
                            let now = s.pack_percents();
                            if now != s.pack_shown {
                                s.pack_shown = now;
                                cx.notify();
                            }
                        });
                        if alive.is_err() {
                            break;
                        }
                    }
                    continue;
                }
                ticked.store(false, Ordering::Relaxed);
                // Background image downloads arrive one by one; coalescing
                // image-only batches avoids notifying every page 50 times per
                // Browse results page while keeping non-image updates instant.
                let images_only = !was_dirty
                    && !msgs.is_empty()
                    && msgs
                        .iter()
                        .all(|m| matches!(m, Msg::Image { .. } | Msg::ImagesProbed(_) | Msg::Anim { .. }));
                let alive = this.update(cx, |store, cx| {
                    for m in msgs {
                        store.handle(m, cx);
                    }
                    if images_only {
                        store.notify_images_soon(cx);
                        return;
                    }
                    store.image_notify_due = false;
                    store.retry_disk(cx);
                    store.peer_tick(cx);
                    // A sync, a mod change or a new server list may have
                    // changed what the pre-join banner says.
                    store.refresh_pre_joins();
                    cx.notify();
                });
                if alive.is_err() {
                    break;
                }
            }
        })
    }

    /// Coalesces bursts of background image/anim arrivals into one `Store`
    /// notification (matching `thumbs::REDRAW_AFTER`) so scrolling Browse
    /// doesn't trigger a full redraw per downloaded thumbnail.
    fn notify_images_soon(&mut self, cx: &mut Context<Self>) {
        if std::mem::replace(&mut self.image_notify_due, true) {
            return;
        }
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(50)).await;
            this.update(cx, |store, cx| {
                if std::mem::take(&mut store.image_notify_due) {
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    fn handle(&mut self, msg: Msg, cx: &mut Context<Self>) {
        match msg {
            Msg::PackNote(root, mode, picks) => self.sync_note_pack_mode(&root, mode, picks),
            Msg::PackDone(root, done) => {
                self.pack_done.insert(root, done);
            }
            Msg::UpdateDone(root, pid) => {
                self.drop_offers(&root, &[pid]);
                self.save_updates(&root);
            }
            Msg::Updated(root, done, pages, by) => {
                self.drop_offers(&root, &done);
                self.handle(Msg::InstanceChanged(root.clone()), cx);
                self.save_updates(&root);
                // Website-only files: the download window gets them, as the
                // user asked to update them. After the reload, so their
                // names and sizes are known.
                self.fetch_pages(&root, pages, by);
            }
            Msg::Added(inner, before) => {
                let root = match &*inner {
                    Msg::InstanceChanged(r) | Msg::Updated(r, ..) => Some(r.clone()),
                    _ => None,
                };
                self.handle(*inner, cx);
                if let (Some(root), Some(before)) = (root, before) {
                    self.ask_group_needs(&root, before);
                }
            }
            Msg::GroupNeeds(s) => self.on_group_needs(*s, cx),
            Msg::Jar(m) => self.on_jar_msg(*m, cx),
            Msg::Fetch(root, pages, by) => self.fetch_pages(&root, pages, by),
            Msg::WebFile(root, url, name) => {
                // Not waiting for the rest of the task: the window starts on
                // the file now, while the other downloads go on. Only for a
                // task that holds the instance (the download watcher then
                // leaves the saved file until the task ends, see `run_job`),
                // and not while the game runs. A task that was started
                // (or accepted) already; nothing opens on its own otherwise.
                if cfg!(windows) && self.is_busy(&root) && self.hold_reason(&root).is_none() {
                    self.jobs.mark_sent(std::slice::from_ref(&url));
                    self.fetch_pages(&root, vec![url.clone()], None);
                    for x in self.fetching.lock().unwrap_or_else(|e| e.into_inner()).iter_mut().filter(|x| x.url == url && x.project_id == 0) {
                        x.name = name.clone();
                    }
                }
            }
            Msg::Reidentified(root) => {
                self.handle(Msg::InstanceChanged(root.clone()), cx);
                self.check_updates(&root, true);
            }
            Msg::OpenUrls(urls) => {
                for u in &urls {
                    cx.open_url(u);
                }
            }
            Msg::Followed(f) => self.on_followed(*f, cx),
            Msg::LeftOutNamed(root, names) => self.on_left_out_named(root, names, cx),
            Msg::FollowMade(f) => self.on_follow_made(*f, cx),
            Msg::RecipeApplied(r) => self.on_recipe_applied(*r, cx),
            Msg::RecipeFailed(root, code, e, job) => self.on_recipe_failed(root, code, e, job, cx),
            Msg::SyncApplied(a) => self.on_sync_applied(*a, cx),
            Msg::ConfigTicked(t) => self.on_config_ticked(*t, cx),
            Msg::ConfigHeld(h) => self.on_config_held(*h, cx),
            Msg::InstanceChanged(root) if server_mods::remote(&root).is_some() => {
                self.refetch_server_mods(&root);
                self.server_files_changed(&root);
            }
            Msg::InstanceChanged(root) => {
                // Only Hopper's own instances get an id written; a folder
                // it only looks at is read as it is.
                let managed = self.instance(&root).is_some() || root.parent() == Some(Path::new(&self.settings.instances_root));
                // The job that ended read it already, unless it changed since.
                let new = match self.preloaded.take(&root) {
                    Some(mut inst) => {
                        if managed {
                            instances::give_id(&mut inst);
                        }
                        Some(inst)
                    }
                    None if managed => instances::load_managed(&root),
                    None => instances::load(&root),
                };
                if let Some(new) = new {
                    self.put_instance(new);
                }
                if self.is_server_list(&root) {
                    self.server_files_changed(&root);
                }
                self.prune_fetches(&root);
                self.note_content(&root, true, cx);
                self.read_waiting(&root);
                self.want_group_needs(&root);
                self.tidy_left_out(&root);
            }
            Msg::Disk(changes) => self.disk_changed(changes, cx),
            Msg::DiskLoaded(root, new, area) => self.disk_loaded(root, new, area, cx),
            Msg::Refreshed(found) => {
                self.on_refreshed(found);
                cx.notify();
            }
            Msg::Link(url) => cx.emit(StoreEvent::Link(url)),
            Msg::Running(now) => {
                if self.running.is_empty() && !now.is_empty() {
                    cx.emit(StoreEvent::GameStarted);
                } else if !self.running.is_empty() && now.is_empty() {
                    cx.emit(StoreEvent::GamesEnded);
                }
                for root in now.keys().filter(|k| !self.running.contains_key(*k)) {
                    self.warnings.remove(root);
                    let stamp = hopper::disk_watch::content_stamp(root);
                    let known = self.instance(root).map(|i| hopper::restart_list::known_of(&i.addons)).unwrap_or_default();
                    let at = hopper::time::now() as i64;
                    self.started_with.insert(root.clone(), StartedWith { stamp, known, at, rows: Vec::new(), who: HashMap::new(), dismissed: false });
                }
                self.started_with.retain(|k, _| now.contains_key(k));
                if self.settings.record_sessions {
                    for (root, r) in now.iter().filter(|(k, _)| !self.running.contains_key(*k)) {
                        self.record_session(root, r);
                    }
                }
                let ended: Vec<(PathBuf, u64)> = self
                    .running
                    .iter()
                    .filter(|(k, _)| !now.contains_key(*k))
                    .map(|(k, v)| (k.clone(), v.started))
                    .collect();
                self.running = now;
                self.stuck_ended(&ended.iter().map(|(r, _)| r.clone()).collect::<Vec<_>>(), cx);
                let secs_now = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_or(0, |d| d.as_secs());
                for (root, started) in ended {
                    // Files the game held open during an update can go now.
                    if hopper::locked::flush(&root) > 0 {
                        self.handle(Msg::InstanceChanged(root.clone()), cx);
                    }
                    // Did it crash, and which mods does the crash name? Read
                    // in the background: crash reports and logs run to MBs.
                    if let Some(i) = self.instances.iter().find(|i| i.root == root) {
                        let mods: Vec<String> = std::fs::read_dir(i.mods_dir())
                            .into_iter()
                            .flatten()
                            .flatten()
                            .map(|e| e.file_name().to_string_lossy().into_owned())
                            .filter(|n| n.ends_with(".jar") || n.ends_with(".jar.disabled"))
                            .collect();
                        let (tx, wake, root, dir) = (self.tx.clone(), self.wake.clone(), root.clone(), i.mods_dir());
                        std::thread::spawn(move || {
                            let c = hopper::crashdetect::detect(&root, started as i64, &mods, |f| {
                                hopper::deps::own_ids(&dir.join(f)).0
                            });
                            // No crash: did it fail to join a server, or to open a world?
                            let join = if c.is_none() { hopper::joinfail::detect(&root, started as i64) } else { None }.map(|mut j| {
                                j.match_jars(&mods, |f| hopper::deps::own_ids(&dir.join(f)).0);
                                j
                            });
                            let _ = tx.send(Msg::Crashed(root.clone(), c));
                            let _ = tx.send(Msg::JoinChecked(root, join));
                            wake();
                        });
                    }
                    // Count the session (sanity-capped at a day). Onto the
                    // instance as it is on disk: the copy here can be older
                    // than a change a task just saved (a friend's removal
                    // taken in while playing), and saving it whole would
                    // undo that change.
                    if self.instances.iter().any(|i| i.root == root) {
                        let played = secs_now.saturating_sub(started).min(86_400);
                        let at = hopper::time::now_iso();
                        match Instance::update_on_disk(&root, |i| {
                            i.play_seconds += played;
                            i.last_played = Some(at);
                        }) {
                            Ok(saved) => self.put_instance(saved),
                            Err(e) => log::warn!("saving play time: {e:#}"),
                        }
                    }
                }
            }
            Msg::LiveCrash(root, c) => {
                hopper::crashdetect::save(&root, &c);
                self.live_told.insert(root.clone(), c.source.clone());
                if let Some(i) = self.instances.iter().find(|i| i.root == root) {
                    let top = self.top_suspect(i, &c);
                    cx.emit(StoreEvent::GameCrashed(i.name.clone(), top, true));
                }
                self.crashes.insert(root, Some(c));
                cx.notify();
            }
            Msg::JoinChecked(root, j) => self.join_checked(root, j, cx),
            Msg::PreJoin(root, server, key, p) => self.pre_join_done(root, server, key, p, cx),
            Msg::Stuck(root, r) => self.stuck_found(root, r, cx),
            Msg::LiveWarnings(root, w) => {
                let list = self.warnings.entry(root).or_default();
                list.extend(w);
                cx.notify();
            }
            Msg::Actors(root, who) => self.on_actors(&root, who, cx),
            // A saved crash read again: no news, just a better guess.
            Msg::CrashReread(root, c) => {
                hopper::crashdetect::save(&root, &c);
                self.crashes.insert(root, Some(c));
                cx.notify();
            }
            Msg::Crashed(root, c) => {
                // Told already while the game was open: just keep it.
                let told = self.live_told.remove(&root);
                match &c {
                    Some(c) => hopper::crashdetect::save(&root, c),
                    // A game that ended fine clears the last crash, and is
                    // the last game that worked.
                    None => {
                        hopper::crashdetect::clear(&root);
                        hopper::crashdetect::mark_good_run(&root);
                    }
                }
                if let (Some(c), Some(i)) = (&c, self.instances.iter().find(|i| i.root == root))
                    && told.as_ref() != Some(&c.source)
                {
                    let top = self.top_suspect(i, c);
                    cx.emit(StoreEvent::GameCrashed(i.name.clone(), top, false));
                }
                self.crashes.insert(root, c);
                cx.notify();
            }
            Msg::Categories(found) => {
                for k in found.keys() {
                    self.cats_pending.remove(k);
                }
                self.cats.get_or_insert_default().extend(found);
            }
            Msg::ImagesProbed(found) => {
                for (url, path) in found {
                    // Only the keys held back for this lookup.
                    if !matches!(self.images.get(&url), Some(Image::Loading)) {
                        continue;
                    }
                    match path.filter(|p| !hopper::imgcache::maybe_animated(p)) {
                        Some(p) => {
                            crate::img_log::mark("disk", &url);
                            hopper::imgcache::touch(&p);
                            self.images.insert(url, Image::Ready(p));
                        }
                        None => {
                            self.images.remove(&url);
                            self.want_image(&url);
                        }
                    }
                }
            }
            Msg::Image { url, path } => {
                let ok = path.is_some();
                crate::img_log::mark(if ok { "ready" } else { "failed" }, &url);
                self.images
                    .insert(url.clone(), path.map_or(Image::Failed, Image::Ready));
                for key in [view_key(&url), url] {
                    if matches!(self.anims.get(&key), Some(Anim::Waiting)) {
                        if ok {
                            self.decode_anim(key);
                        } else {
                            self.anims.insert(key, Anim::Still);
                        }
                    }
                }
            }
            Msg::Anim { key, clip } => {
                // Forgotten while it decoded (the viewer moved on).
                if !matches!(self.anims.get(&key), Some(Anim::Decoding)) {
                    for f in clip.iter().flat_map(|c| c.frames()) {
                        cx.drop_image(f, None);
                    }
                    return;
                }
                let Some(clip) = clip else {
                    self.anims.insert(key, Anim::Still);
                    return;
                };
                self.anims.insert(key.clone(), Anim::Ready(clip));
                // The viewer's clip is its own to let go (see `forget_anim`).
                if !key.ends_with(VIEW_SUFFIX) {
                    self.anims_ready.push_back(key);
                }
                self.trim_anims(cx);
                if !self.anim_sweep {
                    self.anim_sweep = true;
                    Self::sweep_anims(cx);
                }
            }
            Msg::Updates { root, result, prev } => {
                let result = result.map(|mut u| {
                    // CurseForge answers from cached copies of a project, and
                    // a stale copy hides a fresh file: what an earlier check
                    // (or `note_update`) found stays listed until installed,
                    // and the newer of two offers wins.
                    if let Some(inst) = self.instance(&root) {
                        for o in &prev {
                            let current = inst
                                .addons
                                .iter()
                                .any(|a| a.project_id == o.project_id && !a.locked && o.file.age().newer_than(&Age::of_addon(a)));
                            if !current {
                                continue;
                            }
                            match u.iter_mut().find(|n| n.project_id == o.project_id) {
                                Some(n) if o.file.newer_than(&n.file) => *n = o.clone(),
                                Some(_) => {}
                                None => u.push(o.clone()),
                            }
                        }
                    }
                    u
                });
                // The new answer replaces the list in one go; a failed check
                // keeps the old one. Files changed while it ran drop out.
                let state = self.updates.entry(root.clone()).or_default();
                state.finish(result);
                if let Some(inst) = self.instances.iter().chain(&self.server_insts).find(|i| i.root == root) {
                    state.keep_current(&inst.addons);
                }
                self.save_updates(&root);
                self.refresh_breaks(&root);
                self.refresh_betas(&root);
            }
            Msg::Betas(root, list) => {
                self.betas.insert(root, list);
            }
            Msg::Breaks(root, run, map) => {
                if self.breaks_gen.get(&root) == Some(&run) {
                    self.breaks.insert(root, map);
                }
            }
            Msg::Archived(root, set) => {
                self.archived.insert(root, set);
            }
            Msg::Reverts(root, cached) => {
                self.reverts_pending.remove(&root);
                self.reverts.insert(root, cached);
            }
            Msg::SyncedLive(root, started) => {
                self.note_live_sync(&root, started);
                self.handle(Msg::ServersChanged, cx);
            }
            Msg::Status { key, status } => {
                self.pinging.remove(&key);
                self.statuses.insert(key, status);
            }
            Msg::ServersChanged => {
                self.discover_servers();
                self.server_rev += 1;
                self.settle_server_tools(cx);
            }
            Msg::ServerMade { server, instance } => {
                self.handle(Msg::ServersChanged, cx);
                self.set_pairing(&server, &instance, cx);
            }
            Msg::Javas(j) => {
                // A group copy waiting for this Java moves on the next sync
                // tick, after the player's own saves have been read.
                self.javas = Some(j);
            }
            Msg::SelfUpdate(u) => self.self_update = Some(u),
            // A manual check or an install may have started meanwhile.
            Msg::SelfUpdateRecheck(u) => match (&self.self_update, &u) {
                (None | Some(SelfUpdate::UpToDate | SelfUpdate::Failed(_)), _) => self.self_update = Some(u),
                // A newer release than the one already offered.
                (Some(SelfUpdate::Available(old)), SelfUpdate::Available(new))
                    if hopper::selfupdate::is_newer(&new.version, &old.version) =>
                {
                    self.self_update = Some(u)
                }
                _ => {}
            },
            Msg::PackUpdates(u) => self.pack_updates = merge_pack_offers(std::mem::take(&mut self.pack_updates), u),
            Msg::Translated => self.tr_tick.update(cx, |_, cx| cx.notify()),
            Msg::TrDownloaded(code) => {
                self.translations.jobs.remove(code);
                if let (Some(texts), Some(lang)) = (self.translations.after.remove(code), hopper::translate::by_code(code)) {
                    self.translations.request(texts, lang);
                }
                self.tr_tick.update(cx, |_, cx| cx.notify());
            }
            Msg::PackPage(id, r) => {
                let page = match r {
                    Ok((m, md, images)) => {
                        if let Some(u) = m.icon() {
                            self.want_image(&u.to_string());
                        }
                        // The description's GIFs play (see `widgets::DescView`).
                        for u in &images {
                            self.want_anim(u);
                        }
                        PackPage::Ready(m, md, images)
                    }
                    Err(e) => PackPage::Failed(e),
                };
                self.pack_pages.insert(id, page);
            }
            Msg::RecheckPacks => self.check_pack_updates(),
            Msg::Forget(root) => self.forget(&root),
            Msg::RigServers(rig) => {
                self.folder_servers = rig;
                self.merge_servers(cx);
            }
            Msg::PanelEvents(panel, changes) => self.panel_changed(panel, changes, cx),
            Msg::NodeHeads(panel, heads) => {
                match heads {
                    Some(h) => self.node_heads.insert(panel, h),
                    None => self.node_heads.remove(&panel),
                };
                cx.notify();
            }
            Msg::NodeUpdateAsked(panel, heads, refused) => {
                if let Some(e) = refused {
                    cx.emit(StoreEvent::Notice(e, true));
                }
                if let Some(h) = heads {
                    self.node_heads.insert(panel, h);
                }
                cx.notify();
            }
            Msg::PanelServers(panel, list) => {
                if let Err(e) = &list {
                    log::warn!("Hopper Server {panel:?}: {e}");
                }
                self.panel_asked.remove(&panel);
                // A panel turned off while it was asked: its answer is dropped.
                if self.settings.hopper_panels_on().any(|p| p.id == panel) {
                    self.panel_servers.insert(panel, list);
                }
                self.merge_servers(cx);
            }
            Msg::SiteServers(id, r) => {
                self.save_learned_pins(cx);
                let r = match r {
                    Ok((list, key)) => {
                        // The first connect pins the server's SSH key.
                        if let Some(key) = key {
                            self.update_settings_quietly(|st| {
                                if let Some(site) = st.file_sites.iter_mut().find(|x| x.id == id && x.host_key.is_empty()) {
                                    site.host_key = key;
                                }
                            });
                        }
                        Ok(list)
                    }
                    Err(e) => {
                        log::warn!("server files {id:?}: {e}");
                        Err(e)
                    }
                };
                self.site_servers.insert(id, r);
                self.merge_servers(cx);
            }
            Msg::SessionSaved(root) => cx.emit(StoreEvent::SessionSaved(root)),
            Msg::Nothing => {}
            Msg::ServerMods(root, res) => self.server_mods_arrived(root, res),
            Msg::ServerModsKept(root, f) => self.server_mods_kept(root, f),
            Msg::RemoteFailed(root, why) => self.remote_failed(root, why, cx),
            Msg::RemoteUpdates(root, u) => {
                let server_mods::RemoteUpdates { list, pack, betas, archived, breaks, pack_newer } = *u;
                self.betas.insert(root.clone(), betas);
                self.archived.insert(root.clone(), archived);
                self.breaks.insert(root.clone(), breaks);
                self.pack_offers.insert(root.clone(), (pack, pack_newer));
                let state = self.updates.entry(root.clone()).or_default();
                state.finish(Ok(list));
                if let Some(inst) = self.server_insts.iter().find(|i| i.root == root) {
                    state.keep_current(&inst.addons);
                }
            }
        }
    }

    /// What each listed update would stop loading, read from the other mods'
    /// own requirements in the background. It depends on every mod that's on
    /// now, not just on the update list, so it runs again whenever the files
    /// change (see `put_instance`): a mod updated meanwhile may ask for the
    /// new version, and "breaks X" would be stale. A Hopper Server works this
    /// out itself.
    fn refresh_breaks(&mut self, root: &Path) {
        if server_mods::remote(root).is_some() {
            return;
        }
        let (Some(inst), Some(list)) = (self.instance(root), self.updates.get(root).and_then(|u| u.ready())) else {
            return;
        };
        let (dir, r2) = (inst.mods_dir(), root.to_path_buf());
        let list: Vec<(u64, String, String, String)> = list
            .iter()
            .map(|u| {
                let (from, to) = u.versions();
                (u.project_id, u.from.clone(), from, to)
            })
            .collect();
        let run = self.breaks_gen.entry(r2.clone()).or_default();
        *run += 1;
        let run = *run;
        self.spawn(move || {
            let map = list
                .into_iter()
                .filter_map(|(pid, file, from, to)| {
                    let b = hopper::deps::broken_by(&dir, &file, &from, &to);
                    (!b.is_empty()).then_some((pid, b))
                })
                .collect();
            Msg::Breaks(r2, run, map)
        });
    }

    /// Puts a freshly read instance in place of its old copy (or adds it).
    fn put_instance(&mut self, new: Instance) {
        let root = new.root.clone();
        // Any jar added, removed, renamed (updated, rolled back) or turned
        // on or off changes what the updates would break.
        let files = |l: &[hopper::instances::Addon]| -> Vec<String> {
            let mut v: Vec<String> = l.iter().map(|a| a.file_name.clone()).collect();
            v.sort();
            v
        };
        let files_changed = self.instance(&root).is_some_and(|old| files(&old.addons) != files(&new.addons));
        self.read_pending(&new);
        self.read_waiting(&root);
        // Updates stay listed while their old file is still
        // there (also while a check runs); asking CurseForge
        // again would blank the list.
        let dropped = self.updates.get_mut(&root).is_some_and(|u| u.keep_current(&new.addons));
        // A mod rolled back from its newest file has an update now; only a
        // check can say which, so ask at once rather than on a refresh.
        let recheck = self.instance(&root).is_some_and(|old| {
            let offers = self.updates.get(&root).and_then(|u| u.ready()).map(Vec::as_slice);
            hopper::update_list::rolled_back_unlisted(&old.addons, &new.addons, offers)
        });
        let icon = new.icon.clone();
        self.inst_rev += 1;
        if let Some(slot) = self.server_insts.iter_mut().find(|i| i.root == root) {
            *slot = new;
        } else {
            match self.instances.iter_mut().find(|i| i.root == root) {
                Some(slot) => *slot = new,
                None => {
                    self.instances.push(new);
                    self.sync_watched();
                }
            }
        }
        if dropped {
            self.save_updates(&root);
        }
        if files_changed || dropped {
            self.refresh_breaks(&root);
        }
        if recheck {
            self.check_updates(&root, true);
        }
        if let Some(url) = icon {
            self.want_image(&url);
        }
    }

    pub fn refresh(&mut self) {
        let found = read_instances(&self.settings.instances_root, &self.settings.launcher_dirs);
        self.refreshed(found);
    }

    /// [`Store::refresh`] for F5: the instances are read off the UI thread (a
    /// big pack's file runs to megabytes), the rest once they're in.
    pub fn refresh_later(&self) {
        let (root, dirs) = (self.settings.instances_root.clone(), self.settings.launcher_dirs.clone());
        self.spawn(move || {
            let found = read_instances(&root, &dirs);
            Msg::Refreshed(found.into_iter().map(|i| (disk_stamp(&i.root), i)).collect())
        });
    }

    /// F5's instances are in: one changed since it was read is read again.
    fn on_refreshed(&mut self, found: Vec<(DiskStamp, Instance)>) {
        let main = Path::new(&self.settings.instances_root).to_path_buf();
        let found = found
            .into_iter()
            .map(|(stamp, i)| {
                if stamp == disk_stamp(&i.root) || i.root.parent() != Some(main.as_path()) {
                    return i;
                }
                instances::load_managed(&i.root).unwrap_or(i)
            })
            .collect();
        self.refreshed(found);
    }

    fn refreshed(&mut self, found: Vec<Instance>) {
        // Images that failed (a network blip) get another try.
        self.images.retain(|_, v| !matches!(v, Image::Failed));
        self.instances = found;
        self.inst_rev += 1;
        self.pending.clear();
        hopper::time::timed("start-up: pending installs", || {
            for i in self.instances.clone() {
                self.read_pending(&i);
            }
        });
        self.sync_watched();
        self.disk.set_roots(vec![PathBuf::from(&self.settings.instances_root)]);
        hopper::time::timed("start-up: finding servers", || self.discover_servers());
        hopper::time::timed("start-up: pack update checks", || self.check_pack_updates());
        // Loader versions for the Minecraft versions in use, ready before
        // anyone opens a Loader dropdown.
        let mut mcs: Vec<String> = self.instances.iter().map(|i| i.game_version.clone()).collect();
        mcs.sort();
        mcs.dedup();
        mcs.retain(|m| !m.is_empty());
        std::thread::spawn(move || {
            for mc in mcs {
                let _ = hopper::cf::loader_versions(&mc);
            }
        });
        // Mod updates for every instance, so the list can show counts. The
        // lists known so far stay up (or the last run's saved ones) until
        // the checks answer.
        let roots: Vec<PathBuf> = self.instances.iter().map(|i| i.root.clone()).collect();
        self.updates.retain(|r, _| roots.contains(r));
        for inst in &self.instances {
            match self.updates.get_mut(&inst.root) {
                Some(u) => {
                    u.keep_current(&inst.addons);
                }
                None => {
                    if let Some(l) = hopper::update_list::load(&inst.root, &inst.addons) {
                        self.updates.insert(inst.root.clone(), Updates::saved(l));
                    }
                }
            }
        }
        // A refresh looks again, however recent the last look.
        self.updates_at.clear();
        hopper::time::timed("start-up: mod update checks", || {
            for root in roots {
                self.check_updates(&root, false);
            }
        });
        let icons: Vec<String> = self
            .instances
            .iter()
            .filter_map(|i| i.icon.clone())
            .collect();
        for url in icons {
            self.want_image(&url);
        }
    }

    fn sync_watched(&self) {
        if let Ok(mut w) = self.watched.lock() {
            *w = self.instances.iter().map(|i| i.root.clone()).collect();
        }
    }

    /// Hopper's Microsoft accounts, as last read.
    pub fn accounts(&self) -> &hopper::accounts::Accounts {
        &self.accounts
    }

    /// Whether the old single sign-in waits to be copied into the list.
    pub fn legacy_login(&self) -> bool {
        self.legacy_login
    }

    /// Reads the account list again (after a sign-in, switch or change) and
    /// fetches the skins for their heads.
    pub fn reload_accounts(&mut self) {
        self.accounts = if crate::accounts::mock() {
            crate::accounts::mock_accounts()
        } else {
            hopper::accounts::Accounts::load()
        };
        self.legacy_login = !crate::accounts::mock() && hopper::accounts::legacy_pending();
        for a in self.accounts.list.clone() {
            match &a.skin_url {
                Some(u) => self.want_image(u),
                None => self.want_image(&a.fallback_avatar()),
            }
        }
    }

    /// Changes the account list (the mock list in a mock run).
    pub fn set_accounts(&mut self, a: hopper::accounts::Accounts, cx: &mut Context<Self>) {
        self.accounts = a;
        for a in self.accounts.list.clone() {
            if let Some(u) = &a.skin_url {
                self.want_image(u);
            }
        }
        let name = self.accounts.active().map(|a| a.name.clone());
        if !crate::accounts::mock() && name.is_some() {
            self.update_settings(|s| s.signed_in_as = name, cx);
        }
        if let Some(mb) = self.mailbox.clone() {
            let (name, mc_id) = self.mailbox_profile();
            cx.spawn(async move |_, cx| {
                let _ = cx
                    .background_spawn(async move { mb.update_profile(&name, &mc_id) })
                    .await;
            })
            .detach();
        }
        cx.notify();
    }

    /// The mailbox's name and Minecraft UUID: the signed-in player when there
    /// is one, otherwise this PC's name.
    pub fn mailbox_profile(&self) -> (String, String) {
        if let Some(a) = self.accounts.active().filter(|a| !a.name.is_empty()) {
            return (a.name.clone(), a.id.clone());
        }
        let name = if self.settings.mailbox_name.trim().is_empty() {
            hopper::peer::self_name()
        } else {
            self.settings.mailbox_name.trim().to_string()
        };
        (name, String::new())
    }

    pub fn settings(&self) -> &Settings {
        &self.settings
    }

    /// Changes settings and writes them when they differ from the saved copy.
    pub fn update_settings(&mut self, edit: impl FnOnce(&mut Settings), cx: &mut Context<Self>) {
        let _t = crate::frame_log::span("store.update_settings");
        edit(&mut self.settings);
        hopper::retention::set_policy(self.settings.backup_retention);
        hopper::sources::set_enabled(self.settings.allow_sources);
        hopper::panel::set_off(&self.settings);
        crate::hero_drift::set_still(self.settings.still_header);
        crate::smooth_scroll::set_enabled(self.settings.smooth_scroll);
        crate::clip_watch::set_enabled(self.settings.clip_links);
        let now = serde_json::to_string(&self.settings).unwrap_or_default();
        if now != self.saved_settings {
            if let Err(e) = self.settings.save_later() {
                log::warn!("saving settings: {e:#}");
            }
            self.saved_settings = now;
        }
        cx.notify();
    }

    /// Drops an instance that no longer exists (deleted).
    /// The folders Recently deleted sits beside: the instances folder and
    /// each folder holding an instance or a server on this PC.
    pub fn deleted_beside(&self) -> Vec<PathBuf> {
        let mut v = vec![PathBuf::from(&self.settings.instances_root)];
        let roots = self.instances.iter().map(|i| &i.root).chain(self.servers.iter().filter(|s| self.is_hosted(&s.root)).map(|s| &s.root));
        for p in roots.filter_map(|r| r.parent()) {
            if !v.iter().any(|x| x == p) {
                v.push(p.to_path_buf());
            }
        }
        v
    }

    pub fn forget(&mut self, root: &Path) {
        self.instances.retain(|i| i.root != root);
        self.inst_rev += 1;
        self.updates.remove(root);
        hopper::update_list::save(root, None);
        self.sync_watched();
        // What it followed stops with it.
        self.forget_follows(root);
        // Its settings go with it.
        let key = root.to_string_lossy().to_string();
        self.update_settings_quietly(|st| {
            st.groups.remove(&key);
            st.datapack_dest.remove(&key);
            hopper::rigsync::forget_instance(&mut st.pairings, &mut st.shown_server, root);
        });
    }

    /// Saves what this run learned about the certificates of panels and FTPS
    /// server files set up before Hopper pinned them, and tells the user once
    /// per pinned one.
    pub fn save_learned_pins(&mut self, cx: &mut Context<Self>) {
        use hopper::certpin::Subject;
        for who in [Subject::Panel, Subject::Files] {
            for (id, fp) in hopper::certpin::take_learned(who) {
                let mut pinned = None;
                self.update_settings(
                    |st| {
                        let (pin, ask, label) = match who {
                            Subject::Panel => {
                                let Some(p) = st.panels.iter_mut().find(|p| p.id == id && p.self_signed && p.cert_pin.is_empty()) else { return };
                                let label = p.label();
                                (&mut p.cert_pin, &mut p.cert_ask, label)
                            }
                            Subject::Files => {
                                let Some(x) = st.file_sites.iter_mut().find(|x| x.id == id && x.proto == "ftps" && x.self_signed && x.cert_pin.is_empty()) else { return };
                                let label = x.label();
                                (&mut x.cert_pin, &mut x.cert_ask, label)
                            }
                        };
                        match fp {
                            Some(fp) => {
                                *pin = fp;
                                pinned = Some(label);
                            }
                            // A real certificate: from now on a self-made one
                            // waits for the user to trust it.
                            None => *ask = true,
                        }
                    },
                    cx,
                );
                if let Some(name) = pinned {
                    cx.emit(StoreEvent::Notice(
                        format!(
                            "{name}: Hopper now remembers this {what}'s certificate and connects only while it has that one. If it changes, Hopper stops and asks you (Settings → Servers).",
                            what = who.what()
                        ),
                        false,
                    ));
                }
            }
        }
    }

    /// Changes settings and saves them, without a redraw.
    pub(crate) fn update_settings_quietly(&mut self, edit: impl FnOnce(&mut Settings)) {
        edit(&mut self.settings);
        let now = serde_json::to_string(&self.settings).unwrap_or_default();
        if now != self.saved_settings {
            if let Err(e) = self.settings.save_later() {
                log::warn!("saving settings: {e:#}");
            }
            self.saved_settings = now;
        }
    }

    /// What this store holds, as text for the memory log (`memlog`): the
    /// loaded instances (mods, the files' sizes on disk, and the size of
    /// what is parsed, as JSON) and how many entries each cache has.
    pub fn mem_report(&self) -> String {
        let kb = |b: u64| b / 1024;
        let file = |root: &Path, name: &str| std::fs::metadata(root.join(name)).map_or(0, |m| m.len());
        let one = |i: &Instance| {
            let held = serde_json::to_vec(i).map_or(0, |v| v.len() as u64);
            format!(
                "{}({} mods, hopper.json {}KB, minecraftinstance.json {}KB, held~{}KB)",
                i.name,
                i.addons.len(),
                kb(file(&i.root, "hopper.json")),
                kb(file(&i.root, "minecraftinstance.json")),
                kb(held)
            )
        };
        let (mut loading, mut ready, mut failed) = (0, 0, 0);
        for v in self.images.values() {
            match v {
                Image::Loading => loading += 1,
                Image::Ready(_) => ready += 1,
                Image::Failed => failed += 1,
            }
        }
        let (mut clips, mut frames, mut clip_bytes) = (0, 0, 0u64);
        for a in self.anims.values() {
            if let Anim::Ready(c) = a {
                clips += 1;
                for f in c.frames() {
                    frames += 1;
                    let s = f.size(0);
                    clip_bytes += s.width.0 as u64 * s.height.0 as u64 * 4;
                }
            }
        }
        let insts: Vec<String> = self.instances.iter().map(&one).collect();
        let servers: Vec<String> = self.server_insts.iter().map(&one).collect();
        format!(
            " | instances {}: {} | server instances {}: {} | image table: {ready} ready, {loading} loading, {failed} failed              | animated logos: {clips} clips, {frames} frames, {}MB              | caches: updates {}, breaks {}, reverts {}, pack pages {}, pack updates {}, panel servers {}, site servers {}, statuses {}, crashes {}, warnings {}, categories {}",
            insts.len(),
            insts.join(" "),
            servers.len(),
            servers.join(" "),
            clip_bytes / 1048576,
            self.updates.len(),
            self.breaks.len(),
            self.reverts.len(),
            self.pack_pages.len(),
            self.pack_updates.len(),
            self.panel_servers.len(),
            self.site_servers.len(),
            self.statuses.len(),
            self.crashes.len(),
            self.warnings.len(),
            self.cats.as_ref().map_or(0, |c| c.len()),
        )
    }

    pub fn instances(&self) -> &[Instance] {
        &self.instances
    }

    pub fn instance(&self, root: &Path) -> Option<&Instance> {
        self.instances.iter().chain(&self.server_insts).find(|i| i.root == root)
    }

    /// [`Store::instance`] as a copy to keep, made once per change of the
    /// instances (`inst_rev`) and shared after that: a view that redraws
    /// often (the mod peek) or a task gets it without copying a big pack's
    /// every entry each time.
    pub fn instance_shared(&self, root: &Path) -> Option<Arc<Instance>> {
        let mut shared = self.shared.borrow_mut();
        if shared.0 != self.inst_rev {
            *shared = (self.inst_rev, HashMap::new());
        }
        if let Some(i) = shared.1.get(root) {
            return Some(i.clone());
        }
        let i = Arc::new(self.instance(root)?.clone());
        shared.1.insert(root.to_path_buf(), i.clone());
        Some(i)
    }

    /// Moves whenever an instance changes (see `inst_rev`): a view can keep
    /// what it worked out from one until then.
    pub fn inst_rev(&self) -> u64 {
        self.inst_rev
    }

    /// [`Store::instance`], to change (a Library instance or a server's
    /// list).
    fn inst_mut(&mut self, root: &Path) -> Option<&mut Instance> {
        self.inst_rev += 1;
        self.instances.iter_mut().chain(&mut self.server_insts).find(|i| i.root == root)
    }

    /// What keeps Hopper from restarting by itself now: running tasks.
    /// `None` when it's idle.
    pub fn busy_reason(&self) -> Option<String> {
        let tasks = self.jobs.snapshot().iter().filter(|j| !j.done).count();
        if tasks > 0 {
            return Some(format!("{tasks} task{} running", if tasks == 1 { "" } else { "s" }));
        }
        // Games and servers hosted here aren't in this list: they run on
        // their own and a restarted Hopper finds them again.
        None
    }

    /// The instance's last game crash, until a game ends fine.
    pub fn crash(&mut self, root: &Path) -> Option<&hopper::crashdetect::Crash> {
        if !self.crashes.contains_key(root) {
            let saved = hopper::crashdetect::load(root);
            // A newer report than the saved one: the game crashed again
            // while Hopper wasn't watching. Read that one instead.
            let latest = hopper::logs::crash_reports(root).into_iter().next();
            let newer = match (&saved, &latest) {
                (Some(c), Some(l)) => hopper::crashdetect::is_newer(l, c),
                _ => false,
            };
            // Else read its report again in the background with today's
            // rules, so an older card doesn't keep an old guess.
            if let Some(c) = saved.clone().filter(|_| !newer)
                && let Some(i) = self.instance(root)
            {
                let (tx, wake, root, dir) = (self.tx.clone(), self.wake.clone(), root.to_path_buf(), i.mods_dir());
                std::thread::spawn(move || {
                    let mods: Vec<String> = std::fs::read_dir(&dir)
                        .into_iter()
                        .flatten()
                        .flatten()
                        .map(|e| e.file_name().to_string_lossy().into_owned())
                        .filter(|n| n.ends_with(".jar") || n.ends_with(".jar.disabled"))
                        .collect();
                    if let Some(fresh) =
                        hopper::crashdetect::reread(&root, &c, &mods, |f| hopper::deps::own_ids(&dir.join(f)).0)
                    {
                        let _ = tx.send(Msg::CrashReread(root, fresh));
                        wake();
                    }
                });
            }
            self.crashes.insert(root.to_path_buf(), saved);
            if let Some(l) = latest.filter(|_| newer) {
                self.newest_crash_report(root, &l);
            }
        }
        // A mod switched back on by anything but the card (History Undo, the toast, the Mods table)
        // is no longer "turned off" for the card and the banner.
        let mut back = self.crashes.get(root).and_then(Option::as_ref).filter(|c| !c.turned_off.is_empty()).cloned();
        // A switch waiting for the game to let go of a jar isn't on yet.
        let waiting = self.waiting.get(root);
        let changed = back.as_mut().zip(self.instance(root)).is_some_and(|(c, i)| {
            hopper::crashdetect::forget_turned_back_on(c, |f| {
                i.addons.iter().any(|a| a.enabled && a.file_name.trim_end_matches(".disabled").eq_ignore_ascii_case(f))
                    && !waiting.is_some_and(|w| w.get(&f.to_lowercase()) == Some(&false))
            })
        });
        if let (true, Some(c)) = (changed, back) {
            hopper::crashdetect::save(root, &c);
            self.crashes.insert(root.to_path_buf(), Some(c));
        }
        self.crashes.get(root).and_then(Option::as_ref)
    }

    /// The instance's newest crash report is `latest`: when it is newer than
    /// the saved crash (the game crashed again outside Hopper's watch), read
    /// it in the background so the card shows that crash, not the old one.
    pub fn newest_crash_report(&mut self, root: &Path, latest: &Path) {
        let Some(saved) = self.crash(root).cloned() else { return };
        if !hopper::crashdetect::is_newer(latest, &saved) {
            return;
        }
        let Some(i) = self.instance(root) else { return };
        let (tx, wake, root, dir, latest) = (self.tx.clone(), self.wake.clone(), root.to_path_buf(), i.mods_dir(), latest.to_path_buf());
        std::thread::spawn(move || {
            let mods: Vec<String> = std::fs::read_dir(&dir)
                .into_iter()
                .flatten()
                .flatten()
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .filter(|n| n.ends_with(".jar") || n.ends_with(".jar.disabled"))
                .collect();
            if let Some(c) = hopper::crashdetect::from_report(&root, &latest, &mods, |f| hopper::deps::own_ids(&dir.join(f)).0) {
                let _ = tx.send(Msg::CrashReread(root, c));
                wake();
            }
        });
    }

    /// The name of the mod a crash suspects most.
    fn top_suspect(&self, i: &Instance, c: &hopper::crashdetect::Crash) -> Option<String> {
        c.suspects.first().map(|s| {
            i.addons
                .iter()
                .find(|a| a.file_name.eq_ignore_ascii_case(s.file_name.trim_end_matches(".disabled")))
                .map(|a| a.name.clone())
                .filter(|n| !n.is_empty())
                .unwrap_or_else(|| hopper::crashdetect::jar_name(&i.mods_dir(), &s.file_name))
        })
    }

    /// Mods whose mixins failed in the instance's current or last game.
    pub fn warnings(&self, root: &Path) -> &[hopper::crashdetect::Suspect] {
        self.warnings.get(root).map_or(&[], Vec::as_slice)
    }

    /// Turns off those of `only` that are on, and remembers them on the last
    /// crash to turn back on. The files turned off.
    pub fn crash_turn_off(&mut self, root: &Path, only: &[String]) -> Result<Vec<String>, String> {
        let inst = self.instance(root).ok_or("That instance is gone.")?;
        // The mods the card names (and their add-ons) that are on.
        let files: Vec<String> = only
            .iter()
            .filter_map(|f| {
                inst.addons.iter().find(|a| a.enabled && a.file_name.eq_ignore_ascii_case(f.trim_end_matches(".disabled"))).map(|a| a.file_name.clone())
            })
            .collect();
        self.set_enabled(root, &files, false)?;
        // Remembered on the last crash, so its card says they are off.
        if let Some(mut c) = self.crash(root).cloned() {
            for f in &files {
                if !c.turned_off.contains(f) {
                    c.turned_off.push(f.clone());
                }
            }
            hopper::crashdetect::save(root, &c);
            self.crashes.insert(root.to_path_buf(), Some(c));
        }
        Ok(files)
    }

    /// Turns `files` back on (the crash card's Undo) and forgets them on
    /// the last crash.
    pub fn crash_turn_on(&mut self, root: &Path, files: &[String]) -> Result<(), String> {
        self.set_enabled(root, files, true)?;
        if let Some(mut c) = self.crash(root).cloned() {
            c.turned_off.retain(|f| !files.iter().any(|x| x.eq_ignore_ascii_case(f)));
            hopper::crashdetect::save(root, &c);
            self.crashes.insert(root.to_path_buf(), Some(c));
        }
        Ok(())
    }

    /// Turns off the config switch `s` of the crash (its old config goes to
    /// backups) and drops it from the card.
    pub fn crash_switch_off(&mut self, root: &Path, s: &hopper::configswitch::Switch) -> Result<(), String> {
        hopper::configswitch::turn_off(root, s).map_err(|e| format!("{e:#}"))?;
        if let Some(mut c) = self.crash(root).cloned() {
            c.switches.retain(|x| x != s);
            if !c.switched_off.contains(s) {
                c.switched_off.push(s.clone());
            }
            hopper::crashdetect::save(root, &c);
            self.crashes.insert(root.to_path_buf(), Some(c));
        }
        Ok(())
    }

    /// Undoes [`crash_switch_off`]: the setting goes back to true and the
    /// card offers it again.
    pub fn crash_switch_on(&mut self, root: &Path, s: &hopper::configswitch::Switch) -> Result<(), String> {
        hopper::configswitch::turn_on(root, s).map_err(|e| format!("{e:#}"))?;
        if let Some(mut c) = self.crash(root).cloned() {
            c.switched_off.retain(|x| x != s);
            if !c.switches.contains(s) {
                c.switches.push(s.clone());
            }
            hopper::crashdetect::save(root, &c);
            self.crashes.insert(root.to_path_buf(), Some(c));
        }
        Ok(())
    }

    /// A config was saved: the crash's switches that are off now drop off
    /// its card.
    pub fn crash_config_saved(&mut self, root: &Path) {
        let Some(mut c) = self.crash(root).cloned() else { return };
        let n = c.switches.len();
        let (on, off): (Vec<_>, Vec<_>) = c.switches.drain(..).partition(|s| hopper::configswitch::is_on(root, s));
        c.switches = on;
        c.switched_off.extend(off);
        // Turned back on in the editor: offered again.
        let back: Vec<_> = c.switched_off.iter().filter(|s| hopper::configswitch::is_on(root, s)).cloned().collect();
        c.switched_off.retain(|s| !back.contains(s));
        let changed = c.switches.len() != n || !back.is_empty();
        c.switches.extend(back);
        if changed {
            hopper::crashdetect::save(root, &c);
            self.crashes.insert(root.to_path_buf(), Some(c));
        }
    }

    /// Forgets the instance's last crash (the player dismissed it).
    pub fn dismiss_crash(&mut self, root: &Path) {
        hopper::crashdetect::clear(root);
        self.crashes.insert(root.to_path_buf(), None);
    }

    pub fn running(&self, root: &Path) -> Option<&Running> {
        self.running.get(root)
    }

    /// Every instance with a game running.
    pub fn running_games(&self) -> impl Iterator<Item = (&PathBuf, &Running)> {
        self.running.iter()
    }

    /// Whether the instance's last game crashed, as far as already read
    /// (no disk access, unlike [`Store::crash`]).
    pub fn crashed(&self, root: &Path) -> bool {
        self.crashes.get(root).is_some_and(|c| c.is_some())
    }

    /// What changed under the running game, one row per mod or pack, so the
    /// Restart chip says what its next start loads. Not shown just because
    /// the game runs: players know that; only once something changed. Empty
    /// while nothing did, or once the player closed it.
    pub fn changes_while_running(&self, root: &Path) -> &[hopper::restart_list::Row] {
        self.started_with.get(root).filter(|s| !s.dismissed).map_or(&[], |s| &s.rows)
    }

    /// The player closed that note: it stays closed until the content
    /// changes again.
    pub fn dismiss_changed_while_running(&mut self, root: &Path) {
        if let Some(s) = self.started_with.get_mut(root) {
            s.dismissed = true;
        }
    }

    /// Mods or configs were synced to the server while it ran: it needs a
    /// restart to load them. `started`: when it started, if known.
    pub fn note_live_sync(&mut self, server: &Path, started: String) {
        self.live_syncs.entry(server.to_path_buf()).or_insert(started);
    }

    /// Synced while running and not restarted since: when it had started.
    pub fn live_sync(&self, server: &Path) -> Option<&str> {
        self.live_syncs.get(server).map(String::as_str)
    }

    /// The server stopped or restarted: what was synced has loaded.
    pub fn clear_live_sync(&mut self, server: &Path) {
        self.live_syncs.remove(server);
    }

    /// Compares a running game's content with what it started with, into
    /// rows. Changed back (a mod turned off and on again) leaves the list;
    /// a mod added or removed while turned off changes nothing the game
    /// loads, so it isn't one. `ask_who`: the change just ended an action
    /// whose History entry is written by now, so ask who made it (the rows
    /// that changed ask too).
    pub(crate) fn note_content(&mut self, root: &Path, ask_who: bool, cx: &mut Context<Self>) {
        let now_known = self.instance(root).map(|i| hopper::restart_list::known_of(&i.addons)).unwrap_or_default();
        let Some(s) = self.started_with.get_mut(root) else { return };
        let now = hopper::disk_watch::content_stamp(root);
        let mut known = s.known.clone();
        known.extend(now_known);
        let rows = hopper::restart_list::rows(&s.stamp, &now, &known, &s.who);
        let same = rows.len() == s.rows.len() && rows.iter().zip(&s.rows).all(|(a, b)| (a.kind, &a.file, &a.from, &a.to) == (b.kind, &b.file, &b.from, &b.to));
        if rows.is_empty() != s.rows.is_empty() {
            s.dismissed = false;
        }
        let icons: Vec<String> = rows.iter().map(|r| r.icon.clone()).filter(|i| !i.is_empty()).collect();
        let (at, ask) = (s.at, !rows.is_empty() && (ask_who || !same));
        s.rows = rows;
        for icon in &icons {
            self.want_image(icon);
        }
        if ask {
            // History's folders are read off the UI thread.
            let root = root.to_path_buf();
            self.spawn(move || Msg::Actors(root.clone(), hopper::restart_list::actors_since(&root, at)));
        }
        if !same {
            cx.notify();
        }
    }

    /// History named who made the changes under a running game.
    fn on_actors(&mut self, root: &Path, who: HashMap<String, String>, cx: &mut Context<Self>) {
        let Some(s) = self.started_with.get_mut(root) else { return };
        if s.who == who {
            return;
        }
        s.who = who;
        let mut known = s.known.clone();
        known.extend(self.instance(root).map(|i| hopper::restart_list::known_of(&i.addons)).unwrap_or_default());
        let Some(s) = self.started_with.get_mut(root) else { return };
        s.rows = hopper::restart_list::rows(&s.stamp, &hopper::disk_watch::content_stamp(root), &known, &s.who);
        cx.notify();
    }

    pub fn jobs(&self) -> &Jobs {
        &self.jobs
    }

    /// See [`Store::job_ticks`](Self#structfield.job_ticks): observe it to
    /// follow running jobs' progress.
    pub fn job_ticks(&self) -> &Entity<JobTicks> {
        &self.job_ticks
    }

    /// The local file for an image URL once it is cached.
    pub fn image(&self, url: &str) -> Option<&Path> {
        match self.images.get(url) {
            Some(Image::Ready(p)) => Some(p),
            _ => None,
        }
    }

    /// Whether the image could not be fetched (gone, blocked, not a picture).
    /// Pages show its alt text instead of a blank gap.
    pub fn image_failed(&self, url: &str) -> bool {
        matches!(self.images.get(url), Some(Image::Failed))
    }

    /// A project's categories, once known.
    pub fn categories(&self, a: &instances::Addon) -> &[String] {
        hopper::modmeta::key(a)
            .and_then(|k| self.cats.as_ref()?.get(&k))
            .map_or(&[], Vec::as_slice)
    }

    /// Looks up the categories of these addons that aren't known yet.
    pub fn want_categories<'a>(&mut self, addons: impl IntoIterator<Item = &'a instances::Addon>) {
        let known = self.cats.get_or_insert_with(hopper::modmeta::load);
        let mut keys: Vec<String> = addons
            .into_iter()
            .filter_map(hopper::modmeta::key)
            .filter(|k| !known.contains_key(k) && !self.cats_pending.contains(k))
            .collect();
        keys.sort_unstable();
        keys.dedup();
        if keys.is_empty() {
            return;
        }
        self.cats_pending.extend(keys.iter().cloned());
        self.spawn(move || {
            let found = hopper::modmeta::fetch(&keys);
            hopper::modmeta::save(&found);
            Msg::Categories(found)
        });
    }

    /// The playable frames of image key `key`, once decoded (see
    /// [`Self::want_anim`]).
    pub fn anim(&self, key: &str) -> Option<&Arc<crate::anim::Clip>> {
        match self.anims.get(key) {
            Some(Anim::Ready(c)) => Some(c),
            _ => None,
        }
    }

    /// Whether image key `key` was asked for with [`Self::want_anim`].
    pub fn anim_known(&self, key: &str) -> bool {
        self.anims.contains_key(key)
    }

    /// Whether clip `key` is still on its way (downloading or decoding).
    pub fn anim_pending(&self, key: &str) -> bool {
        matches!(self.anims.get(key), Some(Anim::Waiting | Anim::Decoding))
    }

    /// Frames streamed clips have moved past, whose GPU copies can go
    /// (`window.drop_image`).
    pub fn take_shown_frames(&self) -> Vec<Arc<gpui_kit::RenderImage>> {
        self.anims
            .values()
            .filter_map(|a| match a {
                Anim::Ready(c) => Some(c.take_shown()),
                _ => None,
            })
            .flatten()
            .collect()
    }

    /// Like [`Self::want_image`], and if it's an animated GIF or WebP also
    /// decodes its frames to play (others show a still, see the workers).
    pub fn want_anim(&mut self, key: &str) {
        self.want_anim_in(key, Lane::Soon);
    }

    /// [`Self::want_anim`] in `lane`; true when it queued the download (see
    /// [`Self::want_image_in`]).
    pub fn want_anim_in(&mut self, key: &str, lane: Lane) -> bool {
        if key.is_empty() {
            return false;
        }
        if self.anims.contains_key(key) {
            // Asked before: it may still be waiting, and is wanted sooner now.
            return self.want_image_in(key, lane);
        }
        let base = hopper::imgcache::split_width(key).0;
        let animated = hopper::imgcache::path_for(base)
            .is_some_and(|p| hopper::imgcache::maybe_animated(&p));
        if !animated {
            self.anims.insert(key.to_string(), Anim::Still);
            return self.want_image_in(key, lane);
        }
        self.anims.insert(key.to_string(), Anim::Waiting);
        match self.images.get(key) {
            Some(Image::Ready(_)) => {
                self.decode_anim(key.to_string());
                false
            }
            Some(Image::Failed) => {
                self.anims.insert(key.to_string(), Anim::Still);
                false
            }
            _ => self.want_image_in(key, lane),
        }
    }

    /// Like [`Self::want_anim`] for the image viewer: image `url` decoded
    /// big, as [`view_key`]. Let it go with [`Self::forget_anim`] once the
    /// viewer moves on.
    pub fn want_anim_view(&mut self, url: &str) {
        let key = view_key(url);
        if url.is_empty() || self.anims.contains_key(&key) {
            return;
        }
        let animated = hopper::imgcache::path_for(url).is_some_and(|p| hopper::imgcache::maybe_animated(&p));
        if !animated {
            self.anims.insert(key, Anim::Still);
            return self.want_image(url);
        }
        self.anims.insert(key.clone(), Anim::Waiting);
        match self.images.get(url) {
            Some(Image::Ready(_)) => self.decode_anim(key),
            Some(Image::Failed) => {
                self.anims.insert(key, Anim::Still);
            }
            _ => self.want_image(url),
        }
    }

    /// Lets go of clips no page shows any more, and of the least recently
    /// shown past [`ANIMS_KEPT`] / [`ANIMS_BUDGET`] (logos and page GIFs each
    /// against their own), freeing their GPU copies. A page still showing
    /// one asks for it again.
    fn trim_anims(&mut self, cx: &mut App) {
        self.anims_ready.retain(|k| matches!(self.anims.get(k), Some(Anim::Ready(_))));
        for small in [false, true] {
            let clips: Vec<(String, usize, Duration)> = self
                .anims_ready
                .iter()
                .filter(|k| small_anim(k) == small)
                .filter_map(|k| match self.anims.get(k) {
                    Some(Anim::Ready(c)) => Some((k.clone(), c.bytes(), c.unseen_for())),
                    _ => None,
                })
                .collect();
            let (kept, budget) = if small { (SMALL_ANIMS_KEPT, SMALL_ANIMS_BUDGET) } else { (ANIMS_KEPT, ANIMS_BUDGET) };
            for key in anims_to_drop(&clips, kept, budget, ANIM_GRACE, ANIM_LINGER) {
                self.forget_anim(&key, cx);
            }
        }
    }

    /// Runs [`Self::trim_anims`] every [`ANIM_SWEEP`] while any clip is
    /// ready, so pages left behind free their GIFs without anything else
    /// happening.
    fn sweep_anims(cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(ANIM_SWEEP).await;
                let more = this.update(cx, |s, cx| {
                    s.trim_anims(cx);
                    s.anim_sweep = !s.anims_ready.is_empty();
                    s.anim_sweep
                });
                if !matches!(more, Ok(true)) {
                    return;
                }
            }
        })
        .detach();
    }

    /// Drops clip `key` and frees its GPU copies.
    pub fn forget_anim(&mut self, key: &str, cx: &mut App) {
        self.anims_ready.retain(|k| k != key);
        if let Some(Anim::Ready(c)) = self.anims.remove(key) {
            for f in c.frames() {
                cx.drop_image(f, None);
            }
        }
    }

    /// Decodes the cached original of `key` on a thread.
    fn decode_anim(&mut self, key: String) {
        self.anims.insert(key.clone(), Anim::Decoding);
        self.spawn(move || {
            let (base, width, limits) = anim_parts(&key);
            let clip = hopper::imgcache::cached(base)
                .ok_or_else(|| anyhow::anyhow!("not cached"))
                .and_then(|p| crate::anim::decode(&p, width, limits))
                .inspect_err(|e| log::debug!("animating {key}: {e:#}"))
                .ok()
                .flatten()
                .map(Arc::new);
            Msg::Anim { key, clip }
        });
    }

    /// [`Self::want_image`] for a long list in the order it is shown. Each
    /// look into the disk cache costs about 0.1 ms, which added up to a
    /// frozen window when a 1,000-mod pack's list opened: the first screenful
    /// is looked up now, the rest on other threads (their keys wait as
    /// loading until the answer comes, a few ms later).
    pub fn want_images_spread(&mut self, urls: &[String]) {
        const NOW: usize = 60;
        let mut rest: Vec<String> = Vec::new();
        for (i, url) in urls.iter().enumerate() {
            if i < NOW || url.is_empty() || self.images.contains_key(url.as_str()) {
                self.want_image(url);
            } else {
                // A held-back key, so the same one isn't looked up twice.
                self.images.insert(url.clone(), Image::Loading);
                rest.push(url.clone());
            }
        }
        if rest.is_empty() {
            return;
        }
        self.spawn(move || Msg::ImagesProbed(hopper::imgcache::cached_many(&rest)));
    }

    /// Starts caching `url` unless it is cached or on its way.
    pub fn want_image(&mut self, url: &str) {
        self.want_image_in(url, Lane::Soon);
    }

    /// [`Self::want_image`] ahead of everything else: it's on screen now.
    pub fn want_image_now(&mut self, url: &str) {
        self.want_image_in(url, Lane::Now);
    }

    /// Caches `url` in `lane`; one already waiting in a slower lane moves
    /// up. True when this queued it (so it can be called off, see
    /// [`Self::cancel_images`]).
    pub fn want_image_in(&mut self, url: &str, lane: Lane) -> bool {
        if url.is_empty() {
            return false;
        }
        if let Some(had) = self.images.get(url) {
            if matches!(had, Image::Loading) && lane != Lane::Later {
                let (queue, _) = &*self.image_queue;
                queue.lock().unwrap_or_else(|e| e.into_inner()).promote(url, lane);
            }
            return false;
        }
        let still = hopper::imgcache::cached(url).filter(|p| !hopper::imgcache::maybe_animated(p));
        if let Some(p) = still {
            crate::img_log::mark("disk", url);
            hopper::imgcache::touch(&p);
            self.images.insert(url.to_string(), Image::Ready(p));
            return false;
        }
        crate::img_log::want("want", url);
        self.images.insert(url.to_string(), Image::Loading);
        let (queue, ready) = &*self.image_queue;
        queue.lock().unwrap_or_else(|e| e.into_inner()).lanes[ImageQueue::lane_ix(lane)].push_back(url.to_string());
        ready.notify_one();
        true
    }

    /// Calls off those of `urls` not being fetched yet (a peek that was
    /// closed): they're forgotten, so asking again starts over.
    pub fn cancel_images(&mut self, urls: &[String]) {
        if urls.is_empty() {
            return;
        }
        let set: std::collections::HashSet<&str> = urls.iter().map(String::as_str).collect();
        let gone = {
            let (queue, _) = &*self.image_queue;
            queue.lock().unwrap_or_else(|e| e.into_inner()).cancel(&set)
        };
        for u in gone {
            crate::img_log::mark("cancel", &u);
            self.images.remove(&u);
            for key in [view_key(&u), u] {
                if matches!(self.anims.get(&key), Some(Anim::Waiting)) {
                    self.anims.remove(&key);
                }
            }
        }
    }

    /// Keeps the image cache to the size picked in Settings, after `delay`:
    /// the pictures used longest ago go, never an installed mod's icon.
    pub fn prune_images(&self, delay: Duration) {
        let Some(max) = hopper::imgcache::limit_bytes(self.settings.image_cache_gb) else {
            return;
        };
        let keep = hopper::imgcache::keep_set(
            self.instances.iter().flat_map(|i| i.addons.iter()).map(|a| a.icon.as_str()),
        );
        std::thread::spawn(move || {
            std::thread::sleep(delay);
            hopper::imgcache::prune(max, &keep);
        });
    }

    /// Forgets the images found so far (the cache was cleared): lists ask
    /// for them again and they download anew.
    pub fn forget_images(&mut self, cx: &mut App) {
        self.images.retain(|_, v| matches!(v, Image::Loading));
        // Clips hold decoded frames and GPU copies of them: free those too,
        // or every GIF seen stays in the atlas until the app closes.
        let keys: Vec<String> = self.anims.keys().cloned().collect();
        for key in keys {
            self.forget_anim(&key, cx);
        }
        self.anims.clear();
        // Packs' logos and account heads show everywhere and are asked for
        // once, when read: ask again. Lists ask again when they show.
        let icons: Vec<String> = self.instances.iter().filter_map(|i| i.icon.clone()).collect();
        for url in icons {
            self.want_image(&url);
        }
        for a in self.accounts.list.clone() {
            match &a.skin_url {
                Some(u) => self.want_image(u),
                None => self.want_image(&a.fallback_avatar()),
            }
        }
    }

    /// A few threads fetch images from a queue, rather than a thread (and a
    /// connection) per image when a big pack opens. What's on screen goes
    /// first (see [`Lane`]).
    fn start_image_workers(&self) {
        // A minute in: by then the lists on screen have marked their icons
        // as used, and none is cleared while the list is looking it up.
        self.prune_images(Duration::from_secs(60));
        for _ in 0..IMAGE_WORKERS {
            let (q, tx, wake) = (self.image_queue.clone(), self.tx.clone(), self.wake.clone());
            std::thread::spawn(move || {
                let (queue, ready) = &*q;
                loop {
                    let (url, later) = {
                        let mut list = queue.lock().unwrap_or_else(|e| e.into_inner());
                        loop {
                            if let Some(u) = list.take() {
                                break u;
                            }
                            list = ready.wait(list).unwrap_or_else(|e| e.into_inner());
                        }
                    };
                    // Animated icons show their first frame: GPUI redraws the
                    // whole window for every GIF frame on screen. A width
                    // in the key (`#w=156`) scales the copy down to it.
                    // A still or scaled copy that fails falls back to the
                    // downloaded file, so something shows rather than nothing.
                    let (base, width) = hopper::imgcache::split_width(&url);
                    let path = hopper::imgcache::fetch(base)
                        .map(|p| {
                            let p = hopper::imgcache::still(&p)
                                .inspect_err(|e| warn_once(&url, "still frame", e))
                                .unwrap_or(p);
                            match width {
                                Some(w) => hopper::imgcache::resized(&p, w)
                                    .inspect_err(|e| warn_once(&url, "resize", e))
                                    .unwrap_or(p),
                                None => p,
                            }
                        })
                        .inspect_err(|e| warn_once(&url, "download", e))
                        .ok();
                    if later {
                        queue.lock().unwrap_or_else(|e| e.into_inner()).later_running -= 1;
                        // A warm-up slot is free: a worker waiting on it can go.
                        ready.notify_one();
                    }
                    if tx.send(Msg::Image { url, path }).is_err() {
                        return;
                    }
                    wake();
                }
            });
        }
    }

    /// Runs `work` on a thread and handles the message it returns.
    pub fn spawn(&self, work: impl FnOnce() -> Msg + Send + 'static) {
        let (tx, wake, preloaded) = (self.tx.clone(), self.wake.clone(), self.preloaded.clone());
        std::thread::spawn(move || {
            let msg = work();
            if let Some(root) = reloads(&msg) {
                preload(&preloaded, root);
            }
            let _ = tx.send(msg);
            wake();
        });
    }

    /// Runs `work` with a progress job, then handles the message it returns.
    pub fn spawn_job(
        &self,
        title: impl Into<String>,
        work: impl FnOnce(&Job) -> anyhow::Result<Msg> + Send + 'static,
    ) {
        let _ = self.run_job(None, title.into(), false, work);
    }

    /// Reads an instance again after a change made outside a job (History's
    /// Undo).
    pub fn reload_instance(&mut self, root: &Path, cx: &mut Context<Self>) {
        self.handle(Msg::InstanceChanged(root.to_path_buf()), cx);
        cx.notify();
    }

    /// [`spawn_job`] for work that changes an instance: it counts as busy
    /// until the job ends, so the UI holds off other changes to it.
    pub fn spawn_instance_job(
        &self,
        root: &Path,
        title: impl Into<String>,
        work: impl FnOnce(&Job) -> anyhow::Result<Msg> + Send + 'static,
    ) {
        let _ = self.run_job(Some(root.to_path_buf()), title.into(), false, work);
    }

    /// [`spawn_instance_job`] kept off the task list unless it fails or
    /// shows itself (`Job::show`).
    pub fn spawn_instance_job_quiet(
        &self,
        root: &Path,
        title: impl Into<String>,
        work: impl FnOnce(&Job) -> anyhow::Result<Msg> + Send + 'static,
    ) -> u64 {
        self.run_job(Some(root.to_path_buf()), title.into(), true, work)
    }

    /// [`spawn_job`], returning the job's id (to follow its progress).
    pub fn spawn_job_id(
        &self,
        title: impl Into<String>,
        work: impl FnOnce(&Job) -> anyhow::Result<Msg> + Send + 'static,
    ) -> u64 {
        self.run_job(None, title.into(), false, work)
    }

    /// [`spawn_instance_job`], returning the job's id.
    pub fn spawn_instance_job_id(
        &self,
        root: &Path,
        title: impl Into<String>,
        work: impl FnOnce(&Job) -> anyhow::Result<Msg> + Send + 'static,
    ) -> u64 {
        self.run_job(Some(root.to_path_buf()), title.into(), false, work)
    }

    /// A progress job the caller runs and finishes itself (shows in Tasks).
    pub fn start_job(&self, title: impl Into<String>) -> Job {
        self.jobs.start(title)
    }

    /// A job's progress (0..=1, when known) and whether it ended (and how).
    pub fn job_state(&self, id: u64) -> Option<hopper::jobs::JobState> {
        self.jobs.get(id)
    }

    fn run_job(
        &self,
        root: Option<PathBuf>,
        title: String,
        quiet: bool,
        work: impl FnOnce(&Job) -> anyhow::Result<Msg> + Send + 'static,
    ) -> u64 {
        let job = if quiet { self.jobs.start_quiet(title.clone()) } else { self.jobs.start(title.clone()) };
        let id = job.id();
        crate::hero_drift::job_started();
        // Another job is changing this instance: this one waits its turn
        // (in the task list, where it can be cancelled), in order.
        let queued = root.as_ref().and_then(|r| self.lanes.join(r, id, &title));
        if let Some(ahead) = &queued {
            job.queued(true);
            job.detail(hopper::lanes::waiting_text(ahead));
            job.show();
        }
        let (tx, wake, lanes, preloaded) = (self.tx.clone(), self.wake.clone(), self.lanes.clone(), self.preloaded.clone());
        let fetching = self.fetching.clone();
        std::thread::spawn(move || {
            if queued.is_some()
                && let Some(r) = &root
            {
                let w = wake.clone();
                let turn = lanes.wait_turn(r, id, || job.is_cancelled(), |ahead| {
                    job.detail(hopper::lanes::waiting_text(ahead));
                    w();
                });
                if !turn {
                    job.finish::<()>(&Err(anyhow::anyhow!("Cancelled")));
                    crate::hero_drift::job_ended();
                    wake();
                    return;
                }
                job.queued(false);
                job.detail(String::new());
                WAITED.with(|w| w.set(true));
            }
            // A bug in the work must still end the job, not leave it spinning.
            let mut r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| work(&job)))
                .unwrap_or_else(|p| {
                    let why = p
                        .downcast_ref::<&str>()
                        .map(|s| s.to_string())
                        .or_else(|| p.downcast_ref::<String>().cloned())
                        .unwrap_or_default();
                    Err(anyhow::anyhow!("Hopper hit a bug and stopped this task. {why}"))
                });
            // Website-only files go to the download window after this: the
            // install or update isn't done until they're in.
            if let Some(pages) = r.as_mut().ok().and_then(website_pages) {
                let all: Vec<String> = pages.iter().filter(|u| !u.is_empty()).cloned().collect();
                job.wait_for(&all);
                // The ones the window got while the task ran aren't sent twice.
                pages.retain(|u| !job.web_sent(u));
            }
            // While this job still holds the instance's lane.
            if let Ok(msg) = &r
                && let Some(root) = reloads(msg)
            {
                preload(&preloaded, root);
            }
            job.finish(&r);
            crate::hero_drift::job_ended();
            // Fine or failed, the next job in line may start.
            if let Some(r) = &root {
                lanes.leave(r, id);
                // Files the window saved while this task held the instance
                // weren't put in place; they have their time now.
                let now = std::time::Instant::now();
                for x in fetching.lock().unwrap_or_else(|e| e.into_inner()).iter_mut().filter(|x| &x.root == r && x.done_at.is_some()) {
                    x.done_at = Some(now);
                }
            }
            if let Ok(msg) = r {
                let _ = tx.send(msg);
            }
            wake();
        });
        id
    }

    fn read_pending(&mut self, inst: &Instance) {
        let p = hopper::modpack::pending_downloads(inst);
        if p.is_empty() {
            self.pending.remove(&inst.root);
        } else {
            self.pending.insert(inst.root.clone(), p);
        }
    }

    /// Stops waiting for an instance's files to download by hand.
    pub fn forget_pending(&mut self, root: &Path) {
        if let Some(inst) = self.instance(root).cloned() {
            let _ = hopper::modpack::clear_pending(&inst);
        }
        self.pending.remove(root);
        self.prune_fetches(root);
    }

    /// Pack files still to download by hand.
    pub fn pending(&self, root: &Path) -> &[hopper::modpack::Pending] {
        self.pending.get(root).map_or(&[], Vec::as_slice)
    }

    /// Runs the installed pack version's update again: picks up files the
    /// user downloaded by hand into Downloads.
    pub fn finish_pack(&self, root: &Path) {
        let Some(mut inst) = self.instance(root).cloned() else { return };
        let Some(pack) = inst.pack.clone() else { return };
        self.spawn_instance_job(root, format!("Finishing {}", inst.name), move |job| {
            fresh(&mut inst);
            let file = hopper::cf::file(pack.project_id, pack.file_id)?;
            hopper::modpack::update_any(&mut inst, pack.project_id, &file, None, job)?;
            let left = hopper::modpack::pending_downloads(&inst).len();
            job.detail(if left == 0 {
                "Every file is in place".to_string()
            } else {
                format!("{left} still to download")
            });
            // Website-only files: the download window gets them.
            let pages = hopper::modpack::pending_urls_at(&inst.root);
            Ok(Msg::Updated(inst.root.clone(), Vec::new(), pages, Some(pack.project_id)))
        });
    }

    /// Whether a job is changing this instance.
    /// Whether a Play on this instance is still starting the game.
    pub fn is_launching(&self, root: &Path) -> bool {
        self.launching.lock().unwrap_or_else(|e| e.into_inner()).contains(root)
    }

    /// Starts a game: a quiet job (not in the task list unless it fails),
    /// with the instance marked as launching until it ends.
    fn spawn_launch(
        &self,
        root: PathBuf,
        title: String,
        work: impl FnOnce(&Job) -> anyhow::Result<Msg> + Send + 'static,
    ) {
        let job = self.jobs.start_quiet(title);
        self.launching.lock().unwrap_or_else(|e| e.into_inner()).insert(root.clone());
        let (tx, wake, launching) = (self.tx.clone(), self.wake.clone(), self.launching.clone());
        std::thread::spawn(move || {
            let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| work(&job)))
                .unwrap_or_else(|_| Err(anyhow::anyhow!("Hopper hit a bug while starting the game.")));
            job.finish(&r);
            launching.lock().unwrap_or_else(|e| e.into_inner()).remove(&root);
            if let Ok(msg) = r {
                let _ = tx.send(msg);
            }
            wake();
        });
    }

    /// Whether a job is changing this instance or waits to.
    pub fn is_busy(&self, root: &Path) -> bool {
        self.lanes.busy(root)
    }

    /// How the task running on `root` is doing, "Downloading 42% · 60/143",
    /// while it counts files.
    pub fn counting(&self, root: &Path) -> Option<String> {
        let j = self.job_state(*self.lanes.line(root).first()?).filter(|j| !j.done)?;
        j.count()?;
        Some(crate::widgets::job_label(&j.busy_detail(), j.progress))
    }

    /// Why the instance can't be changed right now, if it can't. Another
    /// job on it is no reason: the change waits its turn behind it.
    pub fn hold_reason(&self, root: &Path) -> Option<&'static str> {
        self.running(root).is_some().then_some("Close the game first")
    }

    /// Runs `work` as a quiet instance job (in the task list only while it
    /// waits for another job on the instance, or when it fails) and hands
    /// back what it returned, for a view to pick up with [`work_done`].
    pub fn queue_work<T: Send + 'static>(
        &self,
        root: &Path,
        title: impl Into<String>,
        work: impl FnOnce(&Job) -> T + Send + 'static,
    ) -> Arc<std::sync::Mutex<Option<T>>> {
        let slot = Arc::new(std::sync::Mutex::new(None));
        let (out, preloaded, at) = (slot.clone(), self.preloaded.clone(), root.to_path_buf());
        self.run_job(Some(root.to_path_buf()), title.into(), true, move |job| {
            let v = work(job);
            // Its caller reads the instance again once it has the result.
            preload(&preloaded, &at);
            *out.lock().unwrap_or_else(|e| e.into_inner()) = Some(v);
            Ok(Msg::Nothing)
        });
        slot
    }

    fn launch_defaults(&self) -> hopper::launch::Defaults {
        hopper::launch::Defaults {
            memory_mb: self.settings.default_memory_mb,
            java_args: self.settings.default_java_args.clone(),
            java_path: self.settings.default_java_path.clone(),
            gc_log: self.settings.record_sessions,
            window: self.settings.default_window,
        }
    }

    /// Records how a game that just started runs, until it exits.
    fn record_session(&self, root: &Path, r: &Running) {
        let Some(base) = hopper::perf::sessions_dir() else { return };
        let Some(inst) = self.instances.iter().find(|i| i.root == root) else { return };
        let d = self.launch_defaults();
        let mem = hopper::memory::effective_mb(inst, d.memory_mb);
        let xms = hopper::launch::initial_memory(&inst.settings.java_args, &d.java_args, mem);
        let custom = hopper::launch::custom_args(&inst.settings.java_args, &d.java_args);
        let start = hopper::perf::recorder::Start {
            pid: r.pid,
            started: r.started,
            instance: inst.name.clone(),
            root: inst.root.clone(),
            pack: inst
                .pack
                .as_ref()
                .map(|p| format!("{} {}", p.name, p.version).trim().to_string())
                .unwrap_or_default(),
            game_version: inst.game_version.clone(),
            loader: inst.loader.clone(),
            configured_args: format!("-Xms{xms}m -Xmx{mem}m {custom}"),
            overlay: false,
        };
        let (tx, wake) = (self.tx.clone(), self.wake.clone());
        hopper::perf::recorder::record(start, base, move |s| {
            let _ = tx.send(Msg::SessionSaved(PathBuf::from(s.instance_root)));
            wake();
        });
    }

    /// Starts the instance through Hopper with the saved Microsoft sign-in,
    /// or through Mojang's launcher. `Err` explains why it could not start.
    pub fn play(&mut self, root: &Path) -> Result<(), String> {
        // Old jars a previous game held open, so the new game doesn't load
        // two versions of a mod.
        // A queued switch also changed the instance's file: launch with that.
        if hopper::locked::flush(root) > 0 {
            if let Some(new) = instances::load(root) {
                self.put_instance(new);
            }
        }
        let Some(mut full) = self.instance(root).cloned() else {
            return Err("That instance is gone.".into());
        };
        let dir = PathBuf::from(&self.settings.launcher_dir);
        let defaults = self.launch_defaults();
        let mc = full.settings.use_my_options.then(|| self.settings.mc_options.clone());
        // The first start of an instance this PC gives less memory than its
        // pack wants says so, once.
        let memory_note = hopper::memory::first_start_note(&full, hopper::memory::pc_mb()).map(|n| {
            let given = hopper::memory::effective_mb(&full, defaults.memory_mb);
            (format!("{} starts with {}", full.name, hopper::memory::gb(given)), format!("{n} Change it in the instance's settings."))
        });
        if memory_note.is_some() {
            full.settings.memory_told = true;
        }
        // Group arguments this Java can't use stay out of the start only.
        let args = self.sync_launch_args(&full);
        if self.settings.launch_native {
            if !hopper::msauth::has_saved_login() {
                return Err("Sign in with Microsoft in Settings first.".into());
            }
            self.spawn_launch(root.to_path_buf(), format!("Starting {}", full.name), move |job| {
                apply_mc_options(&mut full, mc.as_ref(), defaults.window, job);
                job.detail("Signing in");
                let session = hopper::msauth::session_from_saved()?;
                let player = hopper::launch_native::Player::from_session(&session);
                let child = hopper::launch_native::launch(&started(&full, args), &dir, &defaults, &player, job)?;
                job.detail(format!("Minecraft is starting (process {})", child.id()));
                if let Some((title, body)) = memory_note {
                    job.toast_info(title, body);
                }
                full.last_played = Some(hopper::time::now_iso());
                full.save()?;
                Ok(Msg::InstanceChanged(full.root.clone()))
            });
        } else {
            self.spawn_launch(root.to_path_buf(), format!("Launching {}", full.name), move |job| {
                apply_mc_options(&mut full, mc.as_ref(), defaults.window, job);
                hopper::launch::launch(&started(&full, args), &dir, &defaults, job)?;
                if let Some((title, body)) = memory_note {
                    job.toast_info(title, body);
                }
                full.last_played = Some(hopper::time::now_iso());
                full.save()?;
                Ok(Msg::InstanceChanged(full.root.clone()))
            });
        }
        Ok(())
    }

    /// Installs the instance's loader (and, launching through Hopper, the
    /// libraries and game files) now, so Play doesn't wait on it. Called
    /// when its loader or Minecraft version changes, as CurseForge does.
    pub fn install_loader(&self, inst: hopper::instances::Instance) {
        if inst.loader.is_empty() {
            return;
        }
        let dir = PathBuf::from(&self.settings.launcher_dir);
        let defaults = self.launch_defaults();
        let native = self.settings.launch_native;
        let title = format!("Installing {} for {}", loader_label(&inst.loader), inst.name);
        let root = inst.root.clone();
        self.spawn_instance_job(&root, title, move |job| {
            prepare_loader(&inst, &dir, &defaults, native, job)?;
            let mut inst = inst;
            crate::store::fresh(&mut inst);
            sync_cf_loader(&mut inst, job);
            job.detail("Ready to play");
            Ok(Msg::InstanceChanged(inst.root.clone()))
        });
    }

    /// After History put an instance's Minecraft version or loader back
    /// (`was`: what it had before): installs the loader now, as a change in
    /// Settings does, and looks for pack updates for that version.
    pub fn version_went_back(&mut self, root: &Path, was: Option<(String, String)>) {
        let Some(inst) = self.instance(root) else { return };
        if was.is_none_or(|was| was == (inst.game_version.clone(), inst.loader.clone())) {
            return;
        }
        self.install_loader(inst.clone());
        self.recheck_pack(root);
    }

    /// The instance's pack offer was looked up for the Minecraft version it
    /// had: drops it and looks again, so an "Update to" the new version has
    /// no file for goes away.
    pub fn recheck_pack(&mut self, root: &Path) {
        if let Some(p) = self.instance(root).and_then(|i| i.pack.clone()) {
            self.pack_updates.remove(&p.project_id);
        }
        self.check_pack_updates();
    }

    /// Looks for newer versions of every installed modpack.
    pub fn check_pack_updates(&self) {
        if let Some(seed) = test_seed() {
            let u: Vec<(u64, hopper::cf::File)> =
                seed.packs.into_iter().filter_map(|(k, f)| Some((k.parse().ok()?, f))).collect();
            self.spawn(move || Msg::PackUpdates(u));
            return;
        }
        if hopper::cf::api_key().is_none() {
            return;
        }
        let packs: Vec<_> = self
            .instances
            .iter()
            .filter_map(|i| {
                i.pack
                    .clone()
                    .map(|p| (p, i.game_version.clone(), i.settings.release_channel))
            })
            .collect();
        self.spawn(move || match hopper::instance_ops::pack_updates(&packs) {
            Ok(u) => Msg::PackUpdates(u),
            Err(e) => {
                log::warn!("pack updates: {e:#}");
                Msg::Nothing
            }
        });
    }

    /// The page of the modpack with project `id`, fetched once per run from
    /// whichever site it came from.
    pub fn pack_page(&self, id: u64) -> Option<&PackPage> {
        self.pack_pages.get(&id)
    }

    pub fn want_pack_page(&mut self, id: u64) {
        if id == 0 || self.pack_pages.contains_key(&id) {
            return;
        }
        self.pack_pages.insert(id, PackPage::Loading);
        self.spawn(move || {
            let r = (|| {
                let m = hopper::source::get_mod(id)?;
                let desc = hopper::source::description(id)?;
                let images = hopper::richtext::images(&desc);
                anyhow::Ok((m, hopper::richtext::to_segments(&desc), images))
            })();
            Msg::PackPage(id, r.map_err(|e| format!("{e:#}")))
        });
    }

    /// The pack's newest file as the versions list found it, when that is
    /// newer than the offer: the update check reads a cached copy of the
    /// project that can lag a fresh file, and every place that names the
    /// update (sidebar chip, toolbar, Versions) reads this one offer.
    pub fn note_pack_update(&mut self, root: &Path, offer: &hopper::cf::File) -> bool {
        let Some(p) = self.instance(root).and_then(|i| i.pack.clone()) else { return false };
        if newer_pack_file(&HashMap::from([(p.project_id, offer.clone())]), &p).is_none() {
            return false;
        }
        if self.pack_updates.get(&p.project_id).is_some_and(|o| !offer.newer_than(o)) {
            return false;
        }
        self.pack_updates.insert(p.project_id, offer.clone());
        true
    }

    /// A newer file of the instance's modpack, if there is one.
    pub fn pack_update(&self, inst: &Instance) -> Option<&hopper::cf::File> {
        newer_pack_file(&self.pack_updates, inst.pack.as_ref()?)
    }

    /// Moves an instance to another version of its modpack with the given
    /// override decisions (the safe merge when `None`), then (when enabled,
    /// and the version stayed) brings its paired server along while it is
    /// offline.
    /// `go.plan` is worked out again when anything in the instance changed
    /// since: the update writes what it finds, not what it found.
    pub fn update_pack(&mut self, root: &Path, go: PackGo) -> Option<u64> {
        let PackGo { plan, back, wipe, backup_worlds } = go;
        let file = plan.file.clone();
        let Some(full) = self.instance(root).cloned() else {
            return None;
        };
        let Some(pid) = full.pack.as_ref().map(|p| p.project_id) else {
            return None;
        };
        self.pack_updates.remove(&pid);
        self.pack_done.remove(root);
        let copy = self.is_sync_copy(root);
        let to = hopper::instance_ops::pack_version_label(&file.file_name);
        let doing = match () {
            _ if full.pack.as_ref().is_some_and(|p| p.file_id == file.id) => format!("Reinstalling {to}"),
            _ if back => format!("Rolling back to {to}"),
            _ => format!("Updating to {to}"),
        };
        let server = self
            .server_of(root)
            .cloned()
            .filter(|_| self.settings.auto_update_servers);
        // Another version of the pack: its mods alone would sit beside the
        // old quests, scripts and settings. The server's own update brings
        // all of it, once the player has reviewed it.
        let was = full.pack.as_ref().map_or(0, |p| p.file_id);
        let (server, held) = if hopper::server_flow::auto_sync(was, file.id) { (server, None) } else { (None, server) };
        let host = self.settings.server_host.clone();
        let anyway = self.settings.sync_anyway.clone();
        let hidden = self.settings.sync_blacklist.clone();
        let java = hopper::launch::installer_java(Path::new(&self.settings.launcher_dir));
        let panel = match &server {
            Some(s) => hopper::panel::for_server(&self.settings, s),
            None => hopper::panel::from_settings(&self.settings),
        };
        // The panel knows a server is up even while it's still loading and
        // doesn't answer pings yet.
        let server_up = server
            .as_ref()
            .and_then(|s| self.panel_stats(&s.root))
            .is_some_and(|p| p.running || p.starting);
        let tx = self.tx.clone();
        let dir = PathBuf::from(&self.settings.launcher_dir);
        let defaults = self.launch_defaults();
        let native = self.settings.launch_native;
        let (fetching, wake) = (self.fetching.clone(), self.wake.clone());
        let id = self.spawn_instance_job_id(&full.root.clone(), format!("{} → {}", full.name, file.display_name), move |job| {
            let mut full = full;
            fresh(&mut full);
            job.announce();
            job.presence(full.name.clone(), true);
            let name = full.name.clone();
            let failed = format!("{name} didn't update");
            // Named after the file the player picked, like the progress line:
            // a pack's own version field is sometimes stale (Just Create SMP
            // 0.4 calls itself 0.1.0).
            let shown = hopper::instance_ops::pack_version_label(&file.file_name);
            let shown = if shown.is_empty() { file.display_name.clone() } else { shown };
            let was = full.pack.as_ref().map_or(0, |p| p.file_id);
            let done = hopper::jobs::pack_title(&name, &shown, was == file.id, back);
            job.toast(done, failed);
            let loader_before = (full.loader.clone(), full.game_version.clone());
            if backup_worlds {
                for w in hopper::instance_ops::worlds(&full) {
                    job.detail(format!("Backing up {}", w.name));
                    let p = hopper::instance_ops::backup_world(&full, &w, job)?;
                    job.note(format!("{} backed up to {}", w.name, p.display()));
                }
            }
            let mut plan = plan;
            if plan.stale(&full) {
                job.detail("Checking your changes again");
                plan = hopper::packdiff::plan(&full, &file, job)?;
            }
            let overrides = if wipe { plan.wipe_decisions(&full) } else { plan.keep() };
            if copy {
                // Read now, while a kept file is still the player's copy.
                use hopper::synccore::{ConfigMode, PackMode};
                let mode = PackMode { here: if wipe { ConfigMode::Clean } else { ConfigMode::Keep }, friends: ConfigMode::Keep, keep_off: true };
                let picks = if wipe { Default::default() } else { plan.picks(&full.root, &overrides) };
                let _ = tx.send(Msg::PackNote(full.root.clone(), mode, picks));
                wake();
            }
            let clean_since = overrides
                .clean
                .then(|| std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs()));
            let started = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
            // What the instance records now, for Undo all in History to put back.
            let pack_before = hopper::backups::PackBefore::of_instance(&full);
            let updated = hopper::modpack::update_any(&mut full, pid, &file, Some(&overrides), job);
            // The files kept as the player's go to the paired server too
            // when it is updated to this version.
            if updated.is_ok() {
                hopper::server_pack_update::note_picks(&full.root, file.id, &overrides.carry);
            }
            if let Some(since) = clean_since {
                hopper::backups::mark_reason(&full.root, since, "Wipe my changes");
            }
            // Everything it set aside is one History entry.
            if let Ok(did) = &updated {
                let pack_name = full.pack.as_ref().map(|p| p.name.clone()).filter(|n| !n.is_empty()).unwrap_or_else(|| name.clone());
                let mark = hopper::backups::PackMark {
                    before: Some(pack_before),
                    file_id: full.pack.as_ref().map_or(file.id, |p| p.file_id),
                    came: did.came.clone(),
                    went: did.went.clone(),
                    stayed: if wipe { Vec::new() } else { plan.stayed.clone() },
                    back: Some(back),
                    ..hopper::backups::PackMark::new(pack_name, shown.clone())
                };
                hopper::backups::mark_pack(&full.root, started, &mark);
                let done = PackDone { job: job.id(), plan: plan.clone(), to: shown.clone(), file_id: mark.file_id, since: started, back, again: mark.again(), wiped: wipe };
                let _ = tx.send(Msg::PackDone(full.root.clone(), Arc::new(done)));
            }
            if let Err(e) = updated {
                // Offer the update again.
                let _ = tx.send(Msg::RecheckPacks);
                return Err(e);
            }
            // The list itself is in the panel.
            let kept = match plan.stayed.iter().filter(|s| s.why == hopper::packdiff::Why::Settings).map(|s| s.settings.len()).sum::<usize>() {
                _ if wipe => String::new(),
                0 => String::new(),
                1 => "1 setting the pack also changed stayed yours.".to_string(),
                n => format!("{n} settings the pack also changed stayed yours."),
            };
            let kept = match &held {
                Some(s) => {
                    let wait = format!("{} stays on the old version until you review its update in Server sync.", s.name);
                    job.note(wait.clone());
                    [kept, wait].into_iter().filter(|t| !t.is_empty()).collect::<Vec<_>>().join(" ")
                }
                None => kept,
            };
            job.toast_body(kept, Some(full.root.clone()));
            // A new loader is installed now, not on the next Play.
            if (full.loader.clone(), full.game_version.clone()) != loader_before
                && !full.loader.is_empty()
                && let Err(e) = prepare_loader(&full, &dir, &defaults, native, job)
            {
                job.note(format!("{} will install on Play: {e:#}", loader_label(&full.loader)));
            }
            let cf_open = !sync_cf_pack(&mut full, job);
            if (full.loader.clone(), full.game_version.clone()) != loader_before && !cf_open {
                sync_cf_loader(&mut full, job);
            }
            // Website-only files the pack wants: the download window gets
            // them, as for mod updates.
            let mut pages = hopper::modpack::pending_urls_at(&full.root);
            if server_up && let Some(s) = &server {
                job.note(format!("{} is running, so it wasn't updated. Stop it, then use Server sync.", s.name));
            } else if let Some(server) = server {
                // The server gets the instance's mods: the website-only ones
                // have to be in the instance first, or the server misses them.
                if !pages.is_empty() {
                    let _ = tx.send(Msg::Fetch(full.root.clone(), pages.clone(), Some(pid)));
                    wake();
                    let left = wait_for_fetched(&mut full, &fetching, job)?;
                    job.waited(pages.len(), left.len());
                    if !left.is_empty() {
                        job.note(format!(
                            "{} didn't get {} from the CurseForge website. Retry them from the instance's Mods tab, then use Server sync.",
                            server.name,
                            and_list(&left.iter().map(|p| p.name.clone()).collect::<Vec<_>>())
                        ));
                    }
                    // Handled here: the files that didn't come stay on the
                    // Mods tab with a Retry.
                    pages.clear();
                }
                match hopper::server_update::update_server(&server, &full, &host, &anyway, &hidden, &java, panel.as_deref(), job) {
                    Ok(r) => job.note(format!("{}: {}", server.name, r.summary())),
                    Err(e) => job.note(format!("{} not updated: {e:#}", server.name)),
                }
            }
            Ok(Msg::Updated(full.root.clone(), Vec::new(), pages, Some(pid)))
        });
        self.note_pack_job(root, id, doing);
        Some(id)
    }

    /// What the last pack update of `root` did, while the instance is still
    /// on the version it brought.
    pub fn pack_done(&self, root: &Path) -> Option<Arc<PackDone>> {
        let on = self.instance(root)?.pack.as_ref()?.file_id;
        self.pack_done.get(root).filter(|d| d.file_id == on).cloned()
    }

    /// Opens the update panel of `root` for `file` (`back`: an older
    /// version), from anywhere.
    pub fn ask_pack(&mut self, root: PathBuf, file: hopper::cf::File, back: bool) {
        self.pack_ask = Some((root, Some((file, back))));
    }

    /// The job of the last update of `root`, as soon as it ended (its
    /// instance may not be read again yet).
    pub fn pack_done_job(&self, root: &Path) -> Option<u64> {
        self.pack_done.get(root).map(|d| d.job)
    }

    /// Opens it on how the last update went.
    pub fn ask_pack_done(&mut self, root: PathBuf) {
        self.pack_ask = Some((root, None));
    }

    pub fn take_pack_ask(&mut self) -> Option<(PathBuf, Option<(hopper::cf::File, bool)>)> {
        self.pack_ask.take()
    }

    /// Notes a pack update running on the instance or server at `root`,
    /// in words: "Updating to 8.8", "Reinstalling 8.8".
    pub fn note_pack_job(&self, root: &Path, id: u64, doing: String) {
        self.pack_jobs.lock().unwrap_or_else(|e| e.into_inner()).insert(root.to_path_buf(), (id, doing));
    }

    /// Each running pack update's job and whole percent.
    fn pack_percents(&self) -> Vec<(u64, Option<u32>)> {
        let m = self.pack_jobs.lock().unwrap_or_else(|e| e.into_inner());
        let running = m.values().filter_map(|(id, _)| self.job_state(*id).filter(|j| !j.done).map(|j| (*id, j.progress)));
        let mut v: Vec<_> = running.map(|(id, p)| (id, p.map(|p| (p * 100.0) as u32))).collect();
        v.sort_unstable();
        v
    }

    /// The pack update running on `root`: what it does ("Updating to 8.8")
    /// and its job. `None` once it ended (its toast says how).
    pub fn pack_job(&self, root: &Path) -> Option<(String, hopper::jobs::JobState)> {
        let mut m = self.pack_jobs.lock().unwrap_or_else(|e| e.into_inner());
        let (id, to) = m.get(root)?.clone();
        match self.job_state(id).filter(|j| !j.done) {
            Some(j) => Some((to, j)),
            None => {
                m.remove(root);
                None
            }
        }
    }

    pub fn updates(&self, root: &Path) -> Option<&Updates> {
        self.updates.get(root)
    }

    /// No update check yet this run, or the last one is older than
    /// [`UPDATES_MAX_AGE`] (mods get new files during the day). A list
    /// saved by the last run doesn't count.
    pub fn updates_stale(&self, root: &Path) -> bool {
        self.updates_at.get(root).is_none_or(|t| t.elapsed() > UPDATES_MAX_AGE)
    }

    /// Saves an instance's update list for the next start.
    /// Takes installed projects off the instance's update offers (the
    /// list, and the pack's own mods' list).
    fn drop_offers(&mut self, root: &Path, done: &[u64]) {
        if let Some(u) = self.updates.get_mut(root) {
            u.drop_projects(done);
        }
        if let Some((p, _)) = self.pack_offers.get_mut(root) {
            p.retain(|u| !done.contains(&u.project_id));
        }
    }

    fn save_updates(&self, root: &Path) {
        let list = self.updates.get(root).and_then(|u| u.ready()).map(Vec::as_slice);
        if let Some(l) = list {
            hopper::update_list::save(root, Some(l));
        }
    }

    /// Looks for newer files of everything in the instance when the last
    /// look is stale (again anyway, with `force`).
    pub fn check_updates(&mut self, root: &Path, force: bool) {
        // A Hopper Server looks with its own key.
        if let Some(r) = server_mods::remote(root) {
            if force || self.updates_stale(root) {
                self.check_remote_updates(root, r, force);
            }
            return;
        }
        // A test build's made-up updates, keyed by the instance folder's name.
        if let Some(list) = test_seed().and_then(|mut s| s.mods.remove(&*root.file_name().unwrap_or_default().to_string_lossy())) {
            self.updates_at.insert(root.to_path_buf(), Instant::now());
            self.updates.entry(root.to_path_buf()).or_default().begin();
            let root = root.to_path_buf();
            self.spawn(move || Msg::Updates { result: Ok(list), root, prev: Vec::new() });
            return;
        }
        if hopper::cf::api_key().is_none() || (!force && !self.updates_stale(root)) {
            return;
        }
        let Some(inst) = self.instance(root).cloned() else {
            return;
        };
        self.updates_at.insert(root.to_path_buf(), Instant::now());
        // The last list stays up while the new one loads, so the update
        // buttons and version chips don't blink out.
        let state = self.updates.entry(root.to_path_buf()).or_default();
        let prev = state.ready().cloned().unwrap_or_default();
        state.begin();
        let root = root.to_path_buf();
        // One batched file lookup beside the update check; a failure shows
        // no warnings rather than an error.
        let (inst2, root2) = (inst.clone(), root.clone());
        self.spawn(move || match install::archived_projects(&inst2) {
            Ok(set) => Msg::Archived(root2, set),
            Err(e) => {
                log::warn!("archived files of {}: {e:#}", inst2.name);
                Msg::Archived(root2, Default::default())
            }
        });
        // A pack's own jar that CurseForge matched to a stranger's re-upload
        // of another mod gets its real name and page (once per pack file).
        if inst.pack.is_some() {
            let root3 = root.clone();
            self.spawn(move || match hopper::modpack::recheck_override_matches(&root3) {
                Ok(true) => Msg::InstanceChanged(root3),
                Ok(false) => Msg::Nothing,
                Err(e) => {
                    log::warn!("pack jar names in {}: {e:#}", root3.display());
                    Msg::Nothing
                }
            });
        }
        // A jar the pack ships itself that an older Hopper left with no name
        // gets looked up by fingerprint (once per pack file each run).
        let bare = hopper::modpack::unnamed_override_jars_once(&inst);
        if !bare.is_empty() {
            let mut inst4 = inst.clone();
            self.spawn_instance_job(&root, "Looking up the mods the pack ships itself".to_string(), move |job| {
                fresh(&mut inst4);
                install::identify_jars(&mut inst4, &bare, job)?;
                Ok(Msg::InstanceChanged(inst4.root.clone()))
            });
        }
        // A look the player asked for (or that follows a change they made)
        // asks GitHub again; the automatic ones may use a recent answer.
        let check = if force { hopper::sources::Check::Manual } else { hopper::sources::Check::Auto };
        self.spawn(move || Msg::Updates {
            // The player reads a plain sentence; the raw error is in the log.
            result: install::check_updates(&inst, check).map_err(|e| {
                let raw = format!("{e:#}");
                log::warn!("update check: {raw}");
                hopper::plain_error::plain(raw)
            }),
            root,
            prev,
        });
    }

    /// A newer file seen in the project's file list that the update list
    /// missed: CurseForge often answers the check from a stale cached copy
    /// of the project that lacks a fresh file. Joins the list so the mod
    /// shows as an update, and later checks keep it until it's installed.
    pub fn note_update(&mut self, root: &Path, files: &[hopper::cf::File], project_id: u64) -> bool {
        let Some(inst) = self.instance(root).cloned() else { return false };
        let Some(list) = self.updates.get_mut(root).and_then(|u| u.list.as_mut()) else {
            return false;
        };
        let listed = list.iter().find(|u| u.project_id == project_id).map(|u| &u.file);
        let Some(new) = hopper::update_list::missed_offer(&inst, project_id, files, listed) else {
            return false;
        };
        list.retain(|u| u.project_id != project_id);
        list.push(new);
        true
    }

    pub fn run_updates(&self, root: &Path, updates: Vec<Update>) {
        self.run_updates_with(root, updates, false);
    }

    /// [`Self::run_updates`]; with `only_here` ("Update for me only" in a
    /// pack kept the same as friends) these mods are marked "Only on this
    /// PC" before their new file lands, so friends keep the version they
    /// have. Only where the pack is kept the same ([`Store::synced_with`]);
    /// anywhere else the plain update runs.
    pub fn run_updates_with(&self, root: &Path, updates: Vec<Update>, only_here: bool) {
        let only_here = only_here && self.synced_with(root).is_some();
        // A locked mod stays on its version, whichever button asked.
        let Some(inst) = self.instance(root) else { return };
        let updates: Vec<Update> = updates
            .into_iter()
            .filter(|u| !inst.addons.iter().any(|a| a.project_id == u.project_id && a.locked))
            .collect();
        if updates.is_empty() {
            return;
        }
        // Name what is actually changing: a pack update is not a mod update.
        let what = hopper::update_list::kinds_label(&inst.addons, &updates).unwrap_or_else(|| "content".to_string());
        if server_mods::remote(root).is_some() {
            self.run_remote_updates(root, updates);
            return;
        }
        let mut q = self.update_queue.lock().unwrap_or_else(|e| e.into_inner());
        // An update job is already on this instance: it takes these next.
        if let Some(e) = q.get_mut(root) {
            for u in updates {
                if !e.has(u.project_id) {
                    if only_here {
                        e.for_me.insert(u.project_id);
                    }
                    e.waiting.push(u);
                }
            }
            return;
        }
        let Some(mut inst) = self.instance(root).cloned() else {
            return;
        };
        let for_me = if only_here { updates.iter().map(|u| u.project_id).collect() } else { HashSet::new() };
        q.insert(root.to_path_buf(), UpdateQueue { active: Vec::new(), waiting: updates, progress: HashMap::new(), for_me });
        drop(q);
        let queue = self.update_queue.clone();
        let recent = self.recent_updates.clone();
        let wake = self.wake.clone();
        let tx = self.tx.clone();
        let title = if only_here {
            format!("Updating {what} in {}, only on this PC", inst.name)
        } else {
            format!("Updating {what} in {}", inst.name)
        };
        // The other offers, for a mod that has to move with one of these.
        let spare: Vec<Update> = self
            .updates(root)
            .and_then(|u| u.ready())
            .map(|list| list.iter().filter(|u| !inst.addons.iter().any(|a| a.project_id == u.project_id && a.locked)).cloned().collect())
            .unwrap_or_default();
        self.spawn_instance_job(&inst.root.clone(), title, move |job| {
            fresh(&mut inst);
            let jars_before = server_offer::jars_at(&inst.root);
            // No snapshot first: backups are the player's to make. The
            // old jars still go to .hopper-backups, so Undo works.
            let mut clear = ClearQueue(queue.clone(), Some(inst.root.clone()));
            // One History row for the whole run, however many it updates.
            let _one = hopper::actor::batch(&inst.root, hopper::actor::Who::you());
            // Only mods whose new file is in place leave the update list. A
            // website-only file is still on its way (the download window gets
            // it) and a failed one never came, so those rows stay.
            let done: Arc<Mutex<Vec<u64>>> = Default::default();
            let mut pages: Vec<String> = Vec::new();
            let mods = inst.mods_dir();
            // Version needs before and after: warn about what the
            // update broke, not what the pack already had. Reading every
            // jar is slow on a big pack, so neither scan holds the
            // instance: "before" runs beside the downloads, "after" once
            // the job has let go.
            fn key(m: &hopper::deps::Missing) -> String {
                format!("{}|{}|{}", m.file_name, m.needs, m.versions)
            }
            let before = {
                let mods = mods.clone();
                std::thread::spawn(move || hopper::deps::missing(&mods).iter().map(key).collect::<std::collections::HashSet<String>>())
            };
            // Batch after batch until nothing more was queued meanwhile.
            loop {
                let (batch, for_me) = {
                    let mut q = queue.lock().unwrap_or_else(|e| e.into_inner());
                    let e = q.entry(inst.root.clone()).or_default();
                    if e.waiting.is_empty() {
                        q.remove(&inst.root);
                        clear.1 = None;
                        break;
                    }
                    e.active = e.waiting.iter().map(|u| u.project_id).collect();
                    (std::mem::take(&mut e.waiting), std::mem::take(&mut e.for_me))
                };
                job.detail(format!("Downloading {} file{}", batch.len(), if batch.len() == 1 { "" } else { "s" }));
                // Each mod's progress for its Update button, and the
                // finished ones for the table to show as Updated.
                let by_id: HashMap<u64, Update> = spare.iter().chain(&batch).map(|u| (u.project_id, u.clone())).collect();
                let (q2, r2, root2, wake2, done2) = (queue.clone(), recent.clone(), inst.root.clone(), wake.clone(), done.clone());
                let (tx2, first) = (tx.clone(), done.lock().unwrap_or_else(|e| e.into_inner()).len());
                let on = move |pid: u64, p: Option<f32>| match p {
                    Some(f) => {
                        if let Some(e) = q2.lock().unwrap_or_else(|e| e.into_inner()).get_mut(&root2) {
                            e.progress.insert(pid, f);
                        }
                    }
                    None => {
                        done2.lock().unwrap_or_else(|e| e.into_inner()).push(pid);
                        // This one is done now, whatever the rest of the
                        // queue still does: its button stops saying Updating
                        // and its offer leaves the list right away.
                        if let Some(e) = q2.lock().unwrap_or_else(|e| e.into_inner()).get_mut(&root2) {
                            e.finish(pid);
                        }
                        let _ = tx2.send(Msg::UpdateDone(root2.clone(), pid));
                        if let Some(u) = by_id.get(&pid) {
                            let mut r = r2.lock().unwrap_or_else(|e| e.into_inner());
                            let list = r.entry(root2.clone()).or_default();
                            list.retain(|x| x.project_id != pid);
                            list.push(u.clone());
                        }
                        wake2();
                    }
                };
                let offer = |pid: u64| spare.iter().find(|u| u.project_id == pid).cloned();
                pages.extend(install::apply_updates_marking(&mut inst, &batch, &for_me, &offer, job, &on).map_err(install::explain_locked)?.0);
                // The batch is saved: show its files now (new version,
                // website-only pages), not when the last queued one ends.
                let ids: Vec<u64> = done.lock().unwrap_or_else(|e| e.into_inner())[first..].to_vec();
                let _ = tx.send(Msg::Updated(inst.root.clone(), ids, std::mem::take(&mut pages), None));
            }
            let done = std::mem::take(&mut *done.lock().unwrap_or_else(|e| e.into_inner()));
            // One file: its name, so a pack with a second copy elsewhere
            // (Paxi's, updated by its own task) says which one this was.
            let one = (done.len() == 1)
                .then(|| inst.addons.iter().find(|a| a.project_id == done[0]).map(|a| a.file_name.clone()))
                .flatten();
            job.detail(match one {
                Some(f) => format!("Updated to {}", f.trim_end_matches(".disabled")),
                None if done.is_empty() => "Nothing was updated".to_string(),
                None => format!("Updated {} file{}", done.len(), if done.len() == 1 { "" } else { "s" }),
            });
            // Notes on a finished job still show in the task list.
            let job = job.clone();
            std::thread::spawn(move || {
                let before = before.join().unwrap_or_default();
                for m in hopper::deps::missing(&mods) {
                    if before.contains(&key(&m)) {
                        continue;
                    }
                    let warn = match &m.wrong_version {
                        Some((jar, have)) => format!(
                            "{} needs {} {} but {jar} is {have}. Update {} too, or the game may stop at loading.",
                            m.mod_name, m.needs, m.versions, m.needs
                        ),
                        None => format!("{} now needs {} {}, which isn't installed.", m.mod_name, m.needs, m.versions),
                    };
                    job.note(warn);
                }
            });
            Ok(Msg::Added(Box::new(Msg::Updated(inst.root.clone(), done, pages, None)), jars_before))
        });
    }

    /// Gets website-only files for the instance at `root` through Hopper's
    /// download window, one page after another; pages asked for while it's
    /// open go next. `by` is the project whose install asked for them, when
    /// they're not its own files. Each file's step is kept for the buttons
    /// waiting on it. Without WebView2 the pages open in the browser.
    pub fn fetch_pages(&self, root: &Path, urls: Vec<String>, by: Option<u64>) {
        use crate::fetch_progress::FetchFile;
        use hopper::webfetch::Step;
        let urls: Vec<String> = urls.into_iter().filter(|u| !u.is_empty()).collect();
        if urls.is_empty() {
            return;
        }
        {
            let pending = self.pending(root);
            let mut f = self.fetching.lock().unwrap_or_else(|e| e.into_inner());
            for u in &urls {
                let p = pending.iter().find(|p| &p.url == u);
                // A retry takes over the file's old entry.
                let by = by.or_else(|| f.iter().find(|x| &x.url == u).and_then(|x| x.by));
                f.retain(|x| &x.url != u);
                f.push(FetchFile {
                    url: u.clone(),
                    root: root.to_path_buf(),
                    by,
                    project_id: p.map_or(0, |p| p.project_id),
                    file_id: p.map_or(0, |p| p.file_id),
                    name: p.map_or_else(|| "the file".to_string(), |p| p.name.clone()),
                    size: p.map_or(0, |p| p.size),
                    step: Step::Queued,
                    done_at: None,
                });
            }
        }
        let mut q = self.fetch_queue.lock().unwrap_or_else(|e| e.into_inner());
        for u in urls {
            if !q.1.contains(&u) {
                q.1.push(u);
            }
        }
        if q.0 || q.1.is_empty() {
            return;
        }
        q.0 = true;
        drop(q);
        let (queue, fetching, tx, wake) = (self.fetch_queue.clone(), self.fetching.clone(), self.tx.clone(), self.wake.clone());
        let (jobs, parallel) = (self.jobs.clone(), self.settings.web_downloads());
        std::thread::spawn(move || loop {
            let urls = {
                let mut q = queue.lock().unwrap_or_else(|e| e.into_inner());
                if q.1.is_empty() {
                    q.0 = false;
                    return;
                }
                std::mem::take(&mut q.1)
            };
            // The download window is WebView2 (Windows); elsewhere the browser
            // downloads them and the download watcher picks them up.
            let (true, Some(dir)) = (cfg!(windows), hopper::modpack::fetch_dir()) else {
                fetching.lock().unwrap_or_else(|e| e.into_inner()).retain(|f| !urls.contains(&f.url));
                // The browser has them now; the jobs that asked are done.
                for u in &urls {
                    jobs.settle(u, true);
                }
                let _ = tx.send(Msg::OpenUrls(urls));
                wake();
                continue;
            };
            // Each step the window reports goes to the file it's about.
            let mut run = hopper::webfetch::Run::new(urls.len());
            let copy = |run: &hopper::webfetch::Run| {
                let mut f = fetching.lock().unwrap_or_else(|e| e.into_inner());
                for (u, step) in urls.iter().zip(&run.steps) {
                    if let Some(x) = f.iter_mut().find(|x| &x.url == u) {
                        if *step == Step::Done && x.done_at.is_none() {
                            x.done_at = Some(std::time::Instant::now());
                        }
                        x.step = *step;
                    }
                }
                drop(f);
                // A job that waits for a file (the install that asked for
                // it) hears when it came or won't.
                for (u, step) in urls.iter().zip(&run.steps) {
                    match step {
                        Step::Done => jobs.settle(u, true),
                        Step::Failed | Step::Closed => jobs.settle(u, false),
                        _ => {}
                    }
                }
            };
            let code = crate::fetch_progress::run_window(&dir, &urls, parallel, |e| {
                run.apply(e);
                copy(&run);
                wake();
            });
            if matches!(code, Some(0 | 1)) {
                // Pages it left unfinished didn't come.
                run.end(Step::Failed);
                copy(&run);
                // A saved file the watcher never takes turns unusable after a
                // while; look again then, even if nothing else redraws.
                if run.steps.contains(&Step::Done) {
                    let wake = wake.clone();
                    std::thread::spawn(move || {
                        std::thread::sleep(crate::fetch_progress::PLACE_WITHIN + Duration::from_secs(1));
                        wake();
                    });
                }
            } else {
                log::warn!("download window: {code:?}");
                fetching.lock().unwrap_or_else(|e| e.into_inner()).retain(|f| !urls.contains(&f.url));
                for u in &urls {
                    jobs.settle(u, false);
                }
                let _ = tx.send(Msg::OpenUrls(urls));
            }
            wake();
        });
    }

    /// The download window's progress for `project`: its own website-only
    /// file, or the ones its install asked for. Only in the instance at
    /// `root` when given (a pack's files are in the instance it made).
    pub fn fetch_view(&self, root: Option<&Path>, project: u64) -> Option<crate::fetch_progress::FetchView> {
        let f = self.fetching.lock().unwrap_or_else(|e| e.into_inner());
        crate::fetch_progress::FetchView::of(f.iter().filter(|x| {
            root.is_none_or(|r| x.root == r) && project != 0 && (x.project_id == project || x.by == Some(project))
        }))
    }

    /// The download window's progress for every file of the instance at
    /// `root`, and each file.
    pub fn fetch_files(&self, root: &Path) -> (Option<crate::fetch_progress::FetchView>, Vec<crate::fetch_progress::FetchFile>) {
        let f = self.fetching.lock().unwrap_or_else(|e| e.into_inner());
        let mine: Vec<_> = f.iter().filter(|x| x.root == root).cloned().collect();
        (crate::fetch_progress::FetchView::of(&mine), mine)
    }

    /// Files whose page waits for the player to tick CurseForge's "not a
    /// bot" box: (instance root, url, file name). The window sits behind
    /// Hopper, so the app says so once per file.
    /// Where the download window is on each page it has, by page (a task's
    /// list of website-only mods says which are in the window).
    pub fn fetch_steps(&self) -> HashMap<String, hopper::webfetch::Step> {
        self.fetching.lock().unwrap_or_else(|e| e.into_inner()).iter().map(|f| (f.url.clone(), f.shown_step())).collect()
    }

    pub fn fetches_waiting_on_player(&self) -> Vec<(PathBuf, String, String)> {
        let f = self.fetching.lock().unwrap_or_else(|e| e.into_inner());
        f.iter()
            .filter(|x| x.step == hopper::webfetch::Step::Check)
            .map(|x| (x.root.clone(), x.url.clone(), x.name.clone()))
            .collect()
    }

    /// The player gets these files from their pages in the browser: the
    /// pages open and the buttons go back to waiting for Downloads.
    pub fn fetch_by_hand(&mut self, root: &Path, urls: &[String], cx: &mut Context<Self>) {
        for u in urls {
            cx.open_url(u);
        }
        self.fetching
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|f| !(f.root == root && urls.contains(&f.url)));
        cx.notify();
    }

    /// Lets go of finished or failed files the instance no longer waits
    /// for (they're in place, or the player dismissed them).
    fn prune_fetches(&mut self, root: &Path) {
        let still: Vec<String> = self.pending(root).iter().map(|p| p.url.clone()).collect();
        self.fetching
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|f| f.root != root || f.step.is_open() || still.contains(&f.url));
    }

    /// Whether an update job on this instance takes more updates.
    pub fn queues_updates(&self, root: &Path) -> bool {
        self.update_queue.lock().unwrap_or_else(|e| e.into_inner()).contains_key(root)
    }

    /// `Some(true)` while this project's update downloads, `Some(false)`
    /// while it waits its turn.
    pub fn update_state(&self, root: &Path, project_id: u64) -> Option<bool> {
        let q = self.update_queue.lock().unwrap_or_else(|e| e.into_inner());
        q.get(root)?.state(project_id)
    }

    /// What the Update buttons of `root` show, short of how far each
    /// download got: which run, wait, are downloaded or just finished, and
    /// the download window's steps. A page draws again when this changes;
    /// the layer over it follows the downloads in between
    /// (`logos::progress_fill`).
    pub fn update_shape(&self, root: &Path) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        if let Some(q) = self.update_queue.lock().unwrap_or_else(|e| e.into_inner()).get(root) {
            for p in &q.active {
                // Not known yet, under way, or downloaded ("Installing").
                (p, q.progress.get(p).map(|f| *f >= 1.0)).hash(&mut h);
            }
            for u in &q.waiting {
                u.project_id.hash(&mut h);
            }
        }
        for u in self.recent_updates.lock().unwrap_or_else(|e| e.into_inner()).get(root).into_iter().flatten() {
            u.project_id.hash(&mut h);
        }
        for f in self.fetching.lock().unwrap_or_else(|e| e.into_inner()).iter().filter(|f| f.root == root) {
            let step = f.shown_step();
            (f.project_id, f.by, std::mem::discriminant(&step), step.progress(f.size).is_some()).hash(&mut h);
        }
        h.finish()
    }

    /// How far this project's update download is (0..=1), while it runs.
    pub fn update_progress(&self, root: &Path, project_id: u64) -> Option<f32> {
        let q = self.update_queue.lock().unwrap_or_else(|e| e.into_inner());
        q.get(root)?.progress.get(&project_id).copied()
    }

    /// Tracks an in-place pack update (Paxi / loose folder) in `update_queue`
    /// so its row Update button shows live progress just like Mods. Returns a
    /// handle that clears the entry when dropped.
    pub fn track_pack_update(&self, root: PathBuf, project_id: u64) -> impl Drop + Send + 'static {
        struct Guard {
            queue: Arc<Mutex<HashMap<PathBuf, UpdateQueue>>>,
            root: PathBuf,
            pid: u64,
        }
        impl Drop for Guard {
            fn drop(&mut self) {
                let mut q = self.queue.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(e) = q.get_mut(&self.root) {
                    e.active.retain(|p| *p != self.pid);
                    e.progress.remove(&self.pid);
                    if e.active.is_empty() && e.waiting.is_empty() {
                        q.remove(&self.root);
                    }
                }
            }
        }
        if project_id != 0 {
            let mut q = self.update_queue.lock().unwrap_or_else(|e| e.into_inner());
            let e = q.entry(root.clone()).or_default();
            if !e.active.contains(&project_id) {
                e.active.push(project_id);
            }
            e.progress.insert(project_id, 0.0);
        }
        Guard { queue: self.update_queue.clone(), root, pid: project_id }
    }

    /// Mods an update job finished on this instance, not yet let go.
    pub fn recent_updates(&self, root: &Path) -> Vec<Update> {
        let r = self.recent_updates.lock().unwrap_or_else(|e| e.into_inner());
        r.get(root).cloned().unwrap_or_default()
    }

    /// Lets go of finished updates the table no longer shows as Updated.
    pub fn forget_updates(&self, root: &Path, ids: &std::collections::HashSet<u64>) {
        let mut r = self.recent_updates.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(list) = r.get_mut(root) {
            list.retain(|u| !ids.contains(&u.project_id));
            if list.is_empty() {
                r.remove(root);
            }
        }
    }

    /// Switches files on or off (renames to and from `.disabled`). A jar the
    /// running game holds open switches once the game lets go; the Mods tab
    /// shows it switched and says when.
    pub fn set_enabled(&mut self, root: &Path, files: &[String], on: bool) -> Result<(), String> {
        if server_mods::remote(root).is_some() {
            self.remote_set_enabled(root, files, on);
            return Ok(());
        }
        let inst = self.inst_mut(root).ok_or("That instance is gone.")?;
        // Switching many at once (drag across, Select all) is one History row.
        let _one = (files.len() > 1).then(|| hopper::actor::batch(root, hopper::actor::Who::you()));
        // One save for the lot, not one per file.
        let r = install::set_enabled_many_later(inst, files, on).map_err(|e| format!("{e:#}"));
        self.read_waiting(root);
        if self.is_server_list(root) {
            self.server_files_changed(root);
        }
        r
    }

    /// Reads which switches wait for the game to let go of a jar.
    pub(crate) fn read_waiting(&mut self, root: &Path) {
        let w = hopper::locked::switches(root);
        if w.is_empty() {
            self.waiting.remove(root);
        } else {
            self.waiting.insert(root.to_path_buf(), w);
        }
    }

    /// Mods switched while the game holds their jar, and what they turn into.
    pub fn waiting_switches(&self, root: &Path) -> Option<&HashMap<String, bool>> {
        self.waiting.get(root)
    }

    /// [`Store::remove_files`] as a task on the instance's lane (behind any
    /// other change to it, in order): the files move to History on its
    /// thread, so removing hundreds of mods doesn't hold the window. Pick
    /// the result up with [`work_done`], then call [`Store::removed`].
    /// `None` when the instance is gone.
    pub fn queue_remove(&self, root: &Path, files: Vec<String>) -> Option<Arc<Mutex<Option<RemoveDone>>>> {
        let inst = self.instance_shared(root)?;
        let title = match files.as_slice() {
            [one] => format!("Removing {one}"),
            many => format!("Removing {}", hopper::words::count(many.len(), "file")),
        };
        Some(self.queue_work(root, title, move |_| {
            let mut inst = (*inst).clone();
            fresh(&mut inst);
            let ids: HashMap<String, u64> = inst
                .addons
                .iter()
                .filter(|a| files.contains(&a.file_name))
                .map(|a| (a.file_name.clone(), a.project_id))
                .collect();
            let loose = files.iter().any(|f| !ids.contains_key(f));
            let _one = (files.len() > 1).then(|| hopper::actor::batch(&inst.root, hopper::actor::Who::you()));
            let mut kept = Vec::new();
            let (gone, r) = install::move_many_out(&inst, &files, &mut kept);
            // Their entries go from the file as it is now: a switch flipped
            // while the files moved was saved there, and stays. Read as
            // saved: `load` would drop the moved jars' entries itself, quietly,
            // and friend groups would never hear of the removal.
            if let Some(now) = instances::read_saved(&inst.root) {
                inst = now;
            }
            let saved = if install::drop_entries(&mut inst, &gone) { inst.save() } else { Ok(()) };
            RemoveDone {
                ids: gone.iter().filter_map(|f| ids.get(f).copied()).collect(),
                loose,
                kept,
                error: r.and(saved).err().map(|e| format!("{:#}", install::explain_locked(e))),
            }
        }))
    }

    /// After a [`Store::queue_remove`] task: the instance read again (its
    /// thread read it already) and the gone mods' offers dropped.
    pub fn removed(&mut self, root: &Path, done: &RemoveDone, cx: &mut Context<Self>) {
        self.reload_instance(root, cx);
        self.drop_updates(root, &done.ids);
        if done.loose && !self.is_server_list(root) {
            self.pack_files_changed(root);
        }
    }

    /// Removes files for good; History keeps where to download each again
    /// (or a copy of one nothing else has), for Undo. Adds to `kept` each
    /// file that went to History, with where it is there.
    pub fn remove_files(&mut self, root: &Path, files: &[String], kept: &mut Vec<(PathBuf, PathBuf)>) -> Result<(), String> {
        let inst = self.inst_mut(root).ok_or("That instance is gone.")?;
        // The projects these files are, to drop from the update list.
        let ids: Vec<u64> = inst
            .addons
            .iter()
            .filter(|a| files.contains(&a.file_name))
            .map(|a| a.project_id)
            .collect();
        let _one = (files.len() > 1).then(|| hopper::actor::batch(root, hopper::actor::Who::you()));
        let loose = files.iter().any(|f| !inst.addons.iter().any(|a| &a.file_name == f));
        // One save for the lot, not one per file.
        install::remove_many(inst, files, kept).map_err(|e| format!("{:#}", install::explain_locked(e)))?;
        self.drop_updates(root, &ids);
        if self.is_server_list(root) {
            self.server_files_changed(root);
        } else if loose {
            self.pack_files_changed(root);
        }
        Ok(())
    }

    /// Remembers which mods are disabled now as a named profile.
    pub fn save_profile(&mut self, root: &Path, name: &str) -> Result<(), String> {
        if server_mods::remote(root).is_some() {
            self.remote_profile(root, "/mods/profiles/save", name);
            return Ok(());
        }
        let inst = self.inst_mut(root).ok_or("That instance is gone.")?;
        install::save_profile(inst, name).map_err(|e| format!("{e:#}"))
    }

    /// Forgets a saved profile (no mod changes).
    pub fn delete_profile(&mut self, root: &Path, name: &str) -> Result<(), String> {
        if server_mods::remote(root).is_some() {
            self.remote_profile(root, "/mods/profiles/delete", name);
            return Ok(());
        }
        let inst = self.inst_mut(root).ok_or("That instance is gone.")?;
        install::delete_profile(inst, name).map(|_| ()).map_err(|e| format!("{e:#}"))
    }

    /// The author archived the file of `project` installed here (set by the
    /// last update check; false until it has run).
    pub fn archived(&self, root: &Path) -> Option<&std::collections::HashSet<u64>> {
        self.archived.get(root)
    }

    /// Newer files of mods the server's pack ships, still waiting: each
    /// one's old jar is still the one installed, and not locked (updates
    /// ignored). Empty off a Hopper Server.
    pub fn pack_offers(&self, root: &Path) -> Vec<&Update> {
        let Some((list, _)) = self.pack_offers.get(root) else { return Vec::new() };
        let Some(inst) = self.instance(root) else { return Vec::new() };
        let base = |f: &str| f.trim_end_matches(".disabled").to_lowercase();
        list.iter()
            .filter(|u| inst.addons.iter().any(|a| a.project_id == u.project_id && !a.locked && base(&a.file_name) == base(&u.from)))
            .collect()
    }

    /// The server's pack has a newer version than the server runs: its
    /// version ("8.6"), as the panel's pack check found it.
    pub fn pack_newer(&self, root: &Path) -> Option<&str> {
        self.pack_offers.get(root)?.1.as_deref()
    }

    /// Looks up newer betas beside the update check's answer. A failure
    /// shows none rather than an error.
    fn refresh_betas(&mut self, root: &Path) {
        if server_mods::remote(root).is_some() {
            return;
        }
        let (Some(inst), Some(offers)) = (self.instance(root).cloned(), self.updates.get(root).and_then(|u| u.ready()).cloned()) else {
            return;
        };
        let root = root.to_path_buf();
        self.spawn(move || match install::check_betas(&inst, &offers) {
            Ok(list) => Msg::Betas(root, list),
            Err(e) => {
                log::warn!("beta check for {}: {e:#}", inst.name);
                Msg::Nothing
            }
        });
    }

    pub fn has_betas(&self, root: &Path) -> bool {
        self.betas.get(root).is_some_and(|b| !b.is_empty())
    }

    /// A newer beta of the mod in `file`, while that is still its file.
    pub fn beta(&self, root: &Path, project: u64, file: &str) -> Option<&Update> {
        self.betas.get(root)?.iter().find(|u| u.project_id == project && u.from.eq_ignore_ascii_case(file.trim_end_matches(".disabled")))
    }

    /// The mods `project`'s offered update would stop loading: (mod, the
    /// version range it needs). Empty when none, or not checked yet.
    pub fn update_breaks(&self, root: &Path, project: u64) -> &[(String, String)] {
        self.breaks.get(root).and_then(|m| m.get(&project)).map_or(&[], Vec::as_slice)
    }

    /// Locks one update's file out (`Some(file name)`) or lifts it (`None`):
    /// the update stays listed but is only installed on purpose.
    pub fn set_version_lock(&mut self, root: &Path, file: &str, version: Option<String>) -> Result<(), String> {
        if server_mods::remote(root).is_some() {
            self.remote_version_lock(root, file, version);
            return Ok(());
        }
        let inst = self.inst_mut(root).ok_or("That instance is gone.")?;
        let a = inst.addons.iter_mut().find(|a| a.file_name == file).ok_or("That mod is gone.")?;
        a.locked_version = version.unwrap_or_default();
        inst.save().map_err(|e| format!("{e:#}"))
    }

    /// Keeps files out of (or back in) update offers.
    pub fn set_locked_many(
        &mut self,
        root: &Path,
        files: &[String],
        locked: bool,
    ) -> Result<(), String> {
        if server_mods::remote(root).is_some() {
            self.remote_set_locked(root, files, locked);
            return Ok(());
        }
        let inst = self.inst_mut(root).ok_or("That instance is gone.")?;
        let mut ids = Vec::new();
        for a in inst.addons.iter_mut().filter(|a| files.contains(&a.file_name)) {
            a.locked = locked;
            ids.push(a.project_id);
        }
        inst.save().map_err(|e| format!("{e:#}"))?;
        // Locking only takes them off the list; unlocking may add offers back.
        if locked {
            self.drop_updates(root, &ids);
        } else {
            self.check_updates(root, true);
        }
        Ok(())
    }

    /// Takes projects off an instance's list of available updates, keeping
    /// the rest (instead of checking every mod again).
    fn drop_updates(&mut self, root: &Path, ids: &[u64]) {
        if self.updates.get_mut(root).is_some_and(|u| u.drop_projects(ids)) {
            self.save_updates(root);
        }
    }

    /// Matches jars that aren't tracked to CurseForge projects.
    pub fn identify(&self, root: &Path) {
        if server_mods::remote(root).is_some() {
            let name = self.instance(root).map(|i| i.name.clone()).unwrap_or_default();
            self.remote_job(root, format!("Identifying jars in {name}"), "/mods/identify", serde_json::json!({}), |root, _| Msg::Reidentified(root));
            return;
        }
        if let Some(mut inst) = self.instance(root).cloned() {
            self.spawn_instance_job(&inst.root.clone(), format!("Identifying jars in {}", inst.name), move |job| {
                fresh(&mut inst);
                let n = install::identify_loose(&mut inst, job)?;
                // A CurseForge pack's mods named on Modrinth earlier move to
                // CurseForge where it has them (updates follow the pack's site).
                if let Err(e) = install::prefer_curseforge(&mut inst, job) {
                    job.note(format!("Checking Modrinth mods on CurseForge: {e:#}"));
                }
                job.detail(format!("Identified {n} jars"));
                Ok(Msg::InstanceChanged(inst.root.clone()))
            });
        }
    }

    /// Identifies just `jars` (put back from Backups), so the mod's record
    /// follows its jar; then checks updates again.
    pub fn identify_jars(&self, root: &Path, jars: Vec<String>) {
        if jars.is_empty() {
            return;
        }
        if let Some(mut inst) = self.instance(root).cloned() {
            self.spawn_instance_job(&inst.root.clone(), format!("Identifying {}", jars.join(", ")), move |job| {
                fresh(&mut inst);
                let n = install::identify_jars(&mut inst, &jars, job)?;
                job.detail(format!("Identified {n} jars"));
                Ok(Msg::Reidentified(inst.root.clone()))
            });
        }
    }

    /// Replaces a file with the same project from the other site.
    pub fn switch_source(&self, root: &Path, file: String) {
        if server_mods::remote(root).is_some() {
            let body = serde_json::json!({ "file": file.trim_end_matches(".disabled") });
            self.remote_job(root, format!("Switching source of {file}"), "/mods/switch", body, |root, _| Msg::InstanceChanged(root));
            return;
        }
        if let Some(mut inst) = self.instance(root).cloned() {
            self.spawn_instance_job(&inst.root.clone(), format!("Switching source of {file}"), move |job| {
                fresh(&mut inst);
                let done = install::switch_source(&mut inst, &file, job)?;
                job.detail(done);
                Ok(Msg::InstanceChanged(inst.root.clone()))
            });
        }
    }

    pub fn javas(&self) -> Option<&[hopper::java::JavaInstall]> {
        self.javas.as_deref()
    }

    /// Looks for Java installs once.
    pub fn want_javas(&mut self) {
        if std::mem::replace(&mut self.javas_asked, true) {
            return;
        }
        let dir = PathBuf::from(&self.settings.launcher_dir);
        self.spawn(move || Msg::Javas(hopper::java::detect(&dir)));
    }

    pub fn peer_hub(&self) -> Option<std::sync::Arc<hopper::peer::Hub>> {
        self.peer_hub.clone()
    }

    pub fn peer_error(&self) -> Option<String> {
        self.peer_error.clone()
    }

    pub fn set_peer_sync(&mut self, on: bool, cx: &mut Context<Self>) {
        self.update_settings(|st| st.peer_sync = on, cx);
        if on {
            self.start_peers();
            self.start_mailbox(cx);
        } else {
            if let Some(h) = self.peer_hub.take() {
                h.stop();
            }
            self.stop_mailbox();
        }
        cx.notify();
    }

    fn start_peers(&mut self) {
        if self.peer_hub.is_some() {
            return;
        }
        match hopper::peer::Hub::start(self.wake.clone()) {
            Ok(h) => {
                self.peer_hub = Some(h);
                self.peer_error = None;
                self.shared_sig = 0;
            }
            Err(e) => self.peer_error = Some(format!("{e:#}")),
        }
    }

    /// Keeps the hub's instance list current and surfaces pair requests.
    fn peer_tick(&mut self, cx: &mut Context<Self>) {
        self.follow_tick(cx);
        let Some(hub) = self.peer_hub.clone() else { return };
        let sig = self.instances.iter().fold(self.instances.len() as u64, |a, i| {
            a.wrapping_mul(31)
                .wrapping_add(i.addons.len() as u64 + i.name.len() as u64)
        });
        if sig != self.shared_sig {
            self.shared_sig = sig;
            let list = self.instances.iter().map(hopper::peer::SharedInst::of).collect();
            let names = self
                .instances
                .iter()
                .map(|i| {
                    let m = i
                        .addons
                        .iter()
                        .map(|a| (a.file_name.to_lowercase(), a.name.clone()))
                        .collect();
                    (hopper::peer::SharedInst::of(i).key, m)
                })
                .collect();
            hub.set_shared(list, names);
        }
        match hub.pending() {
            Some(req) if self.asked.as_deref() != Some(req.code.as_str()) => {
                self.asked = Some(req.code.clone());
                self.pair_asked = true;
                cx.emit(StoreEvent::PairRequest(req));
            }
            None => self.asked = None,
            _ => {}
        }
    }

    pub fn server_rev(&self) -> u64 {
        self.server_rev
    }

    pub fn servers(&self) -> &[ServerInfo] {
        &self.servers
    }

    pub fn server(&self, root: &Path) -> Option<&ServerInfo> {
        self.servers.iter().find(|s| s.root == root)
    }

    pub fn self_update(&self) -> Option<&SelfUpdate> {
        self.self_update.as_ref()
    }

    /// Looks for a newer Hopper in the update repository.
    pub fn check_self_update(&mut self) {
        let repo = self.update_repo();
        self.self_update = Some(SelfUpdate::Checking);
        self.spawn(move || {
            Msg::SelfUpdate(match hopper::selfupdate::check(&repo) {
                Ok(Some(r)) => SelfUpdate::Available(r),
                Ok(None) => SelfUpdate::UpToDate,
                Err(e) => SelfUpdate::Failed(format!("{e:#}")),
            })
        });
    }

    /// The quiet background check: skipped while a check or install is
    /// under way; a found update is checked again, so a release cut since
    /// replaces it. A failure (offline, rate limit) leaves the last state
    /// alone rather than showing an error.
    fn recheck_self_update(&mut self) {
        if matches!(
            self.self_update,
            Some(SelfUpdate::Checking | SelfUpdate::Installing(_) | SelfUpdate::Ready(_))
        ) {
            return;
        }
        let repo = self.update_repo();
        let (tx, wake) = (self.tx.clone(), self.wake.clone());
        std::thread::spawn(move || {
            let found = match hopper::selfupdate::check(&repo) {
                Ok(Some(r)) => SelfUpdate::Available(r),
                Ok(None) => SelfUpdate::UpToDate,
                Err(_) => return,
            };
            let _ = tx.send(Msg::SelfUpdateRecheck(found));
            wake();
        });
    }

    pub fn update_repo(&self) -> String {
        Some(self.settings.update_repo.trim().to_string())
            .filter(|r| !r.is_empty())
            .unwrap_or_else(|| hopper::settings::DEFAULT_UPDATE_REPO.to_string())
    }

    /// Downloads and installs the available update.
    pub fn install_self_update(&mut self) {
        let Some(SelfUpdate::Available(r)) = self.self_update.clone() else {
            return;
        };
        self.self_update = Some(SelfUpdate::Installing(r.version.clone()));
        let tx = self.tx.clone();
        let repo = self.update_repo();
        self.spawn_job(format!("Updating Hopper to {}", r.version), move |job| {
            // Straight to the newest release, even one cut after the
            // update was found, rather than one version at a time.
            let r = match hopper::selfupdate::check(&repo) {
                Ok(Some(latest)) if hopper::selfupdate::is_newer(&latest.version, &r.version) => latest,
                _ => r,
            };
            match hopper::selfupdate::install(&r, job) {
                Ok(_) => Ok(Msg::SelfUpdate(SelfUpdate::Ready(r.version.clone()))),
                Err(e) => {
                    let _ = tx.send(Msg::SelfUpdate(SelfUpdate::Failed(format!("{e:#}"))));
                    Err(e)
                }
            }
        });
    }

    /// What a fresh read of every release says about updates: the newest,
    /// if newer than this build, is on offer; otherwise this is up to date.
    /// Leaves an install under way (or done) alone.
    pub fn saw_releases(&mut self, newest: Option<&hopper::selfupdate::Release>) {
        if matches!(self.self_update, Some(SelfUpdate::Installing(_) | SelfUpdate::Ready(_))) {
            return;
        }
        self.self_update = Some(match newest {
            Some(r) if hopper::selfupdate::is_newer(&r.version, hopper::selfupdate::CURRENT) => {
                SelfUpdate::Available(r.clone())
            }
            _ => SelfUpdate::UpToDate,
        });
    }

    /// Installs one chosen release, older or newer: it runs from the next
    /// start, like an update.
    pub fn install_hopper_version(&mut self, r: hopper::selfupdate::Release) {
        if matches!(self.self_update, Some(SelfUpdate::Installing(_))) {
            return;
        }
        self.self_update = Some(SelfUpdate::Installing(r.version.clone()));
        let tx = self.tx.clone();
        let verb = if hopper::selfupdate::is_newer(&r.version, hopper::selfupdate::CURRENT) {
            "Updating"
        } else {
            "Rolling back"
        };
        self.spawn_job(format!("{verb} Hopper to {}", r.version), move |job| {
            match hopper::selfupdate::install(&r, job) {
                Ok(_) => Ok(Msg::SelfUpdate(SelfUpdate::Ready(r.version.clone()))),
                Err(e) => {
                    let _ = tx.send(Msg::SelfUpdate(SelfUpdate::Failed(format!("{e:#}"))));
                    Err(e)
                }
            }
        });
    }

    /// Reads the server list again (after pairing with a Hopper Server, or
    /// changing the panel).
    pub fn rediscover_servers(&mut self) {
        self.discover_servers();
    }

    /// The rig's servers, then the ones Hopper hosts here (run by Hopper
    /// itself through the local panel).
    fn discover_servers(&mut self) {
        // Hosted servers are on this PC: read now. The rig's folder is a
        // network share that can hang for seconds: read it off the UI thread.
        let hosted_root = self.hosted_root();
        self.servers.retain(|s| !s.root.starts_with(&hosted_root) || hosted_root.trim().is_empty());
        let rig_root = PathBuf::from(&self.settings.servers_root);
        if !hosted_root.trim().is_empty() && Path::new(&hosted_root) != rig_root {
            for s in hopper::server::discover(Path::new(&hosted_root)) {
                self.local.add(&s.root);
                self.ping(&s);
                self.servers.push(s);
            }
        }
        // Each Hopper Server lists its servers itself; no shared drive needed.
        // ...and says when they change.
        self.follow_panels();
        // Panels turned off drop out here: their servers leave the list now.
        let ids: Vec<String> = self.settings.hopper_panels_on().map(|p| p.id.clone()).collect();
        let before = self.panel_servers.len();
        self.panel_servers.retain(|k, _| ids.contains(k));
        self.panel_asked.retain(|k, _| ids.contains(k));
        self.node_heads.retain(|k, _| ids.contains(k));
        if self.panel_servers.len() != before {
            self.merge_servers_quiet();
        }
        for p in self.settings.hopper_panels_on().cloned().collect::<Vec<_>>() {
            let id = p.id.clone();
            self.list_node_heads(id.clone(), &p);
            match hopper::hopperd::Client::for_panel(&p) {
                Some(client) => {
                    self.panel_asked.insert(id.clone(), std::time::Instant::now());
                    self.spawn(move || panel_slow::list_servers(id, &client))
                }
                None => {
                    self.panel_servers.insert(id, Err("Not paired. Pair it again in Settings › Servers.".into()));
                }
            }
        }
        // Servers over SFTP / FTP: listed off the UI thread too.
        let ids: Vec<String> = self.settings.file_sites.iter().map(|p| p.id.clone()).collect();
        self.site_servers.retain(|k, _| ids.contains(k));
        for site in self.settings.file_sites.clone() {
            let id = site.id.clone();
            self.spawn(move || Msg::SiteServers(id, hopper::remotefs::discover(&site).map_err(|e| format!("{e:#}"))));
        }
        if rig_root.as_os_str().is_empty() {
            self.folder_servers.clear();
            self.merge_servers_quiet();
            return;
        }
        self.spawn(move || Msg::RigServers(hopper::server::discover(&rig_root)));
    }

    /// The server list from its sources: each Hopper Server's, then the
    /// servers folder's (minus the ones a Hopper Server also lists: the same
    /// folder shows once, under the panel), then the hosted ones.
    fn merge_servers(&mut self, cx: &mut Context<Self>) {
        self.merge_servers_quiet();
        for s in self.servers.clone() {
            self.ping(&s);
        }
        self.settle_server_tools(cx);
    }

    fn merge_servers_quiet(&mut self) {
        let hosted_root = self.hosted_root();
        let hosted_root = hosted_root.trim().to_string();
        let hosted: Vec<ServerInfo> = std::mem::take(&mut self.servers)
            .into_iter()
            // With the servers folder as the hosted one too, the folder's
            // list already has them: taken from both, each showed twice.
            .filter(|s| !hosted_root.is_empty() && s.root.starts_with(&hosted_root) && !self.folder_servers.iter().any(|f| f.root == s.root))
            .collect();
        let mut out: Vec<ServerInfo> = Vec::new();
        for p in self.settings.hopper_panels_on() {
            if let Some(Ok(list)) = self.panel_servers.get(&p.id) {
                out.extend(list.iter().cloned());
            }
        }
        for site in &self.settings.file_sites {
            if let Some(Ok(list)) = self.site_servers.get(&site.id) {
                out.extend(list.iter().cloned());
            }
        }
        let folder_of = |s: &ServerInfo| s.root.file_name().map(|f| f.to_string_lossy().to_lowercase());
        let mut moved: Vec<(String, String)> = Vec::new();
        for f in &self.folder_servers {
            let twin = out.iter().find(|r| r.remote.is_some() && folder_of(r) == folder_of(f) && r.port() == f.port());
            match twin {
                // Its pairing goes with it.
                Some(r) => moved.push((f.root.to_string_lossy().to_string(), r.root.to_string_lossy().to_string())),
                None => out.push(f.clone()),
            }
        }
        for (from, to) in moved {
            if let Some(inst) = self.settings.pairings.get(&from).cloned()
                && !self.settings.pairings.contains_key(&to)
            {
                self.update_settings_quietly(|st| {
                    st.pairings.insert(to, inst);
                });
            }
        }
        out.extend(hosted);
        self.servers = out;
        self.server_rev += 1;
    }

    /// The servers folder's servers that a Hopper Server also lists are
    /// shown once; this says whether `s` (on a panel) is also in that folder.
    pub fn also_in_folder(&self, s: &ServerInfo) -> bool {
        s.remote.is_some()
            && self.folder_servers.iter().any(|f| f.root.file_name() == s.root.file_name() && f.port() == s.port())
    }

    /// Why a paired Hopper Server couldn't list its servers, if it couldn't.
    pub fn panel_error(&self, panel: &str) -> Option<&str> {
        match self.panel_servers.get(panel) {
            Some(Err(e)) => Some(e),
            _ => None,
        }
    }

    /// Whether a paired panel's list has come back (either way).
    pub fn panel_listed(&self, panel: &str) -> bool {
        self.panel_servers.contains_key(panel)
    }

    /// How long a paired panel has been asked for its list without an
    /// answer yet, while it is being asked.
    pub fn panel_waiting(&self, panel: &str) -> Option<std::time::Duration> {
        self.panel_asked.get(panel).map(|t| t.elapsed())
    }

    /// Asks one paired panel (turned on) for its servers again now: the
    /// list's Try again.
    pub fn refresh_panel(&mut self, panel: &str, cx: &mut Context<Self>) {
        let Some(p) = self.settings.hopper_panels_on().find(|p| p.id == panel).cloned() else { return };
        let Some(client) = hopper::hopperd::Client::for_panel(&p) else { return };
        // Asked a moment ago: that answer is still coming.
        if self.panel_asked.get(panel).is_some_and(|t| t.elapsed().as_secs() < 2) {
            return;
        }
        self.panel_asked.insert(p.id.clone(), std::time::Instant::now());
        let id = p.id.clone();
        self.spawn(move || panel_slow::list_servers(id, &client));
        cx.notify();
    }

    /// Why an SFTP / FTP site couldn't list its servers, if it couldn't.
    pub fn site_error(&self, id: &str) -> Option<&str> {
        match self.site_servers.get(id) {
            Some(Err(e)) => Some(e),
            _ => None,
        }
    }

    /// The site has answered (with servers or an error).
    pub fn site_listed(&self, id: &str) -> bool {
        self.site_servers.contains_key(id)
    }

    /// The SFTP / FTP site whose server is in `root`, if it's one.
    pub fn site_of(&self, root: &Path) -> Option<String> {
        hopper::remotefs::mirror_of(root).map(|m| m.site.id)
    }

    /// Where hosted servers live (HOPPER_HOSTED_ROOT wins, for tests).
    pub fn hosted_root(&self) -> String {
        std::env::var("HOPPER_HOSTED_ROOT").unwrap_or_else(|_| self.settings.hosted_root.clone())
    }

    /// Whether Hopper hosts this server on this PC.
    pub fn is_hosted(&self, root: &Path) -> bool {
        let h = self.hosted_root();
        !h.trim().is_empty() && root.starts_with(h.trim())
    }

    /// Why crash restarts stopped for a hosted server, if they did.
    pub fn schedule_gave_up(&self, root: &Path) -> Option<String> {
        self.scheduler.as_ref()?.gave_up(root)
    }

    /// Stops the scheduler (before hosted servers are stopped on quit, so
    /// it doesn't start them again).
    pub fn stop_scheduler(&mut self) {
        if let Some(mut s) = self.scheduler.take() {
            s.stop();
        }
    }

    pub fn local_panel(&self) -> Arc<hopper::hosting::LocalPanel> {
        self.local.clone()
    }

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

    /// Downloads Java `major` (Temurin) into Hopper's runtimes, then looks
    /// for Java again.
    pub fn download_java(&mut self, major: u32) {
        if self.java_download(&format!("java-{major}")).is_some() {
            return;
        }
        let dir = PathBuf::from(&self.settings.launcher_dir);
        let id = self.spawn_job_id(format!("Downloading Java {major}"), move |job| {
            hopper::javadl::install_temurin(major, hopper::javadl::Package::Jre, job)?;
            Ok(Msg::Javas(hopper::java::detect(&dir)))
        });
        self.java_jobs.insert(format!("java-{major}"), id);
    }

    pub fn translations(&self) -> &crate::translation::Translations {
        &self.translations
    }

    pub fn tr_tick(&self) -> &Entity<TrTick> {
        &self.tr_tick
    }

    /// The download of `lang`'s model, while it runs or after it failed.
    pub fn tr_download(&self, lang: &hopper::translate::Lang) -> Option<hopper::jobs::JobState> {
        self.job_state(*self.translations.jobs.get(lang.code)?)
            .filter(|j| !j.done || j.error.is_some())
    }

    /// Translates `texts` from `lang`, downloading its model first when
    /// needed (the user asked, with the size in front of them).
    pub fn tr_start(&mut self, texts: Vec<String>, lang: &'static hopper::translate::Lang, cx: &mut Context<Self>) {
        self.translations.jobs.remove(lang.code);
        if hopper::translate::installed(lang) {
            self.translations.request(texts, lang);
        } else {
            self.translations.after.insert(lang.code, texts);
            let notify = self.translations.notifier();
            let id = self.spawn_job_id(format!("Downloading the {} translation model", lang.name), move |job| {
                job.detail(format!("{} MB, once. Translation runs on this PC.", lang.download >> 20));
                // The bar shows the percentage: redraw it at each new one.
                let mut shown = u64::MAX;
                hopper::translate::download(lang, Some(job), |done, total| {
                    job.progress((done >> 10) as usize, (total >> 10).max(1) as usize);
                    let pct = done * 100 / total.max(1);
                    if pct != shown {
                        shown = pct;
                        notify();
                    }
                })?;
                Ok(Msg::TrDownloaded(lang.code))
            });
            self.translations.jobs.insert(lang.code, id);
        }
        cx.notify();
    }

    /// Deletes `lang`'s model and what was translated with it.
    pub fn tr_remove(&mut self, lang: &'static hopper::translate::Lang, cx: &mut Context<Self>) {
        if let Err(e) = hopper::translate::remove(lang) {
            log::warn!("removing the {} model: {e:#}", lang.name);
        }
        self.translations.forget_all();
        self.update_settings(|st| st.translate_always.retain(|c| c != lang.code), cx);
    }

    /// A Java download running now ("java-21", "graalvm-25"): its job.
    pub fn java_download(&self, key: &str) -> Option<hopper::jobs::JobState> {
        self.job_state(*self.java_jobs.get(key)?).filter(|j| !j.done)
    }

    /// Downloads Oracle GraalVM `major` (21 or 25) into Hopper's runtimes.
    pub fn download_graalvm(&mut self, major: u32) {
        if self.java_download(&format!("graalvm-{major}")).is_some() {
            return;
        }
        let dir = PathBuf::from(&self.settings.launcher_dir);
        let id = self.spawn_job_id(format!("Downloading GraalVM {major}"), move |job| {
            hopper::javadl::install_graalvm(major, job)?;
            Ok(Msg::Javas(hopper::java::detect(&dir)))
        });
        self.java_jobs.insert(format!("graalvm-{major}"), id);
    }

    /// The server's state in the server panel, when one is set up.
    /// How many servers here were found on Crafty / MCSS / Pterodactyl
    /// panel `id`.
    pub fn panel_server_count(&self, id: &str) -> usize {
        self.servers
            .iter()
            .filter(|x| x.remote.is_none() && self.panel_stats.contains_key(&x.root))
            .filter(|x| hopper::panel::known_panel(&self.settings, &x.root).is_some_and(|p| p.id == id))
            .count()
    }

    pub fn panel_stats(&self, root: &Path) -> Option<&hopper::panel::PanelStats> {
        self.panel_stats.get(root)
    }

    pub fn status(&self, root: &Path) -> Option<&Status> {
        self.statuses.get(root)
    }

    /// A ping to the server is on its way.
    pub fn pinging(&self, root: &Path) -> bool {
        self.pinging.contains(root)
    }

    /// Whether this PC knows where to ping the server. A server on a node
    /// behind a paired panel runs on another machine than the panel, whose
    /// address only the panel knows: without an address players join it
    /// by, there's nothing to ping.
    pub fn pingable(&self, s: &ServerInfo) -> bool {
        let Some(r) = &s.remote else { return true };
        hopper::hopperd::node_of(&r.id).is_none() || self.panel_stats(&s.root).is_some_and(|p| p.addresses.first().and_then(|a| hopper::server::join_target(a)).is_some())
    }

    /// Pings the server (unless a ping is already on its way); its result
    /// lands in [`Self::status`].
    pub fn ping(&mut self, s: &ServerInfo) {
        if !self.pingable(s) || !self.pinging.insert(s.root.clone()) {
            return;
        }
        // Hosted servers answer on this PC.
        // A server behind Hopper Server's router: the address players join
        // by, so the number is the one they'd see (its own port is often
        // closed to other PCs).
        let join = s
            .remote
            .as_ref()
            .and_then(|_| self.panel_stats(&s.root)?.addresses.first())
            .and_then(|a| hopper::server::join_target(a));
        if let Some((host, port)) = join {
            let key = s.root.clone();
            self.spawn(move || Msg::Status { key, status: hopper::server::ping(&host, port) });
            return;
        }
        let host = if self.is_hosted(&s.root) {
            "127.0.0.1".to_string()
        } else if let Some(r) = &s.remote {
            // On a Hopper Server: the machine the panel runs on.
            hopper::hopperd::host_name(&r.base)
        } else {
            self.settings.server_host.clone()
        };
        let (port, key) = (s.port(), s.root.clone());
        self.spawn(move || Msg::Status {
            key,
            status: hopper::server::ping(&host, port),
        });
    }

    /// The pack a server runs.
    pub fn paired(&self, s: &ServerInfo) -> Option<&Instance> {
        hopper::rigsync::paired(&self.settings.pairings, s, &self.instances)
    }

    /// Every server an instance is paired with, in the servers' order.
    pub fn servers_of(&self, inst_root: &Path) -> Vec<&ServerInfo> {
        hopper::rigsync::servers_of(&self.settings.pairings, &self.servers, &self.instances, inst_root)
    }

    /// The server an instance's page shows: the one picked there, else its
    /// first paired one.
    pub fn server_of(&self, inst_root: &Path) -> Option<&ServerInfo> {
        let picked = self.settings.shown_server.get(inst_root.to_string_lossy().as_ref());
        hopper::rigsync::shown_server(&self.servers_of(inst_root), picked.map(String::as_str))
    }

    /// Shows `server` on the instance's page (header, Server tab).
    pub fn show_server(&mut self, inst_root: &Path, server: &Path, cx: &mut Context<Self>) {
        let (i, s) = (inst_root.to_string_lossy().into_owned(), server.to_string_lossy().into_owned());
        self.update_settings(|st| { st.shown_server.insert(i, s); }, cx);
    }

    /// Takes a server off its pack (the pack's other servers stay).
    pub fn unpair(&mut self, server: &Path, cx: &mut Context<Self>) {
        self.update_settings(|st| hopper::rigsync::unpair(&mut st.pairings, &mut st.shown_server, server), cx);
    }

    /// A deleted server: its pairing goes with it.
    pub fn forget_server(&mut self, server: &Path) {
        self.update_settings_quietly(|st| hopper::rigsync::forget_server(&mut st.pairings, &mut st.shown_server, server));
    }

    /// Puts an instance in a group (or takes it out with `None`).
    pub fn set_group(&mut self, root: &Path, group: Option<String>, cx: &mut Context<Self>) {
        let key = root.to_string_lossy().into_owned();
        self.update_settings(
            |st| {
                match group {
                    Some(g) => st.groups.insert(key, g),
                    None => st.groups.remove(&key),
                };
            },
            cx,
        );
    }

    /// Group names in use, sorted.
    pub fn groups(&self) -> Vec<String> {
        let mut g: Vec<String> = self.settings.groups.values().cloned().collect();
        g.sort_by_key(|n| n.to_lowercase());
        g.dedup();
        g
    }

    /// Copies an image into the instance and uses it as the icon.
    pub fn set_icon(&mut self, root: &Path, pick: &Path) -> Result<(), String> {
        let ext = pick
            .extension()
            .map(|e| e.to_string_lossy().to_lowercase())
            .unwrap_or("png".into());
        // A new name each time, so cached images show the new picture.
        let stamp = hopper::time::now_iso().replace([':', '.', '-'], "");
        let dest = root.join(format!("hopper-icon-{stamp}.{ext}"));
        std::fs::copy(pick, &dest).map_err(|e| format!("{e:#}"))?;
        for old in std::fs::read_dir(root).into_iter().flatten().flatten() {
            let n = old.file_name().to_string_lossy().into_owned();
            if n.starts_with("hopper-icon") && old.path() != dest {
                let _ = std::fs::remove_file(old.path());
            }
        }
        let inst = self
            .instances
            .iter_mut()
            .find(|i| i.root == root)
            .ok_or("That instance is gone.")?;
        let url = dest.to_string_lossy().into_owned();
        inst.icon = Some(url.clone());
        inst.save().map_err(|e| format!("{e:#}"))?;
        self.images.remove(&url);
        self.want_image(&url);
        Ok(())
    }

    /// Adds dropped files: pack zips and .mrpacks become instances; jars go
    /// to `target`'s mods, anything else to its `folder`.
    /// `skip`: pinned mods from other sources the player left out of packs.
    pub fn add_dropped(&self, paths: Vec<PathBuf>, target: Option<PathBuf>, folder: String, skip: Vec<hopper::sources::carry::Pin>, replace_old: Vec<String>) {
        let instances_root = PathBuf::from(&self.settings.instances_root);
        let target = target.and_then(|r| self.instance(&r).cloned());
        self.spawn_job(format!("Adding {} dropped files", paths.len()), move |job| {
            // Older versions of mods being replaced go to Backups first.
            let mut target = target;
            if let Some(inst) = target.as_mut() {
                for f in &replace_old {
                    let r = match inst.addons.iter().position(|a| a.file_name.eq_ignore_ascii_case(f) && a.folder() == "mods") {
                        Some(i) => hopper::install::remove(inst, i),
                        None => hopper::install::remove_loose_file(inst, f),
                    };
                    match r {
                        Ok(()) => job.note(format!("{f} replaced; undo it from History")),
                        Err(e) => job.note(format!("{f}: {e:#}")),
                    }
                }
            }
            let mut jars: Vec<String> = Vec::new();
            let mut last = None;
            let mut failed = 0;
            for p in &paths {
                let name = p
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();
                // One bad file is reported; the rest still go in.
                let r = (|| -> anyhow::Result<()> {
                    let lower = name.to_lowercase();
                    let is_pack = lower.ends_with(".zip")
                        && zip::ZipArchive::new(std::fs::File::open(p)?)
                            .is_ok_and(|mut z| z.by_name("manifest.json").is_ok());
                    if is_pack || lower.ends_with(".mrpack") {
                        let inst = hopper::modpack::import_file(&instances_root, p, &skip, job)?;
                        job.note(format!("Imported {} as a new instance", inst.name));
                        last = Some(inst.root);
                        return Ok(());
                    }
                    let Some(inst) = &target else {
                        job.note(format!("{name}: pick an instance first"));
                        return Ok(());
                    };
                    // A world zip on the Worlds tab becomes a world.
                    if folder == "saves" && lower.ends_with(".zip") {
                        let w = hopper::instance_ops::import_world_zip(inst, p)?;
                        job.note(format!("Added the world {}", w.display()));
                        return Ok(());
                    }
                    // Jars are mods, except on the Data packs tab.
                    let packs = folder.ends_with("datapacks")
                        || folder.starts_with("config/")
                        || folder.starts_with("global_packs/");
                    let dir = if lower.ends_with(".jar") && !packs { "mods" } else { folder.as_str() };
                    let dest = inst.root.join(dir).join(&name);
                    std::fs::create_dir_all(inst.root.join(dir))?;
                    // Something already there with that name is kept aside.
                    if dest.exists() {
                        let stamp = std::time::SystemTime::now()
                            .duration_since(std::time::UNIX_EPOCH)
                            .map_or(0, |d| d.as_secs());
                        let keep = inst.root.join(".hopper-backups").join(stamp.to_string()).join(dir);
                        std::fs::create_dir_all(&keep)?;
                        std::fs::rename(&dest, keep.join(&name))?;
                        job.note(format!("{name} replaced; undo it from History"));
                    }
                    std::fs::copy(p, &dest)?;
                    if dir == "mods" {
                        jars.push(name.clone());
                    }
                    Ok(())
                })();
                if let Err(e) = r {
                    failed += 1;
                    job.note(format!("{name}: {e:#}"));
                }
            }
            if failed == paths.len() && failed > 0 {
                anyhow::bail!("None of the dropped files could be added.");
            }
            match target {
                Some(mut inst) => {
                    if !jars.is_empty() {
                        let n = hopper::install::identify_dropped(&mut inst, &jars, job)?;
                        let jars = jars.len();
                        job.detail(format!(
                            "Added {jars} jars; identified {n} untracked jars on CurseForge"
                        ));
                    }
                    Ok(Msg::InstanceChanged(inst.root.clone()))
                }
                None => Ok(last.map_or(Msg::Nothing, |r| Msg::installed(r, &[], None))),
            }
        });
    }

    pub fn set_pairing(&mut self, server: &Path, inst: &Path, cx: &mut Context<Self>) {
        self.update_settings(
            |st| {
                hopper::rigsync::pair(&mut st.pairings, &mut st.shown_server, server, inst);
                // Pairing is using server tools.
                st.server_tools = Some(true);
            },
            cx,
        );
    }

    /// Whether server tools show (the Servers page, server buttons on
    /// instances, Peers): the user's choice, else on when anything
    /// server-related is set up and off for a fresh install.
    pub fn server_tools(&self) -> bool {
        self.settings.server_tools.unwrap_or_else(|| self.server_tools_used())
    }

    /// Servers, a panel, a servers folder, pairings or peers are set up.
    fn server_tools_used(&self) -> bool {
        let s = &self.settings;
        !self.servers.is_empty()
            || !s.servers_root.trim().is_empty()
            || !s.panels.is_empty()
            || !s.file_sites.is_empty()
            || !s.hopper_panels.is_empty()
            || !s.pairings.is_empty()
            || s.peer_sync
    }

    /// Not chosen yet but in use: remembered as on, so it stays on if the
    /// servers later go.
    fn settle_server_tools(&mut self, cx: &mut Context<Self>) {
        if self.settings.server_tools.is_none() && self.server_tools_used() {
            self.update_settings(|st| st.server_tools = Some(true), cx);
        }
    }

    /// Turns server tools on or off (the Settings switch, and every server
    /// action used while they are off).
    pub fn set_server_tools(&mut self, on: bool, cx: &mut Context<Self>) {
        self.update_settings(|st| st.server_tools = Some(on), cx);
    }

    /// Notes that a modpack's server files were downloaded (a sign for the
    /// instance's server hint).
    pub fn note_server_files(&mut self, project_id: u64) {
        if project_id != 0 {
            self.server_files_got.insert(project_id);
        }
    }

    /// Whether the "Running a server for this pack?" hint shows for an
    /// instance: server tools are off, it wasn't dismissed, and there is a
    /// clear sign: its server files were downloaded, a server hosted here
    /// is for it, or another Hopper asked to pair.
    pub fn server_hint(&self, inst: &Instance) -> bool {
        if self.server_tools() {
            return false;
        }
        let key = inst.root.to_string_lossy();
        if self.settings.server_hint_dismissed.iter().any(|k| *k == key) {
            return false;
        }
        let files = inst
            .pack
            .as_ref()
            .is_some_and(|p| self.server_files_got.contains(&p.project_id));
        let name = inst.name.to_lowercase();
        let hosted = self.server_of(&inst.root).is_some_and(|s| self.is_hosted(&s.root))
            || (!name.is_empty()
                && self
                    .servers
                    .iter()
                    .any(|s| self.is_hosted(&s.root) && s.name.to_lowercase().contains(&name)));
        files || hosted || self.pair_asked
    }

    /// Hides an instance's server hint for good.
    pub fn dismiss_server_hint(&mut self, root: &Path, cx: &mut Context<Self>) {
        let key = root.to_string_lossy().into_owned();
        self.update_settings(
            |st| {
                if !st.server_hint_dismissed.contains(&key) {
                    st.server_hint_dismissed.push(key);
                }
            },
            cx,
        );
    }

    /// Whether the player closed this notice (`hopper::settings::notice_key`).
    pub fn notice_hidden(&self, key: &str) -> bool {
        self.settings.notice_hidden(key)
    }

    /// Closes a notice for good, until what it says changes.
    pub fn hide_notice(&mut self, key: &str, cx: &mut Context<Self>) {
        self.update_settings(|st| st.hide_notice(key), cx);
    }

    /// Opens a closed notice again.
    pub fn show_notice(&mut self, key: &str, cx: &mut Context<Self>) {
        self.update_settings(|st| st.show_notice(key), cx);
    }

    /// What `project`'s newer versions need, when Hopper reverted it for
    /// that and the needed mod (or the loader) hasn't changed since.
    pub fn update_needs(&self, root: &Path, project: u64, offered: &str) -> Option<&str> {
        let key = root.to_string_lossy();
        let h = self
            .settings
            .update_holds
            .iter()
            .find(|h| h.project_id == project && project != 0 && h.instance == key)?;
        let inst = self.instance(root)?;
        let still = inst.loader == h.have
            || inst.mods_dir().join(&h.have).is_file()
            || inst.addons.iter().any(|a| a.enabled && a.file_name.eq_ignore_ascii_case(&h.have));
        h.applies(offered, still).then_some(h.needs.as_str())
    }

    /// Marks `project`'s updates with what they need (`have`: the needed
    /// mod's jar, or the loader, as it is now).
    pub fn hold_update(&mut self, root: &Path, project: u64, needs: String, have: String, offer: String, cx: &mut Context<Self>) {
        if project == 0 {
            return;
        }
        let instance = root.to_string_lossy().into_owned();
        self.update_settings(
            |st| {
                st.update_holds.retain(|h| !(h.instance == instance && h.project_id == project));
                st.update_holds.push(hopper::settings::UpdateHold { instance, project_id: project, needs, have, offer });
            },
            cx,
        );
    }

    /// "Revert X" for a jar in the mods folder under `root`, when an older
    /// version of it fixes a newer mod or loader it needs ([`Self::want_reverts`]).
    pub fn revert_offer(&self, root: &Path, file: &str) -> Option<crate::revert_ui::Offer> {
        self.reverts.get(root).and_then(|(_, m)| m.get(file)).cloned()
    }

    /// Works out the Revert offers for `root`'s mods folder in the
    /// background, unless they're up to date with its modified time.
    /// `online`: also offer mods Hopper would fetch an older file of.
    pub fn want_reverts(&mut self, root: &Path, loader: &str, game: &str, addons: &[hopper::instances::Addon], online: bool) {
        let mtime = crate::revert_ui::mods_mtime(root);
        if self.reverts_known(root, mtime) {
            return;
        }
        self.reverts_pending.insert(root.to_path_buf());
        let (root, loader, game, addons) = (root.to_path_buf(), loader.to_string(), game.to_string(), addons.to_vec());
        self.spawn(move || {
            let map = crate::revert_ui::offers(&root, &loader, &game, &addons, online);
            Msg::Reverts(root, (mtime, std::sync::Arc::new(map)))
        });
    }

    /// [`Store::want_reverts`] for an instance the store lists: its mods are
    /// copied only when a look is due (a screen asks every frame).
    pub fn want_reverts_of(&mut self, root: &Path, online: bool) {
        if self.reverts_known(root, crate::revert_ui::mods_mtime(root)) {
            return;
        }
        let Some(i) = self.instance(root) else { return };
        let (r, loader, game, addons) = (i.root.clone(), i.loader.clone(), i.game_version.clone(), i.addons.clone());
        self.want_reverts(&r, &loader, &game, &addons, online);
    }

    /// The roll-back offers are being found, or were for the mods folder as
    /// it is.
    fn reverts_known(&self, root: &Path, mtime: Option<std::time::SystemTime>) -> bool {
        self.reverts_pending.contains(root) || self.reverts.get(root).is_some_and(|(t, _)| *t == mtime)
    }

    /// Ends a running game.
    pub fn stop(&self, root: &Path) {
        if let Some(r) = self.running.get(root) {
            let pid = r.pid;
            self.spawn_job("Stopping Minecraft", move |_| {
                hopper::game::stop(pid)?;
                Ok(Msg::Nothing)
            });
        }
    }
}

/// "NeoForge 21.1.256" from "neoforge-21.1.256".
/// Tells CurseForge's own file about a loader Hopper changed, so the
/// instance starts the same loader from CurseForge.
pub(crate) fn sync_cf_loader(inst: &mut hopper::instances::Instance, job: &Job) {
    use hopper::cf_instance::Synced;
    match hopper::cf_instance::write_loader(inst) {
        Ok(Synced::Written) => {
            if let Err(e) = inst.save() {
                log::warn!("saving {}: {e:#}", inst.name);
            }
            job.note(format!("CurseForge will start {} too.", loader_label(&inst.loader)));
        }
        Ok(Synced::CurseForgeOpen) => job.note(format!(
            "CurseForge is open, so it still starts its old loader. Close it, then use Update CurseForge in {}'s Settings.",
            inst.name
        )),
        Ok(Synced::Nothing) => {}
        Err(e) => job.note(format!("CurseForge's copy of the loader wasn't updated: {e:#}")),
    }
}

/// Tells CurseForge's own file about a pack update, so CurseForge doesn't
/// offer or reinstall the old version. False when CurseForge is open and
/// nothing could be written.
pub(crate) fn sync_cf_pack(inst: &mut hopper::instances::Instance, job: &Job) -> bool {
    use hopper::cf_instance::Synced;
    match hopper::cf_instance::write_pack(inst) {
        Ok(Synced::Written) => {
            if let Err(e) = inst.save() {
                log::warn!("saving {}: {e:#}", inst.name);
            }
            if let Some(p) = &inst.pack {
                job.note(format!("CurseForge now lists {} {} too.", p.name, p.version));
            }
        }
        Ok(Synced::CurseForgeOpen) => {
            job.note(format!(
                "CurseForge is open, so it still lists the old pack version. Close it, then use Update CurseForge in {}'s Settings.",
                inst.name
            ));
            return false;
        }
        Ok(Synced::Nothing) => {}
        Err(e) => job.note(format!("CurseForge's copy of the pack version wasn't updated: {e:#}")),
    }
    true
}

/// The instance as the game starts: `args` in place of its saved arguments
/// when some stay out of this start ([`Store::sync_launch_args`]).
fn started(inst: &Instance, args: Option<String>) -> std::borrow::Cow<'_, Instance> {
    match args {
        Some(args) => {
            let mut run = inst.clone();
            run.settings.java_args = args;
            std::borrow::Cow::Owned(run)
        }
        None => std::borrow::Cow::Borrowed(inst),
    }
}

/// What Play would install for `inst`'s loader, done ahead of time.
/// Writes the player's Minecraft settings (Settings > Minecraft) into the
/// instance's options.txt before it starts. A failure only goes to the
/// log: the game should still start with the pack's own options.
fn apply_mc_options(
    inst: &mut hopper::instances::Instance,
    opts: Option<&hopper::mcoptions::McOptions>,
    window: Option<hopper::instances::WindowSetting>,
    job: &Job,
) {
    if let Some(opts) = opts {
        match hopper::mcoptions::apply(&inst.root, &inst.game_version, &inst.loader, opts, &mut inst.applied_options) {
            Ok(r) if r.written > 0 => {
                job.detail(match r.written {
                    1 => "Set 1 of your Minecraft settings".to_string(),
                    n => format!("Set {n} of your Minecraft settings"),
                });
            }
            Ok(_) => {}
            Err(e) => log::warn!("Minecraft settings for {}: {e:#}", inst.name),
        }
    }
    // The instance's Window setting (or the default from Settings), with or without the player's options;
    // after them, so a freshly made options.txt gets it too.
    if let Err(e) = hopper::mcoptions::apply_window(&inst.root, inst.settings.effective_window(window).mode, &mut inst.applied_options) {
        log::warn!("window setting for {}: {e:#}", inst.name);
    }
}

/// Puts the instance's website-only files in place as Hopper's download
/// window saves them (the job holds the instance, so the download watcher
/// leaves it alone), with the window's step as the job's detail. Gives up
/// on files the window failed or that never turn up. Returns the ones
/// still missing.
fn wait_for_fetched(
    inst: &mut hopper::instances::Instance,
    fetching: &Arc<Mutex<Vec<crate::fetch_progress::FetchFile>>>,
    job: &Job,
) -> anyhow::Result<Vec<hopper::modpack::Pending>> {
    use hopper::webfetch::Step;
    let started = std::time::Instant::now();
    let still = |left: &[hopper::modpack::Pending]| {
        let f = fetching.lock().unwrap_or_else(|e| e.into_inner());
        let mine: Vec<&crate::fetch_progress::FetchFile> = f.iter().filter(|x| left.iter().any(|p| p.url == x.url)).collect();
        if let Some(v) = crate::fetch_progress::FetchView::of(mine.iter().copied()) {
            job.detail(v.detail());
            job.progress(v.done, v.total);
        }
        if mine.is_empty() {
            // The window's queue hasn't picked them up yet (or there is no
            // window and the browser has them): a short grace.
            return started.elapsed() < Duration::from_secs(15);
        }
        mine.iter().any(|x| {
            let s = x.shown_step();
            s.is_open() || s == Step::Done
        })
    };
    hopper::modpack::place_fetched(inst, &hopper::modpack::landing_dirs(), &still, job, Duration::from_secs(1))
}

fn prepare_loader(
    inst: &hopper::instances::Instance,
    dir: &Path,
    defaults: &hopper::launch::Defaults,
    native: bool,
    job: &Job,
) -> anyhow::Result<()> {
    if native {
        hopper::launch_native::prepare(inst, dir, defaults, job)?;
    } else {
        hopper::launch::ensure_loader(inst, dir, job)?;
    }
    Ok(())
}

pub fn loader_label(loader: &str) -> String {
    hopper::groupkey::loader_label(loader)
}

/// "12h 5m" or "40m".
pub fn played(secs: u64) -> Option<String> {
    (secs >= 60).then(|| {
        let (h, m) = (secs / 3600, secs / 60 % 60);
        if h > 0 {
            format!("{h}h {m}m")
        } else {
            format!("{m}m")
        }
    })
}

pub fn open_path(path: &Path) {
    // A server on a Hopper Server: open the spot in the panel's web UI.
    if let Some(url) = hopper::hopperd::web_url(path) {
        open_with_system(std::ffi::OsStr::new(&url));
        return;
    }
    open_with_system(clean_path(path).as_os_str());
}

/// Opens a folder, making it first when it isn't there yet (a Paxi folder
/// the mod hasn't created), so the button never lands somewhere else.
pub fn open_folder(dir: &Path) {
    let _ = std::fs::create_dir_all(dir);
    open_path(dir);
}

/// The path with one kind of separator. Joining "config/paxi/resourcepacks"
/// onto an instance folder leaves both, and Explorer answers a mixed path by
/// opening Documents instead.
fn clean_path(path: &Path) -> PathBuf {
    #[cfg(windows)]
    {
        PathBuf::from(path.to_string_lossy().replace('/', "\\"))
    }
    #[cfg(not(windows))]
    {
        path.to_path_buf()
    }
}

/// Opens a folder, file or URL in the app the system picks for it.
fn open_with_system(target: &std::ffi::OsStr) {
    #[cfg(windows)]
    let _ = std::process::Command::new("explorer").arg(target).spawn();
    #[cfg(target_os = "macos")]
    let _ = std::process::Command::new("open").arg(target).spawn();
    #[cfg(not(any(windows, target_os = "macos")))]
    let _ = std::process::Command::new("xdg-open").arg(target).spawn();
}

/// Explorer's `/select,"<path>"` argument. The quotes go around the path only:
/// when Rust quotes a whole argument that has spaces it produces
/// `"/select,C:\a b\c.jar"`, which Explorer can't read, so it opens Documents.
/// Also drops a `\\?\` prefix, which Explorer's `/select` doesn't accept.
#[cfg_attr(not(windows), allow(dead_code))]
fn select_arg(path: &Path) -> String {
    let p = clean_path(path).to_string_lossy().replace('/', "\\");
    let p = p.strip_prefix(r"\\?\").unwrap_or(&p);
    format!("/select,\"{p}\"")
}

/// Opens the folder holding `path` with `path` selected ("Show in folder").
pub fn reveal_path(path: &Path) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let _ = std::process::Command::new("explorer").raw_arg(select_arg(path)).spawn();
    }
    #[cfg(target_os = "macos")]
    let _ = std::process::Command::new("open").arg("-R").arg(path).spawn();
    // xdg-open can't select a file, so open the folder it's in.
    #[cfg(not(any(windows, target_os = "macos")))]
    if let Some(dir) = path.parent() {
        open_with_system(dir.as_os_str());
    }
}

/// An update job's work: the batch it's on and what was queued after.
#[derive(Default)]
struct UpdateQueue {
    active: Vec<u64>,
    waiting: Vec<Update>,
    /// How far each active download is, 0..=1.
    progress: HashMap<u64, f32>,
    /// The projects asked for "Update for me only": marked "Only on this PC"
    /// as their batch starts.
    for_me: HashSet<u64>,
}

impl UpdateQueue {
    fn has(&self, project_id: u64) -> bool {
        self.active.contains(&project_id) || self.waiting.iter().any(|u| u.project_id == project_id)
    }

    /// `Some(true)` while this project downloads, `Some(false)` while it
    /// waits its turn, `None` when the queue doesn't hold it (not queued, or
    /// already in place).
    fn state(&self, project_id: u64) -> Option<bool> {
        if self.active.contains(&project_id) {
            Some(true)
        } else {
            self.waiting.iter().any(|u| u.project_id == project_id).then_some(false)
        }
    }

    /// This project's file is in place: it leaves the queue on its own, not
    /// with the batch it came in.
    fn finish(&mut self, project_id: u64) {
        self.active.retain(|p| *p != project_id);
        self.progress.remove(&project_id);
    }
}

/// Drops an update job's queue if the job stops early (error, cancel, bug),
/// so later updates start a new job instead of waiting on a gone one.
struct ClearQueue(Arc<Mutex<HashMap<PathBuf, UpdateQueue>>>, Option<PathBuf>);

impl Drop for ClearQueue {
    fn drop(&mut self) {
        if let Some(r) = self.1.take() {
            self.0.lock().unwrap_or_else(|e| e.into_inner()).remove(&r);
        }
    }
}

/// Instances read in a job's thread, by folder ([`preload`]).
#[derive(Clone, Default)]
struct Preloaded(Arc<Mutex<HashMap<PathBuf, Preload>>>);

struct Preload {
    /// The instance's files as they were when it was read.
    stamp: DiskStamp,
    inst: Instance,
    /// Reloads on their way that may take it (two jobs can end at once).
    waiting: usize,
}

type DiskStamp = Vec<Option<(std::time::SystemTime, u64)>>;

impl Preloaded {
    fn put(&self, root: &Path, stamp: DiskStamp, inst: Instance) {
        let mut m = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let waiting = m.get(root).map_or(0, |p| p.waiting) + 1;
        m.insert(root.to_path_buf(), Preload { stamp, inst, waiting });
    }

    /// The instance as read for a reload, while its files are still as they
    /// were then.
    fn take(&self, root: &Path) -> Option<Instance> {
        let mut m = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let p = m.get_mut(root)?;
        p.waiting = p.waiting.saturating_sub(1);
        let same = p.stamp == disk_stamp(root);
        if same && p.waiting > 0 {
            return Some(p.inst.clone());
        }
        m.remove(root).map(|p| p.inst).filter(|_| same)
    }
}

/// Hopper's instances and other launchers' (managed where they are), by name.
fn read_instances(root: &str, launcher_dirs: &[hopper::settings::LauncherDir]) -> Vec<Instance> {
    let mut found = hopper::time::timed("start-up: reading the instances", || instances::discover(Path::new(root)));
    let main: Vec<PathBuf> = found.iter().map(|i| i.root.clone()).collect();
    let mut foreign = hopper::time::timed("start-up: other launchers' instances", || hopper::launchers::instances(launcher_dirs));
    foreign.retain(|f| !main.contains(&f.root));
    found.extend(foreign);
    found.sort_by_key(|i| i.name.to_lowercase());
    // A mod hunt an older Hopper left running: its mods go back on or
    // off as before it (the hunt was removed).
    for i in found.iter_mut().filter(|i| hopper::bisect::path(&i.root).is_file()) {
        match hopper::bisect::restore_leftover(i) {
            Ok(n) => log::info!("{}: put back {} mods from an unfinished mod hunt", i.name, n.unwrap_or(0)),
            Err(e) => log::warn!("{}: putting back the mod hunt's mods: {e:#}", i.name),
        }
    }
    found
}

/// The website pages a job's result still waits for.
fn website_pages(msg: &mut Msg) -> Option<&mut Vec<String>> {
    match msg {
        Msg::Updated(_, _, pages, _) => Some(pages),
        Msg::Added(inner, _) => website_pages(inner),
        _ => None,
    }
}

/// The folder a job's result has the store read again.
fn reloads(msg: &Msg) -> Option<&Path> {
    match msg {
        Msg::InstanceChanged(r) | Msg::Updated(r, ..) | Msg::Reidentified(r) => Some(r),
        Msg::Added(inner, _) => reloads(inner),
        _ => None,
    }
}

/// Reads the instance a job changed in the job's thread, so the UI thread
/// takes it as it is rather than reading it (a big pack's file runs to
/// megabytes). Not a Hopper Server's: the store fetches those.
fn preload(preloaded: &Preloaded, root: &Path) {
    if !root.is_dir() || server_mods::remote(root).is_some() {
        return;
    }
    // Plain `load`: the UI thread knows whether it's one of Hopper's own
    // and gives it an id then.
    if let Some(inst) = instances::load(root) {
        let stamp = disk_stamp(root);
        preloaded.put(root, stamp, inst);
    }
}

/// What a change to the files [`instances::load`] reads shows in: the
/// instance's own file, CurseForge's and the pack's, and its folders.
fn disk_stamp(root: &Path) -> DiskStamp {
    ["", instances::HOPPER_FILE, "minecraftinstance.json", "manifest.json", "mods", "resourcepacks", "shaderpacks"]
        .iter()
        .map(|p| std::fs::metadata(root.join(p)).ok().and_then(|m| Some((m.modified().ok()?, m.len()))))
        .collect()
}

/// Notified as running jobs' detail and progress move (see `Store::job_ticks`).
pub struct JobTicks;

/// Notified when a translation finishes (see `Store::tr_tick`).
pub struct TrTick;

/// Logs an image that failed at warn, once per URL: the list asks for the
/// same icon again on every scroll.
fn warn_once(url: &str, step: &str, e: &anyhow::Error) {
    static SEEN: Mutex<Option<std::collections::HashSet<String>>> = Mutex::new(None);
    let mut seen = SEEN.lock().unwrap_or_else(|e| e.into_inner());
    if seen.get_or_insert_with(Default::default).insert(format!("{step}|{url}")) {
        log::warn!("image {url}: {step} failed: {e:#}");
    }
}

#[cfg(test)]
mod preload_tests {
    use super::{Msg, preload, reloads, website_pages};
    use std::path::Path;

    #[test]
    fn a_preload_counts_only_while_the_instance_is_as_read() {
        let root = std::env::temp_dir().join(format!("hopper-preload-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("mods")).unwrap();
        let mut inst = hopper::instances::Instance { name: "Test".into(), root: root.clone(), loader: "neoforge".into(), ..Default::default() };
        inst.save().unwrap();
        let msg = Msg::Added(Box::new(Msg::Updated(root.clone(), Vec::new(), Vec::new(), None)), None);
        assert_eq!(reloads(&msg), Some(root.as_path()));
        // An install the player started waits for its website files too.
        let mut added = Msg::Added(Box::new(Msg::Updated(root.clone(), Vec::new(), vec!["page".into()], None)), None);
        assert_eq!(website_pages(&mut added).map(|p| p.len()), Some(1));
        assert_eq!(reloads(&Msg::OpenUrls(Vec::new())), None::<&Path>);
        let preloaded = super::Preloaded::default();
        // Two jobs ended at once: each reload takes it, then it's gone.
        preload(&preloaded, &root);
        preload(&preloaded, &root);
        assert_eq!(preloaded.take(&root).unwrap().name, "Test");
        assert!(preloaded.take(&root).is_some());
        assert!(preloaded.take(&root).is_none());
        // A jar dropped in, or the instance saved again: read it anew.
        preload(&preloaded, &root);
        std::fs::write(root.join("mods").join("a.jar"), b"x").unwrap();
        assert!(preloaded.take(&root).is_none());
        preload(&preloaded, &root);
        inst.loader = "fabric".into();
        inst.save().unwrap();
        assert!(preloaded.take(&root).is_none());
        let _ = std::fs::remove_dir_all(&root);
    }
}

#[cfg(test)]
mod update_queue_tests {
    use super::UpdateQueue;

    fn queue(active: &[u64], waiting: &[u64]) -> UpdateQueue {
        let mut q = UpdateQueue { active: active.to_vec(), ..Default::default() };
        for &p in waiting {
            q.waiting.push(hopper::install::Update {
                project_id: p,
                name: String::new(),
                from: String::new(),
                file: Default::default(),
            });
        }
        q
    }

    /// The owner's case: four running, three queued behind them. When one
    /// of the four lands, only its row stops saying Updating; the others
    /// keep Updating (active) or Queued (waiting).
    #[test]
    fn a_finished_item_leaves_the_queue_on_its_own() {
        let mut q = queue(&[1, 2, 3, 4], &[5, 6, 7]);
        q.progress.insert(1, 1.0);
        q.progress.insert(2, 0.4);
        assert_eq!(q.state(1), Some(true));
        assert_eq!(q.state(5), Some(false));
        q.finish(1);
        assert_eq!(q.state(1), None);
        assert!(q.progress.get(&1).is_none());
        for p in [2, 3, 4] {
            assert_eq!(q.state(p), Some(true), "{p} still downloads");
        }
        assert_eq!(q.progress.get(&2), Some(&0.4));
        for p in [5, 6, 7] {
            assert_eq!(q.state(p), Some(false), "{p} still queued");
        }
        // The whole first batch lands; the second one waits, then is next.
        for p in [2, 3, 4] {
            q.finish(p);
        }
        assert!((1..=4).all(|p| q.state(p).is_none() && !q.has(p)));
        assert!((5..=7).all(|p| q.has(p)));
    }
}

#[cfg(test)]
mod select_arg_tests {
    use super::select_arg;
    use std::path::Path;

    #[test]
    fn quotes_only_the_path_and_cleans_it() {
        let a = select_arg(Path::new(r"G:\Games\TNP Limitless 8\mods/Ars Nouveau, 1.jar"));
        assert_eq!(a, r#"/select,"G:\Games\TNP Limitless 8\mods\Ars Nouveau, 1.jar""#);
        let b = select_arg(Path::new(r"\\?\G:\x y\a.jar"));
        assert_eq!(b, r#"/select,"G:\x y\a.jar""#);
    }
}

#[cfg(test)]
mod anim_key_tests {
    use super::{anim_parts, small_anim, view_key};

    #[test]
    fn logos_are_small_clips_and_page_gifs_are_not() {
        assert!(small_anim("https://x/a.gif#w=128"));
        assert!(!small_anim("https://x/a.gif#w=400"));
        assert!(!small_anim("https://x/a.gif"));
        assert!(!small_anim(&view_key("https://x/a.gif")));
        assert_eq!(anim_parts("https://x/a.gif#w=128").2.max_width, crate::anim::LOGO.max_width);
        assert_eq!(anim_parts("https://x/a.gif#w=400").2.max_width, crate::anim::PAGE.max_width);
    }
}

#[cfg(test)]
mod anim_trim_tests {
    use super::anims_to_drop;
    use std::time::Duration;

    const MB: usize = 1 << 20;
    const GRACE: Duration = Duration::from_secs(2);
    const LINGER: Duration = Duration::from_secs(20);

    fn clip(key: &str, mb: usize, unseen_s: u64) -> (String, usize, Duration) {
        (key.to_string(), mb * MB, Duration::from_secs(unseen_s))
    }

    fn dropped(clips: &[(String, usize, Duration)], kept: usize, budget_mb: usize) -> Vec<String> {
        let mut d = anims_to_drop(clips, kept, budget_mb * MB, GRACE, LINGER);
        d.sort();
        d
    }

    #[test]
    fn a_few_small_clips_on_screen_all_stay() {
        let clips = [clip("a", 2, 0), clip("b", 3, 1), clip("c", 1, 10)];
        assert!(dropped(&clips, 12, 64).is_empty());
    }

    #[test]
    fn clips_no_page_drew_for_a_while_go_whatever_room_is_left() {
        let clips = [clip("old", 1, 20), clip("older", 1, 300), clip("shown", 1, 0)];
        assert_eq!(dropped(&clips, 12, 64), ["old", "older"]);
    }

    #[test]
    fn over_budget_the_longest_unseen_go_first() {
        // 120 MB of 40 MB clips against 64 MB: two go, the one drawn last stays.
        let clips = [clip("a", 40, 5), clip("b", 40, 15), clip("c", 40, 3)];
        assert_eq!(dropped(&clips, 12, 64), ["a", "b"]);
    }

    #[test]
    fn over_the_count_the_longest_unseen_go_first() {
        let clips: Vec<_> = (0..5).map(|i| clip(&format!("k{i}"), 1, 3 + i)).collect();
        assert_eq!(dropped(&clips, 3, 64), ["k3", "k4"]);
    }

    #[test]
    fn clips_on_screen_never_go_to_make_room() {
        // A page showing three 40 MB GIFs keeps them, over the budget.
        let clips = [clip("a", 40, 0), clip("b", 40, 1), clip("c", 40, 0), clip("gone", 40, 6)];
        assert_eq!(dropped(&clips, 12, 64), ["gone"]);
    }
}

/// Made-up pack and mod updates for a test build (`HOPPER_TEST_WINDOW=1`
/// plus `HOPPER_TEST_SEED=<json file>`), so layouts with updates can be
/// checked on a machine without a CurseForge key. Ignored otherwise. The
/// file: `{"packs": {"<project id>": File}, "mods": {"<instance folder>": [Update]}}`.
#[derive(Default)]
struct TestSeed {
    packs: HashMap<String, hopper::cf::File>,
    mods: HashMap<String, Vec<Update>>,
}

fn test_seed() -> Option<TestSeed> {
    if !crate::test_window() {
        return None;
    }
    let path = std::env::var_os("HOPPER_TEST_SEED")?;
    let v: serde_json::Value = serde_json::from_slice(&std::fs::read(path).ok()?).ok()?;
    let mut seed = TestSeed::default();
    for (k, f) in v.get("packs").and_then(|p| p.as_object()).into_iter().flatten() {
        seed.packs.insert(k.clone(), serde_json::from_value(f.clone()).ok()?);
    }
    for (k, l) in v.get("mods").and_then(|p| p.as_object()).into_iter().flatten() {
        seed.mods.insert(k.clone(), serde_json::from_value(l.clone()).ok()?);
    }
    Some(seed)
}

/// The pack offers after a check: a fresher file the versions list showed
/// stays over a check that read CurseForge's stale copy of the project.
fn merge_pack_offers(mut kept: HashMap<u64, hopper::cf::File>, checked: Vec<(u64, hopper::cf::File)>) -> HashMap<u64, hopper::cf::File> {
    for (id, f) in checked {
        if !kept.get(&id).is_some_and(|o| o.newer_than(&f)) {
            kept.insert(id, f);
        }
    }
    kept
}

/// The checked-for pack file, unless the instance already has it or a newer
/// one: the group or a follow can move the pack without going through
/// `update_pack`, which is what clears the offer otherwise.
fn newer_pack_file<'a>(updates: &'a HashMap<u64, hopper::cf::File>, pack: &hopper::instances::PackRef) -> Option<&'a hopper::cf::File> {
    updates.get(&pack.project_id).filter(|f| f.id > pack.file_id)
}

#[cfg(test)]
mod pack_offer_tests {
    use super::{merge_pack_offers, newer_pack_file};
    use hopper::{cf::File, instances::PackRef};
    use std::collections::HashMap;

    #[test]
    fn an_offer_for_the_installed_pack_file_is_not_shown() {
        let updates = HashMap::from([(7, File { id: 86, ..Default::default() })]);
        let at = |file_id| PackRef { project_id: 7, file_id, ..Default::default() };
        assert!(newer_pack_file(&updates, &at(85)).is_some());
        assert!(newer_pack_file(&updates, &at(86)).is_none());
        assert!(newer_pack_file(&updates, &at(90)).is_none());
        assert!(newer_pack_file(&updates, &PackRef { project_id: 8, file_id: 1, ..Default::default() }).is_none());
    }

    #[test]
    fn a_check_from_the_stale_project_copy_keeps_the_fresher_offer() {
        let file = |id, date: &str| File { id, file_date: date.into(), ..Default::default() };
        let kept = HashMap::from([(7, file(87, "2026-12-08T10:00:00Z"))]);
        let merged = merge_pack_offers(kept.clone(), vec![(7, file(86, "2026-11-18T10:00:00Z"))]);
        assert_eq!(merged[&7].id, 87);
        // A newer check replaces it; other packs' offers stay.
        let merged = merge_pack_offers(kept, vec![(7, file(88, "2026-12-09T10:00:00Z")), (9, file(5, "2026-12-01T10:00:00Z"))]);
        assert_eq!((merged[&7].id, merged[&9].id), (88, 5));
    }
}
