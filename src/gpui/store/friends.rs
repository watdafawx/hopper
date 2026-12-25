//! Friends & sync on the store: the mailbox account and its feed, the packs
//! friends share with this PC, what this PC shares (and takes back), friend
//! groups, and following packs. The protocol is in `design/friends-sync.md`.
//!
//! A follow the player starts always goes through [`follow_pack`] or
//! [`redeem`], which ask about mods from GitHub and other links first. A
//! follow nobody can be asked about (a followed pack changing, keeping a
//! group in step) leaves out what that question would need
//! (`sources::carry::auto_skip`). The store's own follow functions are
//! private to this file, so a view can't skip the question.

use super::{Msg, Store, StoreEvent};
use gpui_kit::*;
use hopper::groupkey::{self, PackCopy};
use hopper::mailbox::{self, Event, Group, Kind, Mailbox};
use hopper::settings::{FollowedRecipe, FriendGroup, PublishTo, SharedPack};
use hopper::sources::carry::Pin;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// How long a file that failed to come in waits before its mod's name is
/// asked for again, when the mod site didn't give one (`Store::name_left_out`).
const NAME_AGAIN: Duration = Duration::from_secs(5 * 60);
/// How often the groups are read again when nothing says they changed.
const GROUPS_EVERY: Duration = Duration::from_secs(60);
/// What a member's settings-only recipe carries as its code: the mailbox only
/// wants something shaped like one ("HOP-...").
const CARRIER_CODE: &str = "HOP-settings";

/// How long a failed publish waits before it's tried again.
const RETRY_AFTER: Duration = Duration::from_secs(60);
/// How long before a mailbox that didn't answer is asked again.
const DOWN_RETRY: Duration = Duration::from_secs(20);
/// How often shared packs are checked for changes to publish.
const PUBLISH_TICK: Duration = Duration::from_millis(500);
/// How often shares and group copies are matched against the instances and
/// friends known here (no call to the mailbox).
const LOCAL_EVERY: Duration = Duration::from_secs(3);
/// The friend list is read when the feed says it changed; this read is
/// only a safety net in case a change was missed.
const FRIENDS_SAFETY: Duration = Duration::from_secs(5 * 60);
/// A mailbox that doesn't say when the list changes is read this often.
const FRIENDS_FALLBACK: Duration = Duration::from_secs(30);
/// A failed read waits this long before the next try (the feed shows the
/// mailbox being down meanwhile).
const FRIENDS_RETRY: Duration = Duration::from_secs(20);
/// Coming back to the window reads the list if it's at least this old.
const FRIENDS_ON_FOCUS: Duration = Duration::from_secs(60);
/// Packs from friends kept for the Friends screen.
const RECIPES_KEPT: usize = 200;

/// How the sync service is doing, for the Friends screen's status line.
#[allow(dead_code)]
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SyncStatus {
    /// Friends & sync is off (or has no mailbox address).
    Off,
    /// Starting: nothing heard from the mailbox yet.
    Connecting,
    /// The mailbox can't be reached or refused; Hopper keeps trying. The
    /// text says what's wrong, for players.
    Down(String),
    Ok,
}

/// When the friend list is read from the mailbox. It used to be every 3 s
/// (about 1,200 calls an hour per PC). Now the feed's long-poll reports the
/// list's digest and ends as soon as it changes (a friend added or removed,
/// renamed, coming online or going quiet), so the list is read only then,
/// plus a slow safety read and one when the window comes back. A mailbox
/// from before digests is read every [`FRIENDS_FALLBACK`].
#[derive(Debug, Default)]
pub(super) struct FriendReads {
    /// The digest of the list last read.
    read_rev: Option<String>,
    /// The newest digest the feed reported; the next poll waits on it.
    feed_rev: Option<String>,
    /// Whether the mailbox reports digests; `None` until the feed answers.
    pushes: Option<bool>,
    /// When a read last started, and whether it failed.
    at: Option<Instant>,
    failed: bool,
    /// The window came back: read on the next tick.
    focus: bool,
}

impl FriendReads {
    /// Whether to read the list now.
    fn due(&self, now: Instant) -> bool {
        let Some(at) = self.at else { return true };
        let age = now.saturating_duration_since(at);
        if self.failed {
            return age >= FRIENDS_RETRY;
        }
        if self.focus {
            return true;
        }
        match self.pushes {
            Some(true) => (self.feed_rev.is_some() && self.feed_rev != self.read_rev) || age >= FRIENDS_SAFETY,
            _ => age >= FRIENDS_FALLBACK,
        }
    }

    /// A feed answer came with `rev` (`None`: the mailbox doesn't know
    /// digests).
    fn heard(&mut self, rev: Option<String>) {
        self.pushes = Some(rev.is_some());
        if rev.is_some() {
            self.feed_rev = rev;
        }
    }

    fn start(&mut self, now: Instant) {
        self.at = Some(now);
        self.focus = false;
    }

    fn done(&mut self, rev: Option<String>) {
        self.failed = false;
        if rev.is_some() {
            // The list is at least this new, so the next poll waits on it.
            self.feed_rev = rev.clone();
            // Only a mailbox that knows digests sends one with the list, so
            // its feed does too: no need to wait up to a minute for the
            // first poll to answer.
            self.pushes = Some(true);
        }
        self.read_rev = rev;
    }

    fn failed(&mut self) {
        self.failed = true;
    }

    fn live(&self) -> bool {
        self.pushes == Some(true)
    }

    /// The window came back to the front.
    fn focused(&mut self, now: Instant) {
        if self.at.is_some_and(|t| now.saturating_duration_since(t) >= FRIENDS_ON_FOCUS) {
            self.focus = true;
        }
    }

    /// The digest the next poll waits on (empty: none known yet).
    fn waits_on(&self) -> String {
        self.feed_rev.clone().or_else(|| self.read_rev.clone()).unwrap_or_default()
    }
}

/// A live invite code, for its countdown.
#[allow(dead_code)]
#[derive(Clone, Debug)]
pub struct Invite {
    pub code: String,
    pub until: Instant,
    /// The pack (instance id) it follows; empty for a plain invite.
    pub inst: String,
}

/// "1 minute" / "15 minutes", rounded up, for how long a code lasts.
fn minutes(secs: u64) -> String {
    match secs.div_ceil(60).max(1) {
        1 => "1 minute".into(),
        m => format!("{m} minutes"),
    }
}

/// A friend's pack to follow: from the mailbox feed ([`FollowReq::of`]) or
/// from a PC on the network.
#[derive(Clone, Debug, Default)]
pub struct FollowReq {
    pub peer_id: String,
    pub peer_name: String,
    /// Their instance id (a folder name for a PC on the network).
    pub inst: String,
    pub name: String,
    pub code: String,
    pub left_out: Vec<String>,
    pub at: u64,
    /// The groups it reached this PC through. Following it tells them, so
    /// members who keep the group in step follow it too.
    pub groups: Vec<String>,
}

impl FollowReq {
    pub fn of(e: &Event) -> Self {
        Self {
            peer_id: e.from.clone(),
            peer_name: e.from_name.clone(),
            inst: e.inst.clone(),
            name: e.name.clone(),
            code: e.code.clone(),
            left_out: e.left_out.clone(),
            at: e.at,
            groups: e.groups.clone(),
        }
    }

    fn who(&self) -> &str {
        if self.peer_name.is_empty() { "a friend" } else { &self.peer_name }
    }

    fn pack(&self) -> &str {
        if self.name.is_empty() { &self.inst } else { &self.name }
    }

    /// The settings record for following it at `root` (`code`: what's
    /// already applied there, empty until it is; `declined`: the mods from
    /// links the player said to skip, by `pin_key`).
    fn recipe(&self, root: &Path, local: &str, code: &str, group: &str, declined: Vec<String>) -> FollowedRecipe {
        FollowedRecipe {
            peer_id: self.peer_id.clone(),
            peer_name: self.peer_name.clone(),
            inst: self.inst.clone(),
            name: self.name.clone(),
            root: root.to_string_lossy().into_owned(),
            local: local.to_string(),
            code: code.to_string(),
            seen: self.code.clone(),
            left_out: self.left_out.clone(),
            at: self.at,
            ended: String::new(),
            group: group.to_string(),
            declined,
            ..Default::default()
        }
    }
}

/// [`FollowedRecipe::declined`] for the mods the player said to skip.
fn declined(skip: &[Pin]) -> Vec<String> {
    skip.iter().map(hopper::recipe::pin_key).collect()
}

/// Where a followed pack goes.
#[derive(Clone, Debug, PartialEq)]
pub enum FollowTarget {
    /// Over an instance the code fits (`recipe::fit`); its mods are
    /// replaced with theirs.
    Existing(PathBuf),
    /// Installed as a new instance.
    New,
}

/// A followed pack's code applied over an instance.
pub struct RecipeApplied {
    pub root: PathBuf,
    pub code: String,
    /// Mods from other sources it left out without asking (names).
    pub held: Vec<String>,
    /// The player's answer about those mods (`hopper::recipe::pin_key`s to
    /// skip), when they were asked.
    pub declined: Option<Vec<String>>,
    /// A follow kept in step with a group keeps only what landed as its
    /// applied code (`hopper::recipe::applied_code`): the code applied
    /// before that, when files of it didn't come in.
    pub pruned_from: Option<String>,
    /// The files that didn't come in, for the follow's failed downloads
    /// (`hopper::leftout`).
    pub missing: Vec<hopper::sharecode::Entry>,
    /// Whether the folder was checked for what came in (a follow kept in
    /// step with a group): only then does an empty `missing` say all did.
    pub checked: bool,
}

/// What becomes of the packs from someone who isn't a friend any more
/// (`stay`), said of the right ones when others still come through a group.
fn lost_packs(in_group: bool, stay: &str) -> String {
    if in_group {
        format!("Packs you got only from them {stay} Packs you share in a group keep changing.")
    } else {
        format!("Packs you got from them {stay}")
    }
}

/// Now, in unix seconds.
fn unix_now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// Follows a friend's pack: asks about mods from GitHub and other links
/// first, then installs or applies it. The one way a view starts a follow.
pub fn follow_pack(store: &Entity<Store>, req: FollowReq, target: FollowTarget, window: &mut Window, cx: &mut App) {
    let share = match hopper::sharecode::decode(&req.code) {
        Ok(s) => s,
        Err(e) => {
            store.update(cx, |_, cx| cx.emit(StoreEvent::Notice(format!("{e:#}"), true)));
            return;
        }
    };
    let declined = match &target {
        FollowTarget::Existing(root) => store.read(cx).follow_at(root).map(|f| f.declined.clone()).unwrap_or_default(),
        FollowTarget::New => Vec::new(),
    };
    let pins = hopper::sources::carry::to_ask(hopper::sharecode::pins(&share), &declined);
    let store = store.clone();
    // Called from a dialog's OK or a click: the question opens once that
    // has finished.
    window.defer(cx, move |window, cx| {
        let s2 = store.clone();
        crate::incoming_sources::gate(store.clone(), pins, window, cx, move |skip, _, cx| {
            let (req, target) = (req.clone(), target.clone());
            s2.update(cx, |s, cx| s.follow(req, target, Some(skip), "", cx));
        });
    });
}

/// Installs a share code as a new instance. A code with a follow part (see
/// `sharecode::with_follow`) also makes its sender a friend and follows
/// the pack. Asks about mods from other sources first.
pub fn redeem(store: &Entity<Store>, text: &str, window: &mut Window, cx: &mut App) -> bool {
    let Ok(share) = hopper::sharecode::decode(text) else {
        return false;
    };
    let (code, invite) = hopper::sharecode::follow_part(text);
    let pins = hopper::sharecode::pins(&share);
    let store = store.clone();
    window.defer(cx, move |window, cx| {
        let s2 = store.clone();
        let (share, code, invite) = (share.clone(), code.clone(), invite.clone());
        crate::incoming_sources::gate(store.clone(), pins, window, cx, move |skip, _, cx| {
            let (share, note) = hopper::sharecode::without(&share, &skip);
            let s = s2.read(cx);
            let root = PathBuf::from(&s.settings().instances_root);
            let mb = s.mailbox.clone();
            let (code, invite, declined) = (code.clone(), invite.clone(), declined(&skip));
            s.spawn_job("Installing a pack from a friend", move |job| {
                job.announce();
                let inst = hopper::sharecode::install_share(&root, &share, job)?;
                job.detail(format!("Installed {}", inst.name));
                if let Some(n) = note {
                    job.note(n);
                }
                let Some(invite) = invite else {
                    return Ok(Msg::installed(inst.root, &[], None));
                };
                // The pack is in either way; following needs the friend.
                let Some(mb) = mb else {
                    job.note("Turn on friends to get their changes to this pack.");
                    return Ok(Msg::installed(inst.root, &[], None));
                };
                match mb.join(&invite) {
                    Ok((friend, their)) if !their.is_empty() => {
                        let req = FollowReq {
                            peer_id: friend.id.clone(),
                            peer_name: friend.name.clone(),
                            inst: their,
                            name: inst.name.clone(),
                            code: code.clone(),
                            ..Default::default()
                        };
                        Ok(Msg::Followed(Box::new(req.recipe(&inst.root, &inst.id, &code, "", declined))))
                    }
                    Ok(_) => Ok(Msg::installed(inst.root, &[], None)),
                    Err(e) if mailbox::failure(&e) == mailbox::Failure::InviteUnknown => {
                        job.note("This copy won't get their changes. The code ran out or was used already. Ask your friend for a new code to get them.");
                        Ok(Msg::installed(inst.root, &[], None))
                    }
                    Err(e) => {
                        job.note(format!("This copy won't get their changes. {}", mailbox::says(&e)));
                        Ok(Msg::installed(inst.root, &[], None))
                    }
                }
            });
        });
    });
    true
}

// The Friends screen (being rebuilt on top of this) calls most of these.
#[allow(dead_code)]
impl Store {
    // ---- What the Friends screen reads -----------------------------------

    pub fn sync_status(&self) -> SyncStatus {
        if !self.settings.peer_sync || self.settings.mailbox_url.trim().is_empty() {
            SyncStatus::Off
        } else if let Some(e) = &self.mailbox_error {
            SyncStatus::Down(e.clone())
        } else if self.mailbox.is_none() || !self.mailbox_heard {
            SyncStatus::Connecting
        } else {
            SyncStatus::Ok
        }
    }

    pub fn mailbox(&self) -> Option<Arc<Mailbox>> {
        self.mailbox.clone()
    }

    /// What's wrong with the mailbox, in words for players.
    pub fn mailbox_error(&self) -> Option<String> {
        self.mailbox_error.clone()
    }

    /// This PC's mailbox id (empty until registered).
    pub fn mailbox_id(&self) -> String {
        self.mailbox.as_ref().map(|m| m.account().id.clone()).unwrap_or_default()
    }

