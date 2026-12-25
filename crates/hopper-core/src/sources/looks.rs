//! How a mod that CurseForge and Modrinth don't describe shows in lists:
//! its logo, authors, version and side, read from its own jar. A mod from
//! GitHub whose jar has no logo shows the repo owner's picture instead.
//!
//! Only read as a zip; nothing in the jar runs.

use crate::instances::Instance;
use crate::stampcache::{self, Stamp, StampCache};
use std::io::{Read, Seek};
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex, MutexGuard};

/// What a jar says about how it looks.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Looks {
    /// The logo, saved in the image cache (a local path); empty when the
    /// jar has none.
    pub icon: String,
    /// "A, B" from the metadata; empty when it lists none.
    pub authors: String,
    /// The mod's version, with `${file.jarVersion}` filled from the
    /// manifest; empty when the jar doesn't say.
    pub version: String,
    /// "client" | "server" | "both", or empty when the jar doesn't say.
    pub side: String,
}

/// What [`read_from`] finds before the logo is saved.
#[derive(Clone, Debug, Default)]
pub struct JarLooks {
    /// The logo's path inside the jar and its bytes.
    pub logo: Option<(String, Vec<u8>)>,
    pub authors: Vec<String>,
    pub version: String,
    pub side: String,
}

/// The biggest logo kept: lists show it at 40px, the peek at 64.
const LOGO_MAX: u32 = 128;
/// A logo file bigger than this isn't read (a jar can name anything).
const LOGO_BYTES_MAX: u64 = 4 << 20;

/// Reads a jar's looks.
pub fn read_from<R: Read + Seek>(r: R) -> anyhow::Result<JarLooks> {
    let mut zip = zip::ZipArchive::new(r)?;
    let mut info = crate::model::ModInfo::default();
    crate::scan::read_zip_metadata(&mut zip, &mut info);
    let mut out = JarLooks { version: info.version, side: info.side, ..Default::default() };
    let text = |zip: &mut zip::ZipArchive<R>, name: &str| -> Option<String> {
        let mut f = zip.by_name(name).ok()?;
        let mut s = String::new();
        f.by_ref().take(512 * 1024).read_to_string(&mut s).ok()?;
        Some(s)
    };
    let mut logo_at = None;
    for toml_name in ["META-INF/neoforge.mods.toml", "META-INF/mods.toml"] {
        if let Some(t) = text(&mut zip, toml_name)
            && let Ok(v) = t.parse::<toml::Table>()
        {
            let first = v.get("mods").and_then(|m| m.as_array()).and_then(|a| a.first());
            // A mod's own logo wins over the file's.
            logo_at = first
                .and_then(|m| m.get("logoFile"))
                .or_else(|| v.get("logoFile"))
                .and_then(|x| x.as_str())
                .map(str::to_string);
            if let Some(a) = first.and_then(|m| m.get("authors")).or_else(|| v.get("authors")).and_then(|x| x.as_str()) {
                out.authors = split_authors(a);
            }
            break;
        }
    }
    if logo_at.is_none() && out.authors.is_empty() {
        for json_name in ["fabric.mod.json", "quilt.mod.json"] {
            if let Some(t) = text(&mut zip, json_name)
                && let Ok(v) = serde_json::from_str::<serde_json::Value>(&t)
            {
                // quilt.mod.json keeps these under "quilt_loader.metadata".
                let meta = v
                    .get("quilt_loader")
                    .and_then(|q| q.get("metadata"))
                    .cloned()
                    .unwrap_or(v.clone());
                logo_at = meta.get("icon").and_then(fabric_icon);
                out.authors = fabric_authors(&meta);
                // Quilt: "environment" sits in "minecraft".
                if out.side.is_empty()
                    && let Some(env) = v.pointer("/minecraft/environment").and_then(|e| e.as_str())
                {
                    out.side = side_word(env);
                }
                break;
            }
        }
    }
    if let Some(at) = logo_at.filter(|p| !p.trim().is_empty()) {
        let at = at.trim().trim_start_matches(['/', '\\']).replace('\\', "/");
        if let Ok(f) = zip.by_name(&at)
            && f.size() <= LOGO_BYTES_MAX
        {
            let mut bytes = Vec::new();
            if f.take(LOGO_BYTES_MAX).read_to_end(&mut bytes).is_ok() && !bytes.is_empty() {
                out.logo = Some((at, bytes));
            }
        }
    }
    Ok(out)
}

