//! The change record and the values it talks about (design §2).

pub use crate::packpicks::PackPicks;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// A member's mailbox id.
pub type MemberId = String;

/// One change's id: its author and the author's own counter (1, 2, 3...).
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct Dot {
    pub author: MemberId,
    pub n: u64,
}

/// The highest dot of each member a PC had taken in (a version vector).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Seen(pub BTreeMap<MemberId, u64>);

impl Seen {
    /// Whether the change `d` had been taken in when this was made.
    pub fn covers(&self, d: &Dot) -> bool {
        self.0.get(&d.author).is_some_and(|n| *n >= d.n)
    }
}

/// What a change is about. Mod keys carry their kind and folder
/// ("cf:3", "mr:AANobbMI", "src:<file>", "shader:cf:5", "rp:mr:x").
///
/// Read tolerantly: a key a newer Hopper made comes in as [`Key::Unknown`]
/// instead of failing the whole packet, so a new key never needs a new wire
/// version.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Key {
    Mod(String),
    /// A mod's lock, by the mod's key.
    Lock(String),
    Loader,
    /// The modpack version ("cf:<project>/<file>").
    Pack,
    /// The Minecraft version of a plain instance (no modpack).
    Game,
    /// The instance's Java arguments without memory and without what never
    /// leaves a PC ([`crate::jvm_share::shareable`]). Like the two below,
    /// it moves only between members who switched it on for this copy.
    JvmArgs,
    /// The memory: `"<xms>/<xmx>"` in MB, `-` for no `-Xms`, or `"auto"`
    /// ([`crate::jvm_share::Memory`]).
    Memory,
    /// The Java to run it with, as a kind and a version ("graalvm 25"),
    /// never a path ([`crate::jvm_share::JavaSpec`]).
    Java,
    /// A key this Hopper doesn't know, as the JSON it came as. Kept in the
    /// log (so it is acked, hashed and passed on like any record), never
    /// applied, shown or compared.
    Unknown(String),
}

impl Key {
    /// The keys behind the three per-copy Java switches.
    pub const JAVA: [Key; 3] = [Key::JvmArgs, Key::Memory, Key::Java];

    /// One of the keys a member shares only when switched on.
    pub fn is_java(&self) -> bool {
        matches!(self, Key::JvmArgs | Key::Memory | Key::Java)
    }
}

/// The keys this Hopper knows, as they travel (the derived, externally
/// tagged shape every version so far wrote).
#[derive(Serialize, Deserialize)]
enum KnownKey {
    Mod(String),
    Lock(String),
    Loader,
    Pack,
    Game,
    JvmArgs,
    Memory,
    Java,
}

/// Says once per run which unknown key or value came in.
fn note_unknown(what: &str, raw: &str) {
    static SAID: std::sync::Mutex<Option<std::collections::BTreeSet<String>>> = std::sync::Mutex::new(None);
    let mut said = SAID.lock().unwrap_or_else(|e| e.into_inner());
    if said.get_or_insert_with(Default::default).insert(format!("{what}{raw}")) {
        log::info!("group sync: a {what} from a newer Hopper ({raw}) is kept but not used here");
    }
}

/// Writes `raw` JSON back as it came, so a record passed on is unchanged.
fn write_raw<S: serde::Serializer>(raw: &str, s: S) -> Result<S::Ok, S::Error> {
    let v: serde_json::Value = serde_json::from_str(raw).map_err(serde::ser::Error::custom)?;
    v.serialize(s)
}

impl Serialize for Key {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        let k = match self {
            Key::Mod(m) => KnownKey::Mod(m.clone()),
            Key::Lock(m) => KnownKey::Lock(m.clone()),
            Key::Loader => KnownKey::Loader,
            Key::Pack => KnownKey::Pack,
            Key::Game => KnownKey::Game,
            Key::JvmArgs => KnownKey::JvmArgs,
            Key::Memory => KnownKey::Memory,
            Key::Java => KnownKey::Java,
            Key::Unknown(raw) => return write_raw(raw, s),
        };
        k.serialize(s)
    }
}

impl<'de> Deserialize<'de> for Key {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let v = serde_json::Value::deserialize(d)?;
        Ok(match KnownKey::deserialize(&v) {
            Ok(KnownKey::Mod(m)) => Key::Mod(m),
            Ok(KnownKey::Lock(m)) => Key::Lock(m),
            Ok(KnownKey::Loader) => Key::Loader,
            Ok(KnownKey::Pack) => Key::Pack,
            Ok(KnownKey::Game) => Key::Game,
            Ok(KnownKey::JvmArgs) => Key::JvmArgs,
            Ok(KnownKey::Memory) => Key::Memory,
            Ok(KnownKey::Java) => Key::Java,
            Err(_) => {
                let raw = v.to_string();
                note_unknown("key", &raw);
                Key::Unknown(raw)
            }
        })
    }
}

