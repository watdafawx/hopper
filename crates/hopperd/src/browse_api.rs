//! The panel's Browse page for modpacks, like Hopper desktop's: search
//! CurseForge and Modrinth together or one site, with Minecraft, loader,
//! category and sort filters; a pack's page (description, gallery, links)
//! and its versions with changelogs and whether each has server files.
//! Every lookup goes through hopper-core, as desktop's do.
//!
//! Besides modpacks it browses what goes into a server ("Install into"):
//! mods and data packs, marking what the server already has, and installs
//! a project (newest fitting file or a picked version) through
//! hopper-core's `browse::install_project`, as desktop's Browse does.
//!
//! Descriptions and changelogs go out as hopper-core's parsed blocks
//! (text, links, images), never as HTML, so a pack page can't inject
//! markup into the panel.

use crate::App;
use crate::api::{ApiResult, bad, require};
use crate::auth::Who;
use axum::extract::{Query, State};
use axum::http::{HeaderMap, Method};
use axum::routing::{get, post};
use axum::{Json, Router};
use hopper_core::cf::{self, Loader, SortField};
use hopper_core::instances::Instance;
use hopper_core::richtext::{self, Block, Kind, Span};
use hopper_core::{browse, install, instance_ops, modrinth};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

pub fn routes() -> Router<Arc<App>> {
    Router::new()
        .route("/api/v1/browse/search", get(search))
        .route("/api/v1/browse/categories", get(categories))
        .route("/api/v1/browse/pack", get(pack))
        .route("/api/v1/browse/versions", get(versions))
        .route("/api/v1/browse/changelog", get(changelog))
        .route("/api/v1/browse/target", get(target))
        .route("/api/v1/browse/install", post(install_into))
}

/// What's browsed: `type` = "modpacks" (the default), "mods" or "datapacks".
fn class_of(q: &HashMap<String, String>) -> u32 {
    match arg(q, "type").as_str() {
        "mods" => cf::CLASS_MODS,
        "datapacks" => cf::CLASS_DATAPACKS,
        _ => cf::CLASS_MODPACKS,
    }
}

/// A server `who` may see (a scoped token or user gets "not found" for the
/// others, as the `/servers/{id}/…` routes do: `into` isn't in the path, so
/// the scope guard can't check it).
pub(crate) fn server_for(app: &App, who: &Who, id: &str) -> ApiResult<Arc<crate::servers::Entry>> {
    app.servers.get(id).filter(|_| who.sees(id)).ok_or_else(|| crate::api::not_found("server"))
}

/// The server content goes into (`into`), as an instance; none when not given.
pub(crate) fn target_of(app: &App, who: &Who, q: &HashMap<String, String>) -> ApiResult<Option<(Arc<crate::servers::Entry>, Instance)>> {
    let id = arg(q, "into");
    if id.is_empty() {
        return Ok(None);
    }
    let e = server_for(app, who, &id)?;
    let inst = crate::mods_api::instance_of(&e).map_err(|e| bad(format!("{e:#}")))?;
    Ok(Some((e, inst)))
}

/// Browse's loader key ("neoforge") for a loader.
fn loader_key(l: Loader) -> &'static str {
    match l {
        Loader::NeoForge => "neoforge",
        Loader::Forge => "forge",
        Loader::Fabric => "fabric",
        Loader::Quilt => "quilt",
        Loader::Any => "",
    }
}

pub(crate) async fn blocking<T: Send + 'static>(f: impl FnOnce() -> anyhow::Result<T> + Send + 'static) -> ApiResult<T> {
    tokio::task::spawn_blocking(f).await.map_err(bad)?.map_err(|e| bad(format!("{e:#}")))
}

pub(crate) type Q = Query<HashMap<String, String>>;

pub(crate) fn arg(q: &HashMap<String, String>, k: &str) -> String {
    q.get(k).map(|s| s.trim().to_string()).unwrap_or_default()
}

pub(crate) fn has_cf_key() -> bool {
    cf::api_key().is_some()
}

/// Which sites to ask: "both" (the default), "curseforge" or "modrinth".
/// Both without a CurseForge key is Modrinth alone.
fn sites(q: &HashMap<String, String>) -> (bool, bool) {
    match arg(q, "source").as_str() {
        "curseforge" => (true, false),
        "modrinth" => (false, true),
        _ => (has_cf_key(), true),
    }
}

fn is_mr_source(q: &HashMap<String, String>) -> ApiResult<bool> {
    match arg(q, "source").as_str() {
        "modrinth" => Ok(true),
        "curseforge" => Ok(false),
        _ => Err(bad("Which site?")),
    }
}