fn side_word(env: &str) -> String {
    match env.trim().to_ascii_lowercase().as_str() {
        "client" => "client".into(),
        "server" | "dedicated_server" => "server".into(),
        "*" | "both" => "both".into(),
        _ => String::new(),
    }
}

/// "A, B and C" / "A & B": one name each.
fn split_authors(s: &str) -> Vec<String> {
    s.replace(" and ", ",")
        .replace('&', ",")
        .split([',', ';'])
        .map(str::trim)
        .filter(|a| !a.is_empty())
        .map(str::to_string)
        .collect()
}

/// Fabric's `icon`: a path, or sizes to paths. The largest at most
/// [`LOGO_MAX`], else the smallest.
pub fn fabric_icon(v: &serde_json::Value) -> Option<String> {
    match v {
        serde_json::Value::String(s) => Some(s.clone()),
        serde_json::Value::Object(m) => {
            let mut sizes: Vec<(u32, &str)> =
                m.iter().filter_map(|(k, p)| Some((k.parse().ok()?, p.as_str()?))).collect();
            sizes.sort_by_key(|(n, _)| *n);
            sizes
                .iter()
                .rev()
                .find(|(n, _)| *n <= LOGO_MAX)
                .or(sizes.first())
                .map(|(_, p)| p.to_string())
        }
        _ => None,
    }
}

/// Fabric's `authors` (names or `{ "name": … }`); Quilt's `contributors`
/// (name → role).
fn fabric_authors(meta: &serde_json::Value) -> Vec<String> {
    if let Some(a) = meta.get("authors").and_then(|a| a.as_array()) {
        return a
            .iter()
            .filter_map(|x| x.as_str().or_else(|| x.get("name")?.as_str()))
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();
    }
    meta.get("contributors")
        .and_then(|c| c.as_object())
        .map(|c| c.keys().cloned().collect())
        .unwrap_or_default()
}

fn logo_dir() -> Option<PathBuf> {
    crate::paths::dirs().map(|d| d.cache_dir().join("images").join("jar"))
}

/// A logo saved by [`read`]: a missing one is read again. Hopper Server
/// shows the file to the browser, and `starts_with` lets `..` through: a
/// record could otherwise name any file.
pub fn is_jar_logo(icon: &str) -> bool {
    let p = Path::new(icon);
    logo_dir().is_some_and(|d| p.starts_with(d)) && !p.components().any(|c| c == std::path::Component::ParentDir)
}

/// The file extension of a logo with several frames (GIF or WebP), else
/// `None`. Re-saving one as a PNG keeps only its first frame.
fn animated_ext(bytes: &[u8]) -> Option<&'static str> {
    use image::AnimationDecoder as _;
    let at = || std::io::Cursor::new(bytes);
    let (ext, frames) = match image::guess_format(bytes).ok()? {
        image::ImageFormat::Gif => ("gif", image::codecs::gif::GifDecoder::new(at()).ok()?.into_frames().take(2).count()),
        image::ImageFormat::WebP => ("webp", image::codecs::webp::WebPDecoder::new(at()).ok()?.into_frames().take(2).count()),
        _ => return None,
    };
    (frames == 2).then_some(ext)
}

/// Saves a logo to the image cache named after its contents (two jars with
/// one logo share the file). A still one is a PNG no bigger than
/// [`LOGO_MAX`]; an animated one is kept as it is (GIF or WebP, the cache
/// plays it by its name), since a PNG would show only its first frame.
pub fn save_logo(bytes: &[u8]) -> anyhow::Result<PathBuf> {
    let dir = logo_dir().ok_or_else(|| anyhow::anyhow!("no cache folder"))?;
    let name = sha1_smol::Sha1::from(bytes).digest();
    let animated = animated_ext(bytes);
    let out = dir.join(format!("{name}.{}", animated.unwrap_or("png")));
    if out.is_file() {
        return Ok(out);
    }
    let png;
    let saved: &[u8] = if animated.is_some() {
        bytes
    } else {
        let img = image::load_from_memory(bytes)?;
        let img = if img.width() > LOGO_MAX || img.height() > LOGO_MAX { img.thumbnail(LOGO_MAX, LOGO_MAX) } else { img };
        let mut buf = Vec::new();
        img.write_to(&mut std::io::Cursor::new(&mut buf), image::ImageFormat::Png)?;
        png = buf;
        &png
    };
    std::fs::create_dir_all(&dir)?;
    // A temp file per writer: two reads of one jar at once used to share it,
    // and the loser kept "no logo" for that jar.
    static SAVES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = SAVES.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let tmp = out.with_extension(format!("{}-{n}.tmp", std::process::id()));
    std::fs::write(&tmp, saved)?;
    if let Err(e) = std::fs::rename(&tmp, &out) {
        let _ = std::fs::remove_file(&tmp);
        // Another writer got there first: the same bytes are in place.
        if !out.is_file() {
            return Err(e.into());
        }
    }
    Ok(out)
}

