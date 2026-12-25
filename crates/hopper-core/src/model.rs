//! Shared data types. Ported from mod-sync's `models.go`.

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// One jar in a `mods` folder, with what its metadata says about it.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ModInfo {
    pub file_name: String,
    pub mod_id: String,
    pub mod_name: String,
    pub version: String,
    /// "client" | "server" | "both" | "" when the jar does not say.
    pub side: String,
    pub file_size: u64,
    pub modified: i64,
    /// CurseForge project, when the instance knows it.
    #[serde(default)]
    pub project_id: u64,
    #[serde(default)]
    pub icon: String,
    /// The rest of what a record says about the mod, so a row drawn from a
    /// jar looks like its row on the Mods tab (see [`ModInfo::take_record`]).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub mr_project: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<crate::sources::ModSource>,
    /// [`crate::instances::Addon::shown_as`]: for opening the mod's page only.
    #[serde(default, skip_serializing_if = "crate::model::no_id")]
    pub shown_as: u64,
    /// Part of the installed modpack.
    #[serde(default)]
    pub from_pack: bool,
    /// Why this mod should stay off servers, if it should.
    #[serde(default)]
    pub wont_sync: Option<String>,
    /// Turned off in the pack (a `.jar.disabled` file; `file_name` is the
    /// jar's name without `.disabled`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub off: bool,
}

pub(crate) fn no_id(id: &u64) -> bool {
    *id == 0
}

impl ModInfo {
    /// Takes who the mod is from its record: name, icon and where it's from.
    pub fn take_record(&mut self, a: &crate::instances::Addon) {
        self.project_id = a.project_id;
        self.shown_as = a.shown_as;
        self.mr_project = a.mr_project.clone();
        self.source = a.source.clone();
        if !a.icon.is_empty() {
            self.icon = a.icon.clone();
        }
        if !a.name.is_empty() {
            self.mod_name = a.name.clone();
        }
    }

    /// The project a row opens: its own, else the one it only shows as.
    pub fn shown_project(&self) -> u64 {
        if self.project_id != 0 { self.project_id } else { self.shown_as }
    }

    /// Makes the ids a fetched row names openable on this PC (they're
    /// numbers standing in for Modrinth ids and followed sources).
    pub fn teach_ids(&self) {
        crate::modrinth::num_id(&self.mr_project);
        if let Some(s) = &self.source {
            crate::sources::remember(self.project_id, s, &self.mod_name);
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum DiffStatus {
    /// Client has a newer (or different) build than the server.
    ClientNewer,
    /// Server has a newer build than the client.
    ServerNewer,
    OnlyClient,
    OnlyServer,
    /// Server holds an older file of a mod the client already has under another name.
    ServerStale,
    Same,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum DiffAction {
    Skip,
    CopyToServer,
    DeleteFromServer,
    /// Turned off in the pack: turn the server's copy off too.
    DisableOnServer,
    /// On in the pack while the server has the same file turned off: turn
    /// it on there too.
    EnableOnServer,
}

#[derive(Clone, Debug)]
pub struct DiffEntry {
    pub mod_name: String,
    pub client: Option<ModInfo>,
    pub server: Option<ModInfo>,
    pub status: DiffStatus,
    pub action: DiffAction,
    /// Why the default is "skip" for a mod only the client has.
    pub skip_reason: Option<String>,
}

#[derive(Clone, Debug)]
pub enum SyncOp {
    Copy { src: PathBuf, dst: PathBuf },
    Delete { path: PathBuf },
    /// [`SyncOp::Delete`] of a jar's old copy, left where it is when the copy
    /// to `by` (planned before it) failed: a mod is never taken out without
    /// its new file in place.
    Retire { path: PathBuf, by: PathBuf },
    /// Turns a jar off (renames it to `<name>.disabled`).
    Disable { path: PathBuf },
    /// Turns a jar back on (renames `<name>.disabled` to `path`).
    Enable { path: PathBuf },
}

#[derive(Clone, Debug)]
pub struct SyncResult {
    pub op: SyncOp,
    pub ok: bool,
    pub error: Option<String>,
    /// Where the overwritten or deleted file was preserved.
    pub backup: Option<PathBuf>,
}
