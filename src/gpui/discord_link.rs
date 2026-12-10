//! A linked Discord account as Hopper's screens see it: what the Discord
//! Social SDK last said (the account, its friends, invites waiting) folded
//! into one state that Settings, the Invite sheet and the People tab draw.
//! No GPUI and no SDK here, so the rules are tested on their own;
//! `discord_social.rs` feeds it the SDK's events.
//!
//! Discord's terms: nothing about Discord friends is stored. This state
//! lives for the session and unlinking empties it.

use discord_social::{Event, Friend, Invite, Party, Presence, Problem, Status, User};

/// What Invite sends with the game invite.
pub const INVITE_MESSAGE: &str = "Join me on Hopper";

/// Shown while a linked account's connection is coming back by itself.
pub const RECONNECTING: &str = "Lost the connection to Discord. Trying again…";

/// The connection, for Settings.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Conn {
    /// Not loaded, or Discord said it isn't connected.
    #[default]
    Off,
    /// Link was pressed: the player signs in in Discord or the browser.
    Linking,
    /// Connecting with the saved sign-in.
    Connecting,
    /// The connection dropped; it comes back by itself.
    Reconnecting,
    Ready(User),
    /// Linking or connecting failed: a sentence for the player.
    Error(String),
}

/// Why linking stopped, in words for the player (the SDK's own text and
/// code are in the log).
pub fn says(p: Problem) -> &'static str {
    match p {
        Problem::LinkFailed => "Linking didn't finish. Try again.",
        Problem::Unreachable => "Couldn't reach Discord. Check your internet, then try again.",
        Problem::SignedOut => "Discord signed Hopper out. Link Discord again.",
        Problem::Storage => "Hopper couldn't keep your Discord sign-in on this PC. Try linking again.",
    }
}

/// An invite someone sent the player, until it's answered or gone.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Incoming {
    pub from: User,
    pub invite: Invite,
}

impl Incoming {
    /// The sender's name as Discord shows it.
    pub fn name(&self) -> String {
        shown(&self.from.display, &self.from.username)
    }

    /// One key per invite (its message), for the toast.
    pub fn key(&self) -> String {
        key_of(&self.invite)
    }
}

fn key_of(i: &Invite) -> String {
    format!("{}:{}", i.channel_id, i.message_id)
}

/// What the app does after an event, beyond redrawing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Effect {
    /// Save whether this PC is linked (Settings' `discord_linked`).
    SaveLinked(bool),
    /// Tell Discord how to start Hopper for a Join (once per run).
    RegisterLaunch,
    /// Show the invite's toast.
    Toast(Incoming),
    /// Take this invite's toast down (its key).
    Untoast(String),
    /// Redeem this code: an invite was accepted, here or in Discord.
    Join(String),
    /// Something failed; Discord's own words, for the log.
    Failed(String),
    /// Tell Hopper friends this Discord id (empty after Unlink), so their
    /// Hopper doesn't list the player twice.
    Share(String),
}

#[derive(Debug, Default)]
pub struct LinkState {
    pub conn: Conn,
    /// Online first, then by name (`discord_social::sort_friends`).
    pub friends: Vec<Friend>,
    /// Invites waiting for an answer, oldest first.
    pub incoming: Vec<Incoming>,
    /// Friends invited this run: their row says Invited.
    pub invited: Vec<u64>,
    /// Hopper friends met through an accepted Discord invite this run (their
    /// Hopper id, their Discord id), for before their Hopper shares it.
    pub met: Vec<(String, u64)>,
    /// The launch command is registered for this run.
    registered: bool,
}

impl LinkState {
    /// Link was pressed.
    pub fn linking(&mut self) {
        self.conn = Conn::Linking;
    }

    /// Unlink was pressed: everything Discord-related goes at once, before
    /// the SDK confirms.
    pub fn unlinked(&mut self) -> Vec<Effect> {
        let gone = self.incoming.drain(..).map(|i| Effect::Untoast(i.key())).collect::<Vec<_>>();
        *self = LinkState { registered: self.registered, ..Default::default() };
        [Effect::SaveLinked(false), Effect::Share(String::new())].into_iter().chain(gone).collect()
    }

    /// Accepting an invite from Discord user `discord` made `hopper` (their
    /// Hopper id) a friend.
    pub fn met(&mut self, hopper: String, discord: u64) {
        self.met.retain(|(h, _)| *h != hopper);
        self.met.push((hopper, discord));
    }