/// Each jar's looks, kept on disk by the jar's path, size and modified
/// time. Opening 400 jars for their logos takes seconds on a cold disk, so
/// after the first time a restart reads them from this file instead.
static CACHE: LazyLock<Mutex<StampCache<Looks>>> =
    LazyLock::new(|| Mutex::new(StampCache::named("jar-looks.json", LOOKS_FORMAT, 20_000)));

/// The format of what `jar-looks.json` holds. Bump it when what [`read`]
/// works out of a jar changes (a new field, another place to find the logo
/// or the authors), so old answers are worked out again; not for a new
/// Hopper version, or every update would open every jar again before the
/// window shows.
pub const LOOKS_FORMAT: u32 = 2;

fn cache() -> MutexGuard<'static, StampCache<Looks>> {
    CACHE.lock().unwrap_or_else(|e| e.into_inner())
}

/// Saves what was read new since the last save (a no-op when nothing was).
/// [`fill`] does it itself; whoever calls [`loose`] in a loop does it after.
pub fn save() {
    cache().save();
}

fn stamp_of(path: &Path) -> Option<Stamp> {
    std::fs::metadata(path).ok().map(|m| stampcache::stamp(&m))
}

/// What the cache holds for the jar, when that's still good: the stamp
/// matches and a logo it names is still in the image cache (a deleted one
/// is read again).
fn kept(cache: &mut StampCache<Looks>, path: &Path, stamp: Stamp) -> Option<Looks> {
    cache
        .get(&stampcache::key(path), stamp)
        .filter(|l| l.icon.is_empty() || l.icon.starts_with("http") || Path::new(&l.icon).is_file())
}

/// Opens the jar and works its looks out (no cache involved).
fn open(path: &Path) -> Looks {
    let jar = std::fs::File::open(path).map_err(anyhow::Error::from).and_then(read_from).unwrap_or_default();
    let icon = jar
        .logo
        .and_then(|(at, b)| {
            save_logo(&b)
                .map_err(|e| log::debug!("{}: logo {at}: {e:#}", path.display()))
                .ok()
        })
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_default();
    Looks { icon, authors: jar.authors.join(", "), version: jar.version, side: jar.side }
}

/// The jar's looks, read once per file version (and kept across restarts:
/// call [`save`] after a run of these).
pub fn read(path: &Path) -> Looks {
    let Some(stamp) = stamp_of(path) else { return Looks::default() };
    if let Some(l) = kept(&mut cache(), path, stamp) {
        return l;
    }
    // Not under the lock: opening a jar takes a while and `known` is asked
    // from the screen.
    let looks = open(path);
    cache().put(stampcache::key(path), stamp, looks.clone());
    looks
}

/// The looks kept for `path` (read this run or an earlier one), without
/// opening it or asking the disk about it.
pub fn known(path: &Path) -> Option<Looks> {
    cache().peek(&stampcache::key(path)).cloned()
}

/// The GitHub owner's picture for a mod from a repo ("owner/repo").
pub fn avatar(repo: &str) -> Option<String> {
    let owner = repo.split('/').next().filter(|o| !o.is_empty())?;
    Some(format!("https://github.com/{owner}.png?size=128"))
}

/// The jar of `file_name` in the instance's mods folder (on or off).
pub fn jar_of(inst: &Instance, file_name: &str) -> Option<PathBuf> {
    let mods = inst.mods_dir();
    [mods.join(file_name), mods.join(format!("{file_name}.disabled"))].into_iter().find(|p| p.is_file())
}

/// The version to show for a jar whose file name doesn't say one: its
/// metadata's, else the release it came from. Empty when neither does.
pub fn version_for(inst: &Instance, file_name: &str) -> String {
    let jar = jar_of(inst, file_name).and_then(|p| known(&p)).map(|l| l.version).unwrap_or_default();
    if !jar.is_empty() {
        return jar;
    }
    inst.addon_by_file(file_name)
        .and_then(|a| a.source.as_ref())
        .map(|s| super::tag_version(&s.seen))
        .unwrap_or_default()
}

