//! The worker thread: turns [`Command`]s into SDK calls and SDK callbacks into
//! [`Event`]s. The SDK side sits behind [`Backend`] so the flow (link, token
//! refresh, unlink, invites) is tested without the DLL.

use crate::token::{TokenRecord, TokenStore, now};
use crate::{Command, Discord, Event, Friend, Invite, Presence, SCOPES, Status, User};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};

/// How often the SDK's callbacks run; Discord's samples pump about this often.
const PUMP: Duration = Duration::from_millis(10);
/// Presence changes of many friends can fire callbacks in bursts; one list a
/// second is plenty for the UI.
const FRIENDS_EVERY: Duration = Duration::from_secs(1);

/// The SDK client's connection states (`Discord_Client_Status`).
pub(crate) const SDK_DISCONNECTED: i32 = 0;
pub(crate) const SDK_READY: i32 = 3;
pub(crate) const SDK_DISCONNECTING: i32 = 5;

/// The code a finished sign-in returns, to trade for tokens. Short-lived, but
/// still a secret, so no `Debug`.
pub(crate) struct AuthCode {
    pub code: String,
    pub redirect: String,
}

/// What the SDK reported, collected while its callbacks run.
pub(crate) enum Raw {
    /// The client's connection state; `error` is the SDK's text, empty if none.
    Status { status: i32, error: String },
    Authorized(Result<AuthCode, String>),
    /// A token exchange (sign-in or refresh) finished.
    Token(Result<TokenRecord, String>),
    /// The SDK took the access token.
    TokenSet(Result<(), String>),
    /// The SDK says the access token is about to expire.
    TokenExpiring,
    /// Presence, invite or revoke finished; only failures matter.
    Done(Result<(), String>),
    /// A friend was added, removed or changed status.
    FriendsChanged,
    InviteCreated(Invite),
    InviteUpdated(Invite),
    /// A join secret from accepting an invite or joining from Discord.
    Join(Result<String, String>),
}

/// The SDK calls the worker makes. Calls that finish later report back as a
/// [`Raw`] from `run_callbacks`.
pub(crate) trait Backend {
    /// Runs the SDK's pending callbacks and returns what they reported.
    fn run_callbacks(&mut self) -> Vec<Raw>;
    fn authorize(&mut self, scopes: &str);
    fn abort_authorize(&mut self);
    fn get_token(&mut self, code: &AuthCode);
    fn refresh_token(&mut self, refresh: &str);
    fn revoke_token(&mut self, token: &str);
    fn update_token(&mut self, access: &str);
    fn connect(&mut self);
    fn disconnect(&mut self);
    fn current_user(&mut self) -> Option<User>;
    fn user(&mut self, id: u64) -> Option<User>;
    /// Friends only (no blocked or pending), in any order.
    fn friends(&mut self) -> Vec<Friend>;
    fn set_presence(&mut self, presence: &Presence);
    fn clear_presence(&mut self);
    fn send_invite(&mut self, user_id: u64, message: &str);
    fn accept_invite(&mut self, invite: &Invite);
    fn register_launch_command(&mut self, command: &str) -> bool;
}