    /// Friends, with online and last seen.
    pub fn mailbox_friends(&self) -> &[mailbox::Friend] {
        &self.mailbox_friends
    }

    /// The friend list is full: "Friend list full" instead of inviting.
    pub fn friends_full(&self) -> bool {
        self.mailbox_max > 0 && self.mailbox_friends.len() >= self.mailbox_max
    }

    /// Packs friends share with this PC: the latest code of each, with how
    /// it got here (`direct`, `groups`) and when it last changed (`at`).
    pub fn mailbox_recipes(&self) -> &[Event] {
        &self.mailbox_recipes
    }

    /// Groups this PC owns, belongs to or is invited to (`me.joined` false:
    /// an invitation to accept or turn down).
    pub fn mailbox_groups(&self) -> &[Group] {
        &self.mailbox_groups
    }

    /// The open invite code for `inst` (an instance id, or empty for a
    /// plain invite), while it lasts.
    pub fn mailbox_invite(&self, inst: &str) -> Option<Invite> {
        let now = Instant::now();
        self.mailbox_invites.iter().find(|i| i.inst == inst && now < i.until).cloned()
    }

    /// An open invite worth sending again: the mailbox only lets a PC keep
    /// a few open at once, so a second click copies the same code instead
    /// of making another. One about to run out isn't worth sending.
    fn reusable_invite(&self, inst: &str) -> Option<Invite> {
        self.mailbox_invite(inst)
            .filter(|i| i.until.saturating_duration_since(Instant::now()) >= Duration::from_secs(60))
    }

    /// Keeps `inv` as the open invite for its purpose.
    fn keep_invite(&mut self, inv: Invite) {
        let now = Instant::now();
        self.mailbox_invites.retain(|i| i.inst != inv.inst && now < i.until);
        self.mailbox_invites.push(inv);
    }

    /// Forgets the invite for `inst` (it was used).
    fn drop_invite(&mut self, inst: &str) {
        self.mailbox_invites.retain(|i| i.inst != inst);
    }

    /// The local instances following a friend's pack. A follow whose
    /// `ended` is set gets no more changes (the pack is gone); its instance
    /// stays as it was.
    pub fn followers_of(&self, from: &str, inst: &str) -> Vec<&FollowedRecipe> {
        self.settings
            .followed_recipes
            .iter()
            .filter(|f| f.matches(from, inst, ""))
            .collect()
    }

    /// What the instance at `root` follows, if anything.
    pub fn follow_at(&self, root: &Path) -> Option<&FollowedRecipe> {
        self.settings
            .followed_recipes
            .iter()
            .find(|f| Path::new(&f.root) == root)
    }

    // ---- What the Friends screen does ------------------------------------

    /// Makes an invite code and copies it. `inst` (an instance id, or
    /// empty) makes whoever joins follow that pack.
    pub fn make_invite(&mut self, inst: &str, cx: &mut Context<Self>) {
        let Some(mb) = self.mailbox_or_say(cx) else { return };
        if self.friends_full() {
            cx.emit(StoreEvent::Notice("Your friend list is full. Remove a friend to add someone new.".into(), true));
            return;
        }
        if let Some(open) = self.reusable_invite(inst) {
            cx.write_to_clipboard(ClipboardItem::new_string(open.code.clone()));
            let left = open.until.saturating_duration_since(Instant::now()).as_secs();
            cx.emit(StoreEvent::Notice(
                format!("Code copied again. It still works for one friend, for {} more.", minutes(left)),
                false,
            ));
            return;
        }
        let inst = inst.to_string();
        cx.spawn(async move |this, cx| {
            let i2 = inst.clone();
            let r = cx.background_spawn(async move { mb.invite_for(&i2) }).await;
            this.update(cx, |s, cx| match r {
                Ok((code, secs)) => {
                    cx.write_to_clipboard(ClipboardItem::new_string(code.clone()));
                    s.keep_invite(Invite {
                        code,
                        until: Instant::now() + Duration::from_secs(secs),
                        inst,
                    });
                    cx.emit(StoreEvent::Notice(
                        format!("Code copied. Send it to your friend. It works once, for {}.", minutes(secs)),
                        false,
                    ));
                    cx.notify();
                }
                Err(e) => cx.emit(StoreEvent::Notice(mailbox::says(&e), true)),
            })
            .ok();
        })
        .detach();
    }

    /// Copies the instance's share code with a follow part: whoever pastes
    /// it installs the pack, becomes a friend and follows it. Works once,
    /// for as long as an invite.
    pub fn copy_follow_code(&mut self, root: &Path, cx: &mut Context<Self>) {
        let Some(inst) = self.instance(root).cloned() else { return };
        let Some(mb) = self.mailbox_or_say(cx) else { return };
        if self.friends_full() {
            cx.emit(StoreEvent::Notice("Your friend list is full. Remove a friend to add someone new.".into(), true));
            return;
        }
        // The pack may have changed since the last copy, so the share code is
        // made fresh each time; only the follow part is reused.
        let open = self
            .reusable_invite(&inst.id)
            .map(|i| (i.code, i.until.saturating_duration_since(Instant::now()).as_secs()));
        cx.spawn(async move |this, cx| {
            let id = inst.id.clone();
            let r = cx
                .background_spawn(async move {
                    let jobs = hopper::jobs::Jobs::new(Arc::new(|| {}));
                    let j = jobs.start_quiet(format!("Sharing {}", inst.name));
                    let made = hopper::sharecode::make(&inst, &j);
                    j.finish(&Ok::<(), anyhow::Error>(()));
                    let made = made?;
                    let reused = open.is_some();
                    let (invite, secs) = match open {
                        Some(o) => o,
                        None => mb.invite_for(&inst.id)?,
                    };
                    anyhow::Ok((hopper::sharecode::with_follow(&made.code, &invite), invite, secs, reused))
                })
                .await;
            this.update(cx, |s, cx| match r {
                Ok((text, invite, secs, reused)) => {
                    cx.write_to_clipboard(ClipboardItem::new_string(text));
                    if !reused {
                        s.keep_invite(Invite {
                            code: invite,
                            until: Instant::now() + Duration::from_secs(secs),
                            inst: id,
                        });
                    }
                    let more = if reused { " more" } else { "" };
                    cx.emit(StoreEvent::Notice(
                        format!(
                            "Share code copied. It works once, for {}{more}. Whoever uses it gets your changes to this pack.",
                            minutes(secs)
                        ),
                        false,
                    ));
                    cx.notify();
                }
                Err(e) => cx.emit(StoreEvent::Notice(mailbox::says(&e), true)),
            })
            .ok();
        })
        .detach();
    }

    /// Joins with a friend's invite code.
    pub fn join_friend(&mut self, code: &str, cx: &mut Context<Self>) {
        let code = code.trim().to_string();
        if code.is_empty() {
            return;
        }
        self.mailbox_do(
            move |mb| {
                let (f, _) = mb.join(&code)?;
                Ok(format!(
                    "{} is now your friend. Their packs show here when they share one.",
                    if f.name.is_empty() { "Your friend" } else { &f.name }
                ))
            },
            |_, _| {},
            cx,
        );
    }

    /// Removes a friend. Packs followed from them keep their last version;
    /// nothing more arrives, and they stop getting this PC's packs.
    pub fn remove_friend(&mut self, id: &str, cx: &mut Context<Self>) {
        let name = self.friend_name(id);
        let (id, id2) = (id.to_string(), id.to_string());
        let packs = lost_packs(self.shares_group_packs(&id), "stay on your PC as they are.");
        self.mailbox_do(
            move |mb| {
                mb.remove(&id)?;
                Ok(format!("Removed {name}. {packs}"))
            },
            move |s, cx| s.lost_friend(&id2, cx),
            cx,
        );
    }

    /// Stops following at `root`. The instance stays as it is.
    pub fn stop_following(&mut self, root: &Path, cx: &mut Context<Self>) {
        let r = root.to_string_lossy().into_owned();
        let mut did = false;
        self.update_settings(|st| did = st.stop_following(&r), cx);
        self.forget_follow_state(root);
        self.sync_copies();
        if did {
            cx.emit(StoreEvent::Notice("Stopped following. Your copy stays as it is and won't change when theirs does.".into(), false));
        }
    }

    /// Shares a pack (instance id) with one friend, or stops. A pack shared
    /// before is taken back from them on the next publish.
    pub fn set_shared(&mut self, inst: &str, friend: &str, on: bool, cx: &mut Context<Self>) {
        self.update_settings(
            |st| {
                st.set_shared(inst, friend, on);
                st.share_prompt_done = true;
            },
            cx,
        );
    }

    /// Shares a pack with a friend group (everyone in it, once each), or
    /// stops.
    pub fn set_shared_group(&mut self, inst: &str, group: &str, on: bool, cx: &mut Context<Self>) {
        self.update_settings(
            |st| {
                st.set_shared_group(inst, group, on);
                st.share_prompt_done = true;
            },
            cx,
        );
        self.sync_copies();
    }

    /// "Share all": every pack with every friend.
    pub fn share_all(&mut self, cx: &mut Context<Self>) {
        let insts: Vec<String> = self.instances.iter().filter(|i| !i.id.is_empty()).map(|i| i.id.clone()).collect();
        let friends: Vec<String> = self.mailbox_friends.iter().map(|f| f.id.clone()).collect();
        self.update_settings(
            |st| {
                st.share_with_all(&insts, &friends);
                st.share_prompt_done = true;
            },
            cx,
        );
    }

    pub fn dismiss_share_prompt(&mut self, cx: &mut Context<Self>) {
        self.update_settings(|st| st.share_prompt_done = true, cx);
    }

    /// Something waits in the Friends panel: a friend's pack changed since
    /// it was last open, or a group invitation. The title bar's dot.
    pub fn friends_news(&self) -> bool {
        if self.sync_status() == SyncStatus::Off {
            return false;
        }
        let seen = self.settings.friends_seen;
        self.mailbox_recipes.iter().any(|e| e.at > seen && !self.pack_hidden(e))
            || self.mailbox_groups.iter().any(|g| !g.me.joined)
    }

    /// The window came to the front: the friend list is read again soon if
    /// it hasn't been for a while (a safety net; the feed says when it
    /// changes).
    pub fn window_focused(&mut self) {
        self.friend_reads.focused(Instant::now());
    }

    /// The mailbox says when the friend list changes, so friends' changes
    /// show up right away. An older mailbox doesn't (it's read on a timer),
    /// and before the first answer nobody knows yet.
    pub fn friends_live(&self) -> bool {
        self.friend_reads.live()
    }

    /// The Friends panel was open: what's there now isn't new any more.
    /// A friend's own "2 new" stays until their page is opened, so anyone
    /// without a time of their own keeps the old one.
    pub fn mark_friends_seen(&mut self, cx: &mut Context<Self>) {
        let newest = self.mailbox_recipes.iter().map(|e| e.at).max().unwrap_or(0);
        if newest > self.settings.friends_seen {
            let old = self.settings.friends_seen;
            let ids: Vec<String> = self.mailbox_recipes.iter().map(|e| e.from.clone()).collect();
            self.update_settings_quietly(|st| {
                for id in ids {
                    st.friend_seen.entry(id).or_insert(old);
                }
                st.friends_seen = newest;
            });
            cx.notify();
        }
    }

    /// Changes to `id`'s packs newer than this are new to the player.
    pub fn friend_seen(&self, id: &str) -> u64 {
        self.settings.friend_seen.get(id).copied().unwrap_or(self.settings.friends_seen)
    }

    /// `id`'s page was open: their packs aren't new any more.
    pub fn mark_friend_seen(&mut self, id: &str, cx: &mut Context<Self>) {
        let newest = self.mailbox_recipes.iter().filter(|e| e.from == id).map(|e| e.at).max().unwrap_or(0);
        if newest > self.friend_seen(id) {
            let id = id.to_string();
            self.update_settings_quietly(|st| {
                st.friend_seen.insert(id, newest);
            });
            cx.notify();
        }
    }

    /// Hides a friend's pack from the panel until it changes again.
    pub fn hide_friend_pack(&mut self, e: &Event, cx: &mut Context<Self>) {
        let key = hidden_key(e);
        self.update_settings(
            |st| {
                // One entry per pack: an older change's is dropped.
                let pack = format!("{}/{}/", e.from, e.inst);
                st.friends_hidden.retain(|k| !k.starts_with(&pack));
                st.friends_hidden.push(key);
            },
            cx,
        );
    }

    pub fn pack_hidden(&self, e: &Event) -> bool {
        self.settings.friends_hidden.contains(&hidden_key(e))
    }

    /// Makes a group of some friends; each gets an invitation.
    pub fn create_group(&mut self, name: &str, members: Vec<String>, cx: &mut Context<Self>) {
        let name = name.trim().to_string();
        if name.is_empty() {
            return;
        }
        self.mailbox_do(
            move |mb| {
                mb.create_group(&name, &members)?;
                Ok(format!("Created {name}. Your friends get an invitation to join."))
            },
            |_, _| {},
            cx,
        );
    }

    pub fn rename_group(&mut self, id: &str, name: &str, cx: &mut Context<Self>) {
        let (id, name) = (id.to_string(), name.trim().to_string());
        if name.is_empty() {
            return;
        }
        self.mailbox_do(
            move |mb| {
                mb.edit_group(&id, Some(&name), &[], &[])?;
                Ok(String::new())
            },
            |_, _| {},
            cx,
        );
    }

    /// Invites friends into a group (owner only).
    pub fn add_to_group(&mut self, id: &str, members: Vec<String>, cx: &mut Context<Self>) {
        let (id, group) = (id.to_string(), self.group_name(id));
        let n = members.len();
        self.mailbox_do(
            move |mb| {
                mb.edit_group(&id, None, &members, &[])?;
                Ok(format!("Invited {n} friend{} to {group}.", if n == 1 { "" } else { "s" }))
            },
            |_, _| {},
            cx,
        );
    }

    /// Adds and takes out members without a notice of its own, for the
    /// Friends panel's drags and menus: their toast already says it and
    /// offers Undo. Errors still show.
    pub fn edit_members(&mut self, id: &str, add: Vec<String>, out: Vec<String>, cx: &mut Context<Self>) {
        let id = id.to_string();
        self.mailbox_do(
            move |mb| {
                mb.edit_group(&id, None, &add, &out)?;
                Ok(String::new())
            },
            |_, _| {},
            cx,
        );
    }

    /// Takes members out of a group (owner only); what came through it
    /// stops for them.
    pub fn remove_from_group(&mut self, id: &str, members: Vec<String>, cx: &mut Context<Self>) {
        let (id, group) = (id.to_string(), self.group_name(id));
        self.mailbox_do(
            move |mb| {
                mb.edit_group(&id, None, &[], &members)?;
                Ok(format!("Took them out of {group}."))
            },
            |_, _| {},
            cx,
        );
    }

