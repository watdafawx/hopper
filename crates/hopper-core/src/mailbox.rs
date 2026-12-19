//! The mailbox on the internet: pairing and recipe delivery for PCs that
//! can't reach each other directly.
//!
//! Only share codes travel here. Files still come from CurseForge, Modrinth,
//! GitHub and the other sources on each PC. The account is a random id and
//! bearer token kept in Hopper's data folder; the server holds no files.
//!
//! The protocol is in `design/friends-sync.md`. Version 2 added taking
//! shares back (revoke) and groups; against an older mailbox those calls
//! fall back or say the mailbox needs an update, so a new Hopper keeps
//! working before the server is updated.

use anyhow::Context as _;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;
use std::time::Duration;

/// Where the public mailbox is. Change for a self-hosted one.
pub const DEFAULT_URL: &str = "https://sync.kyuubi.dev";

/// How long a one-time invite lasts when the mailbox doesn't say.
pub const INVITE_SECS: u64 = 15 * 60;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Account {
    pub id: String,
    pub token: String,
    pub name: String,
    /// Minecraft UUID (no dashes) when signed in.
    pub mc_id: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Friend {
    pub id: String,
    pub name: String,
    /// Minecraft UUID (no dashes) when they are signed in.
    pub mc_id: String,
    pub online: bool,
    /// Unix seconds the mailbox last heard from them; 0 from an old one.
    pub last_seen: u64,
}

/// The friend list as `GET /v1/friends` gives it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FriendList {
    pub friends: Vec<Friend>,
    /// How many friends the mailbox allows (0 when it doesn't say).
    pub max: usize,
    /// The list's digest, the same one the feed reports; `None` from a
    /// mailbox before digests.
    pub rev: Option<String>,
}

impl FriendList {
    fn from_json(v: &serde_json::Value) -> Self {
        Self {
            friends: serde_json::from_value(v["friends"].clone()).unwrap_or_default(),
            max: v["max"].as_u64().unwrap_or(0) as usize,
            rev: rev_of(&v["rev"]),
        }
    }
}

/// One long-poll's answer.
#[derive(Clone, Debug, Default)]
pub struct Feed {
    /// The newest event number the mailbox has.
    pub seq: u64,
    pub events: Vec<Event>,
    /// The friend list's digest now: read the list again when it isn't the
    /// one last read. `None` from a mailbox before digests, which needs
    /// the list read on a timer instead.
    pub friends: Option<String>,
}

impl Feed {
    fn from_json(v: &serde_json::Value, after: u64) -> Self {
        Self {
            seq: v["seq"].as_u64().unwrap_or(after),
            events: serde_json::from_value(v["events"].clone()).unwrap_or_default(),
            friends: rev_of(&v["friends"]),
        }
    }
}

/// A digest as the mailbox sends it, if it is one this client will send
/// back in a URL.
fn rev_of(v: &serde_json::Value) -> Option<String> {
    v.as_str().filter(|s| friends_rev_ok(s)).map(str::to_string)
}

fn friends_rev_ok(s: &str) -> bool {
    !s.is_empty() && s.len() <= 64 && s.bytes().all(|b| b.is_ascii_alphanumeric())
}

/// What an [`Event`] is about.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// A pack's latest share code.
    Recipe,
    /// The sender stopped sharing a pack with this PC (unshared, deleted,
    /// or the group it came through is gone for this PC).
    Revoke,
    /// A group this PC is in (or invited to) changed; fetch the groups.
    Group,
    /// A group member followed a group pack; follow it too when keeping
    /// that group in step.
    GroupFollow,
    /// Someone joined with an invite that named one of this PC's packs.
    Joined,
    /// A friend removed this PC.
    Unfriended,
    /// From a newer mailbox; ignored.
    Other,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Event {
    pub seq: u64,
    /// Empty from an old mailbox, which only sent recipes.
    pub kind: String,
    pub from: String,
    pub from_name: String,
    /// The sender's instance id (or folder name from an old Hopper).
    pub inst: String,
    /// The sender's folder name, so a follow made before instances had
    /// ids can be matched once.
    pub key: String,
    pub name: String,
    pub code: String,
    pub left_out: Vec<String>,
    pub at: u64,
    /// Shared with this PC directly (as well as through `groups`).
    pub direct: bool,
    /// The groups this pack reached this PC through.
    pub groups: Vec<String>,
    /// Revoke: "unshared", "deleted" or "left_group".
    pub reason: String,
    /// Group / group_follow: the group's id.
    pub group: String,
    /// Group_follow: who shares the pack (`from` is the member who
    /// followed it).
    pub pack_from: String,
    /// Recipe of a group pack kept both ways: when each mod got the way
    /// the code has it ([`crate::groupkey::Stamp`]). Empty from an older
    /// Hopper or mailbox.
    pub marks: std::collections::BTreeMap<String, crate::groupkey::Stamp>,
    /// Recipe of a group pack: the group's shared mod settings
    /// ([`crate::configsync::encode`]). Empty when none are shared, or from
    /// an older Hopper or mailbox.
    pub configs: String,
}

impl Default for Event {
    fn default() -> Self {
        Self {
            seq: 0,
            kind: String::new(),
            from: String::new(),
            from_name: String::new(),
            inst: String::new(),
            key: String::new(),
            name: String::new(),
            code: String::new(),
            left_out: Vec::new(),
            at: 0,
            // An old mailbox only delivered direct shares.
            direct: true,
            groups: Vec::new(),
            reason: String::new(),
            group: String::new(),
            pack_from: String::new(),
            marks: Default::default(),
            configs: String::new(),
        }
    }
}

impl Event {
    pub fn kind(&self) -> Kind {
        match self.kind.as_str() {
            "" | "recipe" => Kind::Recipe,
            "revoke" => Kind::Revoke,
            "group" => Kind::Group,
            "group_follow" => Kind::GroupFollow,
            "joined" => Kind::Joined,
            "unfriended" => Kind::Unfriended,
            _ => Kind::Other,
        }
    }
}