/// Starts the worker. `make` builds the backend on the worker thread because
/// the SDK client must stay on the thread that created it.
pub(crate) fn spawn<B, S>(make: impl FnOnce() -> B + Send + 'static, store: S) -> Discord
where
    B: Backend + 'static,
    S: TokenStore + Send + 'static,
{
    let (tx, cmd_rx) = mpsc::channel();
    let (evt_tx, rx) = mpsc::channel();
    std::thread::Builder::new()
        .name("discord-social".into())
        .spawn(move || {
            let mut w = Worker::new(make(), store, evt_tx);
            loop {
                match cmd_rx.recv_timeout(PUMP) {
                    Ok(cmd) => w.handle(cmd),
                    Err(RecvTimeoutError::Timeout) => {}
                    // The app dropped its Discord: the backend's Drop disconnects.
                    Err(RecvTimeoutError::Disconnected) => break,
                }
                w.pump();
            }
        })
        .expect("spawn discord-social worker");
    Discord { tx, rx }
}

pub(crate) struct Worker<B, S> {
    b: B,
    store: S,
    tx: Sender<Event>,
    token: Option<TokenRecord>,
    /// A Link is running: Ready ends it with `Linked`.
    linking: bool,
    ready: bool,
    /// Last status sent, so repeats of Connecting aren't sent again.
    last: Option<Status>,
    friends_dirty: bool,
    friends_sent: Option<Instant>,
}

impl<B: Backend, S: TokenStore> Worker<B, S> {
    pub(crate) fn new(b: B, store: S, tx: Sender<Event>) -> Self {
        Self {
            b,
            store,
            tx,
            token: None,
            linking: false,
            ready: false,
            last: None,
            friends_dirty: false,
            friends_sent: None,
        }
    }

    fn emit(&self, e: Event) {
        let _ = self.tx.send(e);
    }

    fn status(&mut self, s: Status) {
        if s == Status::Connecting && self.last == Some(Status::Connecting) {
            return;
        }
        self.last = Some(s.clone());
        self.emit(Event::Status(s));
    }

    /// Sign-in or connection failed: back to not connected, with the reason.
    fn fail(&mut self, text: String) {
        self.linking = false;
        self.status(Status::Error(text));
    }

    pub(crate) fn handle(&mut self, cmd: Command) {
        match cmd {
            Command::Link => {
                self.linking = true;
                self.status(Status::Connecting);
                self.b.authorize(SCOPES);
            }
            Command::Connect => self.connect(),
            Command::Unlink => self.unlink(),
            Command::SetPresence(p) => self.b.set_presence(&p),
            Command::ClearPresence => self.b.clear_presence(),
            Command::Invite { user_id, message } => self.b.send_invite(user_id, &message),
            Command::AcceptInvite(invite) => self.b.accept_invite(&invite),
            Command::RegisterLaunchCommand { exe, args } => {
                let line = crate::launch_command_line(&exe, &args);
                if !self.b.register_launch_command(&line) {
                    self.emit(Event::Error("Discord didn't accept Hopper's launch command".into()));
                }
            }
        }
    }

    fn connect(&mut self) {
        if self.ready {
            // Already up: repeat the state for a UI that just started listening.
            let user = self.b.current_user().unwrap_or_default();
            self.status(Status::Ready(user));
            self.send_friends();
            return;
        }
        let token = match self.store.load() {
            Ok(Some(t)) => t,
            Ok(None) => return self.status(Status::Disconnected),
            Err(e) => return self.fail(e),
        };
        self.status(Status::Connecting);
        if token.needs_refresh(now()) {
            self.b.refresh_token(&token.refresh);
        } else {
            self.b.update_token(&token.access);
        }
        self.token = Some(token);
    }

    fn unlink(&mut self) {
        if self.linking {
            self.b.abort_authorize();
            self.linking = false;
        }
        if self.ready {
            self.b.clear_presence();
        }
        self.b.disconnect();
        self.ready = false;
        let token = self.token.take().or_else(|| self.store.load().ok().flatten());
        if let Err(e) = self.store.delete() {
            self.emit(Event::Error(e));
        }
        // Revoking one token ends the whole grant (access + refresh). The
        // refresh token is used because it outlives the access token.
        if let Some(t) = token {
            self.b.revoke_token(&t.refresh);
        }
        self.emit(Event::Friends(Vec::new()));
        self.emit(Event::Unlinked);
        self.status(Status::Disconnected);
    }

    pub(crate) fn pump(&mut self) {
        for raw in self.b.run_callbacks() {
            self.on_raw(raw);
        }
        let due = self.friends_sent.is_none_or(|t| t.elapsed() >= FRIENDS_EVERY);
        if self.ready && self.friends_dirty && due {
            self.send_friends();
        }
    }

    fn send_friends(&mut self) {
        let mut list = self.b.friends();
        crate::sort_friends(&mut list);
        self.friends_dirty = false;
        self.friends_sent = Some(Instant::now());
        self.emit(Event::Friends(list));
    }

    fn on_raw(&mut self, raw: Raw) {
        match raw {
            Raw::Authorized(Ok(code)) => self.b.get_token(&code),
            Raw::Authorized(Err(e)) => self.fail(e),
            Raw::Token(Ok(t)) => {
                // Still connect when saving fails; the player only has to link again next start.
                if let Err(e) = self.store.save(&t) {
                    self.emit(Event::Error(e));
                }
                self.b.update_token(&t.access);
                self.token = Some(t);
            }
            Raw::Token(Err(e)) => self.fail(e),
            Raw::TokenSet(Ok(())) => {
                // A refresh while connected only swaps the token.
                if !self.ready {
                    self.b.connect();
                }
            }
            Raw::TokenSet(Err(e)) => self.fail(e),
            Raw::TokenExpiring => {
                if let Some(t) = &self.token {
                    self.b.refresh_token(&t.refresh);
                }
            }
            Raw::Status { status, error } => self.on_status(status, error),
            Raw::Done(Ok(())) => {}
            Raw::Done(Err(e)) => self.emit(Event::Error(e)),
            Raw::FriendsChanged => self.friends_dirty = true,
            Raw::InviteCreated(invite) => {
                if invite.valid {
                    let from = self
                        .b
                        .user(invite.sender_id)
                        .unwrap_or_else(|| User { id: invite.sender_id, ..Default::default() });
                    self.emit(Event::InviteReceived { from, invite });
                }
            }
            Raw::InviteUpdated(invite) => {
                if !invite.valid {
                    self.emit(Event::InviteGone(invite));
                }
            }
            Raw::Join(Ok(secret)) => self.emit(Event::JoinSecret(secret)),
            Raw::Join(Err(e)) => self.emit(Event::Error(e)),
        }
    }

    fn on_status(&mut self, status: i32, error: String) {
        match status {
            SDK_READY => {
                self.ready = true;
                let user = self.b.current_user().unwrap_or_default();
                self.status(Status::Ready(user.clone()));
                if std::mem::take(&mut self.linking) {
                    self.emit(Event::Linked(user));
                }
                self.send_friends();
            }
            SDK_DISCONNECTED => {
                let was_ready = std::mem::take(&mut self.ready);
                if !error.is_empty() {
                    self.fail(error);
                } else if was_ready || self.last != Some(Status::Disconnected) {
                    self.status(Status::Disconnected);
                }
            }
            // On the way down; Disconnected follows.
            SDK_DISCONNECTING => {}
            // Connecting, connected-not-ready, reconnecting, waiting on HTTP.
            _ => {
                self.ready = false;
                self.status(Status::Connecting);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::sync::{Arc, Mutex};

    /// Records calls; tests push the callbacks the SDK would make.
    #[derive(Default)]
    struct Fake {
        calls: Vec<String>,
        raws: Vec<Raw>,
        friends: Vec<Friend>,
        launch_ok: bool,
    }

    #[derive(Clone, Default)]
    struct FakeBackend(Arc<Mutex<Fake>>);

    impl FakeBackend {
        fn call(&self, s: String) {
            self.0.lock().unwrap().calls.push(s);
        }
        fn push(&self, r: Raw) {
            self.0.lock().unwrap().raws.push(r);
        }
        fn calls(&self) -> Vec<String> {
            std::mem::take(&mut self.0.lock().unwrap().calls)
        }
    }

    impl Backend for FakeBackend {
        fn run_callbacks(&mut self) -> Vec<Raw> {
            std::mem::take(&mut self.0.lock().unwrap().raws)
        }
        fn authorize(&mut self, scopes: &str) {
            self.call(format!("authorize {scopes}"));
        }
        fn abort_authorize(&mut self) {
            self.call("abort".into());
        }
        fn get_token(&mut self, code: &AuthCode) {
            self.call(format!("get_token {}", code.code));
        }
        fn refresh_token(&mut self, refresh: &str) {
            self.call(format!("refresh {refresh}"));
        }
        fn revoke_token(&mut self, token: &str) {
            self.call(format!("revoke {token}"));
        }
        fn update_token(&mut self, access: &str) {
            self.call(format!("update {access}"));
        }
        fn connect(&mut self) {
            self.call("connect".into());
        }
        fn disconnect(&mut self) {
            self.call("disconnect".into());
        }
        fn current_user(&mut self) -> Option<User> {
            Some(User { id: 7, username: "me".into(), display: "Me".into() })
        }
        fn user(&mut self, id: u64) -> Option<User> {
            (id == 9).then(|| User { id: 9, username: "pal".into(), display: "Pal".into() })
        }
        fn friends(&mut self) -> Vec<Friend> {
            self.0.lock().unwrap().friends.clone()
        }
        fn set_presence(&mut self, p: &Presence) {
            self.call(format!("presence {:?}", p.join_secret));
        }
        fn clear_presence(&mut self) {
            self.call("clear".into());
        }
        fn send_invite(&mut self, user_id: u64, message: &str) {
            self.call(format!("invite {user_id} {message}"));
        }
        fn accept_invite(&mut self, invite: &Invite) {
            self.call(format!("accept {}", invite.message_id));
        }
        fn register_launch_command(&mut self, command: &str) -> bool {
            self.call(format!("launch {command}"));
            self.0.lock().unwrap().launch_ok
        }
    }

    #[derive(Default)]
    struct MemStore(RefCell<Option<TokenRecord>>);

    impl TokenStore for MemStore {
        fn load(&self) -> Result<Option<TokenRecord>, String> {
            Ok(self.0.borrow().clone())
        }
        fn save(&self, t: &TokenRecord) -> Result<(), String> {
            *self.0.borrow_mut() = Some(t.clone());
            Ok(())
        }
        fn delete(&self) -> Result<(), String> {
            *self.0.borrow_mut() = None;
            Ok(())
        }
    }

    fn token(access: &str, refresh: &str, expires_in: i32) -> TokenRecord {
        TokenRecord::new(access.into(), refresh.into(), expires_in, SCOPES.into(), now())
    }

    fn me() -> User {
        User { id: 7, username: "me".into(), display: "Me".into() }
    }

    fn setup(stored: Option<TokenRecord>) -> (Worker<FakeBackend, MemStore>, FakeBackend, mpsc::Receiver<Event>) {
        let fake = FakeBackend::default();
        let (tx, rx) = mpsc::channel();
        let w = Worker::new(fake.clone(), MemStore(RefCell::new(stored)), tx);
        (w, fake, rx)
    }

    fn events(rx: &mpsc::Receiver<Event>) -> Vec<Event> {
        rx.try_iter().collect()
    }

    fn ready(w: &mut Worker<FakeBackend, MemStore>, fake: &FakeBackend) {
        fake.push(Raw::Status { status: SDK_READY, error: String::new() });
        w.pump();
    }

    #[test]
    fn link_signs_in_stores_tokens_and_connects() {
        let (mut w, fake, rx) = setup(None);
        fake.0.lock().unwrap().friends = vec![
            Friend { id: 1, display: "b".into(), ..Default::default() },
            Friend { id: 2, display: "a".into(), online: true, ..Default::default() },
        ];
        w.handle(Command::Link);
        assert_eq!(fake.calls(), ["authorize openid sdk.social_layer"]);
        assert_eq!(events(&rx), [Event::Status(Status::Connecting)]);

        fake.push(Raw::Authorized(Ok(AuthCode { code: "C0DE".into(), redirect: "r".into() })));
        w.pump();
        assert_eq!(fake.calls(), ["get_token C0DE"]);

        fake.push(Raw::Token(Ok(token("AT", "RT", 604800))));
        w.pump();
        assert_eq!(fake.calls(), ["update AT"]);
        assert_eq!(w.store.0.borrow().as_ref().unwrap().refresh, "RT");

        fake.push(Raw::TokenSet(Ok(())));
        fake.push(Raw::Status { status: 1, error: String::new() });
        w.pump();
        assert_eq!(fake.calls(), ["connect"]);

        ready(&mut w, &fake);
        let ev = events(&rx);
        assert_eq!(ev[0], Event::Status(Status::Ready(me())));
        assert_eq!(ev[1], Event::Linked(me()));
        let Event::Friends(list) = &ev[2] else { panic!("{ev:?}") };
        assert_eq!(list.iter().map(|f| f.id).collect::<Vec<_>>(), [2, 1]);
        assert_eq!(ev.len(), 3, "Connecting isn't repeated: {ev:?}");
    }

    #[test]
    fn denied_sign_in_reports_the_sdk_text() {
        let (mut w, fake, rx) = setup(None);
        w.handle(Command::Link);
        fake.push(Raw::Authorized(Err("access_denied".into())));
        w.pump();
        assert_eq!(events(&rx).last(), Some(&Event::Status(Status::Error("access_denied".into()))));
        // A later Ready (e.g. Connect) is not mistaken for the end of a Link.
        w.handle(Command::Connect);
        ready(&mut w, &fake);
        assert!(!events(&rx).iter().any(|e| matches!(e, Event::Linked(_))));
    }

    #[test]
    fn connect_without_tokens_stays_disconnected() {
        let (mut w, fake, rx) = setup(None);
        w.handle(Command::Connect);
        assert!(fake.calls().is_empty());
        assert_eq!(events(&rx), [Event::Status(Status::Disconnected)]);
    }

    #[test]
    fn connect_uses_a_fresh_token_as_is() {
        let (mut w, fake, _rx) = setup(Some(token("AT", "RT", 604800)));
        w.handle(Command::Connect);
        assert_eq!(fake.calls(), ["update AT"]);
    }

    #[test]
    fn connect_refreshes_an_expired_token_and_saves_the_new_one() {
        let (mut w, fake, _rx) = setup(Some(token("OLD", "RT", 10)));
        w.handle(Command::Connect);
        assert_eq!(fake.calls(), ["refresh RT"]);
        fake.push(Raw::Token(Ok(token("NEW", "RT2", 604800))));
        w.pump();
        assert_eq!(fake.calls(), ["update NEW"]);
        assert_eq!(w.store.0.borrow().as_ref().unwrap().access, "NEW");
    }

    #[test]
    fn expiring_token_while_connected_refreshes_without_reconnecting() {
        let (mut w, fake, _rx) = setup(Some(token("AT", "RT", 604800)));
        w.handle(Command::Connect);
        fake.push(Raw::TokenSet(Ok(())));
        w.pump();
        ready(&mut w, &fake);
        fake.calls();
        fake.push(Raw::TokenExpiring);
        w.pump();
        fake.push(Raw::Token(Ok(token("AT2", "RT2", 604800))));
        fake.push(Raw::TokenSet(Ok(())));
        w.pump();
        assert_eq!(fake.calls(), ["refresh RT", "update AT2"]);
    }

    #[test]
    fn unlink_forgets_tokens_and_friends_and_revokes() {
        let (mut w, fake, rx) = setup(Some(token("AT", "RT", 604800)));
        w.handle(Command::Connect);
        ready(&mut w, &fake);
        fake.calls();
        events(&rx);
        w.handle(Command::Unlink);
        assert_eq!(fake.calls(), ["clear", "disconnect", "revoke RT"]);
        assert!(w.store.0.borrow().is_none());
        assert_eq!(
            events(&rx),
            [Event::Friends(vec![]), Event::Unlinked, Event::Status(Status::Disconnected)]
        );
        // The SDK's own Disconnected afterwards doesn't repeat the status.
        fake.push(Raw::Status { status: SDK_DISCONNECTED, error: String::new() });
        w.pump();
        assert!(events(&rx).is_empty());
    }

    #[test]
    fn unlink_during_sign_in_cancels_it() {
        let (mut w, fake, _rx) = setup(None);
        w.handle(Command::Link);
        fake.calls();
        w.handle(Command::Unlink);
        assert_eq!(fake.calls(), ["abort", "disconnect"]);
    }

    #[test]
    fn connection_lost_reports_the_sdk_error() {
        let (mut w, fake, rx) = setup(Some(token("AT", "RT", 604800)));
        w.handle(Command::Connect);
        ready(&mut w, &fake);
        events(&rx);
        fake.push(Raw::Status { status: SDK_DISCONNECTED, error: "UnexpectedClose".into() });
        w.pump();
        assert_eq!(events(&rx), [Event::Status(Status::Error("UnexpectedClose".into()))]);
    }

    #[test]
    fn friend_changes_are_batched() {
        let (mut w, fake, rx) = setup(Some(token("AT", "RT", 604800)));
        w.handle(Command::Connect);
        ready(&mut w, &fake);
        events(&rx);
        fake.push(Raw::FriendsChanged);
        fake.push(Raw::FriendsChanged);
        w.pump();
        // Sent on ready just now: the change waits for the next second.
        assert!(events(&rx).is_empty());
        w.friends_sent = Some(Instant::now() - FRIENDS_EVERY);
        w.pump();
        assert!(matches!(events(&rx)[..], [Event::Friends(_)]));
    }

    #[test]
    fn invites_arrive_go_and_accept_to_a_join_secret() {
        let (mut w, fake, rx) = setup(None);
        let invite = Invite { sender_id: 9, message_id: 55, valid: true, ..Default::default() };
        fake.push(Raw::InviteCreated(invite.clone()));
        w.pump();
        let from = User { id: 9, username: "pal".into(), display: "Pal".into() };
        assert_eq!(events(&rx), [Event::InviteReceived { from, invite: invite.clone() }]);

        w.handle(Command::AcceptInvite(invite.clone()));
        assert_eq!(fake.calls(), ["accept 55"]);
        fake.push(Raw::Join(Ok("HOP-ABCD".into())));
        // Join from Discord (Hopper launched by Discord) gives the same event.
        fake.push(Raw::Join(Ok("HOP-EFGH".into())));
        w.pump();
        assert_eq!(events(&rx), [Event::JoinSecret("HOP-ABCD".into()), Event::JoinSecret("HOP-EFGH".into())]);

        let gone = Invite { valid: false, ..invite };
        fake.push(Raw::InviteUpdated(gone.clone()));
        w.pump();
        assert_eq!(events(&rx), [Event::InviteGone(gone)]);
    }

    #[test]
    fn failed_commands_pass_the_sdk_text_through() {
        let (mut w, fake, rx) = setup(None);
        w.handle(Command::Invite { user_id: 9, message: "Join me".into() });
        w.handle(Command::SetPresence(Presence { join_secret: Some("HOP-1".into()), ..Default::default() }));
        assert_eq!(fake.calls(), ["invite 9 Join me", "presence Some(\"HOP-1\")"]);
        fake.push(Raw::Done(Err("Rate limited".into())));
        w.pump();
        assert_eq!(events(&rx), [Event::Error("Rate limited".into())]);
    }

    #[test]
    fn launch_command_refusal_is_an_error() {
        let (mut w, fake, rx) = setup(None);
        w.handle(Command::RegisterLaunchCommand { exe: "C:\\h\\hopper.exe".into(), args: vec!["--x".into()] });
        assert_eq!(fake.calls(), ["launch C:\\h\\hopper.exe --x"]);
        assert!(matches!(events(&rx)[..], [Event::Error(_)]));
        fake.0.lock().unwrap().launch_ok = true;
        w.handle(Command::RegisterLaunchCommand { exe: "C:\\h\\hopper.exe".into(), args: vec![] });
        assert!(events(&rx).is_empty());
    }

    /// The real thread: commands in, events out, worker stops with the handle.
    #[test]
    fn spawned_worker_round_trip() {
        #[derive(Default)]
        struct SendStore(Mutex<Option<TokenRecord>>);
        impl TokenStore for SendStore {
            fn load(&self) -> Result<Option<TokenRecord>, String> {
                Ok(self.0.lock().unwrap().clone())
            }
            fn save(&self, t: &TokenRecord) -> Result<(), String> {
                *self.0.lock().unwrap() = Some(t.clone());
                Ok(())
            }
            fn delete(&self) -> Result<(), String> {
                *self.0.lock().unwrap() = None;
                Ok(())
            }
        }

        let fake = FakeBackend::default();
        let inner = fake.clone();
        let discord = spawn(move || inner, SendStore::default());
        discord.send(Command::Link);
        // The SDK answers sign-in; the worker should ask for tokens next.
        fake.push(Raw::Authorized(Ok(AuthCode { code: "X".into(), redirect: String::new() })));

        let deadline = Instant::now() + Duration::from_secs(5);
        let mut got = Vec::new();
        while Instant::now() < deadline {
            got.extend(discord.poll());
            if fake.0.lock().unwrap().calls.iter().any(|c| c == "get_token X") {
                break;
            }
            std::thread::yield_now();
        }
        got.extend(discord.poll());
        assert!(fake.calls().contains(&"get_token X".to_string()), "worker never asked for tokens");
        assert_eq!(got.first(), Some(&Event::Status(Status::Connecting)));
        drop(discord);
    }
}
