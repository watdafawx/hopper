//! CurseForge Core API client (https://docs.curseforge.com/rest-api/).
//!
//! The key comes from Settings (Credential Manager), else `CF_API_KEY` in
//! `.env`, else one built into the exe (see [`api_key_source`]). Every call
//! blocks, so the UI runs them on worker threads.

use anyhow::{Context, bail};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use std::sync::OnceLock;
use std::time::Duration;

const BASE: &str = "https://api.curseforge.com";
pub const MINECRAFT: u32 = 432;
pub const CLASS_MODS: u32 = 6;
pub const CLASS_MODPACKS: u32 = 4471;
pub const CLASS_RESOURCE_PACKS: u32 = 12;
pub const CLASS_SHADERS: u32 = 6552;
pub const CLASS_WORLDS: u32 = 17;
pub const CLASS_DATAPACKS: u32 = 6945;
pub const CLASS_CUSTOMIZATION: u32 = 4546;

/// The CurseForge website's folder for projects of a class. A page under
/// another class's folder is a 404, download pages included.
pub fn class_path(class_id: Option<u32>) -> &'static str {
    match class_id.unwrap_or(CLASS_MODS) {
        CLASS_RESOURCE_PACKS => "texture-packs",
        CLASS_SHADERS => "shaders",
        CLASS_DATAPACKS => "data-packs",
        CLASS_MODPACKS => "modpacks",
        CLASS_WORLDS => "worlds",
        CLASS_CUSTOMIZATION => "customization",
        _ => "mc-mods",
    }
}

/// Dependency `relationType` values.
/// A library bundled inside the file.
pub const DEP_EMBEDDED: u32 = 1;
pub const DEP_OPTIONAL: u32 = 2;
pub const DEP_REQUIRED: u32 = 3;
pub const DEP_INCOMPATIBLE: u32 = 5;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum Loader {
    #[default]
    Any,
    Forge,
    Fabric,
    Quilt,
    NeoForge,
}

impl Loader {
    pub const ALL: [Loader; 5] = [
        Loader::Any,
        Loader::NeoForge,
        Loader::Forge,
        Loader::Fabric,
        Loader::Quilt,
    ];

    pub fn api_id(self) -> Option<u32> {
        match self {
            Loader::Any => None,
            Loader::Forge => Some(1),
            Loader::Fabric => Some(4),
            Loader::Quilt => Some(5),
            Loader::NeoForge => Some(6),
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Loader::Any => "Any loader",
            Loader::Forge => "Forge",
            Loader::Fabric => "Fabric",
            Loader::Quilt => "Quilt",
            Loader::NeoForge => "NeoForge",
        }
    }

    /// From an instance loader id such as "neoforge-21.1.256".
    pub fn from_loader_id(id: &str) -> Loader {
        let l = id.to_ascii_lowercase();
        if l.starts_with("neoforge") {
            Loader::NeoForge
        } else if l.starts_with("forge") {
            Loader::Forge
        } else if l.starts_with("fabric") {
            Loader::Fabric
        } else if l.starts_with("quilt") {
            Loader::Quilt
        } else {
            Loader::Any
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum SortField {
    Featured = 1,
    #[default]
    Popularity = 2,
    LastUpdated = 3,
    Name = 4,
    TotalDownloads = 6,
    Released = 11,
}

impl SortField {
    pub const ALL: [SortField; 6] = [
        SortField::Popularity,
        SortField::Featured,
        SortField::TotalDownloads,
        SortField::LastUpdated,
        SortField::Released,
        SortField::Name,
    ];

    pub fn name(self) -> &'static str {
        match self {
            SortField::Featured => "Featured",
            SortField::Popularity => "Popularity",
            SortField::LastUpdated => "Last updated",
            SortField::Name => "Name",
            SortField::TotalDownloads => "Downloads",
            SortField::Released => "Newest",
        }
    }

    /// Its key in settings.
    pub fn key(self) -> &'static str {
        match self {
            SortField::Featured => "featured",
            SortField::Popularity => "popularity",
            SortField::LastUpdated => "updated",
            SortField::Name => "name",
            SortField::TotalDownloads => "downloads",
            SortField::Released => "newest",
        }
    }

    pub fn from_key(key: &str) -> Option<SortField> {
        Self::ALL.into_iter().find(|f| f.key() == key)
    }

    /// Modrinth's search API has no alphabetical sort.
    pub fn supported_on_modrinth(self) -> bool {
        self != SortField::Name
    }

    /// Falls back to Popularity when the chosen sort isn't available on Modrinth.
    pub fn for_source(self, modrinth: bool) -> SortField {
        if modrinth && !self.supported_on_modrinth() {
            SortField::Popularity
        } else {
            self
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Mod {
    pub id: u64,
    pub name: String,
    pub slug: String,
    pub summary: String,
    pub download_count: f64,
    pub class_id: Option<u32>,
    pub logo: Option<Logo>,
    pub authors: Vec<Author>,
    pub links: Links,
    pub categories: Vec<Category>,
    pub latest_files_indexes: Vec<FileIndex>,
    /// The newest files, as search hits carry them (with server pack ids).
    pub latest_files: Vec<File>,
    pub main_file_id: u64,
    pub date_modified: String,
    pub date_created: String,
    /// `false` when the author blocks third-party downloads.
    pub allow_mod_distribution: Option<bool>,
    pub screenshots: Vec<Screenshot>,
    /// "MIT License", "All Rights Reserved"...; Modrinth's SPDX name.
    pub license_type: Option<String>,
    /// CurseForge's pick for its Browse tab (not in its API docs): 1
    /// sponsored, 2 hidden gem, 3 popular; 0 when not picked. See
    /// [`Self::featured`].
    pub featured_project_tag: u32,
    /// Set for a Modrinth project (its id); CurseForge fields stay empty.
    #[serde(skip)]
    pub modrinth: Option<String>,
    /// Modrinth's side support: "client", "server" or "both".
    #[serde(skip)]
    pub side: Option<&'static str>,
    /// Modrinth's loaders and game versions (CurseForge's come from
    /// [`Self::latest_files_indexes`]).
    #[serde(skip)]
    pub mr_loaders: Vec<String>,
    #[serde(skip)]
    pub mr_versions: Vec<String>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Screenshot {
    pub title: String,
    pub thumbnail_url: String,
    pub url: String,
}

impl Screenshot {
    /// The small copy, else the full image (the thumbnail can be empty).
    pub fn thumb(&self) -> &str {
        if self.thumbnail_url.is_empty() { &self.url } else { &self.thumbnail_url }
    }
}

impl Mod {
    /// CurseForge's label for picking it in its Browse tab: "Hidden gem"
    /// (a small or new project), "Popular" or "Sponsored". Its featured
    /// list carries these numbers; picks rotate, so a project loses its tag.
    pub fn featured(&self) -> Option<&'static str> {
        match self.featured_project_tag {
            1 => Some("Sponsored"),
            2 => Some("Hidden gem"),
            3 => Some("Popular"),
            _ => None,
        }
    }

    pub fn icon(&self) -> Option<&str> {
        self.logo.as_ref().and_then(Logo::icon)
    }

    pub fn author(&self) -> &str {
        self.authors.first().map_or("", |a| a.name.as_str())
    }

    pub fn page(&self) -> String {
        if !self.links.website_url.is_empty() {
            self.links.website_url.clone()
        } else if self.slug.is_empty() {
            // CurseForge sends a project id to its page, whatever its class.
            format!("https://www.curseforge.com/projects/{}", self.id)
        } else {
            format!("https://www.curseforge.com/minecraft/{}/{}", class_path(self.class_id), self.slug)
        }
    }

    /// Whether this is only an id and a name (a row's stand-in), without
    /// the slug and links the website's pages need.
    pub fn is_stub(&self) -> bool {
        self.modrinth.is_none() && self.slug.is_empty() && self.links.website_url.is_empty()
    }

    /// Minecraft versions with a file, newest first.
    pub fn game_versions(&self) -> Vec<String> {
        let mut out: Vec<String> = if self.modrinth.is_some() {
            self.mr_versions.clone()
        } else {
            self.latest_files_indexes
                .iter()
                .map(|f| f.game_version.clone())
                .collect()
        };
        out.retain(|v| v.starts_with(|c: char| c.is_ascii_digit()));
        out.sort_by(|a, b| crate::scan::compare_versions(b, a));
        out.dedup();
        out
    }

    /// "client", "server" or "both": Modrinth's side support, else the
    /// "Client"/"Server" environment tags on CurseForge's newest files.
    pub fn side(&self) -> Option<&'static str> {
        if self.modrinth.is_some() {
            return self.side;
        }
        let tags = |f: &File| {
            let has = |t: &str| f.game_versions.iter().any(|v| v.eq_ignore_ascii_case(t));
            (has("Client"), has("Server"))
        };
        // The main file speaks for the project; otherwise any newest file.
        let (client, server) = match self.latest_files.iter().find(|f| f.id == self.main_file_id) {
            Some(f) if tags(f) != (false, false) => tags(f),
            _ => self
                .latest_files
                .iter()
                .map(tags)
                .fold((false, false), |a, b| (a.0 || b.0, a.1 || b.1)),
        };
        match (client, server) {
            (true, true) => Some("both"),
            (true, false) => Some("client"),
            (false, true) => Some("server"),
            _ => None,
        }
    }

    /// [`Self::side`] for one Minecraft version and loader ("NeoForge"): the
    /// newest such file's tags, since authors tag each build on its own.
    /// Falls back to [`Self::side`] when no file matches or it's untagged.
    pub fn side_for(&self, game_version: &str, loader: Option<&str>) -> Option<&'static str> {
        if self.modrinth.is_some() || game_version.is_empty() {
            return self.side();
        }
        let has = |f: &File, t: &str| f.game_versions.iter().any(|v| v.eq_ignore_ascii_case(t));
        let newest = self
            .latest_files
            .iter()
            .filter(|f| has(f, game_version) && loader.is_none_or(|l| has(f, l)))
            .max_by(|a, b| a.file_date.cmp(&b.file_date).then(a.id.cmp(&b.id)));
        match newest.map(|f| (has(f, "Client"), has(f, "Server"))) {
            Some((true, true)) => Some("both"),
            Some((true, false)) => Some("client"),
            Some((false, true)) => Some("server"),
            _ => self.side(),
        }
    }

    /// Loader names with a file, in Hopper's usual order.
    pub fn loaders(&self) -> Vec<&'static str> {
        let mut out: Vec<&'static str> = if self.modrinth.is_some() {
            self.mr_loaders
                .iter()
                .map(|l| Loader::from_loader_id(l))
                .filter(|l| *l != Loader::Any)
                .map(Loader::name)
                .collect()
        } else {
            self.latest_files_indexes
                .iter()
                .filter_map(|f| f.mod_loader)
                .filter_map(|id| Loader::ALL.into_iter().find(|l| l.api_id() == Some(id)))
                .map(Loader::name)
                .collect()
        };
        out.sort_by_key(|n| Loader::ALL.iter().position(|l| l.name() == *n));
        out.dedup();
        out
    }
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Logo {
    pub thumbnail_url: String,
    pub url: String,
}

impl Logo {
    /// The small copy, else the full image. CurseForge leaves the
    /// thumbnail empty for some animated logos (Applied Energistics 2).
    pub fn icon(&self) -> Option<&str> {
        [&self.thumbnail_url, &self.url].into_iter().map(String::as_str).find(|u| !u.is_empty())
    }
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct Author {
    /// CurseForge's author id; 0 for Modrinth, where the name is the user.
    pub id: u64,
    pub name: String,
    pub url: String,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Links {
    pub website_url: String,
    pub wiki_url: Option<String>,
    pub issues_url: Option<String>,
    pub source_url: Option<String>,
    /// Modrinth only.
    pub discord_url: Option<String>,
}

impl Links {
    /// (label, url) for every link but the project page, in display order.
    /// The source link is named after its git host ("GitHub", "Codeberg")
    /// when it's one of the known ones, else "Source".
    pub fn extra(&self) -> Vec<(&'static str, &str)> {
        [
            ("Source", &self.source_url),
            ("Issues", &self.issues_url),
            ("Wiki", &self.wiki_url),
            ("Discord", &self.discord_url),
        ]
        .into_iter()
        .filter_map(|(l, u)| {
            let u = u.as_deref()?.trim();
            let l = if l == "Source" { git_host(u).unwrap_or(l) } else { l };
            u.starts_with("http").then_some((l, u))
        })
        .collect()
    }
}

/// The git host a source link points at, by name: "GitHub", "GitLab",
/// "Codeberg", "Bitbucket", "Gitea", "Forgejo" or "SourceHut". Self-hosted
/// GitLab, Gitea and Forgejo are known by their usual host names
/// (gitlab.example.org, gitea.example.org, …).
pub fn git_host(url: &str) -> Option<&'static str> {
    let rest = url.split_once("://").map_or(url, |(_, r)| r);
    let host = rest.split(['/', '?', '#']).next()?.rsplit('@').next()?;
    let host = host.split(':').next()?.to_ascii_lowercase();
    let host = host.strip_prefix("www.").unwrap_or(&host);
    let is = |d: &str| host == d || host.ends_with(&format!(".{d}"));
    let first = host.split('.').next().unwrap_or("");
    Some(if is("github.com") {
        "GitHub"
    } else if is("gitlab.com") || first == "gitlab" {
        "GitLab"
    } else if is("codeberg.org") {
        "Codeberg"
    } else if is("bitbucket.org") {
        "Bitbucket"
    } else if is("sr.ht") {
        "SourceHut"
    } else if first == "forgejo" || is("forgejo.org") {
        "Forgejo"
    } else if is("gitea.com") || first == "gitea" {
        "Gitea"
    } else {
        return None;
    })
}

#[cfg(test)]
mod git_host_tests {
    use super::git_host;