/// A group as this PC sees it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Group {
    pub id: String,
    pub name: String,
    /// The friend who made it; only they can rename it or change members.
    pub owner: String,
    pub me: GroupMe,
    pub members: Vec<GroupMember>,
    /// Packs shared with the group. Empty until this PC says yes.
    pub packs: Vec<GroupPack>,
    /// Group packs some member follows.
    pub follows: Vec<GroupFollow>,
    /// The member whose changes alone count in the shared packs; empty:
    /// everyone's do.
    pub lead: String,
    /// The event number of the last change of `lead`; 0: never set (or an
    /// older mailbox).
    pub lead_seq: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct GroupMe {
    /// Said yes on this PC. Until then the group is only an invitation.
    pub joined: bool,
    /// Follows what the other members follow.
    pub in_step: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct GroupMember {
    pub id: String,
    pub name: String,
    pub mc_id: String,
    pub online: bool,
    pub last_seen: u64,
    pub joined: bool,
    pub in_step: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct GroupPack {
    pub from: String,
    pub inst: String,
    pub name: String,
    pub at: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct GroupFollow {
    pub from: String,
    pub inst: String,
}

/// What a publish reached.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Sent {
    pub seq: u64,
    /// People it went to (each once).
    pub sent: usize,
    /// Groups it didn't go to: left or removed since this PC last looked,
    /// or an old mailbox without groups.
    pub skipped: Vec<String>,
}

/// Why a mailbox call failed, for the window to say it plainly.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Failure {
    /// No answer: this PC is offline, or the mailbox (or its tunnel) is down.
    Unreachable,
    /// This PC's friend list is full.
    FriendsFull,
    /// The other PC's friend list is full.
    TheirFriendsFull,
    /// The invite ran out, was used, or never existed.
    InviteUnknown,
    /// The mailbox is older than this Hopper (no groups yet).
    NeedsUpdate,
    /// This PC has as many open invites as the mailbox allows.
    InvitesFull,
    /// Anything else, with the mailbox's message.
    Other(String),
}

/// The error mailbox calls return (inside the `anyhow::Error`).
#[derive(Clone, Debug)]
pub struct MailboxError {
    /// HTTP status; 0 when the request never got an answer.
    pub status: u16,
    /// The mailbox's error code (`friends_full`...), when it gave one.
    pub code: String,
    pub message: String,
}

impl std::fmt::Display for MailboxError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for MailboxError {}

/// Sorts a mailbox error into what the window should say.
pub fn failure(e: &anyhow::Error) -> Failure {
    let Some(m) = e.downcast_ref::<MailboxError>() else {
        return Failure::Other(format!("{e:#}"));
    };
    match m.code.as_str() {
        "friends_full" => return Failure::FriendsFull,
        "their_friends_full" => return Failure::TheirFriendsFull,
        "invite_unknown" => return Failure::InviteUnknown,
        "needs_update" => return Failure::NeedsUpdate,
        "invites_full" => return Failure::InvitesFull,
        _ => {}
    }
    // 0: no answer. 502-504 and Cloudflare's 52x: the tunnel is up but the
    // mailbox behind it isn't.
    if m.status == 0 || ((501..600).contains(&m.status)) {
        return Failure::Unreachable;
    }
    Failure::Other(m.message.clone())
}

/// Set once this run has replaced a forgotten account (see `Mailbox::load_at`).
static SIGNED_UP_AGAIN: AtomicBool = AtomicBool::new(false);

/// Whether the mailbox no longer knows this PC's token (its data was reset).
pub fn unauthorized(e: &anyhow::Error) -> bool {
    e.downcast_ref::<MailboxError>().is_some_and(|m| m.status == 401)
}

/// One plain sentence for a failed mailbox call, for any player: no
/// server words, and what to do next.
pub fn says(e: &anyhow::Error) -> String {
    let theirs = e.downcast_ref::<MailboxError>();
    // Full means two things: too much still waiting for friends who are
    // away, or too many packs kept in groups. Both say what makes room.
    if let Some(m) = theirs.filter(|m| m.code == "storage_full") {
        return if m.message.contains("group") {
            "Your groups already hold as many of your packs as they can. Stop sharing a pack in a group you don't need, then try again.".into()
        } else {
            "Too many of your packs are waiting for friends who are offline. They get them when they come online, and then there's room to share more. Stopping a share you don't need also makes room.".into()
        };
    }
    if let Some(t) = theirs.and_then(|m| says_code(&m.code)) {
        return t.into();
    }
    match failure(e) {
        Failure::Unreachable => CANT_CONNECT.into(),
        Failure::FriendsFull => {
            "Your friend list is full. Remove a friend to add someone new.".into()
        }
        Failure::TheirFriendsFull => {
            "Their friend list is full. They need to remove a friend first.".into()
        }
        Failure::InviteUnknown => {
            "That code doesn't work any more. Codes work once, for 15 minutes. Ask your friend for a new one.".into()
        }
        Failure::NeedsUpdate => {
            "Groups don't work yet. Try again later.".into()
        }
        Failure::InvitesFull => {
            "Too many open invites. Wait a few minutes or use one you already made.".into()
        }
        // The service's own wording is written for us, not players.
        Failure::Other(_) if theirs.is_some() => SOMETHING_WRONG.into(),
        Failure::Other(s) => s,
    }
}

/// Said while Hopper can't reach the friends service at all.
pub const CANT_CONNECT: &str = "Can't connect right now. We'll keep trying.";

/// Said when the service took a change but couldn't save it.
pub const SAVE_FAILED: &str = "Friends couldn't save your change just now. Hopper sends it again by itself.";

/// Whether a failed call is worth trying again by itself: no answer, the
/// service busy or down for a moment, or it couldn't save the change.
/// Anything else (full, not allowed, a used-up code) fails the same way
/// again.
pub fn retryable(e: &anyhow::Error) -> bool {
    e.downcast_ref::<MailboxError>()
        .is_some_and(|m| m.status == 0 || (500..600).contains(&m.status) || matches!(m.code.as_str(), "save_failed" | "busy" | "internal"))
}

const SOMETHING_WRONG: &str = "Something went wrong with Friends. Try again in a few minutes.";

/// Plain sentences for the service's other answers.
fn says_code(code: &str) -> Option<&'static str> {
    Some(match code {
        "busy" | "internal" => SOMETHING_WRONG,
        "rate_limited" => "Too many tries. Wait a minute, then try again.",
        "too_large" => "This pack has too many mods to share with friends.",
        "group_full" => "That group is full.",
        "groups_full" => "You're in as many groups as Hopper allows. Leave or delete one first.",
        "group_packs_full" => "This group has as many packs as it can hold. Stop sharing one first.",
        "owner_leaves" => "You made this group, so you can't leave it. Delete it instead.",
        // The change reached the service but its disk said no; that passes
        // by itself, and Hopper sends the change again.
        "save_failed" => SAVE_FAILED,
        _ => return None,
    })
}

/// An invite code as the relay stores it. The code is shown with a space in
/// the middle ("AD02 0F8C") and people type or paste it that way.
pub fn clean_invite_code(code: &str) -> String {
    code.chars().filter(|c| !c.is_whitespace()).collect::<String>().to_uppercase()
}

pub struct Mailbox {
    base: String,
    account: Account,
    agent: ureq::Agent,
    /// The mailbox's protocol version, asked once.
    proto: OnceLock<u64>,
    /// Whether the mailbox carries shared mod settings, asked with `proto`.
    configs: OnceLock<bool>,
    /// Whether a group there can have a lead, asked with `proto`.
    leads: OnceLock<bool>,
    /// This PC's saved account was unknown to the mailbox, so it signed up
    /// again (the service lost its data).
    reset: bool,
}

impl Mailbox {
    fn new(base: &str, account: Account) -> Self {
        let agent: ureq::Agent = crate::net::agent(
            ureq::Agent::config_builder()
                .timeout_global(Some(Duration::from_secs(90)))
                .http_status_as_error(false)
                .build(),
        );
        Self {
            base: base.trim_end_matches('/').to_string(),
            account,
            agent,
            proto: OnceLock::new(),
            configs: OnceLock::new(),
            leads: OnceLock::new(),
            reset: false,
        }
    }

    /// True when the mailbox had forgotten this PC and a new account was
    /// made: friends and groups are gone, local settings are not.
    pub fn was_reset(&self) -> bool {
        self.reset
    }

    /// Loads this PC's account, registering it the first time. `name` and
    /// `mc_id` are the signed-in Minecraft profile when there is one.
    pub fn load(base: &str, name: &str, mc_id: &str) -> anyhow::Result<Self> {
        Self::load_at(&account_path(), base, name, mc_id, &SIGNED_UP_AGAIN)
    }

