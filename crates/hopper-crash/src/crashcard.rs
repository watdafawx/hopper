//! What a crash card holds: the mods a crash names, how sure Hopper is,
//! what changed, and the config settings that work around it. Plain data,
//! saved beside the instance (`crashdetect::FILE`) and read by Hopper
//! Server's web UI.

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Certainty {
    Certain,
    Likely,
    Possible,
}

impl Default for Certainty {
    fn default() -> Self {
        Certainty::Possible
    }
}

impl Certainty {
    pub fn label(self) -> &'static str {
        match self {
            Certainty::Certain => "Certain",
            Certainty::Likely => "Likely",
            Certainty::Possible => "Possible",
        }
    }

    /// The word a player reads on a crash card: Sure, Probably, Maybe.
    /// (`label` stays for the engine's own notes and the web panel's tags.)
    pub fn word(self) -> &'static str {
        match self {
            Certainty::Certain => "Sure",
            Certainty::Likely => "Probably",
            Certainty::Possible => "Maybe",
        }
    }

    /// How many of the meter's three dots are filled for this word.
    pub fn dots(self) -> usize {
        match self {
            Certainty::Certain => 3,
            Certainty::Likely => 2,
            Certainty::Possible => 1,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum CrashKind {
    /// Mods are named.
    Mods,
    /// Java ran out of memory.
    Memory,
    /// Java itself crashed (a driver or native library).
    Native,
    #[default]
    Unknown,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Suspect {
    /// The jar in the instance's mods folder (as named on disk).
    pub file_name: String,
    /// Its mod id, when the crash says it.
    pub mod_id: String,
    pub certainty: Certainty,
    /// One plain sentence.
    pub why: String,
    /// What it needs that isn't installed: (mod id, versions).
    #[serde(default)]
    pub needs: Vec<(String, String)>,
    /// Another mod its error names that changed lately, with its older copy.
    #[serde(default)]
    pub changed: Option<Changed>,
    /// A client-only mod on a dedicated server: it goes, not just off.
    #[serde(default)]
    pub client_only: bool,
    /// What Hopper weighed for it, strongest first: the card's "Why" list
    /// (see [`crate::crashengine`]). Empty on cards saved before it.
    #[serde(default)]
    pub facts: Vec<Fact>,
    /// The error only followed from another mod's failure (the report's
    /// own error after loading had failed): shown as "knock-on", never
    /// turned off.
    #[serde(default)]
    pub knock_on: bool,
    /// What to do about it, in order, one plain sentence each.
    #[serde(default)]
    pub steps: Vec<String>,
    /// The other mod its error is about (the one whose code it called and
    /// didn't find), to name beside it.
    #[serde(default)]
    pub partner: Option<Partner>,
    /// A timing problem inside this mod (two mods used it at the same
    /// moment while loading): starting again often fixes it, so the card
    /// doesn't offer to turn it off first.
    #[serde(default)]
    pub timing: bool,
    /// Turned-off jars (their names when on) the fix turns back on: this
    /// mod and what it needs.
    #[serde(default)]
    pub turn_on: Vec<String>,
}

/// A second mod a suspect's error names: its jar, name and version.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Partner {
    pub file_name: String,
    pub name: String,
    pub version: String,
}

/// One thing a crash says about a mod, and how much it counted for or
/// against it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Fact {
    /// The rule that found it (`crashengine::IN_MESSAGE`, …).
    pub rule: String,
    /// Points for the mod (negative: against it; 0: where it is, only).
    pub weight: i32,
    /// One plain sentence.
    pub text: String,
}

/// A mod that changed before the crash, which a suspect's error names:
/// "Forbidden & Arcanus was updated Oct 24 (2.6.1 → 2.6.2)".
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Changed {
    /// The jar in the mods folder now.
    pub file_name: String,
    /// Its display name (or mod id).
    pub name: String,
    /// The older copy's version and the installed one's (either may be empty).
    pub from: String,
    pub to: String,
    /// When the older copy was set aside (seconds since the epoch).
    pub when: i64,
    /// The older copy, in `.hopper-backups`.
    pub backup: PathBuf,
}

/// A mod that failed while the game was loading, when the crash came
/// after (a knock-on effect): the story the crash card tells.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Stopped {
    /// Its jar in the mods folder.
    pub file_name: String,
    pub mod_id: String,
    /// Its own error message (empty when the log has none).
    pub error: String,
    /// Mods the loader skipped because they need it (jars), from
    /// `logs/debug.log`.
    pub skipped: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Crash {
    /// When the game ended (seconds since the epoch).
    pub when: i64,
    /// The file the findings came from.
    pub source: PathBuf,
    /// The report's description and its error line.
    pub headline: String,
    pub kind: CrashKind,
    /// Most certain first.
    pub suspects: Vec<Suspect>,
    /// Suspects the player turned off from the crash card, to turn back on.
    #[serde(default)]
    pub turned_off: Vec<String>,
    /// The mod that stopped loading, when the crash followed from that.
    #[serde(default)]
    pub stopped: Option<Stopped>,
    /// Settings in the blamed mods' configs that turn off the item the
    /// crash names (a workaround that keeps the mod).
    #[serde(default)]
    pub switches: Vec<Switch>,
    /// Switches turned off from the card or the config editor since, to
    /// say so and turn back on.
    #[serde(default)]
    pub switched_off: Vec<Switch>,
    /// A dedicated server's crash (the cards say "server", not "game").
    #[serde(default)]
    pub server: bool,
    /// Seconds Java kept running after the server stopped from this crash,
    /// until Minecraft's watchdog ended it (0: it exited).
    #[serde(default)]
    pub lingered: i64,
    /// One plain sentence about a cause that isn't one mod, with what to do
    /// (the wrong Java, a graphics driver, a world entry whose mod is gone).
    #[serde(default)]
    pub advice: String,
    /// The older log of the report's start the findings were read from
    /// ("logs/2026-11-05-7.log.gz"), when it wasn't the current latest.log.
    #[serde(default)]
    pub log_file: Option<String>,
    /// The report's own error only followed from an earlier one (it came
    /// while the loader undid the registries): it isn't the cause.
    #[serde(default)]
    pub follow_up: bool,
    /// Not a crash: a stuck start's saved thread dump (stuckfile.rs). The
    /// card says "got stuck starting".
    #[serde(default)]
    pub stuck: bool,
    /// The mod the report's first loading issue names ([`crate::crashdetect::issue_name`]),
    /// for a title when no mod in the folder matched.
    #[serde(default)]
    pub failed_name: String,
}

impl Crash {
    /// The line the crash card adds when Java didn't exit after the crash.
    pub fn lingered_note(&self) -> Option<String> {
        if self.lingered <= 0 {
            return None;
        }
        let how_long = if self.lingered < 90 {
            format!("{} seconds", self.lingered)
        } else {
            let m = (self.lingered + 30) / 60;
            if m == 1 { "a minute".into() } else { format!("{m} minutes") }
        };
        Some(format!("After it stopped, Java kept running for {how_long}, until Minecraft's watchdog ended it."))
    }
}


/// What part of the crash a setting answers.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SwitchKind {
    /// An item or block the crash names (`somemod:fe_seeds`). Turning it
    /// off deletes the ones already in worlds.
    #[default]
    Item,
    /// A mixin the crash failed in, switched off in the mod's mixin options.
    Mixin,
    /// The mod's support for another mod (`compat.jei`), whose code crashed.
    Module,
    /// A limit the error says was hit, set in the mod's config: raised.
    Limit,
}