    #[test]
    fn known_hosts() {
        assert_eq!(git_host("https://github.com/MehVahdJukaar/Polytone"), Some("GitHub"));
        assert_eq!(git_host("https://www.github.com/a/b"), Some("GitHub"));
        assert_eq!(git_host("https://gitlab.com/a/b/-/issues"), Some("GitLab"));
        assert_eq!(git_host("https://gitlab.example.org/a/b"), Some("GitLab"));
        assert_eq!(git_host("https://codeberg.org/a/b"), Some("Codeberg"));
        assert_eq!(git_host("https://bitbucket.org/a/b"), Some("Bitbucket"));
        assert_eq!(git_host("https://git.sr.ht/~a/b"), Some("SourceHut"));
        assert_eq!(git_host("https://gitea.com/a/b"), Some("Gitea"));
        assert_eq!(git_host("https://gitea.example.net/a/b"), Some("Gitea"));
        assert_eq!(git_host("https://code.forgejo.org/a/b"), Some("Forgejo"));
        assert_eq!(git_host("https://forgejo.example.net/a/b"), Some("Forgejo"));
    }

    #[test]
    fn other_hosts() {
        assert_eq!(git_host("https://notgithub.com/a"), None);
        assert_eq!(git_host("https://example.com/github.com/a"), None);
        assert_eq!(git_host("https://git.example.org/a"), None);
        assert_eq!(git_host(""), None);
    }

    #[test]
    fn source_link_named_after_host() {
        let l = super::Links {
            source_url: Some("https://codeberg.org/a/b".into()),
            issues_url: Some("https://codeberg.org/a/b/issues".into()),
            ..Default::default()
        };
        assert_eq!(l.extra().iter().map(|(n, _)| *n).collect::<Vec<_>>(), ["Codeberg", "Issues"]);
    }
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Category {
    pub id: u64,
    pub name: String,
    #[serde(deserialize_with = "null_as_empty")]
    pub icon_url: String,
    pub class_id: Option<u32>,
    pub is_class: Option<bool>,
}

/// CurseForge sends `null` for some text, such as the category icons of a
/// deleted project, and one such project fails a whole batch of them.
fn null_as_empty<'de, D: serde::Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    Ok(Option::<String>::deserialize(d)?.unwrap_or_default())
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", default)]
pub struct FileIndex {
    pub game_version: String,
    pub file_id: u64,
    pub filename: String,
    pub release_type: u32,
    pub mod_loader: Option<u32>,
}

/// `FileStatus::Archived` in CurseForge's API.
pub const FILE_ARCHIVED: u32 = 8;

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", default)]
pub struct File {
    pub id: u64,
    pub mod_id: u64,
    pub display_name: String,
    pub file_name: String,
    /// 1 release, 2 beta, 3 alpha.
    pub release_type: u32,
    pub file_date: String,
    pub file_length: u64,
    /// `None` when the author blocks third-party downloads.
    pub download_url: Option<String>,
    /// Minecraft versions plus tags like "NeoForge", "Client", "Server".
    pub game_versions: Vec<String>,
    pub dependencies: Vec<Dependency>,
    pub file_fingerprint: u64,
    pub server_pack_file_id: Option<u64>,
    pub is_server_pack: Option<bool>,
    /// Checksums CurseForge lists for the file (algo 1 sha1, 2 md5).
    pub hashes: Vec<FileHash>,
    /// CurseForge's `FileStatus` (4 approved, 8 archived, 0 not sent).
    pub file_status: u32,
    /// Set for a Modrinth version.
    #[serde(skip)]
    pub modrinth: Option<crate::modrinth::MrFile>,
    /// Set for a file from GitHub, Maven, Jenkins or a link.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<Box<crate::sources::SrcFile>>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct FileHash {
    pub value: String,
    pub algo: u32,
}

impl File {
    /// Whether this pack file ships server files: CurseForge's server pack
    /// file, or a server zip beside a Modrinth .mrpack. The one check every
    /// version list uses for its "Server files" marker.
    pub fn has_server_files(&self) -> bool {
        if self.is_server_pack == Some(true) {
            return false;
        }
        match &self.modrinth {
            Some(m) => m.has_server_zip,
            None => self.server_pack_file_id.is_some_and(|id| id != 0),
        }
    }

    /// The file's sha1 (lower-case hex), when known.
    pub fn sha1(&self) -> Option<String> {
        self.hashes
            .iter()
            .find(|h| h.algo == 1 && !h.value.is_empty())
            .map(|h| h.value.to_ascii_lowercase())
            .or_else(|| {
                self.modrinth
                    .as_ref()
                    .map(|m| m.sha1.to_ascii_lowercase())
                    .filter(|h| !h.is_empty())
            })
    }

    /// The author archived this file: still downloadable, but CurseForge's
    /// own app warns about it.
    pub fn archived(&self) -> bool {
        self.file_status == FILE_ARCHIVED
    }

    /// What a download of this file must come to.
    pub fn expect(&self) -> Expect {
        Expect {
            len: self.file_length,
            sha1: self.sha1().unwrap_or_default(),
        }
    }

    pub fn release_name(&self) -> &'static str {
        match self.release_type {
            1 => "Release",
            2 => "Beta",
            3 => "Alpha",
            _ => "?",
        }
    }

    /// Where a user downloads the file by hand when the API gives no URL.
    /// Needs the project's class and slug (or its website link): the
    /// download page lives under the class's folder only.
    pub fn manual_url(&self, m: &Mod) -> String {
        if m.is_stub() {
            // No download page to name: the project's page, where the file is.
            return m.page();
        }
        format!("{}/download/{}", m.page().trim_end_matches('/'), self.id)
    }

    /// Whether the file lists `game_version` and `loader`, as the site
    /// shows it. The one rule every install, update and "fits this
    /// instance" check uses. A jar that also lists a year-named Minecraft
    /// on a 1.x instance ([`Self::mixed_era`]) fits too: some authors ship
    /// one jar for 1.20.5 to 26.2 on purpose, and the site lists it under
    /// 1.21.1. Such a file is checked against its own metadata before it is
    /// placed (`install::check_mixed_era`).
    pub fn fits(&self, game_version: &str, loader: Loader) -> bool {
        let has = |t: &str| self.game_versions.iter().any(|v| v.eq_ignore_ascii_case(t));
        (game_version.is_empty() || has(game_version)) && (loader == Loader::Any || has(loader.name()))
    }

    /// A mod jar that lists a year-named Minecraft (26.1, 26.2...) next to
    /// the 1.x `game_version`. Either the author shipped one jar for all of
    /// them on purpose, or tagged a jar built for 26.x with every 1.21
    /// version by mistake: the year-named game changed the jar format, and
    /// NeoForge 21 rejects those jars ("no modLoader"). The tags can't tell
    /// the two apart, so such a file is offered, and the jar
    /// itself is read before it is installed. On a year-named instance it
    /// is simply the file built for it. Resource packs and shaders (zips)
    /// often do work across both, so they're left alone.
    pub fn mixed_era(&self, game_version: &str) -> bool {
        is_old_mc(game_version)
            && self.file_name.to_ascii_lowercase().ends_with(".jar")
            && self.game_versions.iter().any(|v| is_year_mc(v))
    }

    /// The oldest and newest Minecraft version the file lists ("1.20.5",
    /// "26.2"), and how many different lines (1.20, 1.21, 26.1...) lie
    /// between them. Snapshots and loader tags are ignored.
    fn mc_span(&self) -> Option<(String, String, usize)> {
        let mut vs: Vec<(Vec<u32>, &str)> = self.game_versions.iter().filter_map(|v| Some((mc_numbers(v)?, v.as_str()))).collect();
        vs.sort();
        let (lo, hi) = (vs.first()?.1.to_string(), vs.last()?.1.to_string());
        let mut lines: Vec<&[u32]> = vs.iter().map(|(n, _)| &n[..2]).collect();
        lines.dedup();
        Some((lo, hi, lines.len()))
    }

    /// "1.20.5 to 26.2" when this one file lists Minecraft versions from
    /// more than one line (1.20, 1.21, 26.1...): a file for many versions,
    /// not a file tagged 1.21 and 1.21.1. `None` for an ordinary file.
    pub fn many_versions(&self) -> Option<String> {
        self.mc_span().filter(|(_, _, lines)| *lines >= 2).map(|(lo, hi, _)| format!("{lo} to {hi}"))
    }