    /// `signed_up_again` is set the first time a forgotten account is
    /// replaced; after that a 401 is just an error, so a service that keeps
    /// refusing new accounts is asked again every half minute at most, not
    /// registered with in a loop.
    fn load_at(
        path: &Path,
        base: &str,
        name: &str,
        mc_id: &str,
        signed_up_again: &AtomicBool,
    ) -> anyhow::Result<Self> {
        let mut account: Account = std::fs::read(path)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        let mut me = Self::new(base, account.clone());
        if !account.id.is_empty() && !account.token.is_empty() {
            // A mailbox that lost its data answers 401 to a token it never
            // issued. Sign up again, once, instead of failing for ever. Any
            // other failure (offline, the tunnel down) is not that, and the
            // saved account is kept.
            if let Err(e) = me.get("/v1/friends", Some(&account.token)) {
                if unauthorized(&e) {
                    if signed_up_again.swap(true, Ordering::SeqCst) {
                        return Err(e);
                    }
                    account = Account::default();
                    me.account = Account::default();
                    me.reset = true;
                }
            }
        }
        if account.id.is_empty() || account.token.is_empty() {
            let v = me.post(
                "/v1/register",
                None,
                serde_json::json!({ "name": name, "mc_id": mc_id }),
            )?;
            account = Account {
                id: v["id"].as_str().context("mailbox: no id")?.into(),
                token: v["token"].as_str().context("mailbox: no token")?.into(),
                name: v["name"].as_str().unwrap_or(name).into(),
                mc_id: mc_id.into(),
            };
            me.account = account.clone();
            if let Some(d) = path.parent() {
                let _ = std::fs::create_dir_all(d);
            }
            std::fs::write(path, serde_json::to_vec_pretty(&account)?)
                .with_context(|| format!("saving {}", path.display()))?;
            return Ok(me);
        }
        if account.name != name || account.mc_id != mc_id {
            me.post(
                "/v1/profile",
                Some(&account.token),
                serde_json::json!({ "name": name, "mc_id": mc_id }),
            )?;
            account.name = name.to_string();
            account.mc_id = mc_id.to_string();
            me.account = account.clone();
            let _ = std::fs::write(path, serde_json::to_vec_pretty(&account)?);
        }
        Ok(me)
    }

    /// Tells the mailbox this PC's Minecraft name and UUID after a sign-in.
    pub fn update_profile(&self, name: &str, mc_id: &str) -> anyhow::Result<()> {
        self.call("/v1/profile", serde_json::json!({ "name": name, "mc_id": mc_id }))?;
        Ok(())
    }

    /// A fresh account, not saved. Tests use two of these to pair.
    pub fn register(base: &str, name: &str) -> anyhow::Result<Self> {
        let mut me = Self::new(base, Account::default());
        let v = me.post("/v1/register", None, serde_json::json!({ "name": name }))?;
        me.account = Account {
            id: v["id"].as_str().context("mailbox: no id")?.into(),
            token: v["token"].as_str().context("mailbox: no token")?.into(),
            name: v["name"].as_str().unwrap_or(name).into(),
            mc_id: String::new(),
        };
        Ok(me)
    }

    /// The saved account, for showing this PC's name.
    pub fn account(&self) -> &Account {
        &self.account
    }

    /// The service's address (no trailing slash), for the file routes that
    /// share this account's token (`jarshare::http_host`).
    pub fn base(&self) -> &str {
        &self.base
    }

    /// Whether the mailbox knows groups and taking shares back. Asked once.
    pub fn has_groups(&self) -> anyhow::Result<bool> {
        Ok(self.proto()? >= 2)
    }

    /// Whether taking a share back reaches the friend, once the mailbox's
    /// version is known (no network call; `None` until it has been asked).
    /// An old mailbox can't tell them, so they keep what they have.
    pub fn takes_back(&self) -> Option<bool> {
        self.proto.get().map(|v| *v >= 2)
    }

    fn proto(&self) -> anyhow::Result<u64> {
        if let Some(v) = self.proto.get() {
            return Ok(*v);
        }
        let v = self.get("/v1/health", None)?;
        let p = v["v"].as_u64().unwrap_or(1);
        let _ = self.configs.set(v["configs"].as_bool().unwrap_or(false));
        let _ = self.leads.set(v["lead"].as_bool().unwrap_or(false));
        Ok(*self.proto.get_or_init(|| p))
    }

    /// Whether the mailbox passes on a group's shared mod settings (an
    /// older one drops them, so the switch stays hidden). Asked once.
    pub fn shares_settings(&self) -> anyhow::Result<bool> {
        self.proto()?;
        Ok(self.configs.get().copied().unwrap_or(false))
    }

    /// Whether a group on this mailbox can have one lead (an older one can't,
    /// so the choice stays hidden). No network call; false until asked.
    pub fn has_leads(&self) -> bool {
        self.leads.get().copied().unwrap_or(false)
    }

    fn need_groups(&self) -> anyhow::Result<()> {
        if self.has_groups()? {
            return Ok(());
        }
        Err(MailboxError {
            status: 400,
            code: "needs_update".into(),
            message: "The sync service needs an update for groups.".into(),
        }
        .into())
    }

    /// Makes a one-time invite code and says how many seconds it lasts,
    /// so the window can count it down instead of promising "15 minutes".
    pub fn invite(&self) -> anyhow::Result<(String, u64)> {
        self.invite_for("")
    }

    /// An invite that also names one of this PC's packs (by instance id):
    /// the follow part of a share code. Whoever joins with it follows that
    /// pack, and this PC hears who joined (a `joined` event).
    pub fn invite_for(&self, inst: &str) -> anyhow::Result<(String, u64)> {
        let v = self.call("/v1/invite", serde_json::json!({ "inst": inst }))?;
        let code = v["code"].as_str().context("mailbox: no code")?.to_string();
        let secs = v["expires"].as_u64().unwrap_or(INVITE_SECS);
        Ok((code, secs))
    }

    /// Joins with an invite code. Returns the new friend and the pack the
    /// invite named (empty for a plain invite or an old mailbox).
    pub fn join(&self, code: &str) -> anyhow::Result<(Friend, String)> {
        let v = self.call(
            "/v1/join",
            serde_json::json!({ "code": clean_invite_code(code) }),
        )?;
        let friend = serde_json::from_value(v["friend"].clone()).unwrap_or_default();
        Ok((friend, v["inst"].as_str().unwrap_or("").to_string()))
    }

    pub fn friends(&self) -> anyhow::Result<Vec<Friend>> {
        Ok(self.friend_list()?.friends)
    }

    /// The friends, how many the mailbox allows and the list's digest.
    pub fn friend_list(&self) -> anyhow::Result<FriendList> {
        let v = self.get("/v1/friends", Some(&self.account.token))?;
        Ok(FriendList::from_json(&v))
    }

    pub fn remove(&self, id: &str) -> anyhow::Result<()> {
        self.call("/v1/remove", serde_json::json!({ "id": id }))?;
        Ok(())
    }

    /// Sends a pack's share code to friends and groups, once per person.
    /// `inst` is the instance id; `key` its folder name, for friends whose
    /// follow predates ids.
    #[allow(clippy::too_many_arguments)]
    pub fn publish_to(
        &self,
        to: &[String],
        groups: &[String],
        inst: &str,
        key: &str,
        name: &str,
        code: &str,
        left_out: &[String],
        marks: &std::collections::BTreeMap<String, crate::groupkey::Stamp>,
    ) -> anyhow::Result<Sent> {
        self.publish_with(to, groups, inst, key, name, code, left_out, marks, "")
    }