/// Minecraft from a file's game versions ("1.21.1" among "NeoForge", ...).
fn mc_of(game_versions: &[String]) -> String {
    game_versions
        .iter()
        .find(|g| g.starts_with(|c: char| c.is_ascii_digit()) && g.contains('.'))
        .cloned()
        .unwrap_or_default()
}

/// Loader names in a file's game versions ("NeoForge").
fn loaders_of(game_versions: &[String]) -> Vec<&'static str> {
    let mut out: Vec<&'static str> = game_versions
        .iter()
        .map(|g| Loader::from_loader_id(g))
        .filter(|l| *l != Loader::Any)
        .map(Loader::name)
        .collect();
    out.dedup();
    out
}

/// A search hit or project as the Browse cards show it. `id` is the site's
/// own id (CurseForge's number, Modrinth's string); `num` is Hopper's
/// number for it, which New server's pack endpoints take.
pub(crate) fn card_of(m: &cf::Mod, server_files: Option<bool>, class: u32) -> Value {
    let mr = m.modrinth.is_some();
    let mut cats: Vec<String> = m.categories.iter().map(|c| c.name.clone()).collect();
    // Modrinth lists loaders among its categories.
    cats.retain(|c| Loader::from_loader_id(c) == Loader::Any);
    json!({
        "id": m.modrinth.clone().unwrap_or_else(|| m.id.to_string()),
        "num": m.id.to_string(),
        "source": if mr { "modrinth" } else { "curseforge" },
        "name": m.name,
        "slug": m.slug,
        "summary": m.summary,
        "author": m.author(),
        "icon": m.icon().unwrap_or_default(),
        "downloads": m.download_count,
        "updated": m.date_modified,
        "created": m.date_created,
        "categories": cats,
        "loaders": m.loaders(),
        "mc_versions": m.game_versions().into_iter().take(4).collect::<Vec<_>>(),
        "server_files": server_files,
        // Where it runs: "client" (client-only), "server", "both" (Modrinth's
        // side support, else the newest files' Client / Server tags).
        "side": m.side(),
        // Browse's type it belongs to ("mods", "modpacks", "datapacks"…).
        "kind": kind_of(m.class_id.unwrap_or(class)),
        // CurseForge: the author only allows downloads from its website.
        "distribution": m.allow_mod_distribution != Some(false),
        // CurseForge's pick: "Hidden gem", "Popular" or "Sponsored".
        "featured": m.featured(),
        "url": if mr && class == cf::CLASS_MODPACKS { format!("https://modrinth.com/modpack/{}", m.slug) } else { m.page() },
    })
}

/// Browse's type for a CurseForge class.
pub(crate) fn kind_of(class: u32) -> &'static str {
    match class {
        cf::CLASS_MODPACKS => "modpacks",
        cf::CLASS_DATAPACKS => "datapacks",
        cf::CLASS_RESOURCE_PACKS => "resourcepacks",
        cf::CLASS_SHADERS => "shaders",
        cf::CLASS_WORLDS => "worlds",
        _ => "mods",
    }
}

/// A server's mods, and the projects its last update check found newer
/// files for, to mark what Browse shows.
pub(crate) struct Have {
    pub inst: Instance,
    pub ups: HashSet<u64>,
}

impl Have {
    pub(crate) fn of(app: &App, who: &Who, q: &HashMap<String, String>) -> ApiResult<Option<Have>> {
        Ok(target_of(app, who, q)?.map(|(e, inst)| {
            let ups = crate::mods_api::own_updates(&e.id)
                .unwrap_or_default()
                .iter()
                .filter_map(|u| u["project_id"].as_str()?.parse().ok())
                .collect();
            Have { inst, ups }
        }))
    }

    /// What the server has of `m` (the same project, or the same mod from
    /// the other site): its file, where it came from, whether it's on, and
    /// whether a newer file is out (like desktop's Update on a card).
    pub(crate) fn of_mod(&self, m: &cf::Mod) -> Value {
        let Some(a) = browse::installed_addon(&self.inst, m) else { return Value::Null };
        let same = a.project_id == m.id;
        let newer = same
            && !a.locked
            && (self.ups.contains(&m.id)
                || (m.modrinth.is_none()
                    && install::newer_file_id(&self.inst, a, m, install::loader_of(&self.inst).api_id())
                        .is_some_and(|b| b > a.file_id)));
        let from = if a.project_id == 0 { "" } else if a.mr_project.is_empty() { "curseforge" } else { "modrinth" };
        json!({
            "file": a.file_name, "file_id": a.file_id.to_string(), "date": a.file_date, "same_project": same, "from": from,
            "enabled": a.enabled, "locked": a.locked, "update": newer,
        })
    }
}

// ---- search ---------------------------------------------------------------------------------