/// What a key is.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Value {
    /// Not in the instance (removed, or never added).
    #[default]
    Gone,
    /// A file of the author's, on or off.
    File { file: String, on: bool },
    /// A pack mod as the pack ships it.
    PackDefault,
    PackOff,
    PackRemoved,
    /// A loader, game or pack version, a lock's pinned file, or a Java
    /// setting.
    Text(String),
    /// A value this Hopper doesn't know, as the JSON it came as (read
    /// tolerantly like [`Key::Unknown`]). Never applied.
    Unknown(String),
}

#[derive(Serialize, Deserialize)]
enum KnownValue {
    Gone,
    File { file: String, on: bool },
    PackDefault,
    PackOff,
    PackRemoved,
    Text(String),
}

impl Serialize for Value {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        let v = match self {
            Value::Gone => KnownValue::Gone,
            Value::File { file, on } => KnownValue::File { file: file.clone(), on: *on },
            Value::PackDefault => KnownValue::PackDefault,
            Value::PackOff => KnownValue::PackOff,
            Value::PackRemoved => KnownValue::PackRemoved,
            Value::Text(t) => KnownValue::Text(t.clone()),
            Value::Unknown(raw) => return write_raw(raw, s),
        };
        v.serialize(s)
    }
}

impl<'de> Deserialize<'de> for Value {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let v = serde_json::Value::deserialize(d)?;
        Ok(match KnownValue::deserialize(&v) {
            Ok(KnownValue::Gone) => Value::Gone,
            Ok(KnownValue::File { file, on }) => Value::File { file, on },
            Ok(KnownValue::PackDefault) => Value::PackDefault,
            Ok(KnownValue::PackOff) => Value::PackOff,
            Ok(KnownValue::PackRemoved) => Value::PackRemoved,
            Ok(KnownValue::Text(t)) => Value::Text(t),
            Err(_) => {
                let raw = v.to_string();
                note_unknown("value", &raw);
                Value::Unknown(raw)
            }
        })
    }
}

impl Value {
    /// The text of a [`Value::Text`], else empty.
    pub fn text(&self) -> &str {
        match self {
            Value::Text(t) => t,
            _ => "",
        }
    }

    /// Whether going from `was` to this takes a mod away or turns it off
    /// (the destructive side of a clash).
    pub fn takes_away(&self, was: &Value) -> bool {
        self.is_away() && !was.is_away()
    }

    /// Whether the mod isn't there for the player: removed, turned off, or
    /// a pack mod removed or turned off.
    pub fn is_away(&self) -> bool {
        matches!(
            self,
            Value::Gone | Value::PackOff | Value::PackRemoved | Value::File { on: false, .. }
        )
    }
}

/// How config files are handled in a pack update.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ConfigMode {
    /// Changed config files stay as they are.
    #[default]
    Keep,
    /// Config files go back to the pack's.
    Clean,
}

/// A pack update's stated handling, carried in its record so every PC
/// applies the same thing (design §6).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PackMode {
    pub here: ConfigMode,
    pub friends: ConfigMode,
    /// Pack mods a member turned off stay off for them.
    pub keep_off: bool,
}

impl Default for PackMode {
    /// The everyday update (design §15): settings stay on every PC, and
    /// mods a friend turned off stay off for them.
    fn default() -> Self {
        PackMode { here: ConfigMode::Keep, friends: ConfigMode::Keep, keep_off: true }
    }
}

/// Why a record was made.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Why {
    /// The player did it in Hopper.
    #[default]
    Player,
    /// History undo of another record.
    Undo { of: Dot },
    /// An answer to a review card.
    Answer { review: u64 },
    PackUpdate {
        mode: PackMode,
        /// The updater's result of each file the update decided, so every
        /// member ends with the same files ([`crate::packpicks`]). Missing
        /// in a record from an older Hopper (each PC keeps its defaults);
        /// older Hoppers skip the field.
        #[serde(default, skip_serializing_if = "PackPicks::is_empty")]
        picks: PackPicks,
        /// It went to an older version: a Modrinth pack's version ids don't
        /// tell. Older Hoppers leave it out and skip it.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        back: bool,
        /// The version it went to as players know it ("14.2.0"): the ids of
        /// the record say nothing to them. Missing from an older Hopper.
        #[serde(default, skip_serializing_if = "String::is_empty")]
        to: String,
    },
    /// "Remove for everyone" on a disk difference.
    SharedDrift,
}

