//! Hopper's link to the Discord Social SDK: account linking, the friends list,
//! rich presence with a party + join secret, and game invites.
//!
//! The SDK is a C library (`discord_partner_sdk.dll`) loaded at run time, so a
//! build without it still runs and says Discord isn't available. Its calls
//! must all come from one thread that keeps pumping `RunCallbacks`, so a
//! worker thread owns the SDK client; the app sends [`Command`]s and polls
//! [`Event`]s (no GPUI types here, the UI polls on a timer).
//!
//! Rules from Discord's terms that shape this crate:
//! - the access and refresh tokens are secrets: they live only in the OS
//!   credential store and never reach a log, `Debug` output or an event;
//! - nothing about Discord friends is stored: [`Event::Friends`] is the only
//!   copy, and unlinking sends an empty list so the UI forgets them.

#![cfg_attr(not(windows), allow(dead_code))]

#[cfg(windows)]
mod ffi;
#[cfg(windows)]
mod sdk;
mod embed;
mod token;
mod worker;

pub use embed::ensure_dll;

use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender};

pub use token::TokenRecord;

/// The scopes Link asks for: `openid` + the social layer (friends, presence,
/// invites, DMs). The spike got these granted without Comms Access approval.
pub const SCOPES: &str = "openid sdk.social_layer";

/// A Discord account, as the SDK names it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct User {
    pub id: u64,
    pub username: String,
    /// The name Discord shows; may equal `username`.
    pub display: String,
}

/// One person in the linked player's friends list (Discord friends and
/// friends made in Hopper's Discord app).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Friend {
    pub id: u64,
    pub username: String,
    pub display: String,
    /// Online, idle, do-not-disturb or streaming; offline and invisible are not.
    pub online: bool,
    /// A friend on Discord itself.
    pub discord_friend: bool,
    /// A friend inside the game (Hopper's Discord app) only.
    pub game_friend: bool,
}

/// The joinable group a presence advertises. Discord only lets friends be
/// invited while the presence has a party and a join secret.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Party {
    pub id: String,
    pub size: u32,
    pub max: u32,
}

/// Rich presence for a linked player. Callers apply `hopper::discord`'s
/// privacy rules before filling it; this crate sends what it is given.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Presence {
    pub details: Option<String>,
    pub state: Option<String>,
    pub party: Option<Party>,
    /// What an invited friend receives on joining (a Hopper friend code).
    pub join_secret: Option<String>,
}

/// A game invite someone sent the player. Plain data: the SDK can rebuild its
/// handle from these fields, so the UI can hold it and accept it later.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Invite {
    pub sender_id: u64,
    pub channel_id: u64,
    pub message_id: u64,
    pub application_id: u64,
    pub parent_application_id: u64,
    pub party_id: String,
    pub session_id: String,
    /// False once the sender's party is gone; accepting then fails.
    pub valid: bool,
    /// The SDK's action type (join / join request), passed back as is.
    pub(crate) kind: i32,
}

/// What the app asks the worker to do.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Command {
    /// Sign in (PKCE in the Discord app or the browser), store the tokens,
    /// connect. Ends with [`Event::Linked`] or a [`Status::Error`].
    Link,
    /// Connect with the stored tokens, refreshing them when expired.
    /// Without stored tokens it reports [`Status::Disconnected`].
    Connect,
    /// Disconnect, delete the stored tokens, revoke them at Discord, and
    /// cancel a sign-in that is still waiting.
    Unlink,
    SetPresence(Presence),
    ClearPresence,
    /// A game invite to a friend; `message` goes with it. The presence must
    /// have a party and join secret first.
    Invite { user_id: u64, message: String },
    /// Accept an invite; the join secret arrives as [`Event::JoinSecret`].
    AcceptInvite(Invite),
    /// What Discord runs to start Hopper when the player joins from Discord
    /// while Hopper is closed.
    RegisterLaunchCommand { exe: PathBuf, args: Vec<String> },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Status {
    Disconnected,
    Connecting,
    /// A linked session dropped; the worker connects again by itself, with
    /// longer waits between tries, until it works or the sign-in is refused.
    Reconnecting,
    Ready(User),
    /// Sign-in or connection failed for good (the SDK's words go to the log).
    Error(Problem),
}

/// Why linking or the connection stopped, for the app to put in words.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Problem {
    /// The sign-in in Discord or the browser didn't finish.
    LinkFailed,
    /// Discord couldn't be reached while linking.
    Unreachable,
    /// Discord no longer takes the saved sign-in (revoked or expired); the
    /// saved tokens are deleted, so the player links again.
    SignedOut,
    /// The OS credential store couldn't read or keep the sign-in.
    Storage,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    Status(Status),
    /// A Link finished: this account is now linked.
    Linked(User),
    /// Tokens are gone; forget everything Discord-related.
    Unlinked,
    /// The whole friends list, online first. Sent on ready, after changes
    /// (at most once a second) and empty on unlink. Never store it.
    Friends(Vec<Friend>),
    InviteReceived { from: User, invite: Invite },
    /// An invite turned invalid (the sender's party ended): hide it.
    InviteGone(Invite),
    /// Accepting an invite, or Join in Discord, gave this secret.
    JoinSecret(String),
    /// A command failed; the text is the SDK's own, for the log only.
    Error(String),
}