async fn search(State(app): State<Arc<App>>, headers: HeaderMap, method: Method, Query(q): Q) -> ApiResult<Json<Value>> {
    let who = require(&app, &headers, &method)?;
    let (use_cf, use_mr) = sites(&q);
    let picked_cf = arg(&q, "source") == "curseforge";
    if picked_cf && !has_cf_key() {
        return Err(bad("CurseForge needs an API key: add one in Settings › Mod sources, or search Modrinth."));
    }
    let page: u32 = arg(&q, "page").parse().unwrap_or(0);
    let class = class_of(&q);
    // Marking what the server has needs its mod list: mods only (data
    // packs land as loose files with no project recorded).
    let have = if class == cf::CLASS_MODS { Have::of(&app, &who, &q)? } else { None };
    let base = cf::Search {
        class_id: class,
        text: arg(&q, "q"),
        game_version: arg(&q, "mc"),
        loader: match arg(&q, "loader").as_str() {
            "" => Loader::Any,
            l => Loader::from_loader_id(l),
        },
        category: None,
        sort: SortField::from_key(&arg(&q, "sort")).unwrap_or(SortField::Popularity).for_source(use_mr),
        index: page * cf::PAGE_SIZE,
        min_downloads: arg(&q, "min").parse().unwrap_or(0),
    };
    // With a minimum, CurseForge pages are sifted and don't line up with
    // `page`: the list says how far it has read.
    let cf_from: Option<u32> = arg(&q, "cf_from").parse().ok().filter(|_| base.min_downloads > 0);
    let cat_cf: Option<u64> = arg(&q, "cat_cf").parse().ok();
    let cat_mr = arg(&q, "cat_mr");
    // A category only one site has: the other site has nothing to show.
    let filtered = cat_cf.is_some() || !cat_mr.is_empty();
    let ask_cf = use_cf && (!filtered || cat_cf.is_some());
    let ask_mr = use_mr && (!filtered || !cat_mr.is_empty());

    let v = blocking(move || {
        let sifted = ask_cf && base.min_downloads > 0;
        let cf_s = cf::Search { category: cat_cf, index: cf_from.unwrap_or(base.index), ..base.clone() };
        let mut cf_next = 0;
        let mr_s = cf::Search { category: (!cat_mr.is_empty()).then(|| modrinth::num_id(&cat_mr)), ..base };
        let (cf_r, mr_r) = std::thread::scope(|s| {
            let have = have.as_ref();
            let a = s.spawn(move || ask_cf.then(|| cf_search(&cf_s, have)));
            let b = s.spawn(move || ask_mr.then(|| mr_search(&mr_s, have)));
            (a.join().unwrap_or(None), b.join().unwrap_or(None))
        });
        let mut warnings: Vec<String> = Vec::new();
        if use_mr && !use_cf && arg_both(&q) {
            warnings.push("nokey".into());
        }
        let mut more = false;
        let mut total = 0u64;
        let mut lists: Vec<Vec<Value>> = Vec::new();
        for (site, r) in [("CurseForge", cf_r), ("Modrinth", mr_r)] {
            match r {
                None => {}
                Some(Ok((cards, p))) => {
                    if site == "CurseForge" {
                        cf_next = p.index + p.page_size;
                    }
                    total += p.total_count as u64;
                    more |= (p.index + p.page_size) < p.total_count.min(10_000);
                    lists.push(cards);
                }
                Some(Err(e)) => warnings.push(format!("{site} didn't answer: {e:#}")),
            }
        }
        if lists.is_empty() && !warnings.iter().all(|w| w == "nokey") {
            anyhow::bail!("{}", warnings.join(" "));
        }
        // Both sites: take turns, so each keeps its own order. A pack on
        // both (same name) shows once, saying where else it is.
        let name_key = |c: &Value| c["name"].as_str().unwrap_or("").to_lowercase().chars().filter(|c| c.is_alphanumeric()).collect::<String>();
        let mut out: Vec<Value> = Vec::new();
        let n = lists.iter().map(Vec::len).max().unwrap_or(0);
        for i in 0..n {
            for l in &lists {
                let Some(c) = l.get(i) else { continue };
                let k = name_key(c);
                if let Some(first) = out.iter_mut().find(|o| !k.is_empty() && name_key(o) == k) {
                    first["also_on"] = c["source"].clone();
                    continue;
                }
                out.push(c.clone());
            }
        }
        // Few passed after several pages: the list asks before reading on.
        let stalled = sifted && out.len() < cf::SIFT_FILL;
        Ok(json!({ "results": out, "more": more, "total": total, "warnings": warnings, "curseforge": has_cf_key(), "cf_next": cf_next, "sifted": sifted, "stalled": stalled }))
    })
    .await?;
    Ok(Json(v))
}

fn arg_both(q: &HashMap<String, String>) -> bool {
    !matches!(arg(q, "source").as_str(), "curseforge" | "modrinth")
}