    pub fn delete_group(&mut self, id: &str, cx: &mut Context<Self>) {
        let (id, group) = (id.to_string(), self.group_name(id));
        self.mailbox_do(
            move |mb| {
                mb.delete_group(&id)?;
                Ok(format!("Deleted {group}. Its packs stop getting changes. Everyone keeps their copies."))
            },
            |_, _| {},
            cx,
        );
    }

    /// Says yes to a group invitation.
    pub fn accept_group(&mut self, id: &str, cx: &mut Context<Self>) {
        let (id, group) = (id.to_string(), self.group_name(id));
        self.mailbox_do(
            move |mb| {
                mb.accept_group(&id)?;
                Ok(format!("Joined {group}."))
            },
            |_, _| {},
            cx,
        );
    }

    /// Leaves a group or turns its invitation down. Packs that came only
    /// through it stop updating; their instances stay.
    pub fn leave_group(&mut self, id: &str, cx: &mut Context<Self>) {
        let (id, group) = (id.to_string(), self.group_name(id));
        let joined = self.mailbox_groups.iter().any(|g| g.id == id && g.me.joined);
        self.mailbox_do(
            move |mb| {
                mb.leave_group(&id)?;
                Ok(if joined {
                    format!("Left {group}. Packs you got only from the group stop getting changes. Your copies stay.")
                } else {
                    String::new()
                })
            },
            |_, _| {},
            cx,
        );
    }

    /// "Keep everyone in step": a group pack another member follows is
    /// followed on this PC too. Turning it on follows what they follow now.
    pub fn set_in_step(&mut self, id: &str, on: bool, cx: &mut Context<Self>) {
        let (id, group) = (id.to_string(), self.group_name(id));
        self.mailbox_do(
            move |mb| {
                mb.set_in_step(&id, on)?;
                Ok(if on {
                    format!("{group}: your packs now stay the same as the group's.")
                } else {
                    format!("{group}: your packs won't follow the group any more. Packs you already have stay.")
                })
            },
            |_, _| {},
            cx,
        );
    }

    /// Whether the mailbox lets a group have one lead (an older one doesn't,
    /// and the choice stays hidden).
    pub fn groups_can_have_lead(&self) -> bool {
        self.mailbox.as_ref().is_some_and(|m| m.has_leads())
    }

    /// Owner only: whose changes to the group's packs count; empty: everyone's.
    pub fn set_group_lead(&mut self, id: &str, lead: &str, cx: &mut Context<Self>) {
        let (id, lead) = (id.to_string(), lead.to_string());
        self.mailbox_do(
            move |mb| {
                mb.set_lead(&id, &lead)?;
                Ok(String::new())
            },
            |_, _| {},
            cx,
        );
    }