    /// The line a file for many versions gets in the install box, the
    /// Versions rows and the Files tab (both apps).
    pub fn many_versions_text(&self) -> Option<String> {
        self.many_versions().map(|r| format!("One file for many Minecraft versions ({r})"))
    }
}

/// A plain Minecraft release as its numbers: "1.21.1" is [1, 21, 1],
/// "26.2" is [26, 2]. `None` for a snapshot, a loader tag or anything else.
fn mc_numbers(v: &str) -> Option<Vec<u32>> {
    let n: Vec<u32> = v.split('.').map(|p| p.parse().ok()).collect::<Option<_>>()?;
    if n.len() < 2 || !(is_old_mc(v) || is_year_mc(v)) {
        return None;
    }
    Some(n)
}

/// A Minecraft version named the old way: 1.21.1, 1.20.
pub fn is_old_mc(v: &str) -> bool {
    v.starts_with("1.") && v.len() > 2 && v.chars().all(|c| c.is_ascii_digit() || c == '.')
}

/// A Minecraft version named after the year, as Mojang does from 2026 on:
/// 26.1, 26.1.1, 26.2 (and their snapshots, "26.1-snapshot-1").
pub fn is_year_mc(v: &str) -> bool {
    let Some((year, rest)) = v.split_once('.') else { return false };
    year.parse::<u32>().is_ok_and(|y| y >= 25) && rest.starts_with(|c: char| c.is_ascii_digit())
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Dependency {
    pub mod_id: u64,
    pub relation_type: u32,
}

#[derive(Deserialize)]
struct Data<T> {
    data: T,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Pagination {
    pub index: u32,
    pub page_size: u32,
    pub result_count: u32,
    pub total_count: u32,
}

#[derive(Deserialize)]
struct Page<T> {
    data: Vec<T>,
    #[serde(default)]
    pagination: Pagination,
}

#[derive(Clone, Debug, Default)]
pub struct Search {
    pub class_id: u32,
    pub text: String,
    pub game_version: String,
    pub loader: Loader,
    pub category: Option<u64>,
    pub sort: SortField,
    pub index: u32,
    /// Leave out projects with fewer downloads; 0 takes all.
    pub min_downloads: u64,
}

/// Where the CurseForge key came from, for Settings.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeySource {
    /// Given for this run only ([`set_session_key`]; Hopper Server's own key).
    Session,
    Saved,
    Env,
    BuiltIn,
}

static KEY: std::sync::Mutex<Option<Option<(&'static str, KeySource)>>> =
    std::sync::Mutex::new(None);
static SESSION: std::sync::Mutex<Option<&'static str>> = std::sync::Mutex::new(None);

/// The CurseForge API key in use. See [`api_key_source`] for the order.
pub fn api_key() -> Option<&'static str> {
    api_key_source().map(|(k, _)| k)
}

/// The key in use and where it came from: a key given for this run, else
/// the one saved in Settings (Windows Credential Manager), else
/// `CF_API_KEY` from `.env`, else one built into this exe. A saved key wins
/// over `.env` so a key the player pastes in Settings always takes effect;
/// `.env` still serves dev builds with nothing saved.
pub fn api_key_source() -> Option<(&'static str, KeySource)> {
    let mut cache = KEY.lock().unwrap_or_else(|e| e.into_inner());
    *cache.get_or_insert_with(|| {
        let session = SESSION.lock().unwrap_or_else(|e| e.into_inner()).map(String::from);
        let found = pick_key(
            session,
            crate::secrets::get(crate::secrets::CF_KEY),
            std::env::var("CF_API_KEY").ok(),
            built_in_key(),
        );
        // Leaked once per change of key, so callers can hold it freely.
        found.map(|(k, s)| (&*Box::leak(k.into_boxed_str()), s))
    })
}

// CF_KEY_ENC and CF_KEY_PAD, from build.rs (empty unless the build embeds a key).
include!(concat!(env!("OUT_DIR"), "/cf_key.rs"));

/// Whether this exe carries Hopper's own key (release builds do; dev
/// builds don't), whatever key is in use right now.
pub fn has_built_in_key() -> bool {
    built_in_key().is_some()
}

/// The key built into this exe, unscrambled.
fn built_in_key() -> Option<String> {
    let k: Vec<u8> = CF_KEY_ENC.iter().zip(CF_KEY_PAD).map(|(e, p)| e ^ p).collect();
    String::from_utf8(k).ok().filter(|k| !k.is_empty())
}

/// The first non-blank key, in order of precedence.
fn pick_key(
    session: Option<String>,
    saved: Option<String>,
    env: Option<String>,
    built_in: Option<String>,
) -> Option<(String, KeySource)> {
    [
        (session, KeySource::Session),
        (saved, KeySource::Saved),
        (env, KeySource::Env),
        (built_in, KeySource::BuiltIn),
    ]
    .into_iter()
    .find_map(|(k, s)| Some((k?.trim().to_string(), s)).filter(|(k, _)| !k.is_empty()))
}

/// Whether `CF_API_KEY` in `.env` holds a different key from the saved one
/// in use, so Settings can say the `.env` one is being ignored.
pub fn env_key_ignored() -> bool {
    match api_key_source() {
        Some((k, KeySource::Saved)) => std::env::var("CF_API_KEY")
            .ok()
            .is_some_and(|e| !e.trim().is_empty() && e.trim() != k),
        _ => false,
    }
}

fn forget_key() {
    *KEY.lock().unwrap_or_else(|e| e.into_inner()) = None;
}

/// Uses `key` for this run only (Hopper Server gets the desktop's key for a
/// server pack update when it has none of its own). Empty forgets it.
pub fn set_session_key(key: &str) {
    let key = key.trim();
    *SESSION.lock().unwrap_or_else(|e| e.into_inner()) =
        (!key.is_empty()).then(|| &*Box::leak(key.to_string().into_boxed_str()));
    forget_key();
}

/// Saves the key in Credential Manager (empty removes it). Takes effect at
/// once: the next call reads the key again.
pub fn set_api_key(key: &str) -> anyhow::Result<()> {
    crate::secrets::set(crate::secrets::CF_KEY, key)?;
    forget_key();
    Ok(())
}

/// What a player reads when CurseForge turns the key down (401 or 403).
pub const KEY_REJECTED: &str = "CurseForge rejected the API key. Check it in Settings → CurseForge & Modrinth.";

/// The error for a key CurseForge turned down, so callers can spot it
/// ([`key_rejected`]) and offer a way to Settings.
#[derive(Debug)]
pub struct KeyRejected;

impl std::fmt::Display for KeyRejected {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(KEY_REJECTED)
    }
}

impl std::error::Error for KeyRejected {}

/// Whether `e` (or anything it wraps) is CurseForge rejecting the key.
pub fn key_rejected(e: &anyhow::Error) -> bool {
    e.chain().any(|c| c.is::<KeyRejected>())
}

/// Whether an error already turned into text is CurseForge rejecting the key.
pub fn key_rejected_text(e: &str) -> bool {
    e.contains(KEY_REJECTED)
}

/// `e` for a player: the plain key message when CurseForge rejected the
/// key (whatever `other` would have said), else `other(e)`.
pub fn explain(e: &anyhow::Error, other: impl FnOnce(&anyhow::Error) -> String) -> String {
    if key_rejected(e) { KEY_REJECTED.to_string() } else { other(e) }
}

/// A failed API call: a turned-down key becomes [`KeyRejected`], anything
/// else keeps the request in its message.
fn call_error(e: ureq::Error, what: impl FnOnce() -> String) -> anyhow::Error {
    match e {
        ureq::Error::StatusCode(401 | 403) => KeyRejected.into(),
        e => anyhow::Error::new(e).context(what()),
    }
}

/// Asks CurseForge whether `key` works (one small request for Minecraft's
/// game entry), without saving it.
pub fn test_key(key: &str) -> anyhow::Result<()> {
    let key = key.trim();
    anyhow::ensure!(!key.is_empty(), "Paste a key first.");
    match agent()
        .get(format!("{BASE}/v1/games/{MINECRAFT}"))
        .header("x-api-key", key)
        .call()
    {
        Ok(_) => Ok(()),
        Err(ureq::Error::StatusCode(401 | 403)) => anyhow::bail!(
            "CurseForge didn't accept this key. Copy it again from console.curseforge.com → API keys."
        ),
        Err(ureq::Error::StatusCode(c)) => anyhow::bail!("CurseForge answered {c}. Try again in a moment."),
        Err(e) => Err(anyhow::anyhow!(e).context("Couldn't reach CurseForge")),
    }
}

/// The agent for API calls: a whole call, body included, gets 60 s.
pub fn agent() -> &'static ureq::Agent {
    static AGENT: OnceLock<ureq::Agent> = OnceLock::new();
    AGENT.get_or_init(|| {
        crate::net::web_agent(
            ureq::Agent::config_builder()
                .timeout_global(Some(Duration::from_secs(60)))
                // Connecting gets a third of the minute: within it a stalled
                // connection is dropped and a new one tried (see `net`),
                // five tries in all, rather than one try taking it all.
                .timeout_connect(Some(Duration::from_secs(20)))
                .user_agent(concat!("Hopper/", env!("CARGO_PKG_VERSION")))
                .build(),
        )
    })
}

/// The agent for file downloads. A download may take as long as it needs,
/// so there is no overall cap; connecting and the response headers have
/// their own limits. ureq has no per-read timeout, so each download also
/// gets a body budget from its size (see [`body_budget`]).
pub fn download_agent() -> &'static ureq::Agent {
    static AGENT: OnceLock<ureq::Agent> = OnceLock::new();
    AGENT.get_or_init(|| {
        crate::net::web_agent(
            ureq::Agent::config_builder()
                .timeout_connect(Some(Duration::from_secs(30)))
                .timeout_send_request(Some(Duration::from_secs(30)))
                .timeout_recv_response(Some(Duration::from_secs(60)))
                .user_agent(concat!("Hopper/", env!("CARGO_PKG_VERSION")))
                .build(),
        )
    })
}

/// How long reading a body of `len` bytes may take: 15 minutes, plus a
/// minute per 2 MB beyond 64 MB (about 32 KB/s). Unknown sizes get 2 hours.
pub fn body_budget(len: u64) -> Duration {
    if len == 0 {
        return Duration::from_secs(2 * 3600);
    }
    let extra = len.saturating_sub(64 << 20) / (2 << 20);
    Duration::from_secs(15 * 60 + extra * 60)
}

fn key() -> anyhow::Result<&'static str> {
    api_key().context("No CurseForge API key. Add one in Settings → CurseForge & Modrinth.")
}

fn get<T: DeserializeOwned>(path: &str, query: &[(&str, String)]) -> anyhow::Result<T> {
    let mut req = agent()
        .get(format!("{BASE}{path}"))
        .header("x-api-key", key()?);
    for (k, v) in query {
        req = req.query(*k, v);
    }
    let mut resp = req.call().map_err(|e| call_error(e, || format!("GET {path}")))?;
    resp.body_mut()
        .with_config()
        .limit(64 * 1024 * 1024)
        .read_json()
        .with_context(|| format!("reading {path}"))
}

fn post<T: DeserializeOwned>(path: &str, body: &serde_json::Value) -> anyhow::Result<T> {
    let mut resp = agent()
        .post(format!("{BASE}{path}"))
        .header("x-api-key", key()?)
        .send_json(body)
        .map_err(|e| call_error(e, || format!("POST {path}")))?;
    resp.body_mut()
        .with_config()
        .limit(64 * 1024 * 1024)
        .read_json()
        .with_context(|| format!("reading {path}"))
}

pub const PAGE_SIZE: u32 = 40;

/// The steps of Browse's "Min downloads" slider; 0 is Any.
pub const MIN_DOWNLOADS: [u64; 9] = [0, 500, 1_000, 5_000, 10_000, 50_000, 100_000, 500_000, 1_000_000];
/// With a minimum set, pages are fetched until this many projects pass...
pub const SIFT_FILL: usize = 10;
/// ...or this many pages were read, so a high minimum can't walk the whole
/// site; the list then asks before reading more.
const SIFT_PAGES: usize = 5;

/// "500", "5K", "1M": a minimum as the slider and the count line say it.
pub fn min_label(n: u64) -> String {
    match n {
        0 => "Any".into(),
        n if n >= 1_000_000 => format!("{}M", n / 1_000_000),
        n if n >= 1_000 => format!("{}K", n / 1_000),
        n => n.to_string(),
    }
}

/// CurseForge can't filter by downloads, so with a minimum set the pages are
/// sifted here. The pagination then spans everything read: the next page
/// starts at `index + page_size`.
pub fn search(s: &Search) -> anyhow::Result<(Vec<Mod>, Pagination)> {
    if s.min_downloads == 0 {
        return search_page(s);
    }
    sift(s.index, s.min_downloads, |index| search_page(&Search { index, ..s.clone() }))
}