    /// [`Self::publish_to`] with a group pack's shared mod settings
    /// (`configs`, empty for none).
    #[allow(clippy::too_many_arguments)]
    pub fn publish_with(
        &self,
        to: &[String],
        groups: &[String],
        inst: &str,
        key: &str,
        name: &str,
        code: &str,
        left_out: &[String],
        marks: &std::collections::BTreeMap<String, crate::groupkey::Stamp>,
        configs: &str,
    ) -> anyhow::Result<Sent> {
        if !self.has_groups()? {
            // An old mailbox takes one friend per call and knows no groups.
            let mut out = Sent {
                skipped: groups.to_vec(),
                ..Default::default()
            };
            for f in to {
                let v = self.call(
                    "/v1/recipes",
                    serde_json::json!({
                        "to": f, "inst": inst, "name": name, "code": code, "left_out": left_out,
                    }),
                )?;
                out.seq = v["seq"].as_u64().unwrap_or(out.seq);
                out.sent += 1;
            }
            return Ok(out);
        }
        let mut body = serde_json::json!({
            "to": to,
            "groups": groups,
            "inst": inst,
            "key": key,
            "name": name,
            "code": code,
            "left_out": left_out,
        });
        // Only a group pack kept both ways has any. An older mailbox drops
        // them, and the copies then work as they did before.
        if !marks.is_empty() {
            body["marks"] = serde_json::to_value(marks)?;
        }
        if !configs.is_empty() && self.shares_settings()? {
            body["configs"] = configs.into();
        }
        let v = self.call("/v1/recipes", body)?;
        Ok(Sent {
            seq: v["seq"].as_u64().unwrap_or(0),
            sent: v["sent"].as_u64().unwrap_or(0) as usize,
            skipped: serde_json::from_value(v["skipped"].clone()).unwrap_or_default(),
        })
    }

    /// Takes a pack back from friends and groups. `reason` is "unshared" or
    /// "deleted". An old mailbox can't; returns false then so the share is
    /// tried again after the update.
    pub fn revoke(
        &self,
        inst: &str,
        to: &[String],
        groups: &[String],
        reason: &str,
    ) -> anyhow::Result<bool> {
        if !self.has_groups()? {
            return Ok(false);
        }
        self.call(
            "/v1/revoke",
            serde_json::json!({ "inst": inst, "to": to, "groups": groups, "reason": reason }),
        )?;
        Ok(true)
    }

    /// Groups this PC owns, belongs to or is invited to. Empty from an old
    /// mailbox.
    pub fn groups(&self) -> anyhow::Result<Vec<Group>> {
        if !self.has_groups()? {
            return Ok(Vec::new());
        }
        let v = self.get("/v1/groups", Some(&self.account.token))?;
        Ok(serde_json::from_value(v["groups"].clone()).unwrap_or_default())
    }

    /// Makes a group of some of this PC's friends. They are invited; each
    /// says yes on their own PC.
    pub fn create_group(&self, name: &str, members: &[String]) -> anyhow::Result<Group> {
        self.need_groups()?;
        let v = self.call(
            "/v1/groups",
            serde_json::json!({ "name": name, "members": members }),
        )?;
        Ok(serde_json::from_value(v["group"].clone()).unwrap_or_default())
    }

    /// Owner only: renames the group and invites or removes members.
    pub fn edit_group(
        &self,
        id: &str,
        name: Option<&str>,
        add: &[String],
        remove: &[String],
    ) -> anyhow::Result<()> {
        self.need_groups()?;
        let mut body = serde_json::json!({ "add": add, "remove": remove });
        if let Some(n) = name {
            body["name"] = n.into();
        }
        self.call(&format!("/v1/groups/{id}"), body)?;
        Ok(())
    }

    /// Owner only: deletes the group; members lose what came through it.
    pub fn delete_group(&self, id: &str) -> anyhow::Result<()> {
        self.group_post(id, "delete", serde_json::json!({}))
    }

    /// Owner only: the member whose changes alone count in the group's packs;
    /// empty: everyone's do.
    pub fn set_lead(&self, id: &str, lead: &str) -> anyhow::Result<()> {
        self.group_post(id, "lead", serde_json::json!({ "lead": lead }))
    }

    /// Says yes to a group invitation; its packs arrive as events.
    pub fn accept_group(&self, id: &str) -> anyhow::Result<()> {
        self.group_post(id, "accept", serde_json::json!({}))
    }

    /// Leaves a group (or turns its invitation down).
    pub fn leave_group(&self, id: &str) -> anyhow::Result<()> {
        self.group_post(id, "leave", serde_json::json!({}))
    }

    /// Turns "follow what the others follow" on or off for this PC.
    pub fn set_in_step(&self, id: &str, on: bool) -> anyhow::Result<()> {
        self.group_post(id, "in-step", serde_json::json!({ "on": on }))
    }

    /// Tells the group's in-step members that this PC followed `from`'s
    /// pack `inst`, which the group shares.
    pub fn group_follow(&self, id: &str, from: &str, inst: &str) -> anyhow::Result<()> {
        self.group_post(id, "follow", serde_json::json!({ "from": from, "inst": inst }))
    }

    fn group_post(&self, id: &str, what: &str, body: serde_json::Value) -> anyhow::Result<()> {
        self.need_groups()?;
        self.call(&format!("/v1/groups/{id}/{what}"), body)?;
        Ok(())
    }

    /// Events for this PC after `after`, waiting up to `wait` seconds for
    /// one. Returns the newest sequence seen.
    pub fn events(&self, after: u64, wait: u64) -> anyhow::Result<(u64, Vec<Event>)> {
        let f = self.feed(after, wait, "")?;
        Ok((f.seq, f.events))
    }

    /// Like [`Mailbox::events`], and the poll also ends once the friend
    /// list's digest is no longer `friends` (the one from the last answer;
    /// empty to not wait on it). A mailbox that doesn't know digests
    /// ignores it and answers `friends: None`.
    pub fn feed(&self, after: u64, wait: u64, friends: &str) -> anyhow::Result<Feed> {
        let mut path = format!("/v1/recipes?after={after}&wait={wait}&v=2");
        if friends_rev_ok(friends) {
            path.push_str("&fr=");
            path.push_str(friends);
        }
        let v = self.get(&path, Some(&self.account.token))?;
        Ok(Feed::from_json(&v, after))
    }

    fn call(&self, path: &str, body: serde_json::Value) -> anyhow::Result<serde_json::Value> {
        self.post(path, Some(&self.account.token), body)
    }

    fn get(&self, path: &str, token: Option<&str>) -> anyhow::Result<serde_json::Value> {
        let mut r = self.agent.get(format!("{}{}", self.base, path));
        if let Some(t) = token {
            r = r.header("Authorization", format!("Bearer {t}"));
        }
        let resp = r.call().map_err(|e| unreachable(path, e))?;
        answer(path, resp)
    }