/// A setting that works around the crash.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Switch {
    /// The mod the setting belongs to.
    pub mod_id: String,
    /// What the crash names that the setting is about: the item
    /// (`fe_seeds`), the mixin, the module (`jei`) or the limit's number.
    pub item: String,
    /// The config file, relative to the instance or server with `/`.
    pub file: String,
    /// 1-based line of the setting (where it is added, for one the file
    /// only lists in a comment).
    pub line: usize,
    /// The setting's name (`fe_seed`, `mixin.perf.dynamic_resources`).
    pub key: String,
    /// The thing it switches, for people: from the config's own comment
    /// ("FE Seed"), else the key in words ("Dynamic resources").
    pub label: String,
    #[serde(default)]
    pub kind: SwitchKind,
    /// The table the setting is in (`["seeds", "groups", "energy"]`).
    #[serde(default)]
    pub path: Vec<String>,
    /// Its value when the crash happened, as text (empty: `true`).
    #[serde(default)]
    pub from: String,
    /// The value that works around the crash (empty: `false`).
    #[serde(default)]
    pub to: String,
    /// The file only lists the setting in a comment (ModernFix's
    /// "Available options"): turning it off adds `key=false` at the end,
    /// as the file says to.
    #[serde(default)]
    pub add: bool,
    /// What in the crash points at this setting, in words.
    #[serde(default)]
    pub why: String,
    /// How specific the match is (0–100); only strong ones are offered.
    #[serde(default)]
    pub score: u8,
    /// A server's setting that players' games read too (a common or client
    /// config): the card offers to send the change to players.
    #[serde(default)]
    pub shared: bool,
}

impl Switch {
    /// The value it had at the crash.
    pub fn from_text(&self) -> &str {
        if self.from.is_empty() { "true" } else { &self.from }
    }

    /// The value that works around the crash.
    pub fn to_text(&self) -> &str {
        if self.to.is_empty() { "false" } else { &self.to }
    }

    /// The file's name without folders.
    pub fn file_name(&self) -> &str {
        self.file.rsplit('/').next().unwrap_or(&self.file)
    }

    /// The button: "Turn off Dynamic resources", "Raise Max packet size to 2097152".
    pub fn action(&self) -> String {
        match self.kind {
            SwitchKind::Limit => format!("Raise {} to {}", self.label, self.to_text()),
            _ => format!("Turn off {}", self.label),
        }
    }

    /// The suggestion as one line: "Turn off Dynamic resources in ModernFix
    /// (modernfix-mixins.properties · mixin.perf.dynamic_resources)".
    pub fn sentence(&self, mod_name: &str) -> String {
        let what = match self.kind {
            SwitchKind::Limit => format!("Raise {} in {mod_name} to {}", self.label, self.to_text()),
            _ => format!("Turn off {} in {mod_name}", self.label),
        };
        format!("{what} ({} · {})", self.file_name(), self.key)
    }

    /// Done: "Dynamic resources is off", "Max packet size is 2097152".
    pub fn done(&self) -> String {
        match self.kind {
            SwitchKind::Limit => format!("{} is {}", self.label, self.to_text()),
            _ => format!("{} is off", self.label),
        }
    }

    /// Whether changing it deletes things already in worlds.
    pub fn deletes(&self) -> bool {
        self.kind == SwitchKind::Item
    }
}