/// Fills in what the lists show for mods no site describes (no icon, or
/// from a source): the jar's logo (else the GitHub owner's picture), its
/// authors and side. A jar is opened only when it's new or changed since
/// the last run (see [`LOOKS_FORMAT`]); the rest come from the cache file.
pub fn fill(inst: &mut Instance) {
    fill_with(inst, &CACHE, &open);
}

/// [`fill`] with its cache and the opening of a jar given, so a test can
/// count the jars opened.
pub(super) fn fill_with(inst: &mut Instance, cache: &Mutex<StampCache<Looks>>, open: &dyn Fn(&Path) -> Looks) {
    let lock = || cache.lock().unwrap_or_else(|e| e.into_inner());
    let mods = inst.mods_dir();
    // The mods that need a look, and where their jar would be (on, then off).
    let mut wants: Vec<(usize, bool, bool)> = Vec::new();
    let mut paths: Vec<PathBuf> = Vec::new();
    for (i, a) in inst.addons.iter().enumerate().filter(|(_, a)| a.folder() == "mods") {
        // One that shows as the pack's mod has that mod's author and side.
        let ours = a.shown_project() == 0 || a.source.is_some();
        // A logo that came from a jar (or the owner's picture standing in for
        // one) is re-read from the jar there now: an update may bring a new one.
        let needs_icon = a.icon.is_empty() || is_jar_logo(&a.icon) || (ours && a.icon.starts_with("https://github.com/") && a.icon.ends_with(".png?size=128"));
        if !ours && !needs_icon {
            continue;
        }
        wants.push((i, needs_icon, ours));
        paths.push(mods.join(&a.file_name));
        paths.push(mods.join(format!("{}.disabled", a.file_name)));
    }
    // One listing of the folder gives every jar's stamp; asking about each
    // on its own is far slower on Windows.
    let listed = stampcache::by_folder(&paths);
    let jars: Vec<Option<(PathBuf, Stamp)>> = (0..wants.len())
        .map(|n| {
            let (on, off) = (2 * n, 2 * n + 1);
            if let Some(st) = listed[on] {
                return Some((paths[on].clone(), st));
            }
            if let Some(st) = listed[off] {
                return Some((paths[off].clone(), st));
            }
            // Neither is in the listing (a name that differs only in case
            // still opens on Windows): ask about them directly.
            [on, off].into_iter().find_map(|k| Some((paths[k].clone(), stamp_of(&paths[k])?)))
        })
        .collect();
    let mut looks: Vec<Option<Looks>> = {
        let mut c = lock();
        jars.iter().map(|j| j.as_ref().and_then(|(p, st)| kept(&mut c, p, *st))).collect()
    };
    // Only the jars the cache couldn't answer for are opened (not under the
    // lock: `known` is asked from the screen meanwhile).
    for (n, jar) in jars.iter().enumerate() {
        if let Some((p, st)) = jar
            && looks[n].is_none()
        {
            let l = open(p);
            lock().put(stampcache::key(p), *st, l.clone());
            looks[n] = Some(l);
        }
    }
    lock().save();
    for ((i, needs_icon, ours), looks) in wants.into_iter().zip(looks) {
        let Some(looks) = looks else { continue };
        let a = &mut inst.addons[i];
        if needs_icon {
            a.icon = if !looks.icon.is_empty() {
                looks.icon.clone()
            } else {
                a.source
                    .as_ref()
                    .filter(|s| s.kind == super::Kind::GitHub)
                    .and_then(|s| avatar(&s.url))
                    .unwrap_or_default()
            };
        }
        if ours {
            // The repo stays on the source; the people who made it show. A
            // rebuilt jar has a new size or time and is read again, so its
            // authors (a rename) replace the name saved when it was installed.
            if !looks.authors.is_empty() {
                a.author = looks.authors.clone();
            }
            if a.env.is_empty() {
                a.env = looks.side.clone();
            }
        }
        if a.source.is_some() {
            super::remember_looks(a.project_id, &a.icon, &a.author);
        }
    }
}

/// Looks for a jar no list knows (a loose file): its logo, else the
/// picture of the GitHub owner its own links point to. Call [`save`] after
/// a run of these.
pub fn loose(path: &Path) -> Looks {
    let mut looks = read(path);
    if looks.icon.is_empty()
        && let Ok(info) = super::jar::read(path)
        && let Some(repo) = info.links.iter().find_map(|l| super::jar::github_repo(l))
    {
        looks.icon = avatar(&repo).unwrap_or_default();
        // Kept, so [`known`] and the next read have it.
        if let Some(st) = stamp_of(path) {
            cache().put(stampcache::key(path), st, looks.clone());
        }
    }
    looks
}
