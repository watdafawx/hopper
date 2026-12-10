//! The linked Discord account, for the whole app: Settings › Discord links
//! and unlinks it, the Invite sheet and the People tab list Discord friends
//! to invite, and an invite from Discord shows as a toast, the Needs-you
//! line and a row on People. The rules are in `discord_link.rs`; this owns
//! the SDK (`discord_social` crate), polls its events on a timer and does
//! what they ask.
//!
//! The SDK loads only when needed: at start when this PC linked before
//! (`Settings::discord_linked`) or Hopper was started by a Join in Discord,
//! else when the player presses Link. Without the SDK, or while linking isn't
//! open yet (`open`), none of it shows.

use crate::discord_link::{self, Conn, Effect, Incoming, LinkState};
use crate::store::{Store, SyncStatus};
use discord_social::{Command, Discord, Event, Presence};
use gpui_kit::*;
use std::collections::VecDeque;
use std::path::PathBuf;
use std::time::{Duration, Instant};

/// How often the SDK's events are read while it's loaded.
const POLL: Duration = Duration::from_millis(100);
/// Discord's limit on presence updates, as for the old path.
const GAP: Duration = Duration::from_secs(15);
/// What Discord runs to start Hopper for a Join.
pub const JOIN_ARG: &str = "--discord-join";

/// Discord lets only the app's testers link until it approves Hopper for
/// everyone, so linking stays hidden until then; testers turn it on with
/// `HOPPER_DISCORD_SOCIAL=1`. Flip to `true` once Discord approves.
const OPEN_TO_ALL: bool = false;

fn open() -> bool {
    OPEN_TO_ALL || std::env::var_os("HOPPER_DISCORD_SOCIAL").is_some_and(|v| v == "1")
}

/// Where the SDK's DLL is, if this build has one and linking is open: release
/// exes carry it packed and unpack it once under the data folder; dev builds
/// take `HOPPER_DISCORD_SDK_DLL`.
fn dll_path() -> Option<PathBuf> {
    if !open() {
        return None;
    }
    discord_social::ensure_dll(hopper::paths::dirs()?.data_dir())
}

/// What the app hears from the account.
pub enum SocialEvent {
    /// Someone invited the player: show the toast.
    Toast(Incoming),
    /// Take this invite's toast down.
    Untoast(String),
    /// Redeem this code now (Friends is connected); from an accepted invite
    /// of this Discord user, when known.
    Join(String, Option<u64>),
    /// Something the player did failed.
    Failed(String),
}

impl EventEmitter<SocialEvent> for Social {}

pub struct Social {
    store: Entity<Store>,
    dll: Option<PathBuf>,
    sdk: Option<Discord>,
    /// A test build fed by `HOPPER_TEST_SEED`: events made up, nothing sent.
    fake: Option<Fake>,
    pub state: LinkState,
    poll: Option<Task<()>>,
    /// What presence would show (privacy rules applied), from `discord.rs`.
    activity: Option<(String, Option<String>)>,
    /// The code the last Discord invite carries, while it works.
    party: Option<(String, Instant)>,
    /// What Discord was last sent, and when.
    sent: Option<Option<Presence>>,
    sent_at: Option<Instant>,
    /// Codes from accepted invites (and who sent each, when known), waiting
    /// for Friends to connect.
    joins: Vec<(String, Option<u64>)>,
    /// The sender of the invite accepted last, until its code arrives.
    accepting: Option<u64>,
    /// The player did something just now: a failure is worth a toast.
    acted: Option<Instant>,
}

struct Holder(Entity<Social>);
impl Global for Holder {}

/// The account, once [`init`] ran.
pub fn get(cx: &App) -> Option<Entity<Social>> {
    cx.try_global::<Holder>().map(|h| h.0.clone())
}

/// Linked and connected: presence goes through the SDK, not the Discord
/// app's pipe.
pub fn sdk_presence(cx: &App) -> bool {
    get(cx).is_some_and(|s| s.read(cx).state.ready())
}

/// Starts the account: loads the SDK when this PC linked before or
/// Discord started Hopper for a Join.
pub fn init(store: Entity<Store>, cx: &mut App) -> Entity<Social> {
    let fake = Fake::from_seed();
    let linked = store.read(cx).settings().discord_linked;
    let joining = std::env::args().any(|a| a == JOIN_ARG);
    let social = cx.new(|cx| {
        let mut s = Social {
            store,
            dll: dll_path(),
            sdk: None,
            fake,
            state: LinkState::default(),
            poll: None,
            activity: None,
            party: None,
            sent: None,
            sent_at: None,
            joins: Vec::new(),
            accepting: None,
            acted: None,
        };
        let seeded = s.fake.as_ref().is_some_and(|f| f.linked);
        if (linked || joining || seeded) && s.available() {
            s.send(Command::Connect, cx);
        }
        s
    });
    cx.set_global(Holder(social.clone()));
    social
}