fn sift(
    from: u32,
    min: u64,
    mut page: impl FnMut(u32) -> anyhow::Result<(Vec<Mod>, Pagination)>,
) -> anyhow::Result<(Vec<Mod>, Pagination)> {
    let (mut out, mut at, mut total) = (Vec::new(), from, 0);
    for _ in 0..SIFT_PAGES {
        let (mods, p) = page(at)?;
        total = p.total_count;
        let got = mods.len() as u32;
        out.extend(mods.into_iter().filter(|m| m.download_count >= min as f64));
        // CurseForge serves the first 10,000 of a search; a short page is the last.
        let end = total.min(10_000);
        at = if got < PAGE_SIZE { end.max(at + got) } else { at + got };
        if out.len() >= SIFT_FILL || at >= end {
            break;
        }
    }
    let result_count = out.len() as u32;
    Ok((out, Pagination { index: from, page_size: at - from, result_count, total_count: total }))
}

fn search_page(s: &Search) -> anyhow::Result<(Vec<Mod>, Pagination)> {
    let mut q = vec![
        ("gameId", MINECRAFT.to_string()),
        ("classId", s.class_id.to_string()),
        ("sortField", (s.sort as u32).to_string()),
        (
            "sortOrder",
            if s.sort == SortField::Name {
                "asc"
            } else {
                "desc"
            }
            .into(),
        ),
        ("pageSize", PAGE_SIZE.to_string()),
        ("index", s.index.to_string()),
    ];
    if !s.text.trim().is_empty() {
        q.push(("searchFilter", s.text.trim().to_string()));
    }
    if !s.game_version.is_empty() {
        q.push(("gameVersion", s.game_version.clone()));
    }
    if let Some(l) = s.loader.api_id() {
        q.push(("modLoaderType", l.to_string()));
    }
    if let Some(c) = s.category {
        q.push(("categoryId", c.to_string()));
    }
    let mut page: Page<Mod> = get("/v1/mods/search", &q)?;
    if s.sort == SortField::TotalDownloads {
        by_downloads(&mut page.data);
    }
    Ok((page.data, page.pagination))
}

/// CurseForge's search doesn't order by the download count it returns, so a
/// page comes back with smaller numbers above bigger ones. Put it in order.
fn by_downloads(mods: &mut [Mod]) {
    mods.sort_by(|a, b| b.download_count.total_cmp(&a.download_count));
}

/// Every project by one author, most downloaded first.
pub fn author_mods(author_id: u64) -> anyhow::Result<Vec<Mod>> {
    let q = [
        ("gameId", MINECRAFT.to_string()),
        ("authorId", author_id.to_string()),
        ("sortField", (SortField::TotalDownloads as u32).to_string()),
        ("sortOrder", "desc".into()),
        ("pageSize", "50".into()),
    ];
    let page: Page<Mod> = get("/v1/mods/search", &q)?;
    // Only the author's own, should the filter ever be ignored.
    let mut mods: Vec<Mod> = page
        .data
        .into_iter()
        .filter(|m| m.authors.iter().any(|a| a.id == author_id))
        .collect();
    by_downloads(&mut mods);
    Ok(mods)
}

/// The project with this page slug (in `class`, when known).
pub fn by_slug(class: Option<u32>, slug: &str) -> anyhow::Result<Option<Mod>> {
    let mut q = vec![("gameId", MINECRAFT.to_string()), ("slug", slug.to_string())];
    if let Some(c) = class {
        q.push(("classId", c.to_string()));
    }
    let page: Page<Mod> = get("/v1/mods/search", &q)?;
    let mut hits: Vec<Mod> = page.data.into_iter().filter(|m| m.slug == slug).collect();
    // Without a class, a mod beats a pack or world of the same slug.
    hits.sort_by_key(|m| m.class_id != Some(CLASS_MODS));
    Ok(hits.into_iter().next())
}

pub fn get_mod(id: u64) -> anyhow::Result<Mod> {
    Ok(get::<Data<Mod>>(&format!("/v1/mods/{id}"), &[])?.data)
}

pub fn get_mods(ids: &[u64]) -> anyhow::Result<Vec<Mod>> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    Ok(post::<Data<Vec<Mod>>>("/v1/mods", &serde_json::json!({ "modIds": ids }))?.data)
}

/// `m` with its slug, class and links: a stand-in (see [`Mod::is_stub`])
/// is looked up, so its website pages can be named. As it was when the
/// lookup fails.
pub fn full_project(m: &Mod) -> Mod {
    if !m.is_stub() || m.id == 0 {
        return m.clone();
    }
    match get_mods(&[m.id]).ok().and_then(|v| v.into_iter().find(|x| x.id == m.id)) {
        Some(full) => full,
        None => m.clone(),
    }
}

pub fn description(id: u64) -> anyhow::Result<String> {
    Ok(get::<Data<String>>(&format!("/v1/mods/{id}/description"), &[])?.data)
}

/// Most files [`files`] returns.
pub const MAX_FILES: usize = 1000;

/// Newest first, up to [`MAX_FILES`]. Filters are optional.
pub fn files(mod_id: u64, game_version: &str, loader: Loader) -> anyhow::Result<Vec<File>> {
    const PAGE: usize = 50;
    let mut out: Vec<File> = Vec::new();
    loop {
        let mut q = vec![
            ("pageSize", PAGE.to_string()),
            ("index", out.len().to_string()),
        ];
        if !game_version.is_empty() {
            q.push(("gameVersion", game_version.to_string()));
        }
        if let Some(l) = loader.api_id() {
            q.push(("modLoaderType", l.to_string()));
        }
        let page: Page<File> = get(&format!("/v1/mods/{mod_id}/files"), &q)?;
        let got = page.data.len();
        out.extend(page.data);
        if !more_pages(got, out.len(), page.pagination.total_count as usize) {
            break;
        }
    }
    out.truncate(MAX_FILES);
    Ok(out)
}

/// The newest files only (one page): enough to tell what a project's latest
/// release is without reading a big pack's whole history.
pub fn newest_files(mod_id: u64, game_version: &str) -> anyhow::Result<Vec<File>> {
    let mut q = vec![("pageSize", "50".to_string())];
    if !game_version.is_empty() {
        q.push(("gameVersion", game_version.to_string()));
    }
    Ok(get::<Page<File>>(&format!("/v1/mods/{mod_id}/files"), &q)?.data)
}

/// Whether to ask for another page after one of `got` items, with `have`
/// collected out of `total`.
fn more_pages(got: usize, have: usize, total: usize) -> bool {
    got > 0 && have < total && have < MAX_FILES
}

pub fn file(mod_id: u64, file_id: u64) -> anyhow::Result<File> {
    Ok(get::<Data<File>>(&format!("/v1/mods/{mod_id}/files/{file_id}"), &[])?.data)
}

/// A file's record as the API sends it, every field kept.
pub fn file_value(mod_id: u64, file_id: u64) -> anyhow::Result<serde_json::Value> {
    Ok(get::<Data<serde_json::Value>>(&format!("/v1/mods/{mod_id}/files/{file_id}"), &[])?.data)
}

/// A file's changelog (HTML).
pub fn changelog(mod_id: u64, file_id: u64) -> anyhow::Result<String> {
    Ok(get::<Data<String>>(&format!("/v1/mods/{mod_id}/files/{file_id}/changelog"), &[])?.data)
}

pub fn get_files(ids: &[u64]) -> anyhow::Result<Vec<File>> {
    let mut out = Vec::new();
    for chunk in ids.chunks(500) {
        out.extend(
            post::<Data<Vec<File>>>("/v1/mods/files", &serde_json::json!({ "fileIds": chunk }))?
                .data,
        );
    }
    Ok(out)
}

pub fn categories(class_id: u32) -> anyhow::Result<Vec<Category>> {
    let q = [
        ("gameId", MINECRAFT.to_string()),
        ("classId", class_id.to_string()),
    ];
    let mut cats = get::<Data<Vec<Category>>>("/v1/categories", &q)?.data;
    cats.retain(|c| c.is_class != Some(true));
    cats.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(cats)
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct GameVersion {
    pub version_string: String,
    pub approved: bool,
}

/// CurseForge's record for a loader version ("neoforge-21.1.262"), as its
/// launcher stores it in `minecraftinstance.json`.
pub fn modloader(name: &str) -> anyhow::Result<serde_json::Value> {
    Ok(get::<Data<serde_json::Value>>(&format!("/v1/minecraft/modloader/{name}"), &[])?.data)
}

/// Release Minecraft versions, newest first: CurseForge's list, or
/// Mojang's when there is no CurseForge key (public builds have none) or
/// CurseForge doesn't answer, so New instance still has versions to offer.
pub fn minecraft_versions() -> anyhow::Result<Vec<String>> {
    let cf = if api_key().is_some() {
        get::<Data<Vec<GameVersion>>>("/v1/minecraft/version", &[]).map(|d| {
            d.data
                .into_iter()
                .map(|v| v.version_string)
                .filter(|s| s.chars().all(|c| c.is_ascii_digit() || c == '.'))
                .collect::<Vec<_>>()
        })
    } else {
        Err(anyhow::anyhow!("no CurseForge key"))
    };
    match cf {
        Ok(v) if !v.is_empty() => Ok(v),
        Err(e) => mojang_release_versions().map_err(|m| e.context(m)),
        Ok(_) => mojang_release_versions(),
    }
}

/// Release versions from Mojang's version manifest, newest first.
fn mojang_release_versions() -> anyhow::Result<Vec<String>> {
    let m: serde_json::Value = agent()
        .get("https://piston-meta.mojang.com/mc/game/version_manifest_v2.json")
        .call()?
        .body_mut()
        .with_config()
        .limit(16 << 20)
        .read_json()?;
    Ok(parse_mojang_releases(&m))
}

fn parse_mojang_releases(m: &serde_json::Value) -> Vec<String> {
    m["versions"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|v| v["type"] == "release")
        .filter_map(|v| v["id"].as_str().map(str::to_string))
        .collect()
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct LoaderVersion {
    pub name: String,
    pub game_version: String,
    pub latest: bool,
    pub recommended: bool,
}

/// Loader versions for one Minecraft version, newest first per loader,
/// from each loader's own list (as Prism's meta server collects them):
/// NeoForge's maven, Forge's metadata, Fabric's and Quilt's meta. No key.
/// Lists are kept for the session, per Minecraft version.
pub fn loader_versions(game_version: &str) -> anyhow::Result<Vec<LoaderVersion>> {
    static CACHE: std::sync::LazyLock<std::sync::Mutex<std::collections::HashMap<String, Vec<LoaderVersion>>>> =
        std::sync::LazyLock::new(Default::default);
    if let Some(v) = CACHE.lock().unwrap_or_else(|e| e.into_inner()).get(game_version) {
        return Ok(v.clone());
    }
    let (v, unreached) = loader_lists(game_version);
    anyhow::ensure!(!v.is_empty(), "Couldn't list loader versions for Minecraft {game_version}");
    // A list that didn't answer isn't "no builds": it is asked again next time,
    // and `loader_unreached` tells the two apart until then.
    let mut gone = UNREACHED.lock().unwrap_or_else(|e| e.into_inner());
    if unreached.is_empty() {
        gone.remove(game_version);
        CACHE
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(game_version.to_string(), v.clone());
    } else {
        gone.insert(game_version.to_string(), unreached);
    }
    Ok(v)
}

static UNREACHED: std::sync::LazyLock<std::sync::Mutex<std::collections::HashMap<String, Vec<&'static str>>>> =
    std::sync::LazyLock::new(Default::default);

/// The last `loader_versions` for `game_version` couldn't reach the `kind`
/// loader's list ("fabric", "forge"...), so a missing build there means
/// "couldn't check", not "there is none".
pub fn loader_unreached(game_version: &str, kind: &str) -> bool {
    UNREACHED.lock().unwrap_or_else(|e| e.into_inner()).get(game_version).is_some_and(|k| k.contains(&kind))
}

/// NeoForge's version for a Minecraft version starts with: 1.21.1 → "21.1.",
/// 1.21 → "21.0.", and newer versions like 26.3 → "26.3.".
fn neoforge_prefix(mc: &str) -> String {
    match mc.strip_prefix("1.") {
        Some(rest) if rest.contains('.') => format!("{rest}."),
        Some(rest) => format!("{rest}.0."),
        None => format!("{mc}."),
    }
}

/// The loaders' own version lists (no key needed), newest first per loader.
pub fn open_loader_versions(mc: &str) -> Vec<LoaderVersion> {
    loader_lists(mc).0
}

/// How long one try for a loader's list may take. They are small and answer
/// within a second, but every list is waited for: at the usual 60 s one site
/// that stalls held up the whole version picker for a minute.
const LIST_WAIT: Duration = Duration::from_secs(10);

/// The JSON at the first of `urls` that answers within `wait`.
fn list_json(urls: &[String], wait: Duration) -> Option<serde_json::Value> {
    urls.iter().find_map(|url| agent().get(url).config().timeout_global(Some(wait)).build().call().ok()?.body_mut().read_json().ok())
}

/// The lists, and the loaders whose list didn't answer.
fn loader_lists(mc: &str) -> (Vec<LoaderVersion>, Vec<&'static str>) {
    // Each asked twice before giving up: a stalled connection rarely stalls
    // again, and Fabric has a second server of its own.
    let twice = |url: &str| vec![url.to_string(), url.to_string()];
    let urls = [
        twice("https://maven.neoforged.net/api/maven/versions/releases/net/neoforged/neoforge"),
        twice("https://files.minecraftforge.net/net/minecraftforge/forge/maven-metadata.json"),
        vec![format!("https://meta.fabricmc.net/v2/versions/loader/{mc}"), format!("https://meta2.fabricmc.net/v2/versions/loader/{mc}")],
        twice(&format!("https://meta.quiltmc.org/v3/versions/loader/{mc}")),
    ];
    // The four lists at once.
    let [neo, forge, fabric, quilt]: [Option<serde_json::Value>; 4] = std::thread::scope(|s| {
        let hs: Vec<_> = urls.iter().map(|u| s.spawn(move || list_json(u, LIST_WAIT))).collect();
        let mut out = hs.into_iter().map(|h| h.join().ok().flatten());
        [out.next().flatten(), out.next().flatten(), out.next().flatten(), out.next().flatten()]
    });
    let unreached: Vec<&'static str> = [("neoforge", &neo), ("forge", &forge), ("fabric", &fabric), ("quilt", &quilt)]
        .into_iter()
        .filter(|(_, v)| v.is_none())
        .map(|(k, _)| k)
        .collect();
    let mut out: Vec<LoaderVersion> = Vec::new();
    let mut push = |kind: &str, versions: Vec<String>| {
        let mut versions = versions;
        versions.sort_by(|a, b| crate::scan::compare_versions(b, a));
        for (i, v) in versions.into_iter().enumerate() {
            out.push(LoaderVersion {
                name: format!("{kind}-{v}"),
                game_version: mc.to_string(),
                latest: i == 0,
                recommended: i == 0,
            });
        }
    };
    // NeoForge (1.20.2 and newer).
    if let Some(v) = neo {
        let prefix = neoforge_prefix(mc);
        push(
            "neoforge",
            v["versions"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|x| x.as_str())
                .filter(|x| x.starts_with(&prefix))
                .map(String::from)
                .collect(),
        );
    }
    // Forge: "1.20.1-47.4.10" under the Minecraft version.
    if let Some(v) = forge {
        push(
            "forge",
            v[mc]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|x| x.as_str())
                .filter_map(|x| x.strip_prefix(&format!("{mc}-")).map(String::from))
                .collect(),
        );
    }
    for (kind, v) in [("fabric", fabric), ("quilt", quilt)] {
        if let Some(v) = v {
            push(
                kind,
                v.as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|x| x["loader"]["version"].as_str())
                    .filter(|x| !x.contains("beta") && !x.contains("pre"))
                    .map(String::from)
                    .collect(),
            );
        }
    }
    (out, unreached)
}