    /// Drops invites from people who are already Hopper friends; the keys
    /// of their toasts.
    pub fn drop_known(&mut self, on_hopper: &[u64]) -> Vec<String> {
        let mut gone = Vec::new();
        self.incoming.retain(|i| {
            let known = on_hopper.contains(&i.from.id);
            if known {
                gone.push(i.key());
            }
            !known
        });
        gone
    }

    /// The linked account, once connected.
    pub fn me(&self) -> Option<&User> {
        match &self.conn {
            Conn::Ready(u) => Some(u),
            _ => None,
        }
    }

    pub fn ready(&self) -> bool {
        self.me().is_some()
    }

    /// Takes an answered or dismissed invite off the list (its key).
    pub fn answered(&mut self, key: &str) -> Option<Incoming> {
        let i = self.incoming.iter().position(|i| i.key() == key)?;
        Some(self.incoming.remove(i))
    }

    pub fn apply(&mut self, e: Event) -> Vec<Effect> {
        match e {
            Event::Status(s) => self.status(s),
            Event::Linked(u) => {
                self.conn = Conn::Ready(u);
                vec![Effect::SaveLinked(true)]
            }
            Event::Unlinked => self.unlinked(),
            Event::Friends(mut list) => {
                discord_social::sort_friends(&mut list);
                self.friends = list;
                Vec::new()
            }
            Event::InviteReceived { from, invite } => {
                let key = key_of(&invite);
                if !invite.valid || self.incoming.iter().any(|i| i.key() == key) {
                    return Vec::new();
                }
                let inc = Incoming { from, invite };
                self.incoming.push(inc.clone());
                vec![Effect::Toast(inc)]
            }
            Event::InviteGone(invite) => {
                let key = key_of(&invite);
                match self.answered(&key) {
                    Some(_) => vec![Effect::Untoast(key)],
                    None => Vec::new(),
                }
            }
            Event::JoinSecret(code) => {
                let code = code.trim().to_string();
                if code.is_empty() { Vec::new() } else { vec![Effect::Join(code)] }
            }
            Event::Error(e) => vec![Effect::Failed(e)],
        }
    }

    fn status(&mut self, s: Status) -> Vec<Effect> {
        match s {
            // A sign-in in progress reports Connecting too; it stays Linking
            // until it ends.
            Status::Connecting if self.conn == Conn::Linking => Vec::new(),
            Status::Connecting => {
                self.conn = Conn::Connecting;
                Vec::new()
            }
            Status::Reconnecting => {
                self.conn = Conn::Reconnecting;
                Vec::new()
            }
            Status::Ready(u) => {
                // Every connect: the store only sends it when it changed.
                let share = (u.id != 0).then(|| Effect::Share(u.id.to_string()));
                self.conn = Conn::Ready(u);
                let register = (!std::mem::replace(&mut self.registered, true)).then_some(Effect::RegisterLaunch);
                share.into_iter().chain(register).collect()
            }
            Status::Disconnected => {
                // Straight from Off (Connect found no saved sign-in): this PC
                // isn't linked any more, so it stops loading Discord at start.
                let none_saved = self.conn == Conn::Off;
                self.conn = Conn::Off;
                if none_saved { vec![Effect::SaveLinked(false)] } else { Vec::new() }
            }
            Status::Error(p) => {
                self.conn = Conn::Error(says(p).into());
                Vec::new()
            }
        }
    }
}

/// Discord's shown name, or the user name when it has none.
pub fn shown(display: &str, username: &str) -> String {
    let d = display.trim();
    if d.is_empty() { username.trim().to_string() } else { d.to_string() }
}

/// A Discord friend's row in the Invite sheet or on the People tab.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RowState {
    /// Can be invited.
    Invite,
    /// Invited this run.
    Invited,
    /// Already a Hopper friend.
    Friend,
}

pub fn row_state(f: &Friend, invited: &[u64], on_hopper: &[u64]) -> RowState {
    if on_hopper.contains(&f.id) {
        RowState::Friend
    } else if invited.contains(&f.id) {
        RowState::Invited
    } else {
        RowState::Invite
    }
}

/// The Invite sheet's two sections: online, then offline. The list is
/// already sorted online first.
pub fn by_online(friends: &[Friend]) -> (Vec<&Friend>, Vec<&Friend>) {
    friends.iter().partition(|f| f.online)
}