    fn post(
        &self,
        path: &str,
        token: Option<&str>,
        body: serde_json::Value,
    ) -> anyhow::Result<serde_json::Value> {
        let mut r = self.agent.post(format!("{}{}", self.base, path));
        if let Some(t) = token {
            r = r.header("Authorization", format!("Bearer {t}"));
        }
        let resp = r.send_json(body).map_err(|e| unreachable(path, e))?;
        answer(path, resp)
    }
}

fn unreachable(path: &str, e: ureq::Error) -> anyhow::Error {
    MailboxError {
        status: 0,
        code: String::new(),
        message: format!("mailbox: {path}: {e}"),
    }
    .into()
}

/// The JSON body, or a [`MailboxError`] with the mailbox's code.
fn answer(
    path: &str,
    mut resp: ureq::http::Response<ureq::Body>,
) -> anyhow::Result<serde_json::Value> {
    let status = resp.status().as_u16();
    let v: serde_json::Value = match resp.body_mut().read_json() {
        Ok(v) => v,
        // A tunnel error page, not the mailbox.
        Err(e) => {
            return Err(MailboxError {
                status: if status < 400 { 502 } else { status },
                code: String::new(),
                message: format!("mailbox: {path}: {e}"),
            }
            .into());
        }
    };
    if status >= 400 || v.get("error").is_some() {
        return Err(MailboxError {
            status,
            code: v["code"].as_str().unwrap_or("").to_string(),
            message: v["error"].as_str().unwrap_or("mailbox error").to_string(),
        }
        .into());
    }
    Ok(v)
}

/// How someone got onto the Everyone list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Met {
    /// A friend.
    Friend,
    /// Not a friend, but said yes in a group you joined.
    Group,
    /// Not a friend and in none of your groups; shares a pack with you directly.
    Pack,
}

/// One person on the Friends panel's Everyone list.
#[derive(Clone, Debug)]
pub struct Listed {
    pub id: String,
    pub name: String,
    /// None for someone who isn't your friend: met through a group or a pack.
    pub friend: Option<Friend>,
    pub met: Met,
    /// Their packs shown on the list (not the ones only shared with groups
    /// you're in: those are on the group's page).
    pub packs: Vec<Event>,
}

/// Everyone on the Friends panel's list: friends (online first, then the
/// most recently seen), then people who aren't your friends: anyone who
/// shares a pack outside your groups (so it doesn't vanish), and every
/// member of a group you joined. Each person once, never you. `met` says
/// which of the three they are; a group member who also shares a pack
/// directly counts as a group member. `recipes` are the packs to show
/// (hidden ones already left out).
pub fn everyone(me: &str, friends: &[Friend], recipes: &[Event], groups: &[Group], down: bool) -> Vec<Listed> {
    let joined: Vec<&Group> = groups.iter().filter(|g| g.me.joined).collect();
    // A pack that came only through groups you're in is on the group's page.
    let in_groups = |e: &Event| !e.direct && !e.groups.is_empty() && e.groups.iter().all(|g| joined.iter().any(|x| &x.id == g));
    let theirs: Vec<&Event> = recipes.iter().filter(|e| !in_groups(e)).collect();
    let mut friends: Vec<Friend> = friends.to_vec();
    friends.sort_by_key(|f| (std::cmp::Reverse(f.online && !down), std::cmp::Reverse(f.last_seen)));
    let mut people: Vec<Listed> = Vec::new();
    let add = |people: &mut Vec<Listed>, id: &str, name: &str, friend: Option<Friend>| {
        if id.is_empty() || id == me || people.iter().any(|p| p.id == id) {
            return;
        }
        let met = if friend.is_some() { Met::Friend } else { Met::Group };
        people.push(Listed { id: id.to_string(), name: name.to_string(), friend, met, packs: Vec::new() });
    };
    for f in friends {
        let (id, name) = (f.id.clone(), f.name.clone());
        add(&mut people, &id, &name, Some(f));
    }
    for e in &theirs {
        add(&mut people, &e.from, &e.from_name, None);
    }
    // Only members who said yes: the invited aren't in the group yet.
    for m in joined.iter().flat_map(|g| g.members.iter()).filter(|m| m.joined) {
        add(&mut people, &m.id, &m.name, None);
    }
    for p in &mut people {
        p.packs = theirs.iter().filter(|e| e.from == p.id).map(|e| (*e).clone()).collect();
        // Someone in a group with you stays under groups even if they also
        // share a pack directly; only the rest are met through a pack.
        if p.friend.is_none() && !joined.iter().flat_map(|g| g.members.iter()).any(|m| m.joined && m.id == p.id) {
            p.met = Met::Pack;
        }
    }
    people
}