#[cfg(test)]
mod open_loaders {
    #[test]
    fn neoforge_prefixes() {
        assert_eq!(super::neoforge_prefix("1.21.1"), "21.1.");
        assert_eq!(super::neoforge_prefix("1.21"), "21.0.");
        assert_eq!(super::neoforge_prefix("26.3"), "26.3.");
    }

    /// `cargo test --lib real_open_loaders -- --ignored --nocapture` (network)
    #[test]
    #[ignore]
    fn real_open_loaders() {
        let v = super::open_loader_versions("1.21.1");
        for kind in ["neoforge-", "forge-", "fabric-", "quilt-"] {
            let n = v.iter().filter(|l| l.name.starts_with(kind)).count();
            let first = v.iter().find(|l| l.name.starts_with(kind)).map(|l| l.name.clone());
            println!("{kind}: {n} versions, newest {first:?}");
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct FingerprintMatch {
    pub id: u64,
    pub file: File,
    pub latest_files: Vec<File>,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
struct FingerprintResult {
    exact_matches: Vec<FingerprintMatch>,
}

/// Identifies local jars by CurseForge's murmur2 fingerprint.
pub fn match_fingerprints(fps: &[u32]) -> anyhow::Result<Vec<FingerprintMatch>> {
    let mut out = Vec::new();
    for chunk in fps.chunks(1000) {
        let r: Data<FingerprintResult> = post(
            &format!("/v1/fingerprints/{MINECRAFT}"),
            &serde_json::json!({ "fingerprints": chunk }),
        )?;
        out.extend(r.data.exact_matches);
    }
    Ok(out)
}

/// CurseForge's file fingerprint: murmur2 (seed 1) over the bytes with
/// tab, LF, CR and space removed.
pub fn fingerprint(bytes: &[u8]) -> u32 {
    const M: u32 = 0x5bd1_e995;
    let data: Vec<u8> = bytes
        .iter()
        .copied()
        .filter(|b| !matches!(b, 9 | 10 | 13 | 32))
        .collect();
    let mut h: u32 = 1 ^ data.len() as u32;
    let (chunks, rest) = data.as_chunks::<4>();
    for c in chunks {
        let mut k = u32::from_le_bytes(*c);
        k = k.wrapping_mul(M);
        k ^= k >> 24;
        k = k.wrapping_mul(M);
        h = h.wrapping_mul(M) ^ k;
    }
    if !rest.is_empty() {
        for (i, b) in rest.iter().enumerate() {
            h ^= (*b as u32) << (8 * i);
        }
        h = h.wrapping_mul(M);
    }
    h ^= h >> 13;
    h = h.wrapping_mul(M);
    h ^ (h >> 15)
}

/// The CDN URL for a file. Errors when the author blocks third-party
/// downloads, so the caller can send the user to the website instead.
pub fn download_url(f: &File) -> anyhow::Result<String> {
    if let Some(u) = f.download_url.as_ref().filter(|u| !u.is_empty()) {
        return Ok(u.clone());
    }
    let r: anyhow::Result<Data<Option<String>>> = get(
        &format!("/v1/mods/{}/files/{}/download-url", f.mod_id, f.id),
        &[],
    );
    match r {
        Ok(Data { data: Some(u) }) if !u.is_empty() => Ok(u),
        _ => bail!(
            "{} can only be downloaded from the CurseForge website",
            f.file_name
        ),
    }
}

/// `true` when the author lets `f` be downloaded only from the CurseForge
/// website, so Hopper can't fetch it. Asks CurseForge when the file carries
/// no URL; network trouble is an error, not a "no", so callers don't send
/// the player to the website for a dropped connection. Modrinth files are
/// always downloadable.
pub fn website_only(f: &File) -> anyhow::Result<bool> {
    if carries_url(f) {
        return Ok(false);
    }
    let r: anyhow::Result<Data<Option<String>>> = get(
        &format!("/v1/mods/{}/files/{}/download-url", f.mod_id, f.id),
        &[],
    );
    match r {
        Ok(Data { data }) => Ok(data.is_none_or(|u| u.is_empty())),
        // A refusal for this one file (403 or 404): the file was already
        // looked up with the same key, so it isn't the key.
        Err(e) if http_status(&e).is_some_and(|s| s == 403 || s == 404) => Ok(true),
        Err(e) => Err(e),
    }
}

/// Whether `f` is downloadable by what it says itself (a download URL, or
/// a Modrinth file), with no request.
pub fn carries_url(f: &File) -> bool {
    f.modrinth.is_some() || f.download_url.as_ref().is_some_and(|u| !u.is_empty())
}

/// A pack file whose author allows downloads only from the CurseForge
/// website. As an error it tells the player where to get it and what to do
/// with it; callers can downcast to it to offer the page and a zip picker.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WebsiteOnly {
    /// The project's name.
    pub name: String,
    pub file_name: String,
    /// The file's page on CurseForge.
    pub url: String,
}

impl WebsiteOnly {
    pub fn of(project: &Mod, f: &File) -> Self {
        WebsiteOnly {
            name: project.name.clone(),
            file_name: f.file_name.clone(),
            url: file_page(&project.page(), f.id),
        }
    }
}

impl std::fmt::Display for WebsiteOnly {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}'s author lets it be downloaded only from the CurseForge website, so Hopper can't fetch it. ", self.name)?;
        if self.url.is_empty() {
            write!(f, "Download {} there, then pick that zip in Hopper.", self.file_name)
        } else {
            write!(f, "Download {} from {}, then pick that zip in Hopper.", self.file_name, self.url)
        }
    }
}

impl std::error::Error for WebsiteOnly {}

/// The CurseForge page of file `file_id` of the project at `project_url`
/// (its website URL), where the player can download it by hand.
pub fn file_page(project_url: &str, file_id: u64) -> String {
    format!("{}/files/{file_id}", project_url.trim_end_matches('/'))
}

/// What a finished download must be; zero or empty skips that check.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Expect {
    pub len: u64,
    /// Lower-case hex.
    pub sha1: String,
}

/// Streams `url` into `dest` through a temp file. `progress` gets bytes so far.
pub fn download(
    url: &str,
    dest: &std::path::Path,
    progress: impl FnMut(u64),
) -> anyhow::Result<()> {
    download_checked(url, dest, &Expect::default(), None, progress)
}

/// [`download`], checking the result against `expect` and stopping with
/// "Cancelled" when `job` is cancelled. Retries once after a server error
/// (5xx) or a timeout. Nothing is left behind on failure.
pub fn download_checked(
    url: &str,
    dest: &std::path::Path,
    expect: &Expect,
    job: Option<&crate::jobs::Job>,
    mut progress: impl FnMut(u64),
) -> anyhow::Result<()> {
    let cancelled = || job.is_some_and(|j| j.is_cancelled());
    let mut attempt = 0;
    loop {
        attempt += 1;
        match download_once(url, dest, expect, &cancelled, &mut progress) {
            Err(e) if attempt == 1 && !cancelled() && is_transient(&e) => {
                log::warn!("retrying {url}: {e:#}");
                std::thread::sleep(Duration::from_secs(2));
            }
            r => return r.map_err(crate::net::plain),
        }
    }
}

fn download_once(
    url: &str,
    dest: &std::path::Path,
    expect: &Expect,
    cancelled: &dyn Fn() -> bool,
    progress: &mut dyn FnMut(u64),
) -> anyhow::Result<()> {
    if cancelled() {
        bail!("Cancelled");
    }
    if expect.len >= PARTS_FROM
        && let Some(r) = download_parts(url, dest, expect, cancelled, progress, PART_SIZE)
    {
        return r.with_context(|| format!("download {url}"));
    }
    let resp = download_agent()
        .get(url)
        .config()
        .timeout_recv_body(Some(body_budget(expect.len)))
        .build()
        .call()
        .with_context(|| format!("download {url}"))?;
    let mut expect = expect.clone();
    // A plain (not re-encoded) body says how long it is.
    if expect.len == 0
        && resp.headers().get("content-encoding").is_none()
        && let Some(n) = resp.body().content_length()
    {
        expect.len = n;
    }
    let reader = resp.into_body().into_reader();
    write_checked(reader, dest, &expect, cancelled, progress)
        .with_context(|| format!("download {url}"))
}