/// The Discord ids of the player's Hopper friends: the one their Hopper
/// shares (`discord_id`, while they have Discord linked), else the one an
/// accepted Discord invite showed this run (`met`).
pub fn on_hopper(friends: &[hopper::mailbox::Friend], met: &[(String, u64)]) -> Vec<u64> {
    friends
        .iter()
        .filter_map(|f| {
            f.discord_id.parse::<u64>().ok().filter(|id| *id != 0).or_else(|| met.iter().find(|(h, _)| *h == f.id).map(|(_, d)| *d))
        })
        .collect()
}

/// People tab: Discord friends who aren't Hopper friends yet. `on_hopper`
/// holds the Discord ids of Hopper friends ([`on_hopper`]).
pub fn not_on_hopper<'a>(friends: &'a [Friend], on_hopper: &[u64]) -> Vec<&'a Friend> {
    friends.iter().filter(|f| !on_hopper.contains(&f.id)).collect()
}

/// How many People shows before Show all.
pub const PEOPLE_FIRST: usize = 5;

/// The People section's rows: the first few, or all when opened.
pub fn people_rows<'a>(list: &[&'a Friend], all: bool) -> Vec<&'a Friend> {
    list.iter().take(if all { usize::MAX } else { PEOPLE_FIRST }).copied().collect()
}

/// The line under a Discord friend's name.
pub fn friend_line(f: &Friend, state: &RowState) -> &'static str {
    match state {
        RowState::Friend => "Already your friend",
        RowState::Invited => "Invite sent. They get it in Discord.",
        RowState::Invite if f.online => "Online on Discord",
        RowState::Invite => "Offline on Discord",
    }
}

/// The presence a linked player sends: the activity's words (already past
/// `hopper::discord`'s privacy rules), and a joinable party while an
/// invite code sent through Discord still works. Nothing when there's
/// neither.
pub fn presence_for(details: Option<(String, Option<String>)>, join: Option<&str>) -> Option<Presence> {
    if details.is_none() && join.is_none() {
        return None;
    }
    let (details, state) = match details {
        Some((d, s)) => (Some(d).filter(|d| !d.is_empty()), s),
        None => (None, None),
    };
    // The party id is shown to nobody; it must only differ per code. One
    // code lets one friend in: you and them.
    let party = join.map(|code| Party { id: format!("hopper-{:016x}", fnv(code)), size: 1, max: 2 });
    Some(Presence { details, state, party, join_secret: join.map(str::to_string) })
}