impl Social {
    /// This build can link Discord.
    pub fn available(&self) -> bool {
        self.dll.is_some() || self.fake.is_some()
    }

    /// Loads the SDK the first time it's needed. False (with the reason in
    /// the state) when it can't.
    fn load(&mut self, cx: &mut Context<Self>) -> bool {
        if self.sdk.is_some() || self.fake.is_some() {
            self.start_poll(cx);
            return true;
        }
        let Some(dll) = self.dll.clone() else { return false };
        let app_id = hopper::discord::APP_ID.parse().unwrap_or(0);
        // A copy on its own data folder (tests) keeps its own sign-in.
        let data_dir = std::env::var("HOPPER_DATA_DIR").ok();
        match Discord::load(&dll, app_id, data_dir.as_deref()) {
            Ok(d) => {
                log::info!("discord-social: loaded");
                self.sdk = Some(d);
                self.start_poll(cx);
                true
            }
            Err(e) => {
                log::warn!("discord-social: {e}");
                self.state.conn = Conn::Error("Discord couldn't start on this PC.".into());
                cx.notify();
                false
            }
        }
    }

    fn start_poll(&mut self, cx: &mut Context<Self>) {
        if self.poll.is_some() {
            return;
        }
        self.poll = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(POLL).await;
                if this.update(cx, |this, cx| this.tick(cx)).is_err() {
                    break;
                }
            }
        }));
    }

    fn send(&mut self, cmd: Command, cx: &mut Context<Self>) {
        if !self.load(cx) {
            return;
        }
        if let Some(f) = self.fake.as_mut() {
            f.answer(&cmd);
        } else if let Some(sdk) = &self.sdk {
            sdk.send(cmd);
        }
    }

    fn tick(&mut self, cx: &mut Context<Self>) {
        let events = match (&mut self.fake, &self.sdk) {
            (Some(f), _) => f.poll(),
            (None, Some(sdk)) => sdk.poll(),
            _ => Vec::new(),
        };
        let mut changed = !events.is_empty();
        for e in events {
            for fx in self.state.apply(e) {
                self.effect(fx, cx);
            }
        }
        // An invite from someone who is (or just became) a Hopper friend
        // has nothing left to offer.
        if !self.state.incoming.is_empty() {
            let known = self.on_hopper(cx);
            for key in self.state.drop_known(&known) {
                cx.emit(SocialEvent::Untoast(key));
                changed = true;
            }
        }
        if self.party.as_ref().is_some_and(|(_, until)| Instant::now() >= *until) {
            self.party = None;
            self.push_presence(true, cx);
        } else {
            self.push_presence(false, cx);
        }
        // Accepted codes wait until Friends can take them.
        if !self.joins.is_empty() && self.store.read(cx).sync_status() != SyncStatus::Connecting {
            for (code, from) in std::mem::take(&mut self.joins) {
                cx.emit(SocialEvent::Join(code, from));
            }
        }
        if changed {
            cx.notify();
        }
    }

    fn effect(&mut self, fx: Effect, cx: &mut Context<Self>) {
        match fx {
            Effect::SaveLinked(on) => {
                if !on {
                    self.party = None;
                    self.sent = None;
                }
                if self.store.read(cx).settings().discord_linked != on {
                    self.store.update(cx, |s, cx| s.update_settings(|st| st.discord_linked = on, cx));
                }
            }
            Effect::RegisterLaunch => match std::env::current_exe() {
                Ok(exe) => self.send(Command::RegisterLaunchCommand { exe, args: vec![JOIN_ARG.into()] }, cx),
                Err(e) => log::warn!("discord-social: no exe path: {e}"),
            },
            // From a Hopper friend: they're friends already, so no toast
            // (`tick` takes it off the list).
            Effect::Toast(i) if self.on_hopper(cx).contains(&i.from.id) => {}
            Effect::Toast(i) => cx.emit(SocialEvent::Toast(i)),
            Effect::Untoast(k) => cx.emit(SocialEvent::Untoast(k)),
            Effect::Join(code) => {
                // Friends must be on to add a friend: the player said yes.
                if self.store.read(cx).sync_status() == SyncStatus::Off {
                    self.store.update(cx, |s, cx| s.set_peer_sync(true, cx));
                }
                self.joins.push((code, self.accepting.take()));
            }
            Effect::Failed(e) => {
                // Discord's words and codes stay in the log.
                log::warn!("discord-social: {e}");
                // A failed accept brings no code: don't pin its sender on a later join.
                self.accepting = None;
                if self.acted.is_some_and(|t| t.elapsed() < Duration::from_secs(20)) {
                    cx.emit(SocialEvent::Failed("Discord couldn't do that just now. Try again in a minute.".into()));
                }
            }
            Effect::Share(id) => self.store.update(cx, |s, cx| s.share_discord(id, cx)),
        }
    }

    // ---- what the screens do --------------------------------------------

    /// Settings' Link Discord: the player signs in in Discord or the browser.
    pub fn link(&mut self, cx: &mut Context<Self>) {
        if !self.load(cx) {
            return;
        }
        self.state.linking();
        self.acted = Some(Instant::now());
        self.send(Command::Link, cx);
        cx.notify();
    }

    /// Unlink (after the player confirmed), or Cancel while linking: the
    /// sign-in is deleted and Discord friends are forgotten at once.
    pub fn unlink(&mut self, cx: &mut Context<Self>) {
        self.send(Command::Unlink, cx);
        for fx in self.state.unlinked() {
            self.effect(fx, cx);
        }
        cx.notify();
    }

    /// Invites a Discord friend: a fresh Hopper invite code rides the
    /// presence's join secret, then Discord sends the invite.
    pub fn invite(&mut self, user_id: u64, cx: &mut Context<Self>) {
        if self.state.invited.contains(&user_id) {
            return;
        }
        let Some(made) = self.store.update(cx, |s, cx| s.fresh_invite(cx)) else { return };
        self.state.invited.push(user_id);
        self.acted = Some(Instant::now());
        cx.notify();
        cx.spawn(async move |this, cx| {
            let code = made.await;
            let ok = this
                .update(cx, |this, cx| match code {
                    Ok(code) => {
                        let until = Instant::now() + Duration::from_secs(15 * 60);
                        this.party = Some((code, until));
                        this.push_presence(true, cx);
                        true
                    }
                    Err(e) => {
                        this.state.invited.retain(|id| *id != user_id);
                        cx.emit(SocialEvent::Failed(e.to_string()));
                        cx.notify();
                        false
                    }
                })
                .unwrap_or(false);
            if !ok {
                return;
            }
            // Discord takes an invite only once the presence with the
            // party is in; give the update a moment to land first.
            cx.background_executor().timer(Duration::from_secs(1)).await;
            this.update(cx, |this, cx| {
                this.send(Command::Invite { user_id, message: discord_link::INVITE_MESSAGE.into() }, cx)
            })
            .ok();
        })
        .detach();
    }

    /// The Discord ids of the player's Hopper friends, to keep them out of
    /// the Discord lists.
    pub fn on_hopper(&self, cx: &App) -> Vec<u64> {
        discord_link::on_hopper(self.store.read(cx).mailbox_friends(), &self.state.met)
    }

    /// Joining with an accepted invite's code made `hopper` a friend: they
    /// are Discord user `discord`.
    pub fn met(&mut self, hopper: String, discord: u64, cx: &mut Context<Self>) {
        self.state.met(hopper, discord);
        cx.notify();
    }

    /// Accept on an invite: Discord hands back its code, which joins.
    pub fn accept(&mut self, key: &str, cx: &mut Context<Self>) {
        if let Some(i) = self.state.answered(key) {
            self.acted = Some(Instant::now());
            self.accepting = Some(i.invite.sender_id);
            self.send(Command::AcceptInvite(i.invite), cx);
            cx.emit(SocialEvent::Untoast(key.to_string()));
            cx.notify();
        }
    }

    /// No thanks: the invite goes from Hopper; Discord isn't told.
    pub fn dismiss(&mut self, key: &str, cx: &mut Context<Self>) {
        if self.state.answered(key).is_some() {
            cx.emit(SocialEvent::Untoast(key.to_string()));
            cx.notify();
        }
    }

    /// What presence should show now (`discord.rs`, every few seconds):
    /// `None` shows nothing apart from a party.
    pub fn show(&mut self, act: Option<&hopper::discord::Activity>, urgent: bool, cx: &mut Context<Self>) {
        self.activity = act.map(|a| (a.details.clone(), a.state.clone()));
        self.push_presence(urgent, cx);
    }

    /// Sends the presence when it changed: at once for a party or a big
    /// change, else at most once per [`GAP`].
    fn push_presence(&mut self, urgent: bool, cx: &mut Context<Self>) {
        if !self.state.ready() {
            return;
        }
        let want = discord_link::presence_for(self.activity.clone(), self.party.as_ref().map(|(c, _)| c.as_str()));
        if self.sent.as_ref() == Some(&want) {
            return;
        }
        let party_changed = self.sent.as_ref().is_none_or(|s| s.as_ref().and_then(|p| p.party.clone()) != want.as_ref().and_then(|p| p.party.clone()));
        let due = urgent || party_changed || self.sent_at.is_none_or(|t| t.elapsed() >= GAP);
        if !due {
            return;
        }
        let cmd = match &want {
            Some(p) => Command::SetPresence(p.clone()),
            None => Command::ClearPresence,
        };
        self.send(cmd, cx);
        self.sent = Some(want);
        self.sent_at = Some(Instant::now());
    }
}