/// Files of at least this size (a modpack, a server pack) come in parts.
const PARTS_FROM: u64 = 64 << 20;
const PART_SIZE: u64 = 8 << 20;
/// CurseForge's CDN gives one connection a few hundred KB/s to a few MB/s,
/// depending on which node answers (0.3 to 5.6 MB/s measured on one PC in
/// one hour); four at once average that out.
const PART_CONNECTIONS: usize = 4;
const PART_TRIES: usize = 3;

/// Fetches `url` in `part_size` parts over [`PART_CONNECTIONS`] connections
/// into one file, then checks it against `expect` like [`write_checked`].
/// `None` when the host won't serve ranges (the caller reads one stream).
fn download_parts(
    url: &str,
    dest: &std::path::Path,
    expect: &Expect,
    cancelled: &dyn Fn() -> bool,
    progress: &mut dyn FnMut(u64),
    part_size: u64,
) -> Option<anyhow::Result<()>> {
    use std::io::{Read, Seek, SeekFrom, Write};
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
    // edge.forgecdn.net 404s on ranged GETs; mediafilez serves the same path.
    let url = &url.replace("://edge.forgecdn.net/", "://mediafilez.forgecdn.net/");
    let get = |start: u64, end: u64| {
        download_agent()
            .get(url)
            .header("Range", format!("bytes={start}-{end}"))
            .config()
            .timeout_recv_body(Some(Duration::from_secs(120)))
            .build()
            .call()
    };
    // One byte first: a 206 that names the whole length says ranges work.
    let probe = get(0, 0).ok()?;
    let total = probe
        .headers()
        .get("content-range")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.rsplit('/').next())
        .and_then(|n| n.trim().parse::<u64>().ok());
    if probe.status() != 206 || total != Some(expect.len) {
        return None;
    }
    drop(probe);

    Some((|| {
        if let Some(p) = dest.parent() {
            std::fs::create_dir_all(p)?;
        }
        let part = PartFile::of(dest);
        let tmp = part.0.clone();
        let r = (|| -> anyhow::Result<()> {
            std::fs::File::create(&tmp)?.set_len(expect.len)?;
            let parts = expect.len.div_ceil(part_size);
            let next = AtomicU64::new(0);
            let done = AtomicU64::new(0);
            let stop = AtomicBool::new(false);
            let failed: std::sync::Mutex<Option<anyhow::Error>> = std::sync::Mutex::new(None);
            let (tx, rx) = std::sync::mpsc::channel::<()>();
            let workers = PART_CONNECTIONS.min(parts as usize).max(1);
            std::thread::scope(|s| {
                for _ in 0..workers {
                    let tx = tx.clone();
                    let (get, next, done, stop, failed, tmp) = (&get, &next, &done, &stop, &failed, &tmp);
                    s.spawn(move || {
                        let work = || -> anyhow::Result<()> {
                            let mut out = std::fs::OpenOptions::new().write(true).open(tmp)?;
                            let mut buf = vec![0u8; 256 * 1024];
                            loop {
                                let i = next.fetch_add(1, Relaxed);
                                if i >= parts || stop.load(Relaxed) {
                                    return Ok(());
                                }
                                let start = i * part_size;
                                let end = (start + part_size).min(expect.len) - 1;
                                let mut tried = 0;
                                loop {
                                    tried += 1;
                                    let mut got = 0u64;
                                    let one = (|| -> anyhow::Result<()> {
                                        let resp = get(start, end)?;
                                        if resp.status() != 206 {
                                            bail!("the host stopped serving parts ({})", resp.status());
                                        }
                                        let mut reader = resp.into_body().into_reader();
                                        out.seek(SeekFrom::Start(start))?;
                                        loop {
                                            if stop.load(Relaxed) {
                                                bail!("Cancelled");
                                            }
                                            let n = match reader.read(&mut buf) {
                                                Ok(n) => n,
                                                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                                                Err(e) => return Err(e.into()),
                                            };
                                            if n == 0 {
                                                break;
                                            }
                                            // Never past this part's end.
                                            let n = n.min((end + 1 - start - got) as usize);
                                            out.write_all(&buf[..n])?;
                                            got += n as u64;
                                            done.fetch_add(n as u64, Relaxed);
                                        }
                                        if got != end + 1 - start {
                                            bail!("a part came short ({got} of {} bytes)", end + 1 - start);
                                        }
                                        Ok(())
                                    })();
                                    match one {
                                        Ok(()) => break,
                                        Err(e) => {
                                            done.fetch_sub(got, Relaxed);
                                            if stop.load(Relaxed) || tried >= PART_TRIES {
                                                return Err(e);
                                            }
                                            log::warn!("retrying part {i} of {url}: {e:#}");
                                            std::thread::sleep(Duration::from_secs(1));
                                        }
                                    }
                                }
                            }
                        };
                        if let Err(e) = work() {
                            stop.store(true, Relaxed);
                            failed.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert(e);
                        }
                        let _ = tx.send(());
                    });
                }
                drop(tx);
                // The caller's progress and cancel run here, on its own thread.
                let mut left = workers;
                while left > 0 {
                    match rx.recv_timeout(Duration::from_millis(200)) {
                        Ok(()) => left -= 1,
                        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
                    }
                    progress(done.load(Relaxed));
                    if cancelled() {
                        stop.store(true, Relaxed);
                    }
                }
            });
            if let Some(e) = failed.lock().unwrap_or_else(|e| e.into_inner()).take() {
                if cancelled() {
                    bail!("Cancelled");
                }
                return Err(e);
            }
            if cancelled() {
                bail!("Cancelled");
            }
            progress(expect.len);
            if !expect.sha1.is_empty() {
                let mut f = std::fs::File::open(&tmp)?;
                let mut sha = sha1_smol::Sha1::new();
                let mut buf = vec![0u8; 1 << 20];
                loop {
                    let n = f.read(&mut buf)?;
                    if n == 0 {
                        break;
                    }
                    sha.update(&buf[..n]);
                }
                let got = sha.digest().to_string();
                if !got.eq_ignore_ascii_case(&expect.sha1) {
                    bail!("{} has sha1 {got}, expected {}", file_label(dest), expect.sha1);
                }
            }
            std::fs::rename(&tmp, dest)?;
            Ok(())
        })();
        if r.is_err() {
            let _ = std::fs::remove_file(&tmp);
        }
        r
    })())
}

/// The `.hopper-part` name a download of `dest` writes to. Two installs that
/// need the same mod download it at once: the second gets its own name, or
/// each would overwrite the other's bytes.
struct PartFile(std::path::PathBuf);

static PARTS: std::sync::Mutex<Vec<std::path::PathBuf>> = std::sync::Mutex::new(Vec::new());

impl PartFile {
    fn of(dest: &std::path::Path) -> Self {
        let mut busy = PARTS.lock().unwrap_or_else(|e| e.into_inner());
        let mut p = dest.with_extension("hopper-part");
        let mut n = 1;
        while busy.contains(&p) {
            n += 1;
            p = dest.with_extension(format!("{n}.hopper-part"));
        }
        busy.push(p.clone());
        Self(p)
    }
}

impl Drop for PartFile {
    fn drop(&mut self) {
        PARTS.lock().unwrap_or_else(|e| e.into_inner()).retain(|p| p != &self.0);
    }
}

/// Writes `reader` to `dest` through `<dest>.hopper-part`, checking length
/// and sha1 against `expect` before the rename. The temp file is removed
/// on any error.
pub(crate) fn write_checked(
    mut reader: impl std::io::Read,
    dest: &std::path::Path,
    expect: &Expect,
    cancelled: &dyn Fn() -> bool,
    progress: &mut dyn FnMut(u64),
) -> anyhow::Result<()> {
    use std::io::Write;
    if let Some(p) = dest.parent() {
        std::fs::create_dir_all(p)?;
    }
    let part = PartFile::of(dest);
    let tmp = part.0.clone();
    let r = (|| -> anyhow::Result<()> {
        let mut out = std::fs::File::create(&tmp)?;
        let mut sha = sha1_smol::Sha1::new();
        let mut buf = vec![0u8; 256 * 1024];
        let mut total = 0u64;
        loop {
            if cancelled() {
                bail!("Cancelled");
            }
            let n = match reader.read(&mut buf) {
                Ok(n) => n,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e.into()),
            };
            if n == 0 {
                break;
            }
            out.write_all(&buf[..n])?;
            sha.update(&buf[..n]);
            total += n as u64;
            progress(total);
        }
        out.flush()?;
        drop(out);
        if expect.len != 0 && total != expect.len {
            bail!("{} is {total} bytes, expected {}", file_label(dest), expect.len);
        }
        if !expect.sha1.is_empty() {
            let got = sha.digest().to_string();
            if !got.eq_ignore_ascii_case(&expect.sha1) {
                bail!("{} has sha1 {got}, expected {}", file_label(dest), expect.sha1);
            }
        }
        std::fs::rename(&tmp, dest)?;
        Ok(())
    })();
    if r.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    r
}

fn file_label(p: &std::path::Path) -> String {
    p.file_name().map_or_else(
        || p.display().to_string(),
        |n| n.to_string_lossy().into_owned(),
    )
}

/// The HTTP status of a failed request, when it got that far.
pub fn http_status(e: &anyhow::Error) -> Option<u16> {
    e.chain().find_map(|c| match c.downcast_ref::<ureq::Error>() {
        Some(ureq::Error::StatusCode(s)) => Some(*s),
        // A turned-down key loses its ureq error but is still a refusal.
        _ => c.is::<KeyRejected>().then_some(403),
    })
}

/// A 403 from CurseForge's own CDN for a file link it gave out: the author
/// blocks downloads outside the website.
pub fn cdn_refused(url: &str, e: &anyhow::Error) -> bool {
    http_status(e) == Some(403) && url.contains("forgecdn.net/")
}

/// A server error (5xx) or a timeout: worth one more try.
pub fn is_transient(e: &anyhow::Error) -> bool {
    if http_status(e).is_some_and(|s| s >= 500) {
        return true;
    }
    let ureq_timeout = |u: &ureq::Error| matches!(u, ureq::Error::Timeout(_));
    e.chain().any(|c| {
        c.downcast_ref::<ureq::Error>().is_some_and(ureq_timeout)
            || c.downcast_ref::<std::io::Error>().is_some_and(|io| {
                io.kind() == std::io::ErrorKind::TimedOut
                    || io
                        .get_ref()
                        .and_then(|i| i.downcast_ref::<ureq::Error>())
                        .is_some_and(ureq_timeout)
            })
    })
}