fn account_path() -> PathBuf {
    crate::paths::dirs()
        .map(|d| d.data_dir().join("mailbox.json"))
        .unwrap_or_else(|| std::env::temp_dir().join("hopper-mailbox.json"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invite_code_ignores_spaces_and_case() {
        assert_eq!(clean_invite_code(" ad02 0f8c\n"), "AD020F8C");
        assert_eq!(clean_invite_code("AD020F8C"), "AD020F8C");
    }

    fn friend(id: &str, name: &str) -> Friend {
        Friend { id: id.into(), name: name.into(), ..Default::default() }
    }

    fn member(id: &str, name: &str, joined: bool) -> GroupMember {
        GroupMember { id: id.into(), name: name.into(), joined, ..Default::default() }
    }

    fn group(id: &str, joined: bool, members: Vec<GroupMember>) -> Group {
        Group { id: id.into(), name: id.into(), owner: "me".into(), me: GroupMe { joined, in_step: false }, members, ..Default::default() }
    }

    fn ids(list: &[Listed]) -> Vec<&str> {
        list.iter().map(|p| p.id.as_str()).collect()
    }

    #[test]
    fn group_members_who_arent_friends_are_listed() {
        // Mia is a friend; Robin is only in the group, and shares nothing.
        let friends = [friend("mia", "Mia")];
        let groups = [group("g1", true, vec![member("me", "Me", true), member("mia", "Mia", true), member("robin", "Robin", true)])];
        let list = everyone("me", &friends, &[], &groups, false);
        assert_eq!(ids(&list), ["mia", "robin"]);
        assert!(list[0].friend.is_some());
        assert_eq!((list[1].name.as_str(), list[1].friend.is_none()), ("Robin", true));
    }

    #[test]
    fn group_members_once_never_you_never_the_invited() {
        let groups = [
            group("g1", true, vec![member("me", "Me", true), member("robin", "Robin", true), member("sam", "Sam", false)]),
            group("g2", true, vec![member("robin", "Robin", true), member("me", "Me", true)]),
            // An invitation you haven't said yes to: not your group yet.
            group("g3", false, vec![member("kai", "Kai", true)]),
        ];
        let list = everyone("me", &[], &[], &groups, false);
        assert_eq!(ids(&list), ["robin"]);
    }

    #[test]
    fn a_friend_in_a_group_is_listed_as_a_friend() {
        let friends = [friend("robin", "Robin")];
        let groups = [group("g1", true, vec![member("robin", "Robin", true)])];
        let list = everyone("me", &friends, &[], &groups, false);
        assert_eq!(ids(&list), ["robin"]);
        assert!(list[0].friend.is_some());
    }

    #[test]
    fn group_only_packs_stay_on_the_group_page() {
        let direct = Event { from: "zoe".into(), from_name: "Zoe".into(), inst: "a".into(), ..Default::default() };
        let via_group = Event { from: "robin".into(), from_name: "Robin".into(), inst: "b".into(), direct: false, groups: vec!["g1".into()], ..Default::default() };
        let groups = [group("g1", true, vec![member("robin", "Robin", true)])];
        let list = everyone("me", &[], &[direct, via_group], &groups, false);
        // Zoe shares outside a group, Robin is in it; Robin's group pack isn't
        // repeated on the list.
        assert_eq!(ids(&list), ["zoe", "robin"]);
        assert_eq!((list[0].packs.len(), list[1].packs.len()), (1, 0));
    }

    fn met_of<'a>(list: &'a [Listed], id: &str) -> Met {
        list.iter().find(|p| p.id == id).unwrap().met
    }

    #[test]
    fn a_direct_sharer_who_isnt_in_a_group_is_met_by_pack() {
        let direct = Event { from: "zoe".into(), from_name: "Zoe".into(), inst: "a".into(), ..Default::default() };
        let groups = [group("g1", true, vec![member("robin", "Robin", true)])];
        let list = everyone("me", &[friend("mia", "Mia")], &[direct], &groups, false);
        assert_eq!(met_of(&list, "mia"), Met::Friend);
        assert_eq!(met_of(&list, "zoe"), Met::Pack);
        assert_eq!(met_of(&list, "robin"), Met::Group);
    }

    #[test]
    fn a_group_member_who_also_shares_directly_stays_under_groups() {
        let direct = Event { from: "robin".into(), from_name: "Robin".into(), inst: "a".into(), ..Default::default() };
        let groups = [group("g1", true, vec![member("robin", "Robin", true)])];
        let list = everyone("me", &[], &[direct], &groups, false);
        assert_eq!(ids(&list), ["robin"]);
        assert_eq!(met_of(&list, "robin"), Met::Group);
        assert_eq!(list[0].packs.len(), 1);
    }

    #[test]
    fn someone_only_invited_to_a_group_who_shares_directly_is_met_by_pack() {
        // Sam hasn't said yes to the group, so he isn't "in a group with you".
        let direct = Event { from: "sam".into(), from_name: "Sam".into(), inst: "a".into(), ..Default::default() };
        let groups = [group("g1", true, vec![member("sam", "Sam", false)])];
        let list = everyone("me", &[], &[direct], &groups, false);
        assert_eq!(met_of(&list, "sam"), Met::Pack);
    }

    #[test]
    fn friends_online_first_then_last_seen() {
        let mut a = friend("a", "A");
        a.last_seen = 5;
        let mut b = friend("b", "B");
        b.online = true;
        let mut c = friend("c", "C");
        c.last_seen = 9;
        let list = everyone("me", &[a.clone(), b.clone(), c.clone()], &[], &[], false);
        assert_eq!(ids(&list), ["b", "c", "a"]);
        // Mailbox down: nobody is known to be online.
        let list = everyone("me", &[a, b, c], &[], &[], true);
        assert_eq!(ids(&list), ["c", "a", "b"]);
    }

    #[test]
    fn an_account_round_trips() {
        let a = Account {
            id: "a".repeat(32),
            token: "t".repeat(43),
            name: "FOX".into(),
            mc_id: "069a79f444e94726a5befca90e38aaf5".into(),
        };
        let b: Account = serde_json::from_slice(&serde_json::to_vec(&a).unwrap()).unwrap();
        assert_eq!((b.id, b.token, b.name, b.mc_id), (a.id, a.token, a.name, a.mc_id));
    }

    #[test]
    fn the_friend_digest_is_read_only_when_it_is_safe_to_send_back() {
        let f = Feed::from_json(&serde_json::json!({"seq": 7, "events": [], "friends": "0e3cb83a962e2f72"}), 3);
        assert_eq!((f.seq, f.friends.as_deref()), (7, Some("0e3cb83a962e2f72")));
        // An older mailbox: no digest, so the desktop reads on a timer.
        let f = Feed::from_json(&serde_json::json!({"events": []}), 3);
        assert_eq!((f.seq, f.friends), (3, None));
        // Anything that would break the URL is no digest.
        for bad in [serde_json::json!("a&b=c"), serde_json::json!(""), serde_json::json!(5), serde_json::json!("x".repeat(65))] {
            assert_eq!(Feed::from_json(&serde_json::json!({"friends": bad}), 0).friends, None);
        }
        let l = FriendList::from_json(&serde_json::json!({
            "friends": [{"id": "aa", "name": "FOX", "online": true, "last_seen": 5}], "max": 100, "rev": "ab12"
        }));
        assert_eq!((l.friends.len(), l.max, l.rev.as_deref()), (1, 100, Some("ab12")));
        assert_eq!(FriendList::from_json(&serde_json::json!({"friends": []})).rev, None);
    }

    #[test]
    fn events_keep_their_shape() {
        // From a mailbox before kinds: a direct recipe.
        let e: Event = serde_json::from_str(
            r#"{"seq":3,"from":"aa","from_name":"FOX","inst":"TNP","name":"ATM","code":"HOP-x","left_out":["a.jar"],"at":1}"#,
        )
        .unwrap();
        assert_eq!(e.from_name, "FOX");
        assert_eq!(e.left_out, ["a.jar"]);
        assert_eq!(e.kind(), Kind::Recipe);
        assert!(e.direct);

        let e: Event = serde_json::from_str(
            r#"{"seq":4,"kind":"revoke","from":"aa","inst":"x1","reason":"left_group","direct":false,"groups":["g1"]}"#,
        )
        .unwrap();
        assert_eq!((e.kind(), e.reason.as_str(), e.direct), (Kind::Revoke, "left_group", false));
        assert_eq!(e.groups, ["g1"]);
        let e: Event = serde_json::from_str(r#"{"kind":"something_new"}"#).unwrap();
        assert_eq!(e.kind(), Kind::Other);
    }

    /// A mailbox that forgot every account: 401 for the old token, and a
    /// new account for a sign-up. Answers one request per connection.
    fn forgetful_mailbox() -> (String, std::sync::mpsc::Receiver<String>) {
        use std::io::{Read, Write};
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", l.local_addr().unwrap());
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            for c in l.incoming() {
                let Ok(mut c) = c else { return };
                // Read the whole request, body included: closing with unread
                // bytes makes Windows reset the connection, and the client
                // then sees error 10054 instead of the answer.
                let mut buf = Vec::new();
                let mut chunk = [0u8; 8192];
                loop {
                    let n = c.read(&mut chunk).unwrap_or(0);
                    if n == 0 {
                        break;
                    }
                    buf.extend_from_slice(&chunk[..n]);
                    let text = String::from_utf8_lossy(&buf);
                    if let Some(end) = text.find("\r\n\r\n") {
                        let len = text[..end]
                            .lines()
                            .find_map(|l| {
                                let (k, v) = l.split_once(':')?;
                                k.eq_ignore_ascii_case("content-length").then(|| v.trim().parse::<usize>().ok())?
                            })
                            .unwrap_or(0);
                        if buf.len() >= end + 4 + len {
                            break;
                        }
                    }
                }
                let head = String::from_utf8_lossy(&buf).to_string();
                let line = head.lines().next().unwrap_or("").to_string();
                let (status, body) = if line.starts_with("GET /v1/friends") {
                    ("401 Unauthorized", r#"{"error":"register first","code":"unauthorized"}"#)
                } else if line.starts_with("POST /v1/register") {
                    ("200 OK", r#"{"id":"newid","token":"newtoken","name":"FOX"}"#)
                } else {
                    ("404 Not Found", r#"{"error":"no"}"#)
                };
                let _ = tx.send(line);
                let _ = write!(
                    c,
                    "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
            }
        });
        (url, rx)
    }

    #[test]
    fn a_forgotten_account_signs_up_again_once() {
        let dir = std::env::temp_dir().join(format!("hopper-mailbox-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("mailbox.json");
        let old = Account {
            id: "oldid".into(),
            token: "oldtoken".into(),
            name: "FOX".into(),
            mc_id: String::new(),
        };
        std::fs::write(&path, serde_json::to_vec(&old).unwrap()).unwrap();
        let (url, seen) = forgetful_mailbox();
        let again = AtomicBool::new(false);
        let mb = Mailbox::load_at(&path, &url, "FOX", "", &again).unwrap();
        assert!(mb.was_reset());
        assert_eq!((mb.account().id.as_str(), mb.account().token.as_str()), ("newid", "newtoken"));
        // The new account is what is saved.
        let saved: Account = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(saved.id, "newid");
        let lines: Vec<String> = seen.try_iter().collect();
        assert_eq!(lines.iter().filter(|l| l.starts_with("POST /v1/register")).count(), 1);
        // This fake says 401 to everything, even the new account. A second
        // start must not sign up again: it is an error, and the saved
        // account stays.
        let e = Mailbox::load_at(&path, &url, "FOX", "", &again).err().expect("second load fails");
        assert!(unauthorized(&e));
        let lines: Vec<String> = seen.try_iter().collect();
        assert_eq!(lines.iter().filter(|l| l.starts_with("POST /v1/register")).count(), 0);
        let saved: Account = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(saved.id, "newid");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_unreachable_mailbox_keeps_the_saved_account() {
        let dir = std::env::temp_dir().join(format!("hopper-mailbox-test-off-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("mailbox.json");
        let old = Account {
            id: "oldid".into(),
            token: "oldtoken".into(),
            name: "FOX".into(),
            mc_id: String::new(),
        };
        std::fs::write(&path, serde_json::to_vec(&old).unwrap()).unwrap();
        // Nothing listens here: the name is unchanged, so no call is needed.
        let mb = Mailbox::load_at(&path, "http://127.0.0.1:9", "FOX", "", &AtomicBool::new(false)).unwrap();
        assert!(!mb.was_reset());
        assert_eq!(mb.account().id, "oldid");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn failures_are_sorted_for_the_window() {
        let err = |status: u16, code: &str| -> anyhow::Error {
            MailboxError {
                status,
                code: code.into(),
                message: "nope".into(),
            }
            .into()
        };
        assert_eq!(failure(&err(409, "friends_full")), Failure::FriendsFull);
        assert_eq!(failure(&err(409, "their_friends_full")), Failure::TheirFriendsFull);
        assert_eq!(failure(&err(404, "invite_unknown")), Failure::InviteUnknown);
        assert_eq!(failure(&err(429, "invites_full")), Failure::InvitesFull);
        assert_eq!(
            says(&err(429, "invites_full")),
            "Too many open invites. Wait a few minutes or use one you already made."
        );
        assert_eq!(failure(&err(0, "")), Failure::Unreachable);
        assert_eq!(failure(&err(502, "")), Failure::Unreachable);
        assert_eq!(failure(&err(530, "")), Failure::Unreachable);
        assert_eq!(failure(&err(403, "")), Failure::Other("nope".into()));
        // Context on top doesn't hide it.
        let wrapped = err(409, "friends_full").context("adding a friend");
        assert_eq!(failure(&wrapped), Failure::FriendsFull);
        assert_eq!(says(&wrapped), "Your friend list is full. Remove a friend to add someone new.");
        assert_eq!(failure(&anyhow::anyhow!("disk full")), Failure::Other("disk full".into()));
    }

    #[test]
    fn players_never_see_the_services_own_words() {
        let err = |status: u16, code: &str| -> anyhow::Error {
            MailboxError {
                status,
                code: code.into(),
                message: "rate limit exceeded for token".into(),
            }
            .into()
        };
        assert_eq!(says(&err(0, "")), CANT_CONNECT);
        assert_eq!(says(&err(403, "")), SOMETHING_WRONG);
        assert_eq!(says(&err(503, "busy")), SOMETHING_WRONG);
        assert_eq!(says(&err(429, "rate_limited")), "Too many tries. Wait a minute, then try again.");
        // Couldn't save: said plainly, and worth trying again by itself.
        assert_eq!(says(&err(503, "save_failed")), SAVE_FAILED);
        assert!(retryable(&err(503, "save_failed")) && retryable(&err(0, "")) && retryable(&err(502, "")));
        assert!(!retryable(&err(409, "storage_full")) && !retryable(&err(403, "")) && !retryable(&anyhow::anyhow!("x")));
        assert_eq!(
            says(&err(409, "owner_leaves")),
            "You made this group, so you can't leave it. Delete it instead."
        );
        // Hopper's own errors already read as sentences.
        assert_eq!(says(&anyhow::anyhow!("The pack folder is gone")), "The pack folder is gone");
        let words = ["relay", "mailbox", "sync service", "token", "429", "409"];
        for code in ["busy", "internal", "storage_full", "rate_limited", "too_large", "group_full", "groups_full", "group_packs_full", "owner_leaves", "friends_full", "their_friends_full", "invite_unknown", "needs_update", "invites_full", "save_failed", ""] {
            let said = says(&err(409, code)).to_lowercase();
            assert!(!words.iter().any(|w| said.contains(w)), "{code}: {said}");
        }
    }

    #[test]
    fn full_says_what_makes_room() {
        let full = |message: &str| -> anyhow::Error {
            MailboxError { status: 409, code: "storage_full".into(), message: message.into() }.into()
        };
        let waiting = says(&full("you have shared too much with your friends at once"));
        assert!(waiting.contains("waiting for friends who are offline") && waiting.contains("come online"), "{waiting}");
        let groups = says(&full("you share too much through groups already"));
        assert!(groups.contains("Stop sharing a pack in a group"), "{groups}");
        for said in [waiting, groups] {
            assert!(!said.contains("Try again in a few minutes"), "{said}");
        }
    }

    #[test]
    fn groups_read_what_the_mailbox_sends() {
        let g: Group = serde_json::from_str(
            r#"{"id":"g1","name":"Crew","owner":"aa","me":{"joined":true,"in_step":false},
                "members":[{"id":"aa","name":"FOX","online":true,"last_seen":5,"joined":true,"in_step":true}],
                "packs":[{"from":"aa","inst":"x1","name":"ATM","at":9}],
                "follows":[{"from":"aa","inst":"x1"}]}"#,
        )
        .unwrap();
        assert!(g.me.joined && !g.me.in_step);
        assert_eq!(g.members[0].last_seen, 5);
        assert_eq!(g.packs[0].inst, "x1");
        assert_eq!(g.follows[0], GroupFollow { from: "aa".into(), inst: "x1".into() });
    }

    fn live() -> String {
        std::env::var("HOPPER_MAILBOX_URL").expect("HOPPER_MAILBOX_URL")
    }

    /// The same calls the Friends buttons make. Needs a running mailbox,
    /// a local one for anything new (`relay/README.md`):
    /// `HOPPER_MAILBOX_URL=http://127.0.0.1:8787 cargo test -p hopper-core
    /// --lib mailbox::tests -- --ignored`.
    #[test]
    #[ignore = "needs a live mailbox (HOPPER_MAILBOX_URL)"]
    fn two_accounts_pair_and_publish() {
        let base = live();
        let a = Mailbox::register(&base, "hopper-test-a").unwrap();
        let b = Mailbox::register(&base, "hopper-test-b").unwrap();
        let (code, _) = a.invite_for("pack-1").unwrap();
        let (friend, inst) = b.join(&code).unwrap();
        assert_eq!(friend.name, "hopper-test-a");
        assert_eq!(inst, "pack-1");
        let mc_id = "069a79f444e94726a5befca90e38aaf5";
        a.update_profile("Notch", mc_id).unwrap();
        let f = b
            .friends()
            .unwrap()
            .into_iter()
            .find(|f| f.id == a.account().id)
            .unwrap();
        assert_eq!((f.name.as_str(), f.mc_id.as_str()), ("Notch", mc_id));
        // Single use.
        assert_eq!(failure(&b.join(&code).unwrap_err()), Failure::InviteUnknown);
        let to = [b.account().id.clone()];
        let sent = a.publish_to(&to, &[], "pack-1", "TNP", "ATM", "HOP-test", &[], &Default::default()).unwrap();
        assert_eq!(sent.sent, 1);
        assert!(a.revoke("pack-1", &to, &[], "unshared").unwrap());
        let (_, events) = b.events(0, 5).unwrap();
        let kinds: Vec<_> = events
            .iter()
            .filter(|e| e.from == a.account().id)
            .map(|e| (e.kind(), e.inst.as_str()))
            .collect();
        assert_eq!(kinds, [(Kind::Recipe, "pack-1"), (Kind::Revoke, "pack-1")]);
        let (_, events) = a.events(0, 0).unwrap();
        assert!(events.iter().any(|e| e.kind() == Kind::Joined && e.from == b.account().id));
    }

    #[test]
    #[ignore = "needs a live mailbox (HOPPER_MAILBOX_URL)"]
    fn a_group_keeps_its_members_in_step() {
        let base = live();
        let a = Mailbox::register(&base, "hopper-test-a").unwrap();
        let b = Mailbox::register(&base, "hopper-test-b").unwrap();
        let c = Mailbox::register(&base, "hopper-test-c").unwrap();
        for m in [&b, &c] {
            m.join(&a.invite().unwrap().0).unwrap();
        }
        let g = a
            .create_group("Crew", &[b.account().id.clone(), c.account().id.clone()])
            .unwrap();
        for m in [&b, &c] {
            m.accept_group(&g.id).unwrap();
        }
        c.set_in_step(&g.id, true).unwrap();
        let sent = a
            .publish_to(&[b.account().id.clone()], &[g.id.clone()], "pack-1", "TNP", "ATM", "HOP-x", &[], &Default::default())
            .unwrap();
        assert_eq!(sent.sent, 2);
        let (after, events) = b.events(0, 0).unwrap();
        let r = events.iter().find(|e| e.kind() == Kind::Recipe).unwrap();
        assert!(r.direct);
        assert_eq!(r.groups, [g.id.clone()]);
        b.group_follow(&g.id, &a.account().id, "pack-1").unwrap();
        let (_, events) = c.events(0, 0).unwrap();
        assert!(events.iter().any(|e| e.kind() == Kind::GroupFollow
            && e.pack_from == a.account().id
            && e.group == g.id));
        b.leave_group(&g.id).unwrap();
        assert!(b.groups().unwrap().is_empty());
        // Leaving takes away only the group's way in; the pack still
        // reaches B directly, which the desktop keeps.
        let (_, events) = b.events(after, 0).unwrap();
        let revoke = events.iter().find(|e| e.kind() == Kind::Revoke).unwrap();
        assert_eq!((revoke.direct, revoke.reason.as_str()), (false, "left_group"));
    }

    /// A-B and B-C are friends, A and C aren't: a group made by B still
    /// carries A's copy to C and C's to A, with the sender's name and
    /// stamps, and a late member who knows only B gets both.
    #[test]
    #[ignore = "needs a live mailbox (HOPPER_MAILBOX_URL)"]
    fn a_group_reaches_members_who_arent_friends() {
        let base = live();
        let a = Mailbox::register(&base, "hopper-test-a").unwrap();
        let b = Mailbox::register(&base, "hopper-test-b").unwrap();
        let c = Mailbox::register(&base, "hopper-test-c").unwrap();
        let d = Mailbox::register(&base, "hopper-test-d").unwrap();
        for m in [&a, &c, &d] {
            m.join(&b.invite().unwrap().0).unwrap();
        }
        let id = |m: &Mailbox| m.account().id.clone();
        assert!(a.create_group("x", &[id(&b), id(&c)]).is_err(), "only friends can be added");
        let g = b.create_group("Crew", &[id(&a), id(&c)]).unwrap();
        for m in [&a, &c] {
            m.accept_group(&g.id).unwrap();
        }
        let copy = |m: &Mailbox, code: &str| {
            let marks = [("p:1".to_string(), crate::groupkey::Stamp { seq: 0, by: id(m) })].into_iter().collect();
            m.publish_to(&[], &[g.id.clone()], "pack-1", crate::groupkey::COPY_KEY, "ATM", code, &[], &marks).unwrap()
        };
        let got = |m: &Mailbox, from: &Mailbox| -> Vec<Event> {
            let (_, evs) = m.events(0, 0).unwrap();
            evs.into_iter().filter(|e| e.kind() == Kind::Recipe && e.from == from.account().id).collect()
        };
        assert_eq!(copy(&a, "HOP-a1").sent, 2);
        let e = got(&c, &a).pop().expect("C gets A's copy");
        assert_eq!((e.from_name.as_str(), e.key.as_str(), e.code.as_str(), e.direct), ("hopper-test-a", "~copy", "HOP-a1", false));
        assert_eq!(e.groups, [g.id.clone()]);
        assert_eq!(e.marks["p:1"].by, a.account().id);
        copy(&c, "HOP-c1");
        assert_eq!(got(&a, &c).pop().expect("A gets C's copy").code, "HOP-c1");
        // D, a friend of B only, joins and gets both.
        b.edit_group(&g.id, None, &[id(&d)], &[]).unwrap();
        d.accept_group(&g.id).unwrap();
        assert_eq!(got(&d, &a).pop().expect("D gets A's copy").code, "HOP-a1");
        assert_eq!(got(&d, &c).pop().expect("D gets C's copy").code, "HOP-c1");
        assert_eq!(copy(&d, "HOP-d1").sent, 3);
        for m in [&a, &b, &c] {
            assert_eq!(got(m, &d).pop().expect("D's copy reaches everyone").code, "HOP-d1");
        }
        // The member list names everyone; presence only for friends.
        let gs = c.groups().unwrap();
        let ms = &gs.iter().find(|x| x.id == g.id).unwrap().members;
        assert_eq!(ms.len(), 4);
        let ma = ms.iter().find(|m| m.id == a.account().id).unwrap();
        assert_eq!((ma.name.as_str(), ma.joined, ma.online, ma.last_seen), ("hopper-test-a", true, false, 0));
        assert!(ms.iter().find(|m| m.id == b.account().id).unwrap().online);
    }
}