/// A search hit's card; for a target server, whether it has the project
/// already (the same project, or the same mod from the other site).
fn hit(m: &cf::Mod, server_files: Option<bool>, class: u32, have: Option<&Have>) -> Value {
    let mut c = card_of(m, server_files, class);
    if let Some(h) = have {
        c["installed"] = h.of_mod(m);
    }
    c
}

fn cf_search(s: &cf::Search, have: Option<&Have>) -> anyhow::Result<(Vec<Value>, cf::Pagination)> {
    let (mods, p) = cf::search(s)?;
    let packs = s.class_id == cf::CLASS_MODPACKS;
    let cards = mods
        .iter()
        .map(|m| hit(m, packs.then(|| browse::curse_server_files(m).is_some()), s.class_id, have))
        .collect();
    Ok((cards, p))
}

fn mr_search(s: &cf::Search, have: Option<&Have>) -> anyhow::Result<(Vec<Value>, cf::Pagination)> {
    let (mods, p) = modrinth::search(s)?;
    if s.class_id != cf::CLASS_MODPACKS {
        return Ok((mods.iter().map(|m| hit(m, None, s.class_id, have)).collect(), p));
    }
    // Server files from each hit's newest version, in one request.
    let newest: Vec<u64> = mods.iter().map(|m| m.main_file_id).filter(|v| *v != 0).collect();
    let files = browse::modrinth_server_files_for(&newest).unwrap_or_default();
    let cards = mods
        .iter()
        .map(|m| hit(m, files.get(&m.id).map(Option::is_some), s.class_id, have))
        .collect();
    Ok((cards, p))
}

// ---- categories -----------------------------------------------------------------------------

/// Categories of a type (`type`, modpacks by default) per site, and the
/// ones both share (by name), for the Both filter.
async fn categories(State(app): State<Arc<App>>, headers: HeaderMap, method: Method, Query(q): Q) -> ApiResult<Json<Value>> {
    require(&app, &headers, &method)?;
    let class = class_of(&q);
    let v = blocking(move || {
        let cfc = if has_cf_key() { cf::categories(class).unwrap_or_default() } else { Vec::new() };
        let mrc = modrinth::categories(class).unwrap_or_default();
        // Modrinth's names for CurseForge's ("Technology" is "Tech").
        let key = |s: &str| {
            let k = s.to_lowercase().replace(['-', '_', ' ', '/', '&'], "").replace("and", "");
            match k.as_str() {
                "technology" => "tech".to_string(),
                "adventurerpg" => "adventure".to_string(),
                "combatpvp" => "combat".to_string(),
                "smalllight" => "lightweight".to_string(),
                "extralarge" => "kitchensink".to_string(),
                "hardcore" => "challenging".to_string(),
                _ => k,
            }
        };
        let cf_list: Vec<Value> = cfc.iter().map(|c| json!({ "id": c.id.to_string(), "name": c.name, "icon": c.icon_url })).collect();
        let mr_list: Vec<Value> = mrc
            .iter()
            .filter_map(|c| Some(json!({ "id": modrinth::real_id(c.id).ok()?, "name": c.name })))
            .collect();
        let both: Vec<Value> = cfc
            .iter()
            .filter_map(|c| {
                let m = mrc.iter().find(|m| key(&m.name) == key(&c.name))?;
                Some(json!({ "name": c.name, "cf": c.id.to_string(), "mr": modrinth::real_id(m.id).ok()?, "icon": c.icon_url }))
            })
            .collect();
        Ok(json!({ "curseforge": cf_list, "modrinth": mr_list, "both": both }))
    })
    .await?;
    Ok(Json(v))
}

// ---- a pack's page --------------------------------------------------------------------------