// ---- made-up events for test builds ----------------------------------------

/// `HOPPER_TEST_SEED`'s `"discord"` part (test builds only), so every
/// linked state can be checked on screen without a Discord login:
/// `{"linked": true, "me": {"id":1,"username":"mikey_fox","display":"Mikey"},
///   "friends": [{"id":2,"username":"kira","display":"Kira","online":true}],
///   "invite": {"id":7,"username":"tomas","display":"Tomás"},
///   "join_secret": "ABCD1234", "drop": false, "hold_link": false}`
/// Link links at once as `me`; the invite arrives a moment after Ready;
/// accepting it gives `join_secret` (a real invite code to test joining);
/// `drop` loses the connection 3 s after Ready and keeps trying;
/// `hold_link` leaves Link waiting, as if the sign-in page were still open.
struct Fake {
    linked: bool,
    me: discord_social::User,
    friends: Vec<discord_social::Friend>,
    invite: Option<discord_social::User>,
    join_secret: String,
    drop: bool,
    hold_link: bool,
    queue: VecDeque<(Instant, Event)>,
}

impl Fake {
    fn from_seed() -> Option<Fake> {
        if !crate::test_window() {
            return None;
        }
        let path = std::env::var_os("HOPPER_TEST_SEED")?;
        let v: serde_json::Value = serde_json::from_slice(&std::fs::read(path).ok()?).ok()?;
        let d = v.get("discord")?;
        let user = |u: &serde_json::Value| discord_social::User {
            id: u["id"].as_u64().unwrap_or(0),
            username: u["username"].as_str().unwrap_or("").into(),
            display: u["display"].as_str().unwrap_or("").into(),
        };
        let friends = d["friends"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|f| {
                let u = user(f);
                discord_social::Friend {
                    id: u.id,
                    username: u.username,
                    display: u.display,
                    online: f["online"].as_bool().unwrap_or(false),
                    discord_friend: true,
                    game_friend: false,
                }
            })
            .collect();
        log::info!("discord-social: test seed in use");
        Some(Fake {
            linked: d["linked"].as_bool().unwrap_or(false),
            me: user(&d["me"]),
            friends,
            invite: d.get("invite").map(user),
            join_secret: d["join_secret"].as_str().unwrap_or("").into(),
            drop: d["drop"].as_bool().unwrap_or(false),
            hold_link: d["hold_link"].as_bool().unwrap_or(false),
            queue: VecDeque::new(),
        })
    }