    /// The group's lead, when that is someone else: their id and name.
    pub fn group_followed(&self, id: &str) -> Option<(String, String)> {
        let me = self.mailbox_id();
        let g = self.settings.friend_groups.iter().find(|g| g.id == id).filter(|g| g.follows(&me))?;
        let name = self
            .mailbox_groups
            .iter()
            .find(|x| x.id == id)
            .and_then(|x| x.members.iter().find(|m| m.id == g.lead))
            .map(|m| m.name.trim().to_string())
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| "the lead".into());
        Some((g.lead.clone(), name))
    }

    /// The same for the group the copy at `root` is in.
    pub fn lead_followed(&self, root: &Path) -> Option<String> {
        self.group_followed(&self.group_copy(root)?.group).map(|(_, name)| name)
    }

    /// Who leads each group is known as of the last event read. Until then
    /// nothing is sent to a group: it may have a lead now.
    pub(super) fn groups_fresh(&self) -> bool {
        self.groups_at.is_some() && !self.groups_due && !self.groups_reading
    }

    // ---- The rest of the store calls these -------------------------------

    /// Starts the mailbox account and its feed. Safe to call often.
    pub(super) fn start_mailbox(&mut self, cx: &mut Context<Self>) {
        if self._mailbox_watch.is_some() {
            return;
        }
        let url = self.settings.mailbox_url.trim().to_string();
        if url.is_empty() {
            return;
        }
        let (name, mc_id) = self.mailbox_profile();
        self._mailbox_watch = Some(cx.spawn(async move |this, cx| loop {
            let (u, n, m) = (url.clone(), name.clone(), mc_id.clone());
            let mb = cx
                .background_spawn(async move { Mailbox::load(&u, &n, &m) })
                .await;
            let mb = match mb {
                Ok(mb) => Arc::new(mb),
                Err(e) => {
                    this.update(cx, |s, cx| {
                        s.mailbox_error = Some(mailbox::says(&e));
                        cx.notify();
                    })
                    .ok();
                    cx.background_executor().timer(Duration::from_secs(30)).await;
                    continue;
                }
            };
            if this
                .update(cx, |s, cx| {
                    s.mailbox = Some(mb.clone());
                    s.mailbox_error = None;
                    s.friend_reads = FriendReads::default();
                    if mb.was_reset() {
                        // The service lost its data: friends are gone there,
                        // and its event numbers start over.
                        s.mailbox_seq = 0;
                        s.update_settings(
                            |st| {
                                st.mailbox_handled = 0;
                                st.group_copies.iter_mut().for_each(|c| c.relay_reset());
                            },
                            cx,
                        );
                        cx.emit(StoreEvent::Notice(
                            "Your friend list was lost. Invite your friends again with a new code.".into(),
                            true,
                        ));
                    }
                    cx.notify();
                })
                .is_err()
            {
                return;
            }
            // The last poll failed. The next one doesn't wait for news, so
            // the error goes as soon as the mailbox is back, not a quiet
            // minute later.
            let mut failed = false;
            loop {
                let got = this.update(cx, |s, _| (s.mailbox_seq, s.mailbox.clone(), s.friend_reads.waits_on()));
                let Ok((after, Some(mb2), fr)) = got else { return };
                let wait = if failed { 0 } else { 60 };
                let r = cx.background_spawn(async move { mb2.feed(after, wait, &fr) }).await;
                let back = std::mem::replace(&mut failed, r.is_err()) && !failed;
                match r {
                    Ok(mailbox::Feed { seq, events, friends }) => {
                        if this
                            .update(cx, |s, cx| {
                                s.mailbox_seq = seq.max(after);
                                s.mailbox_error = None;
                                if back {
                                    s.groups_failed = None;
                                }
                                s.mailbox_heard = true;
                                s.mailbox_checked = Some(unix_now());
                                // A changed friend list is read on the next
                                // publish tick (half a second).
                                s.friend_reads.heard(friends);
                                s.sync_feed_answered();
                                let handled = s.settings.mailbox_handled;
                                let newest = events.iter().map(|e| e.seq).max().unwrap_or(0);
                                for e in newest_codes_only(events) {
                                    // Each start reads the whole feed again
                                    // to list friends' packs; only newer
                                    // events show notices or act once.
                                    let fresh = e.seq > handled;
                                    s.mailbox_event(e, fresh, cx);
                                }
                                if newest > handled {
                                    s.update_settings(|st| st.mailbox_handled = newest, cx);
                                }
                                cx.notify();
                            })
                            .is_err()
                        {
                            return;
                        }
                    }
                    Err(e) => {
                        this.update(cx, |s, cx| {
                            s.mailbox_error = Some(mailbox::says(&e));
                            cx.notify();
                        })
                        .ok();
                        // The service forgot this PC: load the account again,
                        // which signs up once more.
                        if mailbox::unauthorized(&e) {
                            break;
                        }
                        cx.background_executor().timer(DOWN_RETRY).await;
                    }
                }
            }
        }));
        self.start_mailbox_publish(cx);
    }

    /// Friends & sync turned off: drops the account and feed (settings stay).
    pub(super) fn stop_mailbox(&mut self) {
        self.mailbox = None;
        self.mailbox_error = None;
        self.mailbox_heard = false;
        self.friend_reads = FriendReads::default();
        self.groups_due = true;
        self.groups_failed = None;
        self.mailbox_invites.clear();
        self._mailbox_watch = None;
        self._mailbox_publish = None;
    }

    /// A new instance following a friend's pack exists and its mods are
    /// going in: it's the follow from now on, even if that never finishes
    /// (`code` stays empty until it does, so the update shows waiting).
    pub(super) fn on_follow_made(&mut self, f: FollowedRecipe, cx: &mut Context<Self>) {
        let root = PathBuf::from(&f.root);
        // The install is still running on it; the tick leaves it alone.
        self.follow_applying.insert(root.clone());
        self.update_settings(
            |st| {
                st.followed_recipes.retain(|x| Path::new(&x.root) != root);
                st.followed_recipes.push(f);
            },
            cx,
        );
    }

    /// A new instance following a friend's pack was made.
    pub(super) fn on_followed(&mut self, f: FollowedRecipe, cx: &mut Context<Self>) {
        let root = PathBuf::from(&f.root);
        self.follow_applying.remove(&root);
        self.auto_following.remove(&format!("{}/{}", f.peer_id, f.inst));
        self.update_settings(
            |st| {
                st.followed_recipes.retain(|x| Path::new(&x.root) != root);
                st.followed_recipes.push(f);
            },
            cx,
        );
        self.sync_copies();
        self.name_left_out(&root);
        self.handle(Msg::installed(root, &[], None), cx);
    }

    /// Keeps the missing list of the pack followed at `root` true: a file
    /// that is here now (fetched by a later read of the group, or put in by
    /// hand) is taken off it. Then names what is still on it.
    pub(super) fn tidy_left_out(&mut self, root: &Path) {
        // Once the last pending browser download for a group copy lands, don't
        // keep showing Pull now's stale "CurseForge website" line for 2 min.
        if let Some(local) = self.group_copy(root).map(|c| c.local.clone())
            && self.group_pending(root).is_empty()
            && self.group_pulled.get(&local).is_some_and(|(t, _, _)| t.contains("CurseForge website"))
        {
            self.group_pulled.remove(&local);
        }
        let Some(f) = self.follow_at(root).filter(|f| !f.left_out.is_empty() || !f.failed.is_empty()) else { return };
        let mut now = f.clone();
        if self.instance(root).is_some_and(|inst| hopper::leftout::drop_here(&mut now, inst)) {
            self.update_settings_quietly(|st| {
                for f in st.followed_recipes.iter_mut().filter(|f| Path::new(&f.root) == root) {
                    f.left_out = now.left_out.clone();
                    f.failed = now.failed.clone();
                }
            });
        }
        self.name_left_out(root);
    }

    /// Looks up the names of the mods whose files failed to come in for the
    /// pack followed at `root`: one question per mod site for all of them,
    /// off the UI thread, and the answer is saved with the row so it is
    /// asked once. A file the site didn't name is asked about again after
    /// [`NAME_AGAIN`], when something next touches the list.
    pub fn name_left_out(&mut self, root: &Path) {
        let Some(f) = self.follow_at(root) else { return };
        let now = std::time::Instant::now();
        let mut ask = Vec::new();
        for e in hopper::leftout::unnamed(f) {
            let Some(k) = hopper::leftout::key(&e) else { continue };
            if self.left_out_asked.get(&k).is_some_and(|at| now.duration_since(*at) < NAME_AGAIN) {
                continue;
            }
            ask.push((k, e));
        }
        if ask.is_empty() {
            return;
        }
        let entries: Vec<hopper::sharecode::Entry> = ask.iter().map(|(_, e)| e.clone()).collect();
        for (k, _) in ask {
            self.left_out_asked.insert(k, now);
        }
        let (tx, root) = (self.tx.clone(), root.to_path_buf());
        std::thread::spawn(move || {
            let names = hopper::leftout::lookup(&entries);
            if !names.is_empty() {
                let _ = tx.send(Msg::LeftOutNamed(root, names));
            }
        });
    }

    /// The names [`Store::name_left_out`] asked for came back.
    pub(super) fn on_left_out_named(&mut self, root: PathBuf, names: HashMap<String, String>, cx: &mut Context<Self>) {
        self.update_settings_quietly(|st| {
            for f in st.followed_recipes.iter_mut().filter(|f| Path::new(&f.root) == root) {
                hopper::leftout::set_names(f, &names);
            }
        });
        cx.notify();
    }

    /// A followed pack's code was applied at its root.
    pub(super) fn on_recipe_applied(&mut self, r: RecipeApplied, cx: &mut Context<Self>) {
        let RecipeApplied { root, code, held, declined, pruned_from, missing, checked } = r;
        self.follow_applying.remove(&root);
        // It worked: the failed tries before it are done with.
        if let Some(old) = self.follow_retry.remove(&root) {
            self.jobs.dismiss(old.job);
        }
        // The player answered about mods from other sources while this ran
        // by itself: apply again with their answer.
        let answer = match self.pending_follow.remove(&root) {
            Some(Some(skip)) if declined.is_none() => Some(skip),
            _ => None,
        };
        self.update_settings(
            |st| {
                for f in st.followed_recipes.iter_mut().filter(|f| Path::new(&f.root) == root) {
                    f.code = code.clone();
                    f.held = held.clone();
                    if let Some(d) = &declined {
                        f.declined = d.clone();
                    }
                    // Some files didn't come in: the code kept says so (it
                    // is what the group copy starts from), and the follow
                    // names them. The newest code seen stays newer only if
                    // a code arrived meanwhile; else it's this one, so
                    // nothing counts as waiting and this isn't applied
                    // again and again.
                    if let Some(full) = &pruned_from
                        && f.seen == *full
                    {
                        f.seen = code.clone();
                    }
                    // The files that failed are listed as that, and one
                    // listed before that came in this time is taken off.
                    if checked {
                        hopper::leftout::applied(f, pruned_from.as_ref().unwrap_or(&code), &missing);
                    }
                }
            },
            cx,
        );
        // A group pack's first version is in: from now on it syncs both ways.
        self.sync_copies();
        self.handle(Msg::InstanceChanged(root.clone()), cx);
        if let Some(skip) = answer
            && let Some(f) = self.follow_at(&root).cloned()
        {
            self.apply_follow(root, f.seen.clone(), format!("Updating from {}'s {}", f.peer_name, f.name), Some(skip), cx);
        }
    }

    /// Applying a followed pack's code failed: said once, shown on its row,
    /// and tried again after a while (unless trying again can't help).
    pub(super) fn on_recipe_failed(&mut self, root: PathBuf, code: String, e: anyhow::Error, job: u64, cx: &mut Context<Self>) {
        self.follow_applying.remove(&root);
        let prev = self.follow_retry.get(&root);
        // One failed task per follow on the task list, the newest.
        if let Some(p) = prev.filter(|p| p.job != job) {
            self.jobs.dismiss(p.job);
        }
        let r = hopper::recipe::Retry::failed(prev, &code, &e, job, Instant::now());
        log::warn!("applying a followed pack at {}: {e:#} (try {})", root.display(), r.failures);
        if r.limited.is_some() {
            self.tell_github_limit(&r, cx);
        } else if r.tell
            && let Some(f) = self.follow_at(&root)
        {
            let local = self.instance(&root).map(|i| i.name.clone()).unwrap_or_else(|| f.name.clone());
            let who = if f.peer_name.is_empty() { "your friend" } else { &f.peer_name };
            let again = if r.next.is_some() { " Hopper tries again in a moment." } else { "" };
            cx.emit(StoreEvent::Notice(format!("Couldn't update {local} with {who}'s changes. {}{again}", r.error), true));
        }
        self.follow_retry.insert(root, r);
        cx.notify();
    }

    /// Says GitHub's rate limit once until it resets, however many packs
    /// and retries it holds up.
    fn tell_github_limit(&mut self, r: &hopper::recipe::Retry, cx: &mut Context<Self>) {
        let now = Instant::now();
        if self.github_limit_told.is_some_and(|t| now < t) {
            return;
        }
        self.github_limit_told = r.limited;
        cx.emit(StoreEvent::GitHubLimited(r.error.clone()));
    }

    /// Why the last automatic update of the follow at `root` failed, and
    /// whether Hopper tries again by itself.
    pub fn follow_error(&self, root: &Path) -> Option<(&str, bool)> {
        let f = self.follow_at(root)?;
        let r = self.follow_retry.get(root).filter(|r| f.waiting() && (r.code == f.seen || r.waits_for_limit(Instant::now())))?;
        Some((r.error.as_str(), r.next.is_some()))
    }

    /// Followed packs Hopper stopped updating by itself (the same failure
    /// too many times), with one line each for the Friends panel:
    /// (instance root, what happened).
    pub fn given_up(&self) -> Vec<(PathBuf, String)> {
        let mut out = Vec::new();
        for (root, r) in &self.follow_retry {
            let Some(f) = self.follow_at(root).filter(|f| r.gave_up && f.waiting() && r.code == f.seen) else { continue };
            let name =self.instance(root).map(|i| i.name.clone()).unwrap_or_else(|| f.name.clone());
            let who = if f.peer_name.is_empty() { "your friend" } else { &f.peer_name };
            out.push((root.clone(), format!("Hopper stopped trying to update {name} with {who}'s changes. {}", r.error)));
        }
        out.extend(self.given_up_preview.iter().cloned());
        out.sort_by(|a, b| a.1.cmp(&b.1));
        out
    }

    /// `--dialog given-up`: a sample line for the Friends panel, to check
    /// its layout without a pack that keeps failing. Try again clears it.
    pub fn preview_given_up(&mut self, root: PathBuf, cx: &mut Context<Self>) {
        let t = "Hopper stopped trying to update Mia's Skyblock with the group's changes. The mod sites wouldn't give Hopper that file.";
        self.given_up_preview = vec![(root, t.to_string())];
        cx.notify();
    }

    /// "Try again" on a pack Hopper stopped updating by itself: its failed
    /// tries are forgotten and it's tried now, as after a restart.
    pub fn try_follow_again(&mut self, root: &Path, cx: &mut Context<Self>) {
        if let Some(r) = self.follow_retry.remove(root) {
            self.jobs.dismiss(r.job);
        }
        self.given_up_preview.retain(|(p, _)| p != root);
        self.follow_tick(cx);
        cx.notify();
    }

    /// Whether the follow at `root` is being updated now, or will be as
    /// soon as another task on it ends or its game finishes launching.
    pub fn follow_updating(&self, root: &Path) -> bool {
        self.follow_applying.contains(root)
            || self.follow_at(root).is_some_and(|f| f.waiting() && !self.kept_by_group(f) && self.follow_error(root).is_none())
    }

    /// A pack kept both ways with a group: its changes come in mod by mod
    /// through the sync core, so the follow's newest code is never applied
    /// by the tick and must not read as a change on its way.
    fn kept_by_group(&self, f: &FollowedRecipe) -> bool {
        in_group_copies(&self.settings.group_copies, f)
    }

    /// An instance was deleted in Hopper: what it followed stops (and a
    /// group pack isn't followed again by keeping the group in step).
    pub(super) fn forget_follows(&mut self, root: &Path) {
        let r = root.to_string_lossy().into_owned();
        self.forget_follow_state(root);
        self.update_settings_quietly(|st| {
            st.stop_following(&r);
        });
        self.sync_copies();
    }

    fn forget_follow_state(&mut self, root: &Path) {
        self.pending_follow.remove(root);
        self.follow_applying.remove(root);
        if let Some(r) = self.follow_retry.remove(root) {
            self.jobs.dismiss(r.job);
        }
    }

    /// A task changing the instance, or its game launching (reading the
    /// mods folder): a follow waits. A running game doesn't stop it, as with
    /// Update mods: the changes load on the game's next start, the Mods tab
    /// says so, and a jar the game holds open changes once it lets go
    /// (`hopper::locked`).
    pub(super) fn follow_busy(&self, root: &Path) -> bool {
        self.is_busy(root) || self.is_launching(root)
    }

    /// Applies every follow whose newest code isn't applied yet and can be
    /// now: a code that just came, one that waited for a task to end or a
    /// launch, one Hopper was closed before applying (on start), and
    /// failed tries once their wait is over (`hopper::recipe::due`). Runs
    /// on the store's wake-ups and twice a second while friends sync runs.
    pub(super) fn follow_tick(&mut self, cx: &mut Context<Self>) {
        let now = Instant::now();
        let due: Vec<FollowedRecipe> = self
            .settings
            .followed_recipes
            .iter()
            .filter(|f| {
                let root = Path::new(&f.root);
                // A pack from the feed, or one the player asked to update
                // (a PC on the network, which only updates on request).
                let ours = self.pending_follow.contains_key(root)
                    || self.mailbox_recipes.iter().any(|e| f.matches(&e.from, &e.inst, &e.key));
                ours && !self.follow_applying.contains(root)
                    // Kept both ways with a group: changes come mod by mod.
                    && !self.kept_by_group(f)
                    && hopper::recipe::due(f, self.follow_retry.get(root), self.follow_busy(root), now)
                    // An instance deleted outside Hopper has nothing to update.
                    && root.is_dir()
            })
            .cloned()
            .collect();
        for f in due {
            let root = PathBuf::from(&f.root);
            let skip = self.pending_follow.remove(&root).flatten();
            self.apply_follow(root, f.seen.clone(), format!("Updating from {}'s {}", f.peer_name, f.name), skip, cx);
        }
        // Required mods the packs lack: read once a copy appears (later
        // reads follow the mods folder changing).
        self.seed_group_needs();
    }

    // ---- Group packs kept both ways ---------------------------------------

    /// Pending browser-download files at `root` that belong to this group copy.
    pub fn group_pending(&self, root: &Path) -> Vec<hopper::modpack::Pending> {
        self.sync_group_pending(root)
    }

    /// How this PC's copy of the group pack at `root` stands with the group
    /// (`hopper::groupstatus`), or `None` when it isn't a group copy.
    pub fn group_status(&self, root: &Path) -> Option<hopper::groupstatus::Status> {
        if let Some(s) = self.sync_chip(root, matches!(self.sync_status(), SyncStatus::Ok)) {
            return Some(s);
        }
        // A copy the sync core hasn't taken up yet (it starts once the
        // instance and the group are known).
        self.group_copy(root)?;
        Some(hopper::groupstatus::Status::Checking)
    }

    /// Pull now is checking the group or taking its changes in.
    pub fn group_pulling(&self, root: &Path) -> bool {
        self.group_copy(root).is_some_and(|c| self.group_pulling.contains_key(&c.local))
    }

    /// What the last Pull now at `root` did (and whether it reads as a
    /// problem), for a couple of minutes after.
    pub fn group_pulled(&self, root: &Path) -> Option<(&str, bool)> {
        let c = self.group_copy(root)?;
        let (text, bad, at) = self.group_pulled.get(&c.local)?;
        (at.elapsed() < Duration::from_secs(120)).then_some((text.as_str(), *bad))
    }

    /// "Pull now": asks the group for everyone's latest state and takes in
    /// what waits (the sync core says what it did, or why it couldn't).
    pub fn pull_group_now(&mut self, root: &Path, cx: &mut Context<Self>) {
        let Some(c) = self.group_copy(root).cloned() else { return };
        if self.is_sync_copy(root) && !self.group_pulling.contains_key(&c.local) {
            self.sync_pull(root, cx);
        }
    }

    /// "Try again" on a copy that couldn't reach the group or take a change
    /// in: the sync core looks again now.
    pub fn recheck_group(&mut self, root: &Path, cx: &mut Context<Self>) {
        if self.is_sync_copy(root) {
            self.sync_tick(cx);
            cx.notify();
        }
    }

    /// `--dialog sync-chip --state NAME`: made-up sync chips in the hero (a
    /// group's, a server's, both), see `sync_chip::PREVIEWS`; `cycle` walks
    /// through all of them.
    pub fn preview_sync_chip(&mut self, state: &str, cx: &mut Context<Self>) {
        let names = crate::sync_chip::PREVIEWS;
        if state != "cycle" {
            self.sync_chip_preview = Some(state.to_string());
            cx.notify();
            return;
        }
        // Every state in turn, each held `HOPPER_CHIP_CYCLE_MS` (2.5 s); the
        // name in play is written to `chip-state.txt` in the data folder.
        let ms: u64 = std::env::var("HOPPER_CHIP_CYCLE_MS").ok().and_then(|v| v.parse().ok()).unwrap_or(2500);
        cx.spawn(async move |this, cx| {
            let mut i = 0usize;
            loop {
                let name = names[i % names.len()].to_string();
                i += 1;
                let ok = this
                    .update(cx, |s, cx| {
                        s.sync_chip_preview = Some(name.clone());
                        if let Some(dir) = hopper::paths::dirs() {
                            std::fs::write(dir.data_dir().join("chip-state.txt"), &name).ok();
                        }
                        cx.notify();
                    })
                    .is_ok();
                if !ok {
                    return;
                }
                cx.background_executor().timer(Duration::from_millis(ms)).await;
            }
        })
        .detach();
    }

    /// The copy of a group pack at `root`, when it is kept both ways.
    pub fn group_copy(&self, root: &Path) -> Option<&PackCopy> {
        let id = &self.instance(root)?.id;
        if id.is_empty() {
            return None;
        }
        self.settings.group_copies.iter().find(|c| &c.local == id)
    }

    /// Who in the group changed this mod last, when it wasn't this PC:
    /// "Turned off by Mia".
    pub fn group_mark(&self, root: &Path, a: &hopper::instances::Addon) -> Option<String> {
        if !self.is_sync_copy(root) {
            return None;
        }
        // Kept only on this PC: what others did to it didn't happen here.
        if self.instance(root).is_some_and(|i| hopper::onlyhere::is_kept(i, a)) {
            return None;
        }
        self.sync_mark(root, a)
    }

    /// Who in the group locked (or unlocked) this mod last, when it wasn't
    /// this PC: "Locked by Mia". Not when the mod isn't locked here since.
    pub fn group_lock_mark(&self, root: &Path, a: &hopper::instances::Addon) -> Option<String> {
        self.is_sync_copy(root).then(|| self.sync_lock_mark(root, a)).flatten()
    }

    /// Keeps the list of group packs kept both ways matching what is
    /// shared and followed here. A member's copy that stopped is taken
    /// back from the group, so nobody keeps getting an old version of it.
    pub(super) fn sync_copies(&mut self) {
        let mut copies = self.settings.group_copies.clone();
        let recipes = &self.mailbox_recipes;
        let gone = groupkey::reconcile(&mut copies, &self.settings, |f| {
            recipes
                .iter()
                .find(|e| f.matches(&e.from, &e.inst, &e.key))
                .map(|e| e.groups.clone())
                .unwrap_or_default()
        });
        // Shared settings that came before this copy was set up: members'
        // (kept when they arrived) and the sharer's (in the feed's list).
        let me = self.mailbox_id();
        let mut late: Vec<Event> = Vec::new();
        for c in copies.iter().filter(|c| c.local != c.inst) {
            let new = !self.settings.group_copies.iter().any(|o| o.local == c.local && o.inst == c.inst);
            let strays: Vec<Event> = self.group_strays.iter().filter(|((_, i), _)| *i == c.inst).map(|(_, e)| e.clone()).collect();
            for e in strays {
                self.group_strays.remove(&(e.from.clone(), e.inst.clone()));
                late.push(e);
            }
            if new {
                late.extend(self.mailbox_recipes.iter().filter(|e| e.inst == c.inst && e.from != me && !e.configs.is_empty()).cloned());
            }
        }
        if copies != self.settings.group_copies {
            self.update_settings_quietly(|st| st.group_copies = copies);
        }
        // Not from members whose changes wait for the player.
        for e in late.iter().filter(|e| self.takes_from(&e.inst, &e.from)).cloned().collect::<Vec<_>>() {
            let taken = self.take_configs(&e);
            self.cfg.unsaid.extend(taken);
        }
        let back: Vec<PackCopy> = gone.into_iter().filter(|c| c.local != c.inst).collect();
        if !back.is_empty()
            && let Some(mb) = self.mailbox.clone()
        {
            std::thread::spawn(move || {
                for c in back {
                    if let Err(e) = mb.revoke(&c.inst, &[], &[c.group.clone()], "unshared") {
                        log::warn!("taking back this PC's copy of a group pack: {e:#}");
                    }
                }
            });
        }
    }

    /// A member's settings-only recipe of a group pack arrived: its shared
    /// settings go into this PC's copy of the pack (kept until the copy
    /// exists, when it doesn't yet).
    fn got_copy(&mut self, e: Event, cx: &mut Context<Self>) {
        if e.from == self.mailbox_id() {
            return;
        }
        if e.code != CARRIER_CODE {
            self.sync_legacy_copy(&e, cx);
        }
        if !self.settings.group_copies.iter().any(|c| c.inst == e.inst) {
            let k = (e.from.clone(), e.inst.clone());
            if self.group_strays.get(&k).is_none_or(|x| x.seq < e.seq) {
                self.group_strays.insert(k, e);
            }
            return;
        }
        // A member whose changes wait for the player: their shared
        // settings wait with them ("Pull from" takes both).
        if self.takes_from(&e.inst, &e.from) {
            let taken = self.take_configs(&e);
            self.say_taken(taken, cx);
        }
    }

    // ---- Inside ----------------------------------------------------------

    pub(super) fn mailbox_or_say(&self, cx: &mut Context<Self>) -> Option<Arc<Mailbox>> {
        if self.mailbox.is_none() {
            let text = match self.sync_status() {
                SyncStatus::Off => "Turn on friends first.".to_string(),
                SyncStatus::Down(e) => e,
                _ => "Still connecting. Try again in a moment.".to_string(),
            };
            cx.emit(StoreEvent::Notice(text, true));
        }
        self.mailbox.clone()
    }

    /// Runs a mailbox call off the UI thread: its text (if any) becomes a
    /// notice, `after` runs on success, a failure is said plainly. Groups
    /// are read again afterwards, as most calls change them.
    fn mailbox_do(
        &mut self,
        work: impl FnOnce(&Mailbox) -> anyhow::Result<String> + Send + 'static,
        after: impl FnOnce(&mut Store, &mut Context<Store>) + 'static,
        cx: &mut Context<Self>,
    ) {
        let Some(mb) = self.mailbox_or_say(cx) else { return };
        cx.spawn(async move |this, cx| {
            let r = cx.background_spawn(async move { work(&mb) }).await;
            this.update(cx, |s, cx| {
                match r {
                    Ok(text) => {
                        after(s, cx);
                        if !text.is_empty() {
                            cx.emit(StoreEvent::Notice(text, false));
                        }
                    }
                    Err(e) => cx.emit(StoreEvent::Notice(mailbox::says(&e), true)),
                }
                s.groups_due = true;
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn friend_name(&self, id: &str) -> String {
        self.mailbox_friends
            .iter()
            .find(|f| f.id == id)
            .map(|f| f.name.clone())
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| "them".into())
    }

    pub(super) fn group_name(&self, id: &str) -> String {
        self.mailbox_groups
            .iter()
            .find(|g| g.id == id)
            .map(|g| g.name.clone())
            .unwrap_or_else(|| "the group".into())
    }

    /// One event from the feed. `fresh`: not acted on before (see
    /// `Settings::mailbox_handled`).
    fn mailbox_event(&mut self, e: Event, fresh: bool, cx: &mut Context<Self>) {
        match e.kind() {
            // A friend's sync packet for a group copy (`sync_engine`).
            Kind::Recipe if e.inst.starts_with(super::sync_engine::PREFIX) => self.sync_receive(e, cx),
            Kind::Recipe => self.got_recipe(e, cx),
            Kind::Revoke => self.got_revoke(e, fresh, cx),
            // Read the groups again; keeping in step happens there.
            Kind::Group | Kind::GroupFollow => self.groups_due = true,
            Kind::Joined if fresh => self.got_joined(e, cx),
            Kind::Unfriended => {
                let who = if e.from_name.is_empty() { "A friend".to_string() } else { e.from_name.clone() };
                let packs = lost_packs(self.shares_group_packs(&e.from), "stay on your PC but won't change any more.");
                self.lost_friend(&e.from, cx);
                if fresh {
                    cx.emit(StoreEvent::Notice(format!("{who} removed you as a friend. {packs}"), false));
                }
            }
            Kind::Joined | Kind::Other => {}
        }
    }

    /// A friend's pack, new or changed: listed, and applied on every
    /// instance here that follows it.
    fn got_recipe(&mut self, e: Event, cx: &mut Context<Self>) {
        if e.key == groupkey::COPY_KEY {
            self.got_copy(e, cx);
            return;
        }
        // One entry per pack; one from before ids (its folder name) is the
        // same pack.
        self.mailbox_recipes.retain(|x| {
            !(x.from == e.from && (x.inst == e.inst || (!e.key.is_empty() && x.inst.eq_ignore_ascii_case(&e.key))))
        });
        self.mailbox_recipes.push(e.clone());
        if self.mailbox_recipes.len() > RECIPES_KEPT {
            self.mailbox_recipes.remove(0);
        }
        self.update_settings_quietly(|st| {
            for ix in st.followers(&e.from, &e.inst, &e.key) {
                let f = &mut st.followed_recipes[ix];
                // A follow from before ids learns the id here.
                f.inst = e.inst.clone();
                f.name = e.name.clone();
                if !e.from_name.is_empty() {
                    f.peer_name = e.from_name.clone();
                }
                // Only what the sharer said is replaced: a download that
                // failed here stays listed while the pack has that file.
                hopper::leftout::sharer_said(f, &e.code, &e.left_out);
                f.at = e.at;
                // Shared again after it stopped.
                f.ended.clear();
                f.seen = e.code.clone();
            }
        });
        // A file the list still names may be here by now.
        let roots: Vec<PathBuf> =
            self.settings.followers(&e.from, &e.inst, &e.key).into_iter().map(|ix| PathBuf::from(&self.settings.followed_recipes[ix].root)).collect();
        for root in roots {
            self.tidy_left_out(&root);
        }
        // A group pack kept both ways takes its sharer's changes through the
        // sync core; only the shared mod settings ride on this recipe.
        self.sync_copies();
        if self.settings.group_copies.iter().any(|c| c.inst == e.inst && c.local != c.inst) {
            let taken = self.take_configs(&e);
            self.say_taken(taken, cx);
        }
        // Applied by the tick, which also catches a code seen before but
        // never applied (Hopper closed first, or the apply failed).
        self.follow_tick(cx);
    }

    /// A friend stopped sharing a pack with this PC (or one of the ways it
    /// came here went). Once no way is left it leaves the list, and what
    /// follows it here stays at its last version.
    fn got_revoke(&mut self, e: Event, fresh: bool, cx: &mut Context<Self>) {
        let mut gone = true;
        if let Some(ix) = self.mailbox_recipes.iter().position(|x| x.from == e.from && x.inst == e.inst) {
            gone = drop_ways(&mut self.mailbox_recipes[ix], &e);
            if gone {
                self.mailbox_recipes.remove(ix);
            }
        }
        if gone {
            self.end_follows(&e.from, &e.inst, &e.reason, fresh, cx);
        }
    }

    /// Marks the follows of a pack that won't change any more, and says so.
    fn end_follows(&mut self, from: &str, inst: &str, reason: &str, fresh: bool, cx: &mut Context<Self>) {
        let mut ended: Vec<(String, String)> = Vec::new();
        self.update_settings_quietly(|st| {
            for ix in st.followers(from, inst, "") {
                let f = &mut st.followed_recipes[ix];
                if f.ended.is_empty() {
                    f.ended = reason.to_string();
                    ended.push((f.peer_name.clone(), f.name.clone()));
                }
            }
        });
        if !fresh || reason == "unfriended" {
            return;
        }
        for (who, pack) in ended {
            let who = if who.is_empty() { "Your friend".to_string() } else { who };
            let what = match reason {
                "deleted" => format!("{who} deleted {pack}."),
                "left_group" => format!("{who}'s {pack} isn't shared with you any more."),
                _ => format!("{who} stopped sharing {pack}."),
            };
            cx.emit(StoreEvent::Notice(format!("{what} Your copy stays on your PC but won't change any more."), false));
        }
    }

    /// Someone joined with this PC's invite. One that named a pack shares
    /// it with them, so they follow it.
    fn got_joined(&mut self, e: Event, cx: &mut Context<Self>) {
        let who = if e.from_name.is_empty() { "A friend".to_string() } else { e.from_name.clone() };
        let pack = (!e.inst.is_empty())
            .then(|| self.instances.iter().find(|i| i.id == e.inst))
            .flatten()
            .map(|i| i.name.clone());
        match pack {
            Some(name) => {
                let (inst, from) = (e.inst.clone(), e.from.clone());
                self.update_settings(|st| st.set_shared(&inst, &from, true), cx);
                cx.emit(StoreEvent::Notice(format!("{who} joined with your code and now gets your changes to {name}."), false));
            }
            None => cx.emit(StoreEvent::Notice(format!("{who} is now your friend."), false)),
        }
        self.drop_invite(&e.inst);
    }

    /// Whether a pack of this friend's still comes here once they aren't a
    /// friend any more: through a group someone else made (the service takes
    /// them, or this PC, out of the ones either of the two made).
    fn shares_group_packs(&self, id: &str) -> bool {
        let me = self.mailbox_id();
        let stays = |gid: &String| self.settings.friend_groups.iter().any(|g| g.id == *gid && g.owner != id && g.owner != me && g.members.iter().any(|m| m == id));
        self.mailbox_recipes.iter().any(|r| r.from == id && r.groups.iter().any(stays))
    }

    /// A friend is gone (removed here or there): their direct shares stop,
    /// and this PC's shares with them are dropped.
    fn lost_friend(&mut self, id: &str, cx: &mut Context<Self>) {
        self.mailbox_friends.retain(|f| f.id != id);
        self.update_settings_quietly(|st| {
            st.shared_with.retain(|s| s.friend != id);
            st.mailbox_sent.retain(|s| s.friend != id);
        });
        let mut gone = Vec::new();
        self.mailbox_recipes.retain_mut(|r| {
            if r.from != id {
                return true;
            }
            r.direct = false;
            if r.groups.is_empty() {
                gone.push(r.inst.clone());
                return false;
            }
            true
        });
        for inst in gone {
            self.end_follows(id, &inst, "unfriended", false, cx);
        }
    }

    /// The relay's groups: kept for the screen, and this PC's copy of the
    /// ones it's in updated (shares with groups it left go). Then keeps the
    /// in-step groups in step.
    fn got_groups(&mut self, groups: Vec<Group>, cx: &mut Context<Self>) {
        let mine: Vec<FriendGroup> = groups
            .iter()
            .filter(|g| g.me.joined)
            .map(|g| FriendGroup {
                id: g.id.clone(),
                name: g.name.clone(),
                members: g.members.iter().filter(|m| m.joined).map(|m| m.id.clone()).collect(),
                owner: g.owner.clone(),
                in_step: g.me.in_step,
                // This PC's own choices: `set_friend_groups` keeps them.
                stopped: Vec::new(),
                owner_only: false,
                lead: g.lead.clone(),
                lead_seq: g.lead_seq,
            })
            .collect();
        let left: Vec<String> = self
            .settings
            .friend_groups
            .iter()
            .filter(|g| !mine.iter().any(|m| m.id == g.id))
            .map(|g| g.id.clone())
            .collect();
        self.update_settings_quietly(|st| {
            st.set_friend_groups(mine);
        });
        // The relay sends revokes for these too; this covers a feed that
        // dropped them.
        for gid in &left {
            let ends: Vec<(String, String)> = self
                .mailbox_recipes
                .iter()
                .filter(|r| r.groups.contains(gid) && !r.direct && r.groups.len() == 1)
                .map(|r| (r.from.clone(), r.inst.clone()))
                .collect();
            for r in &mut self.mailbox_recipes {
                r.groups.retain(|g| g != gid);
            }
            self.mailbox_recipes.retain(|r| r.direct || !r.groups.is_empty());
            for (from, inst) in ends {
                self.end_follows(&from, &inst, "left_group", false, cx);
            }
        }
        if groups != self.mailbox_groups {
            self.mailbox_groups = groups;
            cx.notify();
        }
        self.sync_copies();
        self.keep_in_step(cx);
    }

    /// For each group kept in step: every group pack a member follows that
    /// this PC hasn't followed, or said Not now to, is offered once with
    /// Get / Not now (`groupkey::to_follow`). Nothing is downloaded until
    /// the player says so: a whole modpack can be gigabytes.
    fn keep_in_step(&mut self, cx: &mut Context<Self>) {
        // `pack_offered` covers an offer still up (or closed) this run;
        // `auto_following` the minutes before a new instance exists. From
        // then on the follow is in settings, and Not now in `stopped`.
        let todo = groupkey::to_follow(&self.settings, &self.mailbox_groups, &self.mailbox_recipes, &self.mailbox_id(), |k| {
            self.auto_following.contains(k) || self.pack_offered.contains(k)
        });
        for (e, gid, _) in todo {
            self.pack_offered.insert(format!("{}/{}", e.from, e.inst));
            let mut req = FollowReq::of(&e);
            if req.peer_name.is_empty() {
                req.peer_name = self.friend_name(&e.from);
            }
            let text = format!("{} shared {}. Get it?", req.who(), req.pack());
            cx.emit(StoreEvent::PackOffer { e: Box::new(e), group: gid, text });
        }
    }

    /// Not now on a new group pack's offer: it isn't offered again, as if
    /// this PC had stopped following it.
    pub fn not_now_pack(&mut self, from: &str, inst: &str, group: &str, cx: &mut Context<Self>) {
        let key = format!("{from}/{inst}");
        self.update_settings(
            |st| {
                for g in st.friend_groups.iter_mut().filter(|g| g.id == group) {
                    if !g.stopped.contains(&key) {
                        g.stopped.push(key.clone());
                    }
                }
            },
            cx,
        );
    }

    /// Starts following. `skip`: the player's answer about mods from other
    /// sources, or None when nobody was asked (then `auto_skip`). `group`:
    /// the group kept in step that followed it.
    fn follow(&mut self, req: FollowReq, target: FollowTarget, skip: Option<Vec<Pin>>, group: &str, cx: &mut Context<Self>) {
        let title = format!("Following {}'s {}", req.who(), req.pack());
        let asked = skip.is_some();
        match target {
            FollowTarget::Existing(root) => {
                let local = self.instance(&root).map(|i| i.id.clone()).unwrap_or_default();
                // What was applied there before stays until this applies,
                // so a failed apply still shows the update waiting.
                let (before, said) = self.follow_at(&root).map(|f| (f.code.clone(), f.declined.clone())).unwrap_or_default();
                let f = req.recipe(&root, &local, &before, group, skip.as_deref().map_or(said, declined));
                self.update_settings(
                    |st| {
                        st.followed_recipes.retain(|x| Path::new(&x.root) != root);
                        st.followed_recipes.push(f);
                    },
                    cx,
                );
                self.apply_follow(root, req.code.clone(), title, skip, cx);
            }
            FollowTarget::New => {
                let share = match hopper::sharecode::decode(&req.code) {
                    Ok(s) => s,
                    Err(e) => {
                        cx.emit(StoreEvent::Notice(format!("{e:#}"), true));
                        return;
                    }
                };
                // Only what the player said counts as an answer: the rest is
                // still asked about.
                let said = skip.as_deref().map(declined).unwrap_or_default();
                let skip = skip.unwrap_or_else(|| {
                    let pins = hopper::sources::carry::to_ask(hopper::sharecode::pins(&share), &[]);
                    hopper::sources::carry::auto_skip(&pins, self.settings.allow_sources)
                });
                let (share, note) = hopper::sharecode::without(&share, &skip);
                let base = PathBuf::from(&self.settings.instances_root);
                let f = req.recipe(Path::new(""), "", &req.code, group, said);
                // Reached through a group: its copy starts from the code kept
                // below, so only what landed may be in it.
                let bound = !group.is_empty() || !req.groups.is_empty();
                let (full, left_to_ask) = (req.code.clone(), skip.clone());
                let (tx, wake) = (self.tx.clone(), self.wake.clone());
                self.spawn_job(title, move |job| {
                    job.announce();
                    // The follow is recorded as soon as the instance exists,
                    // with nothing applied yet: if putting the mods in fails,
                    // is cancelled or Hopper closes first, the follow finishes
                    // into this instance later instead of a new copy.
                    let mut made: Option<PathBuf> = None;
                    let r = hopper::sharecode::install_share_then(&base, &share, job, |inst| {
                        made = Some(inst.root.clone());
                        let started = FollowedRecipe {
                            root: inst.root.to_string_lossy().into_owned(),
                            local: inst.id.clone(),
                            code: String::new(),
                            ..f.clone()
                        };
                        let _ = tx.send(Msg::FollowMade(Box::new(started)));
                        wake();
                    });
                    let inst = match (r, made) {
                        (Ok(inst), _) => inst,
                        // Shown on the follow and tried again like a failed
                        // update; the task keeps the same text.
                        (Err(e), Some(root)) => {
                            let text = format!("{e:#}");
                            let _ = tx.send(Msg::InstanceChanged(root.clone()));
                            let _ = tx.send(Msg::RecipeFailed(root, f.code.clone(), e, job.id()));
                            return Err(anyhow::anyhow!(text));
                        }
                        (Err(e), None) => return Err(e),
                    };
                    job.detail(format!("Installed {}", inst.name));
                    if let Some(n) = note {
                        job.note(n);
                    }
                    let mut f = f;
                    if bound {
                        // The follow's code is what the group copy starts
                        // from: the files that didn't come in (and the mods
                        // left out for their source) aren't in it, so they
                        // show as changes later and go in then.
                        let a = hopper::recipe::applied_code(&inst, &full, &left_to_ask, job);
                        hopper::leftout::applied(&mut f, &full, &a.failed);
                        if a.code != full {
                            f.seen = a.code.clone();
                            f.code = a.code;
                        }
                    }
                    Ok(Msg::Followed(Box::new(FollowedRecipe {
                        root: inst.root.to_string_lossy().into_owned(),
                        local: inst.id.clone(),
                        ..f
                    })))
                });
            }
        }
        // A group pack the player followed: members who keep the group in
        // step follow it too.
        if asked
            && !req.groups.is_empty()
            && let Some(mb) = self.mailbox.clone()
        {
            let (groups, from, inst) = (req.groups.clone(), req.peer_id.clone(), req.inst.clone());
            cx.background_spawn(async move {
                for g in groups {
                    if let Err(e) = mb.group_follow(&g, &from, &inst) {
                        log::warn!("telling group {g} about a follow: {e:#}");
                    }
                }
            })
            .detach();
        }
    }

    /// Applies a followed pack's code at `root` now, or once its game
    /// closes and other tasks on it end ([`Self::follow_tick`]). `skip`:
    /// the player's answer about mods from other sources (None: nobody
    /// was asked).
    fn apply_follow(&mut self, root: PathBuf, code: String, title: String, skip: Option<Vec<Pin>>, _cx: &mut Context<Self>) {
        if self.follow_busy(&root) || self.follow_applying.contains(&root) {
            // Keep an answer the player gave; the tick applies it later.
            if skip.is_some() || !self.pending_follow.contains_key(&root) {
                self.pending_follow.insert(root, skip);
            }
            return;
        }
        // The next try starts: the last failed one leaves the task list.
        if let Some(r) = self.follow_retry.get(&root) {
            self.jobs.dismiss(r.job);
        }
        self.follow_applying.insert(root.clone());
        let allow = self.settings.allow_sources;
        // What was applied here last, so what they removed or turned back
        // on since then changes here too.
        let (prev, declined) = self
            .follow_at(&root)
            .map(|f| (f.code.clone(), f.declined.clone()))
            .unwrap_or_default();
        // History names the friend on what this changes, and only on that.
        let who = self.follow_at(&root).map(|f| {
            let mc = self.mailbox_friends().iter().find(|m| m.id == f.peer_id).map(|m| m.mc_id.clone()).unwrap_or_default();
            hopper::actor::Who::friend(&f.peer_name, &f.peer_id, &f.group, &f.name).with_face(&mc)
        });
        // Followed through a group (or a group copy exists for it): see
        // `recipe::applied_code`. Not for a plain friend's pack, which is
        // applied again until its code matches and would never stop.
        let bound = self
            .follow_at(&root)
            .is_some_and(|f| !f.group.is_empty() || self.settings.group_copies.iter().any(|c| c.inst == f.inst && c.local == f.local));
        let (tx, r2) = (self.tx.clone(), root.clone());
        self.spawn_instance_job(&root, title, move |job| {
            let work = || -> anyhow::Result<RecipeApplied> {
                use hopper::recipe::pin_key;
                let (skip, held, answer) = match skip {
                    Some(s) => {
                        let answer = s.iter().map(pin_key).collect();
                        (s, Vec::new(), Some(answer))
                    }
                    None => {
                        let pins = hopper::sharecode::pins(&hopper::sharecode::decode(&code)?);
                        let s = hopper::sources::carry::auto_skip(&hopper::sources::carry::to_ask(pins, &declined), allow);
                        // Left out without asking, unless the player said
                        // to skip it before: Update asks about these.
                        let held = s
                            .iter()
                            .filter(|p| !declined.contains(&pin_key(p)))
                            .map(hopper::sources::carry::display_name)
                            .collect();
                        (s, held, None)
                    }
                };
                let _who = hopper::actor::begin(&r2, who.clone());
                let inst = hopper::recipe::apply_to(&r2, &code, &prev, &skip, job)?;
                // A pack kept in step with a group starts its copy from this
                // code: only what landed may be in it.
                let (kept, pruned_from, missing) = if bound {
                    let a = hopper::recipe::applied_code(&inst, &code, &skip, job);
                    let pruned = (a.code != code).then(|| code.clone());
                    (a.code, pruned, a.failed)
                } else {
                    (code.clone(), None, Vec::new())
                };
                Ok(RecipeApplied { root: r2.clone(), code: kept, held, declined: answer, pruned_from, missing, checked: bound })
            };
            let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(work))
                .unwrap_or_else(|_| Err(anyhow::anyhow!("Hopper hit a bug and stopped this task.")));
            match r {
                Ok(a) => Ok(Msg::RecipeApplied(Box::new(a))),
                // The store hears about a failure too, to try again; the
                // task keeps the same text.
                Err(e) => {
                    let text = format!("{e:#}");
                    let _ = tx.send(Msg::RecipeFailed(r2.clone(), code.clone(), e, job.id()));
                    Err(anyhow::anyhow!(text))
                }
            }
        });
    }

    /// Fills in instance ids for shares and follows from before ids, and
    /// fans out the old all-friends share list once friends are known.
    fn reconcile_shares(&mut self) {
        let live: Vec<(String, String)> = self
            .instances
            .iter()
            .filter(|i| !i.id.is_empty())
            .map(|i| (i.id.clone(), i.root.to_string_lossy().into_owned()))
            .collect();
        let friends: Vec<String> = self.mailbox_friends.iter().map(|f| f.id.clone()).collect();
        self.update_settings_quietly(|st| {
            st.migrate_shared(&friends);
            st.reconcile_instances(&live);
        });
    }

    fn got_friends(&mut self, friends: Vec<mailbox::Friend>, max: usize, cx: &mut Context<Self>) {
        self.mailbox_max = max;
        // The relay answered. On a quiet feed the first long poll only
        // returns after a minute, so this is what ends "Connecting".
        if !self.mailbox_heard || self.mailbox_error.is_some() {
            self.mailbox_heard = true;
            self.mailbox_error = None;
            cx.notify();
        }
        if friends == self.mailbox_friends {
            return;
        }
        self.update_settings_quietly(|st| {
            for f in &friends {
                for x in st.followed_recipes.iter_mut().filter(|x| x.peer_id == f.id) {
                    x.peer_name = f.name.clone();
                }
            }
        });
        for e in &mut self.mailbox_recipes {
            if let Some(f) = friends.iter().find(|f| f.id == e.from) {
                e.from_name = f.name.clone();
            }
        }
        // A plain invite sends no event when it's used, so a new friend
        // turning up while one is open means it was used (codes work once).
        if self.mailbox_invite("").is_some() {
            let new: Vec<&mailbox::Friend> =
                friends.iter().filter(|f| !self.mailbox_friends.iter().any(|o| o.id == f.id)).collect();
            if let Some(f) = new.first() {
                let who = if f.name.is_empty() { "Your friend".to_string() } else { f.name.clone() };
                cx.emit(StoreEvent::Notice(format!("{who} joined with your code."), false));
                self.drop_invite("");
            }
        }
        self.mailbox_friends = friends;
        cx.notify();
    }

    /// Publishes recipes whenever shares, instances, friends or groups
    /// change, and takes back shares turned off or packs deleted.
    fn start_mailbox_publish(&mut self, cx: &mut Context<Self>) {
        if self._mailbox_publish.is_some() {
            return;
        }
        // A change is looked for often, so a friend following the pack sees
        // it within a second or two (their feed is woken at once). The
        // friend list is read when the feed says it changed
        // (`FriendReads`), and shares are matched against it every few
        // seconds without asking the mailbox.
        let mut local_at: Option<Instant> = None;
        self._mailbox_publish = Some(cx.spawn(async move |this, cx| loop {
            cx.background_executor().timer(PUBLISH_TICK).await;
            let local = local_at.is_none_or(|t| t.elapsed() >= LOCAL_EVERY);
            if local {
                local_at = Some(Instant::now());
            }
            let got = this.update(cx, |s, cx| {
                // Follows waiting on a game, a task or a retry's delay.
                s.follow_tick(cx);
                // Group copies: what the player did, what friends sent, what lands.
                s.sync_tick(cx);
                // Shared mod settings changed here, or waiting to go in.
                s.config_tick(cx);
                // Changes waiting to go out, for the Friends icon's count,
                // and what each pack held back for Push has to send.
                s.refresh_unsent(cx);
                s.refresh_to_push(cx);
                let mb = s.mailbox.clone()?;
                let now = Instant::now();
                let friends = s.friend_reads.due(now);
                if friends {
                    s.friend_reads.start(now);
                }
                let mut groups = false;
                if local {
                    s.reconcile_shares();
                    s.sync_copies();
                    s.retry_unreadable();
                    groups = (s.groups_due || s.groups_at.is_none_or(|t| t.elapsed() >= GROUPS_EVERY))
                        && s.groups_failed.is_none_or(|t| t.elapsed() >= DOWN_RETRY);
                    if groups {
                        s.groups_due = false;
                        s.groups_reading = true;
                        s.groups_at = Some(now);
                    }
                }
                Some((mb, friends, groups))
            });
            let Ok(Some((mb, friends, groups))) = got else { continue };
            let work = if !friends && !groups {
                // Between reads: the friends known from the last one, while
                // the mailbox answers (the feed says when it doesn't).
                this.update(cx, |s, _| if s.mailbox_error.is_none() { s.publish_work() } else { None })
            } else {
                let (list, groups) = {
                    let mb = mb.clone();
                    cx.background_spawn(async move { (friends.then(|| mb.friend_list()), groups.then(|| mb.groups())) })
                        .await
                };
                this.update(cx, |s, cx| {
                    s.groups_reading = false;
                    match groups {
                        Some(Ok(g)) => {
                            s.groups_failed = None;
                            s.got_groups(g, cx);
                        }
                        Some(Err(e)) => {
                            // Said once, not on every try until it answers.
                            if s.groups_failed.replace(Instant::now()).is_none() {
                                log::warn!("reading friend groups: {e:#}");
                            }
                            s.groups_due = true;
                        }
                        None => {}
                    }
                    match list {
                        Some(Ok(l)) => {
                            s.friend_reads.done(l.rev);
                            s.got_friends(l.friends, l.max, cx);
                        }
                        // The feed reports the mailbox being down.
                        Some(Err(_)) => {
                            s.friend_reads.failed();
                            return None;
                        }
                        None => {}
                    }
                    if s.mailbox_error.is_none() { s.publish_work() } else { None }
                })
            };
            let Ok(Some(work)) = work else { continue };
            this.update(cx, |s, cx| {
                s.publishing = true;
                cx.notify();
            })
            .ok();
            let done = {
                let mb = mb.clone();
                cx.background_spawn(async move { work.run(&mb) }).await
            };
            this.update(cx, |s, cx| s.publish_done(done, cx)).ok();
        }));
    }

    /// What to send now, if anything changed.
    fn publish_work(&mut self) -> Option<PublishWork> {
        if self.publish_failed_at.is_some_and(|t| t.elapsed() < RETRY_AFTER) || !self.groups_fresh() {
            return None;
        }
        let retry = self.publish_failed_at.take().is_some();
        let live: Vec<String> = self.instances.iter().filter(|i| !i.id.is_empty()).map(|i| i.id.clone()).collect();
        let friends: Vec<String> = self.mailbox_friends.iter().map(|f| f.id.clone()).collect();
        let joined: Vec<String> = self.settings.friend_groups.iter().map(|g| g.id.clone()).collect();
        let plan = self.settings.publish_plan(&live, &friends, &joined);
        // With no instances read (the folder is missing, or not scanned
        // yet) every pack would look deleted; take nothing back then.
        let scanned = !self.instances.is_empty() && Path::new(&self.settings.instances_root).is_dir();
        let stale = if scanned { self.settings.stale_shares(&live) } else { Vec::new() };
        for i in self.instances.iter().filter(|i| !i.id.is_empty()) {
            if self.instance_homes.get(&i.id) != Some(&i.root) {
                self.instance_homes.insert(i.id.clone(), i.root.clone());
            }
        }
        // A pack that only looked deleted (still on disk) is looked at
        // again after a while, not on every tick; a share turned off goes
        // at once.
        let held = self.stale_held_at.is_some_and(|t| t.elapsed() < RETRY_AFTER);
        let stale_due = stale.iter().any(|(_, why)| *why != "deleted") || (!stale.is_empty() && !held);
        let sig = {
            use std::hash::{Hash, Hasher};
            let mut h = std::collections::hash_map::DefaultHasher::new();
            self.instances_sig().hash(&mut h);
            for p in &plan {
                (&p.inst, &p.to, &p.groups).hash(&mut h);
            }
            // Held back for Push, or pushed: a Push publishes.
            self.settings.push_by_hand.hash(&mut h);
            let mut pushing: Vec<&String> = self.push_now.iter().collect();
            pushing.sort();
            pushing.hash(&mut h);
            for c in &self.settings.group_copies {
                (&c.inst, &c.local, &c.group).hash(&mut h);
                // A shared setting changed or a mod's sharing turned; not
                // the numbers a publish stamps on them afterwards.
                let mut cfg = c.configs.clone();
                cfg.relay_reset();
                serde_json::to_string(&cfg).unwrap_or_default().hash(&mut h);
                // A lead set, handed over or gone, and what is only here.
                (c.configs.era, self.stays_home(c), self.sync_differs_on_purpose(&c.local)).hash(&mut h);
            }
            h.finish()
        };
        if sig == self.mailbox_sig && !stale_due && !retry {
            return None;
        }
        let copies = &self.settings.group_copies;
        let mut packs: Vec<(hopper::instances::Instance, PublishTo, Option<CopyOut>)> = plan
            .into_iter()
            .filter_map(|p| {
                let inst = self.instances.iter().find(|i| i.id == p.inst)?.clone();
                // The sharer's own copy goes out with the share.
                let copy = copies
                    .iter()
                    .find(|c| c.local == p.inst && c.inst == p.inst && p.groups.contains(&c.group))
                    .map(|c| CopyOut { copy: c.clone(), member: false, home: self.stays_home(c), kept: false });
                Some((inst, p, copy))
            })
            .collect();
        // Someone who joins starts from the sharer's code: while another
        // member leads, or the sharer's copy has something only there, the
        // code the group has stays (the changes since come as records), and
        // shared settings go out with that code. A first share goes out, and
        // so does what a friend gets directly.
        for (inst, p, copy) in &mut packs {
            let Some(c) = copy.as_mut().filter(|c| c.home || self.sync_differs_on_purpose(&inst.id)) else { continue };
            c.kept = self.settings.mailbox_sent.iter().any(|s| s.inst == inst.id && s.group == c.copy.group);
            p.groups.retain(|g| !(c.kept && *g == c.copy.group));
            // A code sent by a Hopper that didn't note it with the copy.
            if c.copy.code.is_empty() {
                c.copy.code = self.settings.pushed_codes.get(&inst.id).cloned().unwrap_or_default();
            }
        }
        // A member's copy goes to the group under the pack's own id.
        for c in copies.iter().filter(|c| c.local != c.inst) {
            let Some(inst) = self.instances.iter().find(|i| i.id == c.local) else { continue };
            let to = PublishTo { inst: c.local.clone(), to: Vec::new(), groups: vec![c.group.clone()] };
            packs.push((inst.clone(), to, Some(CopyOut { copy: c.clone(), member: true, home: self.stays_home(c), kept: false })));
        }
        // "Share my changes: When I press Push": a pack with changes of its
        // own stays on this PC until the player sends it. Not sending it is
        // all it takes: the pack keeps the changes, and the last code sent
        // (saved) says what they are, so a restart loses nothing.
        packs.retain(|(i, to, copy)| !self.held_back(&i.id, if copy.as_ref().is_some_and(|c| c.member) { None } else { Some(to) }));
        let pack_sigs = packs.iter().filter_map(|(i, _, _)| self.share_sig(&i.id).map(|s| (i.id.clone(), s))).collect();
        // Where to look for each pack that seems deleted: where it was last
        // seen, else the instances folder.
        let homes = stale
            .iter()
            .filter(|(_, why)| *why == "deleted")
            .map(|(s, _)| {
                let at = self.instance_homes.get(&s.inst).cloned();
                (s.inst.clone(), at)
            })
            .collect();
        Some(PublishWork {
            sig,
            stale,
            packs,
            homes,
            instances_root: PathBuf::from(&self.settings.instances_root),
            pack_sigs,
        })
    }

    /// The copy's shared settings don't go to the group: someone else leads
    /// it, or it isn't settled yet who does ([`Store::config_tick`]).
    fn stays_home(&self, c: &PackCopy) -> bool {
        let me = self.mailbox_id();
        self.settings.friend_groups.iter().find(|g| g.id == c.group).is_some_and(|g| g.follows(&me) || c.configs.era != g.lead_seq)
    }

    fn publish_done(&mut self, done: PublishDone, cx: &mut Context<Self>) {
        self.mailbox_sig = done.sig;
        self.publishing = false;
        self.pushed(&done.sent_ids, done.failed);
        for id in &done.sent_ids {
            if let Some(s) = done.pack_sigs.get(id) {
                self.sent_sigs.insert(id.clone(), *s);
            }
        }
        // A failed send is said once, not on every retry; the change stays
        // in the waiting count until it goes.
        if done.problems.is_empty() {
            if !done.failed {
                self.publish_said = None;
            }
        } else {
            let text = done.problems.join(" ");
            if self.publish_said.as_deref() != Some(text.as_str()) {
                cx.emit(StoreEvent::Notice(text.clone(), true));
                self.publish_said = Some(text);
            }
        }
        self.refresh_unsent(cx);
        if done.failed {
            self.publish_failed_at = Some(Instant::now());
        }
        if done.held {
            self.stale_held_at = Some(Instant::now());
        }
        for s in &done.copies {
            self.configs_sent(&s.local, s.configs.clone(), s.too_big, s.seq);
        }
        self.update_settings_quietly(|st| {
            for (s, deleted) in &done.revoked {
                st.forget_sent(s, *deleted);
            }
            for p in &done.sent {
                st.note_sent(p);
            }
            // What the group has from here; a code sent before that was noted
            // is the last one that went out.
            for c in st.group_copies.iter_mut().filter(|c| c.local == c.inst) {
                if let Some((code, left_out)) = done.copies.iter().find(|s| s.local == c.local).and_then(|s| s.code.clone()) {
                    (c.code, c.left_out) = (code, left_out);
                } else if c.code.is_empty()
                    && let Some(code) = st.pushed_codes.get(&c.local)
                {
                    c.code = code.clone();
                }
            }
            // What a held-back pack is compared with.
            for (id, code) in &done.codes {
                st.pushed_codes.insert(id.clone(), code.clone());
            }
            let shared: std::collections::HashSet<&str> = st.mailbox_sent.iter().map(|s| s.inst.as_str()).collect();
            st.pushed_codes.retain(|id, _| shared.contains(id.as_str()));
        });
        cx.notify();
    }

    /// Everything a share code reads, so a change to a shared pack
    /// publishes it again.
    fn instances_sig(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        self.instances.len().hash(&mut h);
        for i in &self.instances {
            hash_share(i, &mut h);
        }
        h.finish()
    }

    /// The ids of the packs this PC sends: its shares, and its copies of
    /// other members' group packs.
    pub(super) fn sent_ids(&self) -> Vec<String> {
        let live: Vec<String> = self.instances.iter().filter(|i| !i.id.is_empty()).map(|i| i.id.clone()).collect();
        let friends: Vec<String> = self.mailbox_friends.iter().map(|f| f.id.clone()).collect();
        let joined: Vec<String> = self.settings.friend_groups.iter().map(|g| g.id.clone()).collect();
        let mut ids: Vec<String> = self.settings.publish_plan(&live, &friends, &joined).into_iter().map(|p| p.inst).collect();
        for c in self.settings.group_copies.iter().filter(|c| c.local != c.inst) {
            if !ids.contains(&c.local) && live.contains(&c.local) {
                ids.push(c.local.clone());
            }
        }
        ids
    }

    /// How the pack `id` looks to a friend: what its share code reads, and
    /// the group's shared settings that ride along with it.
    pub(super) fn share_sig(&self, id: &str) -> Option<u64> {
        use std::hash::{Hash, Hasher};
        let i = self.instances.iter().find(|i| i.id == id)?;
        let mut h = std::collections::hash_map::DefaultHasher::new();
        hash_share(i, &mut h);
        for c in self.settings.group_copies.iter().filter(|c| c.local == id) {
            let mut cfg = c.configs.clone();
            cfg.relay_reset();
            serde_json::to_string(&cfg).unwrap_or_default().hash(&mut h);
        }
        Some(h.finish())
    }

    /// Works out which shared packs have changes that haven't gone out
    /// (Hopper is offline, or the last send failed). The first look at a
    /// pack counts as sent: what changed while Hopper was closed can't be
    /// told apart from what went out before.
    fn refresh_unsent(&mut self, cx: &mut Context<Self>) {
        if self.mailbox.is_none() && self.mailbox_error.is_none() {
            if !self.unsent.is_empty() {
                self.unsent.clear();
                cx.notify();
            }
            return;
        }
        // Packs held back for Push aren't waiting for the service: they
        // show as "Not sent yet" with their Push button.
        let ids: Vec<String> = self.sent_ids().into_iter().filter(|id| !self.held_back(id, None)).collect();
        let mut unsent = Vec::new();
        for id in &ids {
            let Some(sig) = self.share_sig(id) else { continue };
            match self.sent_sigs.get(id) {
                Some(s) if *s == sig => {}
                Some(_) => unsent.push(self.instances.iter().find(|i| &i.id == id).map(|i| i.name.clone()).unwrap_or_default()),
                // A pack shared for the first time during this run hasn't
                // gone out yet either.
                None if self.sent_seeded => unsent.push(self.instances.iter().find(|i| &i.id == id).map(|i| i.name.clone()).unwrap_or_default()),
                None => {
                    self.sent_sigs.insert(id.clone(), sig);
                }
            }
        }
        if !self.instances.is_empty() {
            self.sent_seeded = true;
        }
        if unsent != self.unsent {
            self.unsent = unsent;
            cx.notify();
        }
    }

    /// Names of the shared packs whose changes are waiting to be sent.
    pub fn unsent_packs(&self) -> &[String] {
        &self.unsent
    }

    /// One plain line about changes waiting to be sent, if any.
    pub fn unsent_line(&self) -> Option<String> {
        let down = matches!(self.sync_status(), SyncStatus::Down(_));
        waiting_line(&self.unsent, down, self.publishing)
    }
}

/// Everything about one instance that its share code reads.
fn hash_share(i: &hopper::instances::Instance, h: &mut impl std::hash::Hasher) {
    use std::hash::Hash;
    i.id.hash(h);
    i.name.hash(h);
    i.game_version.hash(h);
    i.loader.hash(h);
    i.only_here.keys().for_each(|k| k.hash(h));
    if let Some(p) = &i.pack {
        p.project_id.hash(h);
        p.file_id.hash(h);
        p.mr_project.hash(h);
        p.mr_version.hash(h);
        p.name.hash(h);
    }
    for a in &i.addons {
        a.project_id.hash(h);
        a.file_id.hash(h);
        a.enabled.hash(h);
        // A lock goes out with the pack, so changing one alone must publish.
        a.locked.hash(h);
        a.locked_version.hash(h);
        a.mr_version.hash(h);
        a.class_id.hash(h);
        if let Some(s) = &a.source {
            s.url.hash(h);
            s.seen.hash(h);
            s.sha256.hash(h);
            s.class.hash(h);
        }
    }
}

/// The line about changes waiting to be sent: `names` of the packs, whether
/// Hopper can't reach friends right now, and whether a send is on its way.
fn waiting_line(names: &[String], down: bool, sending: bool) -> Option<String> {
    let what = match names {
        [] => return None,
        [one] if !one.is_empty() => format!("your changes to {one}"),
        [_] => "your changes to 1 pack".to_string(),
        many => format!("your changes to {} packs", many.len()),
    };
    Some(if sending && !down {
        format!("Sending {what}…")
    } else {
        let mut s = what;
        s[..1].make_ascii_uppercase();
        if down {
            format!("{s} are waiting to be sent. They go out by themselves when Hopper can connect again.")
        } else {
            format!("{s} are waiting to be sent. Hopper tries again in a minute.")
        }
    })
}

/// A group copy going out with a publish: the copy as it was, and whether
/// it's a member's copy (sent under the pack's id) or the sharer's own.
struct CopyOut {
    copy: PackCopy,
    member: bool,
    /// Its shared settings stay on this PC ([`Store::stays_home`]).
    home: bool,
    /// The group keeps the code it has ([`PackCopy::code`]).
    kept: bool,
}

impl CopyOut {
    /// The shared settings it sends, as `config_sync::payload` gives them.
    fn payload(&self) -> (String, Option<hopper::configsync::Configs>, bool) {
        if self.home { Default::default() } else { super::config_sync::payload(&self.copy.configs) }
    }
}

/// A group copy that went out: its number, and what shared settings it carried.
struct CopySent {
    local: String,
    seq: u64,
    /// The shared settings it carried (None: none, or too many to send).
    configs: Option<hopper::configsync::Configs>,
    too_big: bool,
    /// The code the group has from now on, and the mods it leaves out
    /// (None: as before).
    code: Option<(String, Vec<String>)>,
}

/// One publish: shares to take back and packs to send.
struct PublishWork {
    sig: u64,
    stale: Vec<(SharedPack, &'static str)>,
    packs: Vec<(hopper::instances::Instance, PublishTo, Option<CopyOut>)>,
    /// For each pack that seems deleted (by id), the folder it was last
    /// seen in.
    homes: HashMap<String, Option<PathBuf>>,
    instances_root: PathBuf,
    /// Each pack's look (by id) as this publish sends it.
    pack_sigs: HashMap<String, u64>,
}

struct PublishDone {
    sig: u64,
    /// Taken back, and whether because the pack was deleted.
    revoked: Vec<(SharedPack, bool)>,
    /// What reached the relay (groups it skipped left out).
    sent: Vec<PublishTo>,
    copies: Vec<CopySent>,
    failed: bool,
    /// A pack missing from the list was still on disk, so it wasn't taken
    /// back.
    held: bool,
    /// The packs (by id) that went out, and how each looked then.
    sent_ids: Vec<String>,
    pack_sigs: HashMap<String, u64>,
    /// The code that went out for each pack shared outside a member's
    /// group copy, by id (`Settings::pushed_codes`).
    codes: Vec<(String, String)>,
    /// What to tell the player about packs that couldn't be sent; empty
    /// when Hopper only couldn't connect (the Friends panel says that).
    problems: Vec<String>,
}

impl PublishWork {
    /// Runs on a background thread.
    fn run(self, mb: &Mailbox) -> PublishDone {
        let mut out = PublishDone {
            sig: self.sig,
            revoked: Vec::new(),
            sent: Vec::new(),
            copies: Vec::new(),
            failed: false,
            held: false,
            sent_ids: Vec::new(),
            pack_sigs: self.pack_sigs,
            codes: Vec::new(),
            problems: Vec::new(),
        };
        for (s, reason) in self.stale {
            // Missing from the list isn't deleted: a pack whose file was
            // open in another program, or half written by the CurseForge
            // app, fails to load once. Taking it back then would end every
            // friend's follow and forget the share for good.
            if reason == "deleted" {
                let still = match self.homes.get(&s.inst).cloned().flatten() {
                    Some(root) => hopper::instances::may_hold_id(&root, &s.inst),
                    None => hopper::instances::folder_may_hold_id(&self.instances_root, &s.inst),
                };
                if still {
                    log::info!("shared pack {} didn't load but is still on disk; not taking it back", s.inst);
                    out.held = true;
                    continue;
                }
            }
            let (to, groups) = if s.group.is_empty() {
                (vec![s.friend.clone()], Vec::new())
            } else {
                (Vec::new(), vec![s.group.clone()])
            };
            match mb.revoke(&s.inst, &to, &groups, reason) {
                Ok(true) => out.revoked.push((s, reason == "deleted")),
                // An old mailbox can't take it back; tried again after it
                // is updated.
                Ok(false) => {}
                Err(e) => {
                    log::warn!("taking back a share: {e:#}");
                    out.failed = true;
                }
            }
        }
        let jobs = hopper::jobs::Jobs::new(Arc::new(|| {}));
        for (inst, mut plan, copy) in self.packs {
            // A member's copy sends only the group's shared mod settings:
            // what the pack and its mods do is the sync core's (`~sync:`).
            // The code only has to look like one to the mailbox.
            if let Some(c) = copy.as_ref().filter(|c| c.member) {
                let (configs, carried, too_big) = c.payload();
                if configs.is_empty() {
                    // Nothing of the copy's to send is as good as sent: left
                    // out of `sent_ids`, the copy would read as "waiting to be
                    // sent" for good.
                    out.sent_ids.push(inst.id.clone());
                    if too_big {
                        out.copies.push(CopySent { local: c.copy.local.clone(), seq: 0, configs: None, too_big, code: None });
                    }
                    continue;
                }
                let groups = std::slice::from_ref(&c.copy.group);
                match mb.publish_with(&[], groups, &c.copy.inst, groupkey::COPY_KEY, &inst.name, CARRIER_CODE, &[], &Default::default(), &configs) {
                    Ok(sent) => {
                        out.sent_ids.push(inst.id.clone());
                        if !sent.skipped.contains(&c.copy.group) {
                            out.copies.push(CopySent { local: c.copy.local.clone(), seq: sent.seq, configs: carried, too_big, code: None });
                        }
                    }
                    Err(e) => {
                        log::warn!("sharing settings of {}: {e:#}", inst.name);
                        out.failed = true;
                    }
                }
                continue;
            }
            let key = inst.root.file_name().unwrap_or_default().to_string_lossy().into_owned();
            if let Some(c) = copy.as_ref().filter(|c| c.kept && !c.copy.code.is_empty()) {
                let (configs, carried, too_big) = c.payload();
                let seq = if configs.is_empty() {
                    Ok(0)
                } else {
                    let groups = std::slice::from_ref(&c.copy.group);
                    mb.publish_with(&[], groups, &inst.id, &key, &inst.name, &c.copy.code, &c.copy.left_out, &Default::default(), &configs).map(|s| s.seq)
                };
                match seq {
                    Ok(seq) => out.copies.push(CopySent { local: c.copy.local.clone(), seq, configs: carried, too_big, code: None }),
                    Err(e) => {
                        log::warn!("sharing settings of {}: {e:#}", inst.name);
                        out.failed = true;
                        continue;
                    }
                }
            }
            // Nothing of it goes out now: as good as sent.
            if plan.to.is_empty() && plan.groups.is_empty() {
                out.sent_ids.push(inst.id.clone());
                continue;
            }
            let j = jobs.start_quiet(format!("Sharing {}", inst.name));
            let made = hopper::sharecode::make(&inst, &j);
            j.finish(&Ok::<(), anyhow::Error>(()));
            // Making the code can need CurseForge or Modrinth (the pack's
            // file list); if that failed, the change is sent on the retry
            // instead of never.
            let made = match made {
                Ok(m) => m,
                Err(e) => {
                    log::warn!("making the share code of {}: {e:#}", inst.name);
                    out.failed = true;
                    out.problems.push(format!("Couldn't send your changes to {}. Hopper tries again in a minute.", inst.name));
                    continue;
                }
            };
            // The sharer's own copy carries the group's shared mod settings
            // along, so a member who was away catches up from this recipe.
            let (configs, carried, too_big) = copy.as_ref().filter(|c| plan.groups.contains(&c.copy.group)).map(CopyOut::payload).unwrap_or_default();
            match mb.publish_with(&plan.to, &plan.groups, &inst.id, &key, &inst.name, &made.code, &made.left_out, &Default::default(), &configs) {
                Ok(sent) => {
                    out.sent_ids.push(inst.id.clone());
                    out.codes.push((inst.id.clone(), made.code.clone()));
                    if let Some(c) = &copy
                        && plan.groups.contains(&c.copy.group)
                        && !sent.skipped.contains(&c.copy.group)
                    {
                        let code = Some((made.code.clone(), made.left_out.clone()));
                        out.copies.push(CopySent { local: c.copy.local.clone(), seq: sent.seq, configs: carried, too_big, code });
                    }
                    plan.groups.retain(|g| !sent.skipped.contains(g));
                    out.sent.push(plan);
                }
                Err(e) => {
                    log::warn!("sharing {}: {e:#}", inst.name);
                    out.failed = true;
                    // Out of reach: the waiting count and the panel say so.
                    // Couldn't save is a 503 too, but the service did
                    // answer: say that once, as it isn't the internet.
                    let unsaved = e.downcast_ref::<mailbox::MailboxError>().is_some_and(|m| m.code == "save_failed");
                    if unsaved || mailbox::failure(&e) != mailbox::Failure::Unreachable {
                        out.problems.push(format!("Couldn't send your changes to {}. {}", inst.name, mailbox::says(&e)));
                    }
                }
            }
        }
        out
    }
}

/// The feed can hold several codes of one pack (an older mailbox keeps
/// them all); applying each in turn would undo and redo changes. Keeps
/// only the newest code of each pack, and every other event.
fn newest_codes_only(events: Vec<Event>) -> Vec<Event> {
    let mut latest: HashMap<(String, String), u64> = HashMap::new();
    for e in events.iter().filter(|e| e.kind() == Kind::Recipe) {
        latest.insert((e.from.clone(), e.inst.clone()), e.seq);
    }
    events
        .into_iter()
        .filter(|e| e.kind() != Kind::Recipe || latest.get(&(e.from.clone(), e.inst.clone())) == Some(&e.seq))
        .collect()
}

/// A hidden pack's key: who, which pack, and which change of it.
fn hidden_key(e: &Event) -> String {
    format!("{}/{}/{}", e.from, e.inst, e.at)
}

/// Takes the ways a revoke closes off a received pack: shared directly,
/// through some groups. Returns whether none is left (the pack is gone).
fn drop_ways(r: &mut Event, revoke: &Event) -> bool {
    if revoke.direct {
        r.direct = false;
    }
    r.groups.retain(|g| !revoke.groups.contains(g));
    !r.direct && r.groups.is_empty()
}

/// Whether a group copy is kept for this follow (see `Store::kept_by_group`).
fn in_group_copies(copies: &[PackCopy], f: &FollowedRecipe) -> bool {
    copies.iter().any(|c| c.inst == f.inst && c.local == f.local)
}

#[cfg(test)]
mod tests {
    // Not `super::*`: gpui's own `test` macro would come with it.
    use super::{FollowReq, declined, drop_ways, in_group_copies, lost_packs, minutes, newest_codes_only, waiting_line};
    use hopper::groupkey::PackCopy;
    use hopper::settings::FollowedRecipe;
    use super::{FriendReads, FRIENDS_FALLBACK, FRIENDS_ON_FOCUS, FRIENDS_RETRY, FRIENDS_SAFETY};
    use hopper::mailbox::Event;
    use std::time::{Duration, Instant};

    fn rev(s: &str) -> Option<String> {
        Some(s.to_string())
    }

    /// Mods from links the player skipped when following stay skipped: a
    /// GitHub release came in by itself on the friend's next change.
    #[test]
    fn a_skipped_mod_stays_out_of_the_next_update() {
        use hopper::sources::{Kind, ModSource, carry};
        let pin = |repo: &str| carry::Pin {
            file: "tweaks-1.jar".into(),
            source: ModSource { kind: Kind::GitHub, url: format!("owner/{repo}"), publisher: format!("owner/{repo}"), ..Default::default() },
        };
        let (skipped, other) = (pin("skipped"), pin("other"));
        let f = FollowReq::default().recipe(std::path::Path::new("x"), "l", "code", "", declined(std::slice::from_ref(&skipped)));
        let ask = carry::to_ask(vec![skipped.clone(), other], &f.declined);
        assert_eq!(ask, [skipped.clone()], "the other release just comes in");
        assert_eq!(carry::auto_skip(&ask, false), [skipped]);
    }

    #[test]
    fn a_lost_friend_s_group_packs_are_not_said_to_stop() {
        assert_eq!(lost_packs(false, "stay."), "Packs you got from them stay.");
        assert_eq!(lost_packs(true, "stay."), "Packs you got only from them stay. Packs you share in a group keep changing.");
    }

    #[test]
    fn the_friend_list_is_read_when_the_feed_says_it_changed() {
        let t0 = Instant::now();
        let at = |s: u64| t0 + Duration::from_secs(s);
        let mut r = FriendReads::default();
        // Nothing read yet: read at once.
        assert!(r.due(t0));
        r.start(t0);
        r.done(rev("a"));
        assert_eq!(r.waits_on(), "a");
        // A list with a digest means the feed has them too, before the
        // first poll answers.
        assert!(r.live());
        assert!(!r.due(at(3)));
        // The feed says the same list: no read for minutes.
        r.heard(rev("a"));
        assert!(!r.due(at(3)));
        assert!(!r.due(t0 + FRIENDS_SAFETY - Duration::from_secs(1)));
        assert!(r.due(t0 + FRIENDS_SAFETY), "the safety read");
        // A change: read now, and the next poll waits on the new digest.
        r.heard(rev("b"));
        assert_eq!(r.waits_on(), "b");
        assert!(r.due(at(4)));
        r.start(at(4));
        r.done(rev("b"));
        assert!(!r.due(at(5)));
        // The list changed again while it was read: the poll waits on what
        // was read, so it answers at once if that's old.
        r.start(at(6));
        r.done(rev("c"));
        assert_eq!(r.waits_on(), "c");
        assert!(!r.due(at(7)));
    }

    #[test]
    fn an_older_mailbox_is_read_on_a_slow_timer() {
        let t0 = Instant::now();
        let mut r = FriendReads::default();
        r.start(t0);
        r.done(None);
        // Before the feed's first answer, and after one without a digest.
        assert!(!r.due(t0 + Duration::from_secs(3)));
        assert!(r.due(t0 + FRIENDS_FALLBACK));
        r.heard(None);
        assert_eq!(r.waits_on(), "");
        assert!(!r.live());
        assert!(!r.due(t0 + FRIENDS_FALLBACK - Duration::from_secs(1)));
        assert!(r.due(t0 + FRIENDS_FALLBACK));
    }

    #[test]
    fn failures_wait_and_focus_reads_an_old_list() {
        let t0 = Instant::now();
        let mut r = FriendReads::default();
        r.start(t0);
        r.failed();
        r.heard(rev("b"));
        // A changed digest doesn't hurry a failed read's retry.
        assert!(!r.due(t0 + Duration::from_secs(5)));
        assert!(r.due(t0 + FRIENDS_RETRY));
        r.start(t0);
        r.done(rev("b"));
        // A fresh list stays; one older than a minute is read on focus.
        r.focused(t0 + Duration::from_secs(10));
        assert!(!r.due(t0 + Duration::from_secs(10)));
        let later = t0 + FRIENDS_ON_FOCUS;
        r.focused(later);
        assert!(r.due(later));
        r.start(later);
        assert!(!r.due(later + Duration::from_secs(1)));
    }

    #[test]
    fn a_group_copy_never_reads_as_waiting_for_the_tick() {
        // The group copy's follow sees the newest code (`seen`) but the tick
        // never applies it: the sync core does, mod by mod. It must not
        // count as "Getting changes" for good.
        let f = FollowedRecipe { inst: "p".into(), local: "l".into(), code: "HOP-0".into(), seen: "HOP-1".into(), ..Default::default() };
        assert!(f.waiting());
        let copy = PackCopy { inst: "p".into(), local: "l".into(), ..Default::default() };
        assert!(in_group_copies(&[copy.clone()], &f));
        assert!(!in_group_copies(&[PackCopy { local: "other".into(), ..copy }], &f));
        assert!(!in_group_copies(&[], &f));
    }

    #[test]
    fn waiting_changes_say_what_happens_next() {
        assert_eq!(waiting_line(&[], true, false), None);
        let one = vec!["Sync Test".to_string()];
        assert_eq!(
            waiting_line(&one, true, false).unwrap(),
            "Your changes to Sync Test are waiting to be sent. They go out by themselves when Hopper can connect again."
        );
        assert_eq!(waiting_line(&one, false, true).unwrap(), "Sending your changes to Sync Test…");
        let two = vec!["A".to_string(), "B".to_string()];
        assert_eq!(waiting_line(&two, false, false).unwrap(), "Your changes to 2 packs are waiting to be sent. Hopper tries again in a minute.");
        // Offline, a send in flight still waits.
        assert!(waiting_line(&two, true, true).unwrap().contains("waiting"));
    }

    #[test]
    fn code_lifetimes_read_as_whole_minutes() {
        assert_eq!(minutes(900), "15 minutes");
        assert_eq!(minutes(841), "15 minutes");
        assert_eq!(minutes(60), "1 minute");
        assert_eq!(minutes(40), "1 minute");
        assert_eq!(minutes(0), "1 minute");
    }

    fn ev(seq: u64, kind: &str, inst: &str, code: &str) -> Event {
        Event {
            seq,
            kind: kind.into(),
            from: "aa".into(),
            inst: inst.into(),
            code: code.into(),
            ..Default::default()
        }
    }

    #[test]
    fn a_replayed_feed_applies_each_pack_once() {
        let got = newest_codes_only(vec![
            ev(1, "recipe", "p1", "HOP-1"),
            ev(2, "recipe", "p2", "HOP-a"),
            ev(3, "revoke", "p2", ""),
            ev(4, "recipe", "p1", "HOP-2"),
            ev(5, "group", "", ""),
        ]);
        let seqs: Vec<u64> = got.iter().map(|e| e.seq).collect();
        assert_eq!(seqs, [2, 3, 4, 5]);
    }

    #[test]
    fn a_pack_stays_while_one_way_in_is_left() {
        let mut r = Event {
            direct: true,
            groups: vec!["g1".into(), "g2".into()],
            ..ev(1, "recipe", "p1", "HOP-1")
        };
        // Unshared directly: still there through both groups.
        let unshare = Event { direct: true, groups: Vec::new(), ..ev(2, "revoke", "p1", "") };
        assert!(!drop_ways(&mut r, &unshare));
        // Left one group.
        let left = Event { direct: false, groups: vec!["g1".into()], ..ev(3, "revoke", "p1", "") };
        assert!(!drop_ways(&mut r, &left));
        assert_eq!(r.groups, ["g2"]);
        // The last one goes: the pack is gone.
        let last = Event { direct: false, groups: vec!["g2".into()], ..ev(4, "revoke", "p1", "") };
        assert!(drop_ways(&mut r, &last));
    }
}