async fn pack(State(app): State<Arc<App>>, headers: HeaderMap, method: Method, Query(q): Q) -> ApiResult<Json<Value>> {
    let who = require(&app, &headers, &method)?;
    let mr = is_mr_source(&q)?;
    let id = arg(&q, "id");
    if id.is_empty() {
        return Err(bad("Which pack?"));
    }
    let class = class_of(&q);
    // What the server has: mods only (data packs land as loose files).
    let have = if class == cf::CLASS_MODS { Have::of(&app, &who, &q)? } else { None };
    let v = blocking(move || {
        let (m, body) = if mr {
            let p = modrinth::project(&id)?;
            let owner = modrinth::team_owners(std::slice::from_ref(&p.team)).unwrap_or_default();
            let m = modrinth::project_to_mod(&p, owner.get(&p.team).map_or("", String::as_str));
            (m, richtext::parse_markdown(&p.body))
        } else {
            let n: u64 = id.parse().map_err(|_| anyhow::anyhow!("Which pack?"))?;
            if hopper_core::sources::is_src(n) {
                // From GitHub or a link: its own page, not CurseForge's.
                let m = hopper_core::source::get_mod(n)?;
                (m, hopper_core::source::description(n).unwrap_or_default())
            } else {
                let m = cf::get_mod(n)?;
                let d = cf::description(n).unwrap_or_default();
                (m, richtext::parse_description(&d))
            }
        };
        let mut m = m;
        modrinth::browse_as(&mut m, class);
        let packs = class == cf::CLASS_MODPACKS;
        if packs {
            anyhow::ensure!(m.class_id.is_none_or(|c| c == cf::CLASS_MODPACKS), "{} isn't a modpack.", m.name);
        }
        let server_files = packs.then(|| {
            if mr {
                browse::modrinth_latest_server_files(m.id).ok().flatten().is_some()
            } else {
                browse::curse_server_files(&m).is_some()
            }
        });
        let mut c = card_of(&m, server_files, class);
        // What the target server has of it, for the Versions list.
        if let Some(h) = &have {
            c["installed"] = h.of_mod(&m);
            // Where it runs, for this server's Minecraft and loader.
            let loader = install::loader_of(&h.inst);
            c["side"] = json!(m.side_for(&h.inst.game_version, (loader != Loader::Any).then(|| loader.name())));
        }
        c["all_versions"] = json!(m.game_versions());
        let links: Vec<Value> = m.links.extra().into_iter().map(|(l, u)| json!({ "label": l, "url": u })).collect();
        c["links"] = json!(links);
        // The GitHub repo its Issues tab lists (`/browse/issues`), if any.
        c["issues_repo"] = json!(hopper_core::ghissues::repo_of_mod(&m));
        c["license"] = json!(m.license_type);
        c["gallery"] = json!(m
            .screenshots
            .iter()
            .filter(|s| is_http(&s.url))
            .map(|s| json!({ "url": s.url, "thumb": if is_http(&s.thumbnail_url) { &s.thumbnail_url } else { &s.url }, "title": s.title }))
            .collect::<Vec<_>>());
        c["description"] = blocks_json(&body);
        Ok(c)
    })
    .await?;
    Ok(Json(v))
}

// ---- versions and changelogs ----------------------------------------------------------------

async fn versions(State(app): State<Arc<App>>, headers: HeaderMap, method: Method, Query(q): Q) -> ApiResult<Json<Value>> {
    require(&app, &headers, &method)?;
    let mr = is_mr_source(&q)?;
    let id = arg(&q, "id");
    let mc = arg(&q, "mc");
    let loader = match arg(&q, "loader").as_str() {
        "" => Loader::Any,
        l => Loader::from_loader_id(l),
    };
    let class = class_of(&q);
    let packs = class == cf::CLASS_MODPACKS;
    let v = blocking(move || {
        let rows: Vec<Value> = if mr {
            modrinth::versions(&id, &mc, loader)?
                .iter()
                // Data packs: not the same project's mod jars.
                .filter(|v| class != cf::CLASS_DATAPACKS || v.loaders.iter().any(|l| l == "datapack"))
                .take(200)
                .map(|v| {
                    let f = modrinth::version_to_file(v);
                    let log = v.changelog.clone().unwrap_or_default();
                    json!({
                        "id": f.id.to_string(), "name": if v.version_number.is_empty() { &v.name } else { &v.version_number },
                        "version": if v.version_number.is_empty() { &v.name } else { &v.version_number },
                        "title": v.name, "date": v.date_published, "mc_version": mc_of(&v.game_versions),
                        "loaders": loaders_of(&f.game_versions), "type": v.version_type,
                        "many_versions": f.many_versions_text(), "many_versions_range": f.many_versions(),
                        // What a build downloads first: the server zip when it has one.
                        "size": browse::modrinth_server_files(v).filter(|_| packs).and_then(|s| s.file).map_or(f.file_length, |s| s.file_length),
                        "server_files": packs && browse::modrinth_server_files(v).is_some(),
                        "changelog": blocks_json(&richtext::parse_markdown_changelog(&log)),
                    })
                })
                .collect()
        } else {
            let n: u64 = id.parse().map_err(|_| anyhow::anyhow!("Which pack?"))?;
            cf::files(n, &mc, loader)?
                .iter()
                .filter(|f| f.is_server_pack != Some(true))
                .take(200)
                .map(|f| {
                    json!({
                        "id": f.id.to_string(), "name": f.display_name, "title": f.display_name, "date": f.file_date,
                        "version": Some(hopper_core::scan::short_version(&f.file_name)).filter(|v| !v.is_empty()).unwrap_or_else(|| f.display_name.clone()),
                        "mc_version": mc_of(&f.game_versions), "loaders": loaders_of(&f.game_versions),
                        "type": f.release_name().to_lowercase(),
                        "many_versions": f.many_versions_text(), "many_versions_range": f.many_versions(),
                        "size": f.file_length,
                        "server_files": f.has_server_files(),
                        "changelog": Value::Null,
                    })
                })
                .collect()
        };
        Ok(rows)
    })
    .await?;
    Ok(Json(json!({ "versions": v })))
}