    fn push(&mut self, after: Duration, e: Event) {
        self.queue.push_back((Instant::now() + after, e));
    }

    /// What the real worker would answer, roughly.
    fn answer(&mut self, cmd: &Command) {
        use discord_social::Status;
        match cmd {
            // Stays in "Linking…" as if the Discord sign-in page were still open.
            Command::Link if self.hold_link => {}
            Command::Connect | Command::Link => {
                self.push(Duration::ZERO, Event::Status(Status::Connecting));
                self.push(Duration::from_millis(400), Event::Status(Status::Ready(self.me.clone())));
                if matches!(cmd, Command::Link) {
                    self.push(Duration::from_millis(400), Event::Linked(self.me.clone()));
                }
                self.push(Duration::from_millis(400), Event::Friends(self.friends.clone()));
                if let Some(from) = self.invite.take() {
                    let mut invite = discord_social::Invite::default();
                    (invite.sender_id, invite.channel_id, invite.message_id, invite.valid) = (from.id, 1, 1, true);
                    self.push(Duration::from_secs(2), Event::InviteReceived { from, invite });
                }
                if self.drop {
                    self.push(Duration::from_secs(3), Event::Status(Status::Reconnecting));
                }
            }
            Command::Unlink => {
                self.push(Duration::ZERO, Event::Friends(Vec::new()));
                self.push(Duration::ZERO, Event::Unlinked);
                self.push(Duration::ZERO, Event::Status(Status::Disconnected));
            }
            Command::AcceptInvite(_) => self.push(Duration::from_millis(300), Event::JoinSecret(self.join_secret.clone())),
            Command::SetPresence(p) => log::info!("discord-social (test): presence {:?} party {}", p.details, p.party.is_some()),
            Command::ClearPresence | Command::Invite { .. } | Command::RegisterLaunchCommand { .. } => {}
        }
    }

    fn poll(&mut self) -> Vec<Event> {
        let now = Instant::now();
        let mut out = Vec::new();
        while self.queue.front().is_some_and(|(at, _)| *at <= now) {
            out.extend(self.queue.pop_front().map(|(_, e)| e));
        }
        out
    }
}