/// Bytes `start..=end` of a remote file.
pub fn fetch_range(url: &str, start: u64, end: u64) -> anyhow::Result<Vec<u8>> {
    // edge.forgecdn.net 404s on ranged GETs; mediafilez serves the same path.
    let url = &url.replace("://edge.forgecdn.net/", "://mediafilez.forgecdn.net/");
    let mut resp = agent()
        .get(url)
        .header("Range", format!("bytes={start}-{end}"))
        .call()?;
    if resp.status() != 206 {
        bail!("server ignored the range request ({})", resp.status());
    }
    Ok(resp
        .body_mut()
        .with_config()
        .limit(64 * 1024 * 1024)
        .read_to_vec()?)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A site that takes the request and never answers: given up on, and the
    /// next address asked.
    #[test]
    fn a_stalled_loader_list_is_given_up_on_for_the_next_address() {
        let stalled = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
        let urls = [
            format!("http://{}/list", stalled.local_addr().unwrap()),
            format!("http://{}/list", server.server_addr().to_ip().unwrap()),
        ];
        std::thread::spawn(move || {
            if let Ok(rq) = server.recv() {
                let _ = rq.respond(tiny_http::Response::from_string("[1]"));
            }
        });
        let at = std::time::Instant::now();
        assert_eq!(list_json(&urls, Duration::from_millis(500)), Some(serde_json::json!([1])));
        assert!(at.elapsed() < Duration::from_secs(20), "{:?}", at.elapsed());
    }

    /// A file server that answers ranged GETs (or ignores them when `ranges`
    /// is off). Returns its address and the highest number of requests it
    /// held at once.
    fn range_server(body: Vec<u8>, ranges: bool) -> (String, std::sync::Arc<std::sync::atomic::AtomicUsize>) {
        use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
        let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
        let url = format!("http://{}/f.zip", server.server_addr().to_ip().unwrap());
        let (now, peak) = (std::sync::Arc::new(AtomicUsize::new(0)), std::sync::Arc::new(AtomicUsize::new(0)));
        let seen = peak.clone();
        let body = std::sync::Arc::new(body);
        std::thread::spawn(move || {
            for rq in server.incoming_requests() {
                let (body, now, peak) = (body.clone(), now.clone(), peak.clone());
                std::thread::spawn(move || {
                    let at = now.fetch_add(1, SeqCst) + 1;
                    peak.fetch_max(at, SeqCst);
                    // Long enough for the other connections to overlap.
                    std::thread::sleep(Duration::from_millis(30));
                    let range = rq
                        .headers()
                        .iter()
                        .find(|h| h.field.equiv("Range"))
                        .and_then(|h| h.value.as_str().strip_prefix("bytes=").map(str::to_string));
                    let (from, to) = range
                        .as_deref()
                        .and_then(|r| r.split_once('-'))
                        .map(|(a, b)| (a.parse::<usize>().unwrap(), b.parse::<usize>().unwrap()))
                        .unwrap_or((0, body.len() - 1));
                    let to = to.min(body.len() - 1);
                    if ranges && range.is_some() {
                        let h = tiny_http::Header::from_bytes("Content-Range", format!("bytes {from}-{to}/{}", body.len())).unwrap();
                        let _ = rq.respond(tiny_http::Response::from_data(body[from..=to].to_vec()).with_status_code(206).with_header(h));
                    } else {
                        let _ = rq.respond(tiny_http::Response::from_data(body.to_vec()));
                    }
                    now.fetch_sub(1, SeqCst);
                });
            }
        });
        (url, seen)
    }

    /// A fresh empty folder for one test, removed when dropped.
    struct Scratch(std::path::PathBuf);
    impl Scratch {
        fn new(tag: &str) -> Self {
            let p = std::env::temp_dir().join(format!("hopper-parts-{}-{tag}", std::process::id()));
            let _ = std::fs::remove_dir_all(&p);
            std::fs::create_dir_all(&p).unwrap();
            Self(p)
        }
        fn path(&self) -> &std::path::Path {
            &self.0
        }
    }
    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn sample(len: usize) -> Vec<u8> {
        (0..len).map(|i| (i * 31 + i / 7) as u8).collect()
    }

    #[test]
    fn a_big_file_comes_in_parts_over_several_connections_and_matches() {
        let body = sample(1_000_003);
        let (url, peak) = range_server(body.clone(), true);
        let dir = Scratch::new("big");
        let dest = dir.path().join("pack.zip");
        let mut sha = sha1_smol::Sha1::new();
        sha.update(&body);
        let expect = Expect { len: body.len() as u64, sha1: sha.digest().to_string() };
        let mut last = 0;
        let r = download_parts(&url, &dest, &expect, &|| false, &mut |n| last = last.max(n), 100_000);
        r.expect("ranges work").unwrap();
        assert_eq!(std::fs::read(&dest).unwrap(), body);
        assert_eq!(last, body.len() as u64);
        assert!(peak.load(std::sync::atomic::Ordering::SeqCst) > 1, "parts should overlap");
        assert!(!dest.with_extension("hopper-part").exists());
    }

    #[test]
    fn a_host_without_ranges_falls_back_to_one_stream() {
        let body = sample(300_000);
        let (url, _) = range_server(body.clone(), false);
        let dir = Scratch::new("fallback");
        let dest = dir.path().join("pack.zip");
        let expect = Expect { len: body.len() as u64, sha1: String::new() };
        assert!(download_parts(&url, &dest, &expect, &|| false, &mut |_| {}, 100_000).is_none());
        assert!(!dest.exists());
        // The same file through the normal path (small, so one stream).
        download_checked(&url, &dest, &expect, None, |_| {}).unwrap();
        assert_eq!(std::fs::read(&dest).unwrap(), body);
    }

    #[test]
    fn parts_with_the_wrong_checksum_leave_nothing_behind() {
        let body = sample(400_000);
        let (url, _) = range_server(body.clone(), true);
        let dir = Scratch::new("sum");
        let dest = dir.path().join("pack.zip");
        let expect = Expect { len: body.len() as u64, sha1: "0".repeat(40) };
        let r = download_parts(&url, &dest, &expect, &|| false, &mut |_| {}, 100_000).unwrap();
        assert!(r.unwrap_err().to_string().contains("sha1"));
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
    }

    #[test]
    fn cancelling_stops_the_parts_and_leaves_nothing() {
        let body = sample(2_000_000);
        let (url, _) = range_server(body.clone(), true);
        let dir = Scratch::new("cancel");
        let dest = dir.path().join("pack.zip");
        let expect = Expect { len: body.len() as u64, sha1: String::new() };
        let asked = std::cell::Cell::new(0);
        let r = download_parts(&url, &dest, &expect, &|| { asked.set(asked.get() + 1); asked.get() > 2 }, &mut |_| {}, 50_000).unwrap();
        assert_eq!(r.unwrap_err().to_string(), "Cancelled");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
    }

    /// What CurseForge really sends for a deleted project (id 100889), next
    /// to a live one: the whole answer must still read.
    #[test]
    fn a_deleted_project_does_not_fail_the_batch() {
        let json = r#"{"data":[
            {"id":100889,"name":"Deleted project","logo":null,"allowModDistribution":null,
             "links":{"websiteUrl":"","wikiUrl":null,"issuesUrl":null,"sourceUrl":null},
             "authors":[{"id":1,"name":"a","url":"","avatarUrl":null}],
             "categories":[{"id":423,"name":"Map and Information","iconUrl":null}]},
            {"id":2,"name":"Live"}]}"#;
        let mods = serde_json::from_str::<Data<Vec<Mod>>>(json).unwrap().data;
        assert_eq!(mods.len(), 2);
        assert_eq!(mods[0].categories[0].icon_url, "");
    }

    /// A download page lives under its project's class folder only: a
    /// resource pack's under `mc-mods/` is a 404 (checked on the site).
    #[test]
    fn download_page_per_class() {
        let url = |class: u32, slug: &str| {
            let m = Mod { id: 1577414, slug: slug.into(), class_id: Some(class), ..Default::default() };
            File { id: 9383879, ..Default::default() }.manual_url(&m)
        };
        let site = "https://www.curseforge.com/minecraft";
        assert_eq!(url(CLASS_RESOURCE_PACKS, "icons-compats"), format!("{site}/texture-packs/icons-compats/download/9383879"));
        assert_eq!(url(CLASS_MODS, "jei"), format!("{site}/mc-mods/jei/download/9383879"));
        assert_eq!(url(CLASS_SHADERS, "complementary"), format!("{site}/shaders/complementary/download/9383879"));
        assert_eq!(url(CLASS_DATAPACKS, "terralith"), format!("{site}/data-packs/terralith/download/9383879"));
        assert_eq!(url(CLASS_MODPACKS, "atm10"), format!("{site}/modpacks/atm10/download/9383879"));
        assert_eq!(url(CLASS_WORLDS, "skyblock"), format!("{site}/worlds/skyblock/download/9383879"));
        // The project's own link wins.
        let linked = Mod {
            links: Links { website_url: format!("{site}/texture-packs/icons-compats/"), ..Default::default() },
            ..Default::default()
        };
        assert_eq!(File { id: 5, ..Default::default() }.manual_url(&linked), format!("{site}/texture-packs/icons-compats/download/5"));
        // Only an id: no download page can be named (the old
        // "mc-mods/download/<id>" was a 404), so the project's page.
        let stub = Mod { id: 1577414, name: "Icons Compats".into(), ..Default::default() };
        assert!(stub.is_stub());
        assert_eq!(File { id: 9383879, ..Default::default() }.manual_url(&stub), "https://www.curseforge.com/projects/1577414");
    }

    #[test]
    fn mojang_releases_only_newest_first() {
        let m = serde_json::json!({ "versions": [
            { "id": "25w44a", "type": "snapshot" },
            { "id": "1.21.10", "type": "release" },
            { "id": "1.21.10-rc1", "type": "snapshot" },
            { "id": "1.21.9", "type": "release" },
            { "id": "b1.7.3", "type": "old_beta" }
        ]});
        assert_eq!(parse_mojang_releases(&m), ["1.21.10", "1.21.9"]);
    }

    fn some(k: &str) -> Option<String> {
        Some(k.to_string())
    }

    #[test]
    fn a_saved_key_wins_over_env_and_built_in() {
        assert_eq!(
            pick_key(None, some("saved"), some("env"), some("built")),
            Some(("saved".into(), KeySource::Saved))
        );
    }

    #[test]
    fn env_then_built_in_fill_in_when_nothing_is_saved() {
        assert_eq!(pick_key(None, None, some("env"), some("built")), Some(("env".into(), KeySource::Env)));
        assert_eq!(pick_key(None, some("  "), some(" env "), None), Some(("env".into(), KeySource::Env)));
        assert_eq!(pick_key(None, None, some(""), some("built")), Some(("built".into(), KeySource::BuiltIn)));
        assert_eq!(pick_key(None, None, None, None), None);
    }

    #[test]
    fn a_session_key_wins_over_everything() {
        assert_eq!(
            pick_key(some("panel"), some("saved"), some("env"), some("built")),
            Some(("panel".into(), KeySource::Session))
        );
    }

    #[test]
    fn a_rejected_key_reads_plainly_and_is_spotted_through_context() {
        let e = call_error(ureq::Error::StatusCode(403), || "POST /v1/mods".into()).context("checking updates");
        assert!(key_rejected(&e));
        assert!(key_rejected_text(&format!("{e:#}")));
        assert_eq!(explain(&e, |e| format!("{e:#}")), KEY_REJECTED);
        let other = call_error(ureq::Error::StatusCode(500), || "POST /v1/mods".into());
        assert!(!key_rejected(&other));
        assert!(format!("{other:#}").starts_with("POST /v1/mods"));
    }

    #[test]
    fn a_built_in_key_unscrambles_to_the_one_it_was_built_with() {
        // Only meaningful in a build with HOPPER_EMBED_CF_KEY=1.
        if !CF_KEY_ENC.is_empty() {
            assert_eq!(built_in_key(), std::env::var("CF_API_KEY").ok().map(|k| k.trim().to_string()));
            assert_ne!(CF_KEY_ENC, built_in_key().unwrap().as_bytes());
        } else {
            assert_eq!(built_in_key(), None);
        }
    }

    #[test]
    fn an_empty_logo_thumbnail_falls_back_to_the_full_image() {
        // Applied Energistics 2's animated logo, as the API returns it.
        let m: Mod = serde_json::from_str(
            r#"{"logo":{"thumbnailUrl":"","url":"https://media.forgecdn.net/avatars/1025/127/638548475358792693.webp"}}"#,
        )
        .unwrap();
        assert_eq!(m.icon(), Some("https://media.forgecdn.net/avatars/1025/127/638548475358792693.webp"));
        let m: Mod = serde_json::from_str(r#"{"logo":{"thumbnailUrl":"https://t/x.png","url":"https://u/x.png"}}"#).unwrap();
        assert_eq!(m.icon(), Some("https://t/x.png"));
        assert_eq!(Mod::default().icon(), None);
        let s = Screenshot { url: "https://u/s.png".into(), ..Default::default() };
        assert_eq!(s.thumb(), "https://u/s.png");
    }

    #[test]
    fn side_from_environment_tags() {
        let file = |id: u64, tags: &[&str]| File {
            id,
            game_versions: tags.iter().map(|t| t.to_string()).collect(),
            ..Default::default()
        };
        let m = |main: u64, files: Vec<File>| Mod {
            main_file_id: main,
            latest_files: files,
            ..Default::default()
        };
        assert_eq!(m(1, vec![file(1, &["1.21.1", "NeoForge", "Client", "Server"])]).side(), Some("both"));
        assert_eq!(m(1, vec![file(1, &["1.21.1", "Client"])]).side(), Some("client"));
        // The main file wins over older ones.
        assert_eq!(m(2, vec![file(1, &["Client"]), file(2, &["Server"])]).side(), Some("server"));
        // An untagged main file falls back to the rest.
        assert_eq!(m(2, vec![file(1, &["Client"]), file(2, &["1.20.1"])]).side(), Some("client"));
        assert_eq!(m(1, vec![file(1, &["1.20.1", "Forge"])]).side(), None);

        // Per version: Advancement Plaques tags its 1.21.1 builds for both
        // sides and its newest (main) build client-only.
        let mut old = file(1, &["1.21.1", "NeoForge", "Client", "Server"]);
        old.file_date = "2025-01-01".into();
        let mut new = file(2, &["26.3", "Forge", "Client"]);
        new.file_date = "2026-09-22".into();
        let plaques = m(2, vec![old, new]);
        assert_eq!(plaques.side(), Some("client"));
        assert_eq!(plaques.side_for("1.21.1", Some("NeoForge")), Some("both"));
        assert_eq!(plaques.side_for("1.21.1", Some("Fabric")), Some("client"));
    }

    #[test]
    fn fingerprint_ignores_whitespace() {
        assert_eq!(fingerprint(b"a b\tc\r\n"), fingerprint(b"abc"));
        assert_ne!(fingerprint(b"abc"), fingerprint(b"abd"));
    }

    fn write(bytes: &[u8], expect: &Expect, tag: &str) -> (std::path::PathBuf, anyhow::Result<()>) {
        let dir = std::env::temp_dir().join(format!("hopper-dl-{}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let dest = dir.join("mod.jar");
        let r = write_checked(
            std::io::Cursor::new(bytes.to_vec()),
            &dest,
            expect,
            &|| false,
            &mut |_| {},
        );
        (dest, r)
    }

    #[test]
    fn downloads_are_checked() {
        let body = b"hello jar";
        let sha = sha1_smol::Sha1::from(body).digest().to_string();
        let good = Expect {
            len: body.len() as u64,
            sha1: sha.to_uppercase(),
        };
        let (dest, r) = write(body, &good, "good");
        r.unwrap();
        assert_eq!(std::fs::read(&dest).unwrap(), body);
        let _ = std::fs::remove_dir_all(dest.parent().unwrap());

        for (i, bad) in [
            Expect {
                len: 3,
                sha1: String::new(),
            },
            Expect {
                len: 0,
                sha1: "0".repeat(40),
            },
            Expect {
                len: body.len() as u64,
                sha1: "1".repeat(40),
            },
        ]
        .iter()
        .enumerate()
        {
            let (dest, r) = write(body, bad, &format!("bad{i}"));
            assert!(r.is_err(), "{bad:?}");
            assert!(!dest.exists());
            assert!(
                !dest.with_extension("hopper-part").exists(),
                "temp file left"
            );
            let _ = std::fs::remove_dir_all(dest.parent().unwrap());
        }

        // Nothing to check: anything goes.
        let (dest, r) = write(body, &Expect::default(), "none");
        r.unwrap();
        let _ = std::fs::remove_dir_all(dest.parent().unwrap());
    }

    #[test]
    fn cancel_stops_a_download() {
        let dir = std::env::temp_dir().join(format!("hopper-dl-cancel-{}", std::process::id()));
        let dest = dir.join("x.jar");
        let r = write_checked(
            std::io::Cursor::new(vec![1u8; 10]),
            &dest,
            &Expect::default(),
            &|| true,
            &mut |_| {},
        );
        assert_eq!(r.unwrap_err().to_string(), "Cancelled");
        assert!(!dest.exists() && !dest.with_extension("hopper-part").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn transient_errors() {
        assert!(is_transient(&anyhow::Error::new(ureq::Error::StatusCode(
            503
        ))));
        assert!(!is_transient(&anyhow::Error::new(ureq::Error::StatusCode(
            404
        ))));
        assert!(is_transient(
            &anyhow::Error::new(ureq::Error::Timeout(ureq::Timeout::RecvBody)).context("download")
        ));
        assert_eq!(
            http_status(&anyhow::Error::new(ureq::Error::StatusCode(403)).context("x")),
            Some(403)
        );
    }

    #[test]
    fn file_hashes() {
        let f: File = serde_json::from_str(
            r#"{"id":1,"fileLength":5,"hashes":[{"value":"ABC","algo":1},{"value":"m","algo":2}]}"#,
        )
        .unwrap();
        assert_eq!(
            f.expect(),
            Expect {
                len: 5,
                sha1: "abc".into()
            }
        );
    }

    #[test]
    fn paging_stops() {
        assert!(more_pages(50, 50, 120));
        assert!(!more_pages(20, 120, 120));
        assert!(!more_pages(0, 50, 120));
        assert!(!more_pages(50, MAX_FILES, 5000));
    }

    #[test]
    fn loader_from_id() {
        assert_eq!(
            Loader::from_loader_id("neoforge-21.1.256"),
            Loader::NeoForge
        );
        assert_eq!(Loader::from_loader_id("forge-47.3.0"), Loader::Forge);
        assert_eq!(Loader::from_loader_id("fabric-loader-0.16"), Loader::Fabric);
    }
}

/// The real jar CurseForge recorded as fingerprint 515050638.
#[cfg(test)]
#[test]
#[ignore]
fn real_fingerprint() {
    let b = std::fs::read(r"G:\Games\Minecraft\Curse\Instances\TNP Limitless 8\mods\create-enchantment-industry-2.4.2.jar").unwrap();
    assert_eq!(fingerprint(&b), 515050638);
}

/// Looks up TNP's untracked jars by fingerprint.
/// `cargo test real_loose_fingerprints -- --ignored --nocapture`
#[cfg(test)]
#[test]
#[ignore]
fn real_loose_fingerprints() {
    crate::env::load(std::path::Path::new(".env"));
    let dir = std::path::Path::new(r"G:\Games\Minecraft\Curse\Instances\TNP Limitless 8\mods");
    for name in [
        "libjf-3.17.7+forge.jar",
        "respackopts-4.14.0+1.21.1.forge.4.jar",
        "foxstweaks-neoforge-1.21.1-1.11.0.jar",
    ] {
        let fp = fingerprint(&std::fs::read(dir.join(name)).unwrap());
        let m = match_fingerprints(&[fp]).unwrap();
        println!(
            "{name}: fingerprint {fp} -> {:?}",
            m.iter()
                .map(|m| (&m.id, &m.file.file_name))
                .collect::<Vec<_>>()
        );
    }
}

#[test]
fn a_cdn_403_means_website_only_but_other_refusals_do_not() {
    let e = anyhow::Error::new(ureq::Error::StatusCode(403)).context("download");
    assert!(cdn_refused("https://edge.forgecdn.net/files/1/2/a.jar", &e));
    assert!(!cdn_refused("https://example.com/a.jar", &e));
    let gone = anyhow::Error::new(ureq::Error::StatusCode(404));
    assert!(!cdn_refused("https://edge.forgecdn.net/files/1/2/a.jar", &gone));
}

#[cfg(test)]
mod server_files_tests {
    use super::*;

    #[test]
    fn has_server_files_per_source() {
        let cf = |id: Option<u64>, is: Option<bool>| File { server_pack_file_id: id, is_server_pack: is, ..Default::default() };
        assert!(cf(Some(7), None).has_server_files());
        assert!(!cf(Some(0), None).has_server_files());
        assert!(!cf(None, None).has_server_files());
        // The server zip itself isn't a pack version.
        assert!(!cf(Some(7), Some(true)).has_server_files());
        let mr = |z: bool| File {
            modrinth: Some(crate::modrinth::MrFile { has_server_zip: z, ..Default::default() }),
            ..Default::default()
        };
        assert!(mr(true).has_server_files());
        assert!(!mr(false).has_server_files());
    }

    #[test]
    fn downloads_page_is_put_in_order() {
        let mut mods: Vec<Mod> = [23_254.0, 51_500.0, 14_779.0]
            .map(|download_count| Mod { download_count, ..Default::default() })
            .into();
        by_downloads(&mut mods);
        let counts: Vec<f64> = mods.iter().map(|m| m.download_count).collect();
        assert_eq!(counts, [51_500.0, 23_254.0, 14_779.0]);
    }

    #[test]
    fn sort_field_modrinth_support() {
        for f in SortField::ALL {
            assert_eq!(f.for_source(false), f);
            if f == SortField::Name {
                assert!(!f.supported_on_modrinth());
                assert_eq!(f.for_source(true), SortField::Popularity);
            } else {
                assert!(f.supported_on_modrinth());
                assert_eq!(f.for_source(true), f);
            }
        }
    }
}

#[cfg(test)]
mod sift_tests {
    use super::*;

    /// A site of `total` projects where every `step`th has 1000 downloads.
    fn site(total: u32, step: u32) -> impl FnMut(u32) -> anyhow::Result<(Vec<Mod>, Pagination)> {
        move |from| {
            let mods = (from..total.min(from + PAGE_SIZE))
                .map(|i| Mod { id: i as u64, download_count: if i % step == 0 { 1000. } else { 5. }, ..Default::default() })
                .collect();
            Ok((mods, Pagination { index: from, page_size: PAGE_SIZE, result_count: 0, total_count: total }))
        }
    }

    #[test]
    fn stops_once_enough_pass() {
        let (mods, p) = sift(0, 500, site(1000, 2)).unwrap();
        assert_eq!(mods.len(), 20);
        assert_eq!(p.index + p.page_size, PAGE_SIZE);
    }

    #[test]
    fn rare_matches_stop_after_five_pages_and_resume_there() {
        let (mods, p) = sift(0, 500, site(1000, 100)).unwrap();
        assert_eq!(mods.len(), 2);
        assert_eq!(p.page_size, 200);
        let (mods, p) = sift(p.index + p.page_size, 500, site(1000, 100)).unwrap();
        assert_eq!(mods.iter().map(|m| m.id).collect::<Vec<_>>(), [200, 300]);
        assert_eq!(p.index + p.page_size, 400);
    }

    #[test]
    fn a_short_page_ends_the_search() {
        let (mods, p) = sift(0, 500, site(50, 49)).unwrap();
        assert_eq!(mods.len(), 2);
        assert_eq!(p.index + p.page_size, 50);
    }

    #[test]
    fn labels() {
        let got: Vec<String> = MIN_DOWNLOADS.iter().map(|n| min_label(*n)).collect();
        assert_eq!(got, ["Any", "500", "1K", "5K", "10K", "50K", "100K", "500K", "1M"]);
    }
}