/// One CurseForge file's changelog (Modrinth's come with its versions).
async fn changelog(State(app): State<Arc<App>>, headers: HeaderMap, method: Method, Query(q): Q) -> ApiResult<Json<Value>> {
    require(&app, &headers, &method)?;
    let project: u64 = arg(&q, "id").parse().map_err(|_| bad("Which pack?"))?;
    let file: u64 = arg(&q, "file").parse().map_err(|_| bad("Which version?"))?;
    let v = blocking(move || {
        // Through the shared door: a changelog that is only a link to a changelog file shows that file's section.
        let f = hopper_core::source::file(project, file)?;
        Ok(blocks_json(&hopper_core::source::changelog(&f)?))
    })
    .await?;
    Ok(Json(json!({ "changelog": v })))
}

// ---- installing into a server -------------------------------------------------------------

/// Where data packs can go on a server: each world's `datapacks/` (the
/// active one first), then global loader folders (Paxi…) the server has.
/// (label, folder relative to the server)
pub(crate) fn datapack_dirs(inst: &Instance) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    let mut worlds = hopper_core::hosting::worlds::list(&inst.root);
    worlds.sort_by_key(|w| !w.active);
    for w in worlds {
        let label = if w.active { format!("World: {} (active)", w.name) } else { format!("World: {}", w.name) };
        out.push((label, format!("{}/datapacks", w.name)));
    }
    if out.is_empty() {
        let level = hopper_core::hosting::worlds::level_name(&inst.root);
        out.push((format!("World: {level} (active)"), format!("{level}/datapacks")));
    }
    // Global folders; the worlds it also names are listed above.
    let more: Vec<_> = instance_ops::datapack_targets(inst)
        .into_iter()
        .filter(|(_, d)| !d.starts_with("saves/") && !out.iter().any(|o| o.1 == *d))
        .collect();
    out.extend(more);
    out
}