/// A short stable hash, so the party id doesn't carry the code itself.
fn fnv(s: &str) -> u64 {
    s.bytes().fold(0xcbf2_9ce4_8422_2325, |h, b| (h ^ u64::from(b)).wrapping_mul(0x100_0000_01b3))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn user(id: u64, name: &str) -> User {
        User { id, username: name.to_lowercase(), display: name.into() }
    }

    fn friend(id: u64, name: &str, online: bool) -> Friend {
        Friend { id, username: name.to_lowercase(), display: name.into(), online, discord_friend: true, game_friend: false }
    }

    fn invite(msg: u64, valid: bool) -> Invite {
        // Built field by field: the SDK's action type is private to the crate.
        let mut i = Invite::default();
        (i.sender_id, i.channel_id, i.message_id, i.valid) = (7, 1, msg, valid);
        i
    }

    #[test]
    fn link_then_ready_saves_the_flag_and_registers_once() {
        let mut s = LinkState::default();
        s.linking();
        assert!(s.apply(Event::Status(Status::Connecting)).is_empty());
        assert_eq!(s.conn, Conn::Linking);
        assert_eq!(
            s.apply(Event::Status(Status::Ready(user(1, "Mikey")))),
            [Effect::Share("1".into()), Effect::RegisterLaunch]
        );
        assert_eq!(s.apply(Event::Linked(user(1, "Mikey"))), [Effect::SaveLinked(true)]);
        assert_eq!(s.me().map(|u| u.id), Some(1));
        // Reconnects share the id again (the store skips repeats) but don't register again.
        s.apply(Event::Status(Status::Connecting));
        assert_eq!(s.apply(Event::Status(Status::Ready(user(1, "Mikey")))), [Effect::Share("1".into())]);
        // An account Discord couldn't name has no id to share.
        assert!(s.apply(Event::Status(Status::Ready(User::default()))).is_empty());
    }

    #[test]
    fn a_dropped_connection_says_it_is_trying_again() {
        let mut s = LinkState::default();
        s.apply(Event::Status(Status::Ready(user(1, "a"))));
        assert!(s.apply(Event::Status(Status::Reconnecting)).is_empty());
        assert_eq!(s.conn, Conn::Reconnecting);
        assert!(!s.ready());
        assert_eq!(RECONNECTING, "Lost the connection to Discord. Trying again…");
    }

    #[test]
    fn no_saved_sign_in_at_start_clears_the_flag_but_a_drop_does_not() {
        let mut s = LinkState::default();
        assert_eq!(s.apply(Event::Status(Status::Disconnected)), [Effect::SaveLinked(false)]);
        let mut s = LinkState::default();
        s.apply(Event::Status(Status::Connecting));
        s.apply(Event::Status(Status::Ready(user(1, "a"))));
        assert!(s.apply(Event::Status(Status::Disconnected)).is_empty());
        assert_eq!(s.conn, Conn::Off);
    }

    #[test]
    fn a_failed_link_says_it_plainly() {
        let mut s = LinkState::default();
        s.linking();
        s.apply(Event::Status(Status::Error(Problem::LinkFailed)));
        assert_eq!(s.conn, Conn::Error("Linking didn't finish. Try again.".into()));
        s.apply(Event::Status(Status::Error(Problem::SignedOut)));
        assert_eq!(s.conn, Conn::Error("Discord signed Hopper out. Link Discord again.".into()));
        // No SDK words or codes reach the player.
        for p in [Problem::LinkFailed, Problem::Unreachable, Problem::SignedOut, Problem::Storage] {
            let t = says(p);
            assert!(t.ends_with('.') && !t.contains('(') && !t.contains('_'), "{t}");
        }
        assert_eq!(s.apply(Event::Error("Rate limited".into())), [Effect::Failed("Rate limited".into())]);
    }

    #[test]
    fn invites_toast_once_and_go_when_gone() {
        let mut s = LinkState::default();
        let from = user(7, "Kira");
        let fx = s.apply(Event::InviteReceived { from: from.clone(), invite: invite(5, true) });
        assert!(matches!(&fx[..], [Effect::Toast(i)] if i.name() == "Kira"));
        // The same invite again, and one already invalid: nothing.
        assert!(s.apply(Event::InviteReceived { from: from.clone(), invite: invite(5, true) }).is_empty());
        assert!(s.apply(Event::InviteReceived { from, invite: invite(6, false) }).is_empty());
        assert_eq!(s.incoming.len(), 1);
        // Gone arrives with valid = false: matched by its message.
        assert_eq!(s.apply(Event::InviteGone(invite(5, false))), [Effect::Untoast("1:5".into())]);
        assert!(s.incoming.is_empty());
        assert!(s.apply(Event::InviteGone(invite(5, false))).is_empty());
    }

    #[test]
    fn a_join_secret_becomes_a_code_to_redeem() {
        let mut s = LinkState::default();
        assert_eq!(s.apply(Event::JoinSecret(" ABCD1234 ".into())), [Effect::Join("ABCD1234".into())]);
        assert!(s.apply(Event::JoinSecret("  ".into())).is_empty());
    }

    #[test]
    fn unlinking_forgets_friends_invites_and_the_flag() {
        let mut s = LinkState::default();
        s.apply(Event::Status(Status::Ready(user(1, "a"))));
        s.apply(Event::Friends(vec![friend(2, "b", true)]));
        s.apply(Event::InviteReceived { from: user(7, "k"), invite: invite(5, true) });
        s.invited.push(2);
        s.met("hop-b".into(), 2);
        let fx = s.apply(Event::Unlinked);
        assert_eq!(fx, [Effect::SaveLinked(false), Effect::Share(String::new()), Effect::Untoast("1:5".into())]);
        assert!(s.friends.is_empty() && s.incoming.is_empty() && s.invited.is_empty() && s.met.is_empty());
        assert_eq!(s.conn, Conn::Off);
        // Linking again in the same run doesn't register the command twice.
        assert_eq!(s.apply(Event::Status(Status::Ready(user(1, "a")))), [Effect::Share("1".into())]);
    }

    fn hopper_friend(id: &str, discord: &str) -> hopper::mailbox::Friend {
        hopper::mailbox::Friend { id: id.into(), discord_id: discord.into(), ..Default::default() }
    }

    #[test]
    fn hopper_friends_are_matched_by_shared_or_met_discord_ids() {
        let friends = [hopper_friend("a", "11"), hopper_friend("b", ""), hopper_friend("c", ""), hopper_friend("d", "junk")];
        // b was met through an invite this run; c and d say nothing usable.
        let met = [("b".to_string(), 22), ("gone".to_string(), 99)];
        assert_eq!(on_hopper(&friends, &met), [11, 22]);
        // What their Hopper shares wins over what an invite showed.
        assert_eq!(on_hopper(&[hopper_friend("b", "33")], &met), [33]);
        let discord = [friend(11, "Ann", true), friend(22, "Bo", true), friend(44, "Cy", false)];
        let ids: Vec<u64> = not_on_hopper(&discord, &on_hopper(&friends, &met)).iter().map(|f| f.id).collect();
        assert_eq!(ids, [44]);
    }

    #[test]
    fn invites_from_hopper_friends_are_dropped() {
        let mut s = LinkState::default();
        s.apply(Event::InviteReceived { from: user(7, "Kira"), invite: invite(5, true) });
        assert!(s.drop_known(&[8]).is_empty());
        assert_eq!(s.incoming.len(), 1);
        assert_eq!(s.drop_known(&[7]), ["1:5"]);
        assert!(s.incoming.is_empty());
        s.met("hop-k".into(), 7);
        s.met("hop-k".into(), 8);
        assert_eq!(s.met, [("hop-k".to_string(), 8)]);
    }

    #[test]
    fn friends_arrive_sorted_and_split_online_first() {
        let mut s = LinkState::default();
        s.apply(Event::Friends(vec![friend(1, "zed", false), friend(2, "Amy", true), friend(3, "bob", true)]));
        let (on, off) = by_online(&s.friends);
        assert_eq!(on.iter().map(|f| f.id).collect::<Vec<_>>(), [2, 3]);
        assert_eq!(off.iter().map(|f| f.id).collect::<Vec<_>>(), [1]);
    }

    #[test]
    fn rows_say_invited_or_already_a_friend() {
        let f = friend(4, "Mia", true);
        assert_eq!(row_state(&f, &[], &[]), RowState::Invite);
        assert_eq!(friend_line(&f, &RowState::Invite), "Online on Discord");
        assert_eq!(row_state(&f, &[4], &[]), RowState::Invited);
        // A known Hopper friend wins over a sent invite.
        assert_eq!(row_state(&f, &[4], &[4]), RowState::Friend);
        assert_eq!(friend_line(&f, &RowState::Friend), "Already your friend");
        let off = friend(5, "Dev", false);
        assert_eq!(friend_line(&off, &RowState::Invite), "Offline on Discord");
    }

    #[test]
    fn people_lists_only_those_not_on_hopper_first_five_then_all() {
        let list: Vec<Friend> = (1..=8).map(|i| friend(i, &format!("f{i}"), i < 3)).collect();
        let rest = not_on_hopper(&list, &[2]);
        assert_eq!(rest.len(), 7);
        assert!(rest.iter().all(|f| f.id != 2));
        assert_eq!(people_rows(&rest, false).len(), PEOPLE_FIRST);
        assert_eq!(people_rows(&rest, true).len(), 7);
    }

    #[test]
    fn presence_carries_a_party_only_with_a_code() {
        assert_eq!(presence_for(None, None), None);
        let p = presence_for(Some(("In the launcher".into(), None)), None).unwrap();
        assert_eq!((p.details.as_deref(), p.party, p.join_secret), (Some("In the launcher"), None, None));
        // Presence off but an invite out: only the party.
        let p = presence_for(None, Some("ABCD1234")).unwrap();
        assert_eq!(p.details, None);
        assert_eq!(p.join_secret.as_deref(), Some("ABCD1234"));
        let party = p.party.unwrap();
        assert!(!party.id.contains("ABCD1234"));
        assert_eq!((party.size, party.max), (1, 2));
        // Another code, another party.
        let other = presence_for(None, Some("WXYZ5678")).unwrap().party.unwrap();
        assert_ne!(party.id, other.id);
    }

    #[test]
    fn names_fall_back_to_the_user_name() {
        assert_eq!(shown("", "kira_k"), "kira_k");
        assert_eq!(shown(" Kira ", "kira_k"), "Kira");
    }
}