/// Why [`Discord::load`] failed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LoadError {
    /// No SDK in this build (or not on Windows).
    Missing,
    /// The DLL is there but didn't load (wrong version, blocked, ...).
    Failed(String),
}

impl std::fmt::Display for LoadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            LoadError::Missing => f.write_str("Discord isn't available in this build"),
            LoadError::Failed(e) => write!(f, "Discord couldn't start: {e}"),
        }
    }
}

impl std::error::Error for LoadError {}

/// The running SDK. Dropping it disconnects and stops the worker.
pub struct Discord {
    tx: Sender<Command>,
    rx: Receiver<Event>,
}

impl Discord {
    /// Loads the SDK from `dll_path` and starts the worker for Discord
    /// application `app_id`. Tokens are kept in the OS credential store,
    /// one entry per `data_dir` when Hopper runs on its own data folder
    /// (`HOPPER_DATA_DIR`), so test copies don't share a sign-in.
    #[cfg(windows)]
    pub fn load(dll_path: &Path, app_id: u64, data_dir: Option<&str>) -> Result<Discord, LoadError> {
        sdk::load_api(dll_path)?;
        let store = token::KeyringStore { user: token::keyring_user(data_dir) };
        Ok(worker::spawn(move || sdk::SdkBackend::new(app_id), store))
    }

    /// Not on Windows: the SDK isn't wired up here yet.
    #[cfg(not(windows))]
    pub fn load(_dll_path: &Path, _app_id: u64, _data_dir: Option<&str>) -> Result<Discord, LoadError> {
        Err(LoadError::Missing)
    }

    /// Queues a command; a stopped worker ignores it.
    pub fn send(&self, cmd: Command) {
        let _ = self.tx.send(cmd);
    }

    /// Every event since the last call, oldest first. Never blocks.
    pub fn poll(&self) -> Vec<Event> {
        self.rx.try_iter().collect()
    }
}

/// Online friends first, then by shown name (case-insensitive), then id, so
/// the list doesn't jump around between updates.
pub fn sort_friends(friends: &mut [Friend]) {
    friends.sort_by(|a, b| {
        b.online
            .cmp(&a.online)
            .then_with(|| a.display.to_lowercase().cmp(&b.display.to_lowercase()))
            .then_with(|| a.id.cmp(&b.id))
    });
}

/// One Windows command line from an exe and its arguments. Quotes what has
/// spaces or quotes, because Discord runs the string as given.
pub fn launch_command_line(exe: &Path, args: &[String]) -> String {
    fn quote(s: &str) -> String {
        if !s.is_empty() && !s.contains([' ', '\t', '"']) {
            return s.to_string();
        }
        // Backslashes only need doubling before a quote (CommandLineToArgvW).
        let mut out = String::from("\"");
        let mut slashes = 0;
        for c in s.chars() {
            match c {
                '\\' => slashes += 1,
                '"' => {
                    out.push_str(&"\\".repeat(slashes * 2 + 1));
                    out.push('"');
                    slashes = 0;
                    continue;
                }
                _ => {}
            }
            if c != '\\' {
                out.push_str(&"\\".repeat(slashes));
                slashes = 0;
                out.push(c);
            }
        }
        out.push_str(&"\\".repeat(slashes * 2));
        out.push('"');
        out
    }
    std::iter::once(quote(&exe.to_string_lossy()))
        .chain(args.iter().map(|a| quote(a)))
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn friend(id: u64, display: &str, online: bool) -> Friend {
        Friend { id, display: display.into(), online, ..Default::default() }
    }

    #[test]
    fn friends_sort_online_first_then_name() {
        let mut list = vec![
            friend(1, "zed", true),
            friend(2, "Amy", false),
            friend(3, "bob", true),
            friend(4, "amy", false),
        ];
        sort_friends(&mut list);
        let ids: Vec<u64> = list.iter().map(|f| f.id).collect();
        assert_eq!(ids, [3, 1, 2, 4]);
    }

    #[test]
    fn launch_command_quotes_only_when_needed() {
        let exe = Path::new(r"C:\Program Files\Hopper\hopper.exe");
        let line = launch_command_line(exe, &["--discord-join".into()]);
        assert_eq!(line, r#""C:\Program Files\Hopper\hopper.exe" --discord-join"#);
        let line = launch_command_line(Path::new(r"C:\h\hopper.exe"), &[r#"a "b""#.into(), r"x\".into()]);
        assert_eq!(line, r#"C:\h\hopper.exe "a \"b\"" x\"#);
        let line = launch_command_line(Path::new(r"C:\h h\"), &[String::new()]);
        assert_eq!(line, r#""C:\h h\\" """#);
    }

    #[test]
    fn missing_sdk_message_is_player_facing() {
        assert_eq!(LoadError::Missing.to_string(), "Discord isn't available in this build");
    }
}