/// A server as an "Install into" target: its Minecraft and loader (which
/// set Browse's filters), whether it runs, and where data packs can go.
async fn target(State(app): State<Arc<App>>, headers: HeaderMap, method: Method, Query(q): Q) -> ApiResult<Json<Value>> {
    let who = require(&app, &headers, &method)?;
    let e = server_for(&app, &who, &arg(&q, "into"))?;
    let running = e.server.state().is_alive();
    let v = blocking(move || {
        let inst = crate::mods_api::instance_of(&e)?;
        let loader = install::loader_of(&inst);
        let dirs: Vec<Value> = datapack_dirs(&inst).into_iter().map(|(l, d)| json!({ "label": l, "path": d })).collect();
        Ok(json!({
            "id": e.id, "name": e.name, "game_version": inst.game_version,
            "loader": loader_key(loader), "loader_name": if loader == Loader::Any { "" } else { loader.name() },
            "running": running, "datapack_dirs": dirs,
            // The site its modpack is from: mods from the other one don't
            // come from where the pack's do (desktop warns).
            "pack_source": inst.pack.as_ref().map(|p| if modrinth::is_mr(p.project_id) { "modrinth" } else { "curseforge" }),
        }))
    })
    .await?;
    Ok(Json(v))
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Id {
    N(u64),
    S(String),
}

impl Id {
    fn num(&self) -> Option<u64> {
        match self {
            Id::N(n) => Some(*n),
            // A Modrinth id as Modrinth writes it: Hopper's number for one
            // means nothing to a server that hasn't looked the project up.
            Id::S(s) => {
                let s = s.trim();
                s.parse().ok().or_else(|| (s.len() == 8 && s.bytes().all(|b| b.is_ascii_alphanumeric())).then(|| modrinth::num_id(s)))
            }
        }
        .filter(|n| *n != 0)
    }
}

#[derive(Deserialize)]
struct InstallBody {
    /// The server.
    into: String,
    /// "mods" or "datapacks".
    #[serde(rename = "type")]
    kind: String,
    /// Hopper's project number (a card's `num`).
    #[serde(default)]
    project: Option<Id>,
    /// Several picked together: the newest fitting file of each, one job.
    #[serde(default)]
    projects: Vec<Id>,
    /// A version's id; none picks the newest file that fits the server.
    #[serde(default)]
    file: Option<Id>,
    /// Data packs: the folder, one of the target's `datapack_dirs`.
    #[serde(default)]
    dest: String,
}

/// Installs a mod (with its dependencies) or a data pack into a server, as
/// a job. Its result says what was added and whether the server runs (so
/// needs a restart to load it).
async fn install_into(State(app): State<Arc<App>>, headers: HeaderMap, method: Method, Json(b): Json<InstallBody>) -> ApiResult<Json<Value>> {
    let who = require(&app, &headers, &method)?;
    let class = match b.kind.as_str() {
        "mods" => cf::CLASS_MODS,
        "datapacks" => cf::CLASS_DATAPACKS,
        _ => return Err(bad("Only mods and data packs install into a server.")),
    };
    let many: Vec<u64> = b.projects.iter().filter_map(Id::num).collect();
    if many.len() != b.projects.len() || many.len() > 100 {
        return Err(bad("Which projects?"));
    }
    let project = b.project.as_ref().and_then(Id::num);
    if project.is_none() && many.is_empty() {
        return Err(bad("Which project?"));
    }
    let file = b.file.as_ref().and_then(Id::num);
    let e = server_for(&app, &who, &b.into)?;
    if class == cf::CLASS_MODS {
        crate::mods_api::forget_updates(&e.id);
    }
    let by = crate::mods_api::changer(&app, &headers, &method);
    let job = crate::pack_api::spawn(&app, format!("Adding to {}", e.name), move |job| {
        let _by = hopper_core::actor::batch(&e.root, by);
        let inst = crate::mods_api::instance_of(&e)?;
        anyhow::ensure!(
            !inst.game_version.is_empty() || file.is_some(),
            "Hopper doesn't know this server's Minecraft version yet. Start it once, or set the version in the Mods tab."
        );
        let dest = if class == cf::CLASS_DATAPACKS {
            let dirs = datapack_dirs(&inst);
            let d = if b.dest.is_empty() { dirs.first() } else { dirs.iter().find(|d| d.1 == b.dest) };
            let d = d.ok_or_else(|| anyhow::anyhow!("That isn't one of this server's data pack folders."))?;
            Some(inst.root.join(&d.1))
        } else {
            None
        };
        if !many.is_empty() {
            let mut items = Vec::new();
            for (i, id) in many.iter().enumerate() {
                job.detail(format!("Looking up {} of {}", i + 1, many.len()));
                let mut m = hopper_core::source::get_mod(*id)?;
                modrinth::browse_as(&mut m, class);
                anyhow::ensure!(m.class_id.unwrap_or(class) == class, "{} isn't a {}.", m.name, if class == cf::CLASS_MODS { "mod" } else { "data pack" });
                items.push((m, dest.clone()));
            }
            let done = browse::install_projects(&items, class, inst, job)?;
            log::info!("{}: {}", e.name, done.title);
            return Ok(json!({ "title": done.title, "body": done.body, "restart_needed": e.server.state().is_alive(), "files": done.files }));
        }
        let mut m = hopper_core::source::get_mod(project.unwrap_or_default())?;
        modrinth::browse_as(&mut m, class);
        let kind = m.class_id.unwrap_or(class);
        anyhow::ensure!(kind == class, "{} isn't a {}.", m.name, if class == cf::CLASS_MODS { "mod" } else { "data pack" });
        let file = match file {
            Some(f) => Some(hopper_core::source::file(m.id, f)?),
            None => None,
        };
        job.detail(format!("Adding {}", m.name));
        let root = inst.root.clone();
        let had: std::collections::HashSet<String> = inst.addons.iter().map(|a| a.file_name.clone()).collect();
        let place = browse::Placement { instances_root: &root, target: Some(inst), dest, only_here: false };
        let (_, line) = browse::install_project(&m, file, class, place, job)?;
        log::info!("{}: {line}", e.name);
        // What a mod needed came along: its files, so the page can say so and
        // offer Undo for all of them together.
        let files: Vec<String> = if class == cf::CLASS_MODS {
            crate::mods_api::instance_of(&e).map(|i| i.addons.into_iter().map(|a| a.file_name).filter(|f| !had.contains(f)).collect()).unwrap_or_default()
        } else {
            Vec::new()
        };
        Ok(json!({ "name": m.name, "line": line, "restart_needed": e.server.state().is_alive(), "files": files }))
    });
    Ok(Json(json!({ "job": job })))
}

// ---- blocks as JSON -------------------------------------------------------------------------

fn is_http(u: &str) -> bool {
    let u = u.trim().to_ascii_lowercase();
    u.starts_with("https://") || u.starts_with("http://")
}

/// Text runs: links and images only when they're http(s).
fn spans_json(spans: &[Span]) -> Value {
    json!(spans
        .iter()
        .map(|s| {
            let mut o = json!({ "t": s.text });
            if s.bold {
                o["b"] = json!(true);
            }
            if s.italic {
                o["i"] = json!(true);
            }
            if s.code {
                o["c"] = json!(true);
            }
            if s.strike {
                o["s"] = json!(true);
            }
            if let Some(l) = s.link.as_deref().filter(|l| is_http(l)) {
                o["href"] = json!(l);
            }
            if let Some(img) = s.image.as_deref().filter(|l| is_http(l)) {
                o["img"] = json!(img);
                if let Some(w) = s.width {
                    o["w"] = json!(w);
                }
                if let Some(h) = s.height {
                    o["h"] = json!(h);
                }
            }
            o
        })
        .collect::<Vec<_>>())
}

pub(crate) fn blocks_json(blocks: &[Block]) -> Value {
    json!(blocks
        .iter()
        .take(2000)
        .map(|b| match &b.kind {
            Kind::Para => json!({ "k": "p", "s": spans_json(&b.spans) }),
            Kind::Heading(l) => json!({ "k": "h", "l": l, "s": spans_json(&b.spans) }),
            Kind::Bullet(d) => json!({ "k": "li", "d": d, "s": spans_json(&b.spans) }),
            Kind::Numbered(d) => json!({ "k": "ol", "d": d, "s": spans_json(&b.spans) }),
            Kind::Rule => json!({ "k": "hr" }),
            Kind::Code => json!({ "k": "code", "s": spans_json(&b.spans) }),
            Kind::Row(cells) => json!({ "k": "row", "cells": cells.iter().map(|c| spans_json(c)).collect::<Vec<_>>() }),
            Kind::Video(v) => json!({
                "k": "video",
                "url": is_http(&v.url).then_some(&v.url),
                "thumb": v.thumb.as_deref().filter(|t| is_http(t)),
                "site": v.site(),
            }),
        })
        .collect::<Vec<_>>())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blocks_drop_unsafe_links() {
        let b = richtext::parse(r#"<p><a href="javascript:alert(1)">x</a> <a href="https://a.b">y</a><img src="data:x"></p><script>bad()</script>"#);
        let v = blocks_json(&b).to_string();
        assert!(!v.contains("javascript:"));
        assert!(!v.contains("data:x"));
        assert!(!v.contains("bad()"));
        assert!(v.contains("https://a.b"));
    }

    /// The web UI shows a table as a screenshot grid only when every cell
    /// holds images or nothing. A page's `&emsp;` spacer cells used to read
    /// as text and turned the banners into a plain table of tiny images.
    #[test]
    fn spaced_banner_table_rows_hold_only_images_and_blanks() {
        let html = include_str!("../../hopper-core/src/richtext_fixtures/descriptions/cf-enchantment-switch.html");
        let v = blocks_json(&richtext::parse(html));
        let rows: Vec<&Value> = v.as_array().unwrap().iter().filter(|b| b["k"] == "row").collect();
        assert_eq!(rows.len(), 5);
        for r in rows {
            let cells = r["cells"].as_array().unwrap();
            let with_images: Vec<_> = cells.iter().filter(|c| !c.as_array().unwrap().is_empty()).collect();
            assert_eq!(with_images.len(), 2, "{r}");
            for c in cells {
                // Whitespace between an image and its cell's end is fine (the UI's `shots` allows it).
                let ok = |s: &Value| (s["img"].is_string() && s["href"].is_string()) || s["t"].as_str().is_some_and(|t| t.trim().is_empty());
                assert!(c.as_array().unwrap().iter().all(ok), "{r}");
            }
        }
    }

    #[test]
    fn each_data_pack_folder_is_listed_once() {
        let root = std::env::temp_dir().join(format!("hopperd-dpdirs-{}", std::process::id()));
        for d in ["world", "extra"] {
            std::fs::create_dir_all(root.join(d)).unwrap();
            std::fs::write(root.join(d).join("level.dat"), "x").unwrap();
        }
        std::fs::create_dir_all(root.join("config/paxi/datapacks")).unwrap();
        std::fs::write(root.join("server.properties"), "level-name=world\n").unwrap();
        let inst = Instance { root: root.clone(), ..Default::default() };
        let dirs: Vec<String> = datapack_dirs(&inst).into_iter().map(|d| d.1).collect();
        assert_eq!(dirs, ["world/datapacks", "extra/datapacks", "config/paxi/datapacks"]);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_modrinth_id_is_taken_as_written() {
        let n = Id::S("8oi3bsk5".into()).num().unwrap();
        assert!(modrinth::is_mr(n));
        assert_eq!(modrinth::real_id(n).unwrap(), "8oi3bsk5");
        assert_eq!(Id::S("238222".into()).num(), Some(238222));
        assert_eq!(Id::S("not one".into()).num(), None);
    }

    #[test]
    fn loaders_from_tags() {
        let tags = vec!["1.21.1".to_string(), "NeoForge".to_string()];
        assert_eq!(loaders_of(&tags), vec!["NeoForge"]);
        assert_eq!(mc_of(&tags), "1.21.1");
    }
}