impl Why {
    /// History's Undo, as the instance's save sees it: what it undoes is the
    /// last record of the key, which only the engine knows, so
    /// `Engine::record` fills it in (an undo of nothing recorded is the
    /// player's own change).
    pub fn undo_of_last() -> Why {
        Why::Undo { of: Dot { author: String::new(), n: 0 } }
    }
}

/// One change, as it travels (design §2).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Change {
    pub dot: Dot,
    pub key: Key,
    pub was: Value,
    pub now: Value,
    /// The author's shown name at the time.
    pub name: String,
    pub lamport: u64,
    pub seen: Seen,
    /// Relay time of the author's last contact before making it.
    pub online_at: u64,
    pub batch: String,
    pub why: Why,
    /// The newest choice of who leads the group its author knew of
    /// ([`super::lead`]). 0: none, or an older Hopper made it.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub era: u64,
}

fn is_zero(n: &u64) -> bool {
    *n == 0
}

/// How the relay numbered an event: its number and its time (seconds).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Arrival {
    pub seq: u64,
    pub at: u64,
}

/// A change this PC makes, before the engine dates it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Edit {
    pub key: Key,
    pub now: Value,
    pub why: Why,
    pub batch: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(on: bool) -> Value {
        Value::File { file: "a.jar".into(), on }
    }

    #[test]
    fn covers_needs_the_authors_counter_to_reach_n() {
        let mut s = Seen::default();
        let d = Dot { author: "mia".into(), n: 3 };
        assert!(!s.covers(&d));
        s.0.insert("mia".into(), 2);
        assert!(!s.covers(&d));
        s.0.insert("mia".into(), 3);
        assert!(s.covers(&d));
        s.0.insert("mia".into(), 9);
        assert!(s.covers(&d));
        assert!(!s.covers(&Dot { author: "noah".into(), n: 1 }));
    }

    /// Picks ride in the pack update's record without a new wire version: a
    /// record from an older Hopper (no picks) still reads, writes the same
    /// bytes back, and an older Hopper reading a record with picks skips them.
    #[test]
    fn pack_picks_travel_without_breaking_older_hoppers() {
        let old = r#"{"PackUpdate":{"mode":{"here":"Keep","friends":"Keep","keep_off":true}}}"#;
        let why: Why = serde_json::from_str(old).unwrap();
        assert_eq!(why, Why::PackUpdate { mode: PackMode::default(), picks: PackPicks::default(), back: false, to: String::new() });
        assert_eq!(serde_json::to_string(&why).unwrap(), old);
        let mut picks = PackPicks { sent: true, ..Default::default() };
        picks.add_all(vec![crate::packpicks::Picked { rel: "config/reliquary-common.toml".into(), bytes: Some(b"entityBlockList = []\n".to_vec()), pack: Vec::new() }]);
        let new = serde_json::to_string(&Why::PackUpdate { mode: PackMode::default(), picks: picks.clone(), back: true, to: "14.2.0".into() }).unwrap();
        assert_eq!(serde_json::from_str::<Why>(&new).unwrap(), Why::PackUpdate { mode: PackMode::default(), picks, back: true, to: "14.2.0".into() });
        // The shape 0.116 and older read.
        #[derive(Deserialize, Debug, PartialEq)]
        enum OldWhy {
            PackUpdate { mode: PackMode },
        }
        assert_eq!(serde_json::from_str::<OldWhy>(&new).unwrap(), OldWhy::PackUpdate { mode: PackMode::default() });
    }

    #[test]
    fn takes_away_is_removal_or_turn_off_only() {
        assert!(Value::Gone.takes_away(&file(true)));
        assert!(file(false).takes_away(&file(true)));
        assert!(Value::PackOff.takes_away(&Value::PackDefault));
        assert!(Value::PackRemoved.takes_away(&Value::PackDefault));
        // Already away: nothing more is taken.
        assert!(!Value::Gone.takes_away(&Value::Gone));
        assert!(!Value::Gone.takes_away(&file(false)));
        // Adds, updates and turn-ons keep the mod.
        assert!(!file(true).takes_away(&Value::Gone));
        assert!(!file(true).takes_away(&file(false)));
        assert!(!Value::PackDefault.takes_away(&Value::PackOff));
        assert!(!Value::Text("1.21".into()).takes_away(&Value::Text("1.20".into())));
    }
}
