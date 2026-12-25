//! The run script. Hopper writes a `run.bat` like NeoForge's for every
//! loader, so [`crate::server`] and [`crate::server_update`] read it the
//! same way, and a hosted server can still be started by double-clicking.
//! [`launch_command`] turns it back into a java command line, so Hopper
//! starts java itself (no cmd window) exactly as the script would.

use super::jvm::{ARGS_FILE, JvmArgs, tokenize};
use anyhow::Context as _;
use std::fs;
use std::path::{Path, PathBuf};

pub const RUN_BAT: &str = "run.bat";

/// What the run line starts after the JVM arguments.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LaunchTarget {
    /// NeoForge or Forge 1.17+: `@libraries/.../win_args.txt` (forward slashes).
    /// Written as win_args; on other hosts [`launch_command`] swaps in the
    /// `unix_args.txt` next to it.
    ArgsFile(String),
    /// `-jar <name>`: vanilla, Fabric, Quilt, old Forge.
    Jar(String),
}

impl LaunchTarget {
    fn tokens(&self) -> String {
        match self {
            LaunchTarget::ArgsFile(p) => format!("@{}", p.replace('\\', "/")),
            LaunchTarget::Jar(j) => format!("-jar {}", quote(j)),
        }
    }
}

fn quote(s: &str) -> String {
    if s.contains(char::is_whitespace) {
        format!("\"{s}\"")
    } else {
        s.to_string()
    }
}

/// `java.exe` next to a `javaw.exe` (javaw has no console streams worth
/// having for a server).
pub fn console_java(java: &Path) -> PathBuf {
    let is_javaw = java
        .file_name()
        .is_some_and(|n| n.to_string_lossy().eq_ignore_ascii_case("javaw.exe"));
    if is_javaw {
        let j = java.with_file_name("java.exe");
        if j.exists() {
            return j;
        }
    }
    java.to_path_buf()
}

/// The run.bat text. Java 9+ reads `@user_jvm_args.txt` itself; Java 8
/// can't, so the script reads the file into a variable first.
pub fn run_bat(java: &Path, target: &LaunchTarget, java_major: u32) -> String {
    let java = java.to_string_lossy();
    let head = format!(
        "@echo off\r\nREM Written by Hopper. Memory and GC flags are in {ARGS_FILE}.\r\n"
    );
    if java_major >= 9 || java_major == 0 {
        format!(
            "{head}\"{java}\" @{ARGS_FILE} {} nogui %*\r\npause\r\n",
            target.tokens()
        )
    } else {
        format!(
            "{head}setlocal enabledelayedexpansion\r\nset ARGS=\r\nfor /f \"usebackq eol=# delims=\" %%a in (\"{ARGS_FILE}\") do set ARGS=!ARGS! %%a\r\n\"{java}\" !ARGS! {} nogui %*\r\npause\r\n",
            target.tokens()
        )
    }
}

pub fn write_run_bat(root: &Path, java: &Path, target: &LaunchTarget, java_major: u32) -> anyhow::Result<()> {
    fs::write(root.join(RUN_BAT), run_bat(java, target, java_major))
        .with_context(|| format!("writing {}", root.join(RUN_BAT).display()))
}

/// The launch line: the first line that isn't a comment and mentions java
/// (the same rule [`crate::server`] uses).
fn launch_line(text: &str) -> Option<&str> {
    text.lines().map(str::trim).find(|l| {
        let low = l.to_ascii_lowercase();
        !(low.starts_with("rem") || low.starts_with("::") || low.starts_with('@'))
            && low.contains("java")
    })
}

/// A java command line.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Launch {
    pub java: PathBuf,
    pub args: Vec<String>,
    /// Why Hopper changed something about it (shown in the console).
    pub note: Option<String>,
}

/// The command `run.bat` would run, with `user_jvm_args.txt` expanded into
/// it (so it works on Java 8 too) and `%*` dropped.
pub fn parse_launch(text: &str, jvm: &JvmArgs) -> Option<Launch> {
    let mut toks = tokenize(launch_line(text)?).into_iter();
    let java = PathBuf::from(toks.next()?);
    let mut args = Vec::new();
    for t in toks {
        let t = t.strip_suffix("%*").unwrap_or(&t).to_string();
        match t.as_str() {
            "" => {}
            "!ARGS!" | "%ARGS%" => args.extend(jvm.args()),
            a if a.eq_ignore_ascii_case(&format!("@{ARGS_FILE}")) => args.extend(jvm.args()),
            _ => args.push(t),
        }
    }
    if !args.iter().any(|a| a.eq_ignore_ascii_case("nogui")) {
        args.push("nogui".into());
    }
    Some(Launch { java, args, note: None })
}

/// Start scripts Hopper reads, in order (run.bat is NeoForge's and
/// Hopper's; start.bat is common in packs and other panels).
pub const SCRIPTS: [&str; 2] = [RUN_BAT, "start.bat"];

/// How to start the server in `root`: its run.bat (or start.bat), else
/// `server.jar` with `java` from PATH. The folder is used as it is; when the
/// script says plain `java` (whatever is first on PATH, which changes when
/// a new Java is installed), the installed Java that fits its Minecraft
/// version is used instead.
pub fn launch_command(root: &Path) -> anyhow::Result<Launch> {
    let (l, text) = read_launch(root)?;
    Ok(swap_java(root, l, &text))
}

/// Plain `java` becomes the installed Java that fits the server's
/// Minecraft; any java gets its console twin.
fn swap_java(root: &Path, mut l: Launch, text: &str) -> Launch {
    if is_bare_java(&l.java)
        && let Some(mc) = minecraft_version(root, text)
        && let Some(best) = crate::java::best(&crate::java::detect(Path::new("")), &mc, crate::java::Side::Server)
    {
        let exe = console_java(&best.install.exe);
        l.note = Some(format!(
            "The start script says plain \"java\"; using {} (Java {}) for Minecraft {mc}.",
            exe.display(),
            best.install.major
        ));
        l.java = exe;
    }
    l.java = console_java(&l.java);
    l
}

/// Why the server in `root` can't start as it is, when Hopper can tell: no
/// way to start it, or the jar or args file its start script names is
/// missing. `None` when it looks runnable.
pub fn folder_problem(root: &Path) -> Option<String> {
    let Ok((l, _)) = read_launch(root) else {
        return Some("Hopper can't tell how this server starts: it has no start script or server jar.".into());
    };
    let mut args = l.args.iter();
    while let Some(a) = args.next() {
        let file = if a == "-jar" {
            args.next().cloned()
        } else {
            a.strip_prefix('@').map(str::to_string)
        };
        if let Some(f) = file.filter(|f| !f.is_empty() && !f.starts_with('-'))
            && !root.join(&f).is_file()
        {
            return Some(format!("{f} is missing, so the server won't start. Copy it back, or reinstall the server's loader."));
        }
    }
    None
}

/// The command the server's start script runs (run.bat, else start.bat,
/// else a server jar with `user_jvm_args.txt`), as written: java not
/// swapped. Also the script's text ("" without one).
pub fn read_launch(root: &Path) -> anyhow::Result<(Launch, String)> {
    launch_with(root, &JvmArgs::load(root)?, None)
}

/// How the server starts, the way the files say it: the start script's own
/// line and, apart from it, what `user_jvm_args.txt` holds. The panel shows
/// this instead of one expanded command line, which made the flags look
/// written into both files.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize)]
pub struct StartPreview {
    /// The start script (run.bat, start.bat); None when Hopper starts the
    /// server jar itself.
    pub script: Option<String>,
    /// The script's launch line as it will be saved (`%*` and all). Without
    /// a script: the command Hopper runs, with `@user_jvm_args.txt` in it.
    pub line: String,
    /// The line reads `user_jvm_args.txt` (`@user_jvm_args.txt`, or the
    /// Java 8 loop into `!ARGS!`), so the flags live only there.
    pub reads_args_file: bool,
    /// `user_jvm_args.txt` as it will be saved, one argument per entry.
    pub args: Vec<String>,
    /// The arguments differ from the file on disk.
    pub args_changed: bool,
    /// The script line differs from the one on disk (its -Xmx).
    pub line_changed: bool,
}

/// [`StartPreview`] for `root` if `jvm` were saved.
pub fn start_preview(root: &Path, jvm: &JvmArgs) -> anyhow::Result<StartPreview> {
    let saved = JvmArgs::load(root).unwrap_or_default();
    let args = jvm.args();
    let args_changed = args != saved.args();
    for script in SCRIPTS {
        let Ok(disk) = fs::read_to_string(root.join(script)) else { continue };
        let text = jvm.xmx_mb.and_then(|mb| script_with_memory(&disk, mb)).unwrap_or_else(|| disk.clone());
        let Some(line) = launch_line(&text) else { continue };
        let reads_args_file = line.contains("!ARGS!")
            || line.contains("%ARGS%")
            || tokenize(line).iter().any(|t| t.eq_ignore_ascii_case(&format!("@{ARGS_FILE}")));
        return Ok(StartPreview {
            script: Some(script.to_string()),
            line_changed: launch_line(&disk) != Some(line),
            line: line.to_string(),
            reads_args_file,
            args,
            args_changed,
        });
    }
    let (l, _) = launch_with(root, jvm, None)?;
    let jar = launch_jar(&l).unwrap_or("server.jar");
    Ok(StartPreview {
        script: None,
        line: format!("java @{ARGS_FILE} -jar {} nogui", quote(jar)),
        reads_args_file: true,
        args,
        args_changed,
        line_changed: false,
    })
}

/// [`read_launch`] with these Java arguments, and the script's own -Xmx
/// set to `script_xmx` when given.
fn launch_with(root: &Path, jvm: &JvmArgs, script_xmx: Option<u32>) -> anyhow::Result<(Launch, String)> {
    for script in SCRIPTS {
        if let Ok(text) = fs::read_to_string(root.join(script)) {
            let text = script_xmx.and_then(|mb| script_with_memory(&text, mb)).unwrap_or(text);
            if let Some(mut l) = parse_launch(&text, jvm) {
                for a in &mut l.args {
                    if let Some(f) = a.strip_prefix('@') {
                        *a = format!("@{}", args_file_for_host(root, f, cfg!(windows)));
                    }
                }
                return Ok((l, text));
            }
        }
    }
    let jar = ["server.jar", "fabric-server-launch.jar", "quilt-server-launch.jar"]
        .into_iter()
        .find(|j| root.join(j).is_file())
        .with_context(|| format!("{} has no start script (run.bat or start.bat) or server.jar to start it with", root.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()))?;
    let mut args = jvm.args();
    args.extend(["-jar".into(), jar.into(), "nogui".into()]);
    Ok((Launch { java: "java".into(), args, note: None }, String::new()))
}

/// Forge and NeoForge (1.17+) ship `win_args.txt` (`;` between classpath
/// entries) and `unix_args.txt` (`:`) side by side, and a pack's start script
/// names only the one for the OS it was made on. Java on the other OS can't
/// load that one ("Could not find or load main class
/// cpw.mods.bootstraplauncher.BootstrapLauncher"), so this returns the file
/// for the host (`windows`) when it sits next to the named one, else the name
/// as given. Only those two file names are touched; the script itself stays
/// as written, so it still works where it was made.
fn args_file_for_host(root: &Path, file: &str, windows: bool) -> String {
    let norm = file.replace('\\', "/");
    let (dir, name) = norm.rsplit_once('/').unwrap_or(("", &norm));
    let want = match name {
        "win_args.txt" if !windows => "unix_args.txt",
        "unix_args.txt" if windows => "win_args.txt",
        _ => return file.to_string(),
    };
    let alt = if dir.is_empty() { want.to_string() } else { format!("{dir}/{want}") };
    if root.join(&alt).is_file() { alt } else { file.to_string() }
}

/// The heap java gets (MB): the last `-Xmx` on its command line, which is
/// the one Java uses (so `user_jvm_args.txt`'s or the script's, whichever
/// comes later on the line). None: the JVM's default.
pub fn max_memory_mb(l: &Launch) -> Option<u32> {
    l.args.iter().rev().find_map(|a| a.strip_prefix("-Xmx").and_then(super::jvm::parse_mb))
}

/// The jar a launch runs (`-jar <name>`).
fn launch_jar(l: &Launch) -> Option<&str> {
    let i = l.args.iter().position(|a| a == "-jar")?;
    l.args.get(i + 1).map(String::as_str)
}

/// Numeric parts of a version, for ordering ("0.18.1" < "0.18.10").
fn version_key(v: &str) -> Vec<u64> {
    v.split(|c: char| !c.is_ascii_digit()).filter(|p| !p.is_empty()).filter_map(|p| p.parse().ok()).collect()
}

/// The newest version-named folder in `dir`.
fn newest_dir(dir: &Path) -> Option<String> {
    fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.path().is_dir())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.starts_with(|c: char| c.is_ascii_digit()))
        .max_by_key(|n| version_key(n))
}

/// The loader and its version ("forge 1.20.1-47.4.10", "fabric 0.18.1"):
/// Forge and NeoForge from the library path the start script names (not
/// whatever else is in `libraries`), old Forge from its jar, Fabric and
/// Quilt from their launcher and libraries.
pub fn loader(root: &Path, l: &Launch, script: &str) -> Option<String> {
    let line = launch_line(script).unwrap_or("");
    let in_args = |needle: &str| {
        std::iter::once(line).chain(l.args.iter().map(String::as_str)).find_map(|s| {
            let s = s.replace('\\', "/");
            let i = s.find(needle)?;
            let v = s[i + needle.len()..].split('/').next()?.to_string();
            (!v.is_empty() && !v.contains('%')).then_some(v)
        })
    };
    for (needle, name) in [("net/neoforged/neoforge/", "neoforge"), ("net/neoforged/forge/", "neoforge"), ("net/minecraftforge/forge/", "forge")] {
        if let Some(v) = in_args(needle) {
            return Some(format!("{name} {v}"));
        }
    }
    let jar = launch_jar(l).unwrap_or("").to_ascii_lowercase();
    // Old Forge: forge-1.12.2-14.23.5.2860.jar (or -universal).
    if let Some(c) = regex::Regex::new(r"^(?:minecraft)?forge-(\d+\.\d+(?:\.\d+)?-[\d.]+)(?:-universal|-server)?\.jar$").ok()?.captures(&jar) {
        return Some(format!("forge {}", &c[1]));
    }
    // Fabric's installer jar: fabric-server-mc.1.20.1-loader.0.18.1-launcher.1.1.0.jar.
    if let Some(c) = regex::Regex::new(r"^fabric-server-mc\.[^-]+-loader\.([^-]+)-launcher").ok()?.captures(&jar) {
        return Some(format!("fabric {}", &c[1]));
    }
    let fabric_libs = root.join("libraries/net/fabricmc/fabric-loader");
    if jar.starts_with("fabric-server-launch") || root.join(".fabric").is_dir() || fabric_libs.is_dir() {
        // The loader Fabric's launcher unpacked, else the newest in libraries.
        let re = regex::Regex::new(r"^fabric-loader-server-(.+)-minecraft-.+\.jar$").ok()?;
        let cached = fs::read_dir(root.join(".fabric/server"))
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| re.captures(&e.file_name().to_string_lossy()).map(|c| c[1].to_string()))
            .max_by_key(|v| version_key(v));
        if let Some(v) = cached.or_else(|| newest_dir(&fabric_libs)) {
            return Some(format!("fabric {v}"));
        }
    }
    let quilt_libs = root.join("libraries/org/quiltmc/quilt-loader");
    if jar.starts_with("quilt-server-launch") || quilt_libs.is_dir() {
        return Some(newest_dir(&quilt_libs).map_or("quilt".into(), |v| format!("quilt {v}")));
    }
    None
}

/// What a server folder starts as, read from its files: loader, Minecraft
/// version, java and memory. Every view of a server (Hopper Server's list
/// and summary, the desktop's servers page) uses this.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StartInfo {
    pub loader: Option<String>,
    pub minecraft: Option<String>,
    /// The java on the launch line, as written ("java" for plain java).
    pub java: Option<String>,
    /// "8G", "10024M"; None: no -Xmx (the JVM's default).
    pub max_memory: Option<String>,
    pub max_memory_mb: Option<u32>,
}

pub fn start_info(root: &Path) -> StartInfo {
    let Ok((l, text)) = read_launch(root) else {
        let mb = JvmArgs::load(root).ok().and_then(|a| a.xmx_mb);
        return StartInfo {
            minecraft: minecraft_version(root, ""),
            max_memory: mb.map(super::jvm::format_mb),
            max_memory_mb: mb,
            ..Default::default()
        };
    };
    let mb = max_memory_mb(&l);
    StartInfo {
        loader: loader(root, &l, &text),
        minecraft: minecraft_version(root, &format!("{text}\n{}", l.args.join(" "))),
        java: Some(l.java.to_string_lossy().into_owned()),
        max_memory: mb.map(super::jvm::format_mb),
        max_memory_mb: mb,
    }
}

/// Whether `java` is plain `java` (looked up on PATH).
pub fn is_bare_java(java: &Path) -> bool {
    matches!(java.to_string_lossy().to_ascii_lowercase().as_str(), "java" | "java.exe" | "javaw" | "javaw.exe")
}

/// The Minecraft version a server folder is for: from Forge's or
/// NeoForge's library path in its start script, Fabric's server jar, or
/// what Hopper noted when it made the server.
pub fn minecraft_version(root: &Path, script: &str) -> Option<String> {
    let re_forge = regex::Regex::new(r"minecraftforge/forge/(\d+\.\d+(?:\.\d+)?)-").ok()?;
    if let Some(c) = re_forge.captures(script) {
        return Some(c[1].to_string());
    }
    let re_neo = regex::Regex::new(r"neoforged/neoforge/([\d.]+)").ok()?;
    if let Some(mc) = re_neo.captures(script).and_then(|c| crate::server_mods::mc_for_neoforge(&c[1])) {
        return Some(mc);
    }
    // Old Forge's jar (forge-1.12.2-14.23.5.2860.jar) and Fabric's
    // installer jar (fabric-server-mc.1.20.1-loader.0.18.1-launcher...).
    let script = script.replace('\\', "/");
    let re_jar = regex::Regex::new(r"(?i)(?:^|[\s/])(?:minecraft)?forge-(\d+\.\d+(?:\.\d+)?)-\d|fabric-server-mc\.(\d+\.\d+(?:\.\d+)?)-loader").ok()?;
    if let Some(c) = re_jar.captures(&script) {
        return c.get(1).or(c.get(2)).map(|m| m.as_str().to_string());
    }
    for e in fs::read_dir(root.join(".fabric").join("server")).into_iter().flatten().flatten() {
        let n = e.file_name().to_string_lossy().into_owned();
        if let Some(v) = n.strip_suffix("-server.jar")
            && v.chars().next().is_some_and(|c| c.is_ascii_digit())
        {
            return Some(v.to_string());
        }
    }
    if let Some(m) = super::HostedMeta::load(root).map(|m| m.minecraft).filter(|v| !v.is_empty()) {
        return Some(m);
    }
    // The vanilla server jar unpacks itself into versions/<version>/.
    let mut found = fs::read_dir(root.join("versions"))
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.path().is_dir())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| regex::Regex::new(r"^\d+\.\d+(\.\d+)?$").is_ok_and(|re| re.is_match(n)));
    match (found.next(), found.next()) {
        (Some(v), None) => Some(v),
        _ => None,
    }
}

/// Sets the heap the start script itself gives java: every `-Xmx` on its
/// java line becomes `mb`. Scripts that take memory from
/// `user_jvm_args.txt` only have none and are left alone (true when the
/// script changed). Used with [`JvmArgs::set_memory`], so memory set in
/// the panel applies whichever of the two the server reads, since java
/// takes the last `-Xmx` on its line.
pub fn set_script_memory(root: &Path, mb: u32) -> anyhow::Result<bool> {
    for script in SCRIPTS {
        let path = root.join(script);
        let Ok(text) = fs::read_to_string(&path) else { continue };
        if launch_line(&text).is_none() {
            continue;
        }
        let Some(new) = script_with_memory(&text, mb) else { return Ok(false) };
        fs::write(&path, new).with_context(|| format!("writing {}", path.display()))?;
        return Ok(true);
    }
    Ok(false)
}

/// `text` with every `-Xmx` on its java line set to `mb`; None when the
/// line has none (or already says that).
fn script_with_memory(text: &str, mb: u32) -> Option<String> {
    let line = launch_line(text)?;
    let re = regex::Regex::new(r"(?i)-Xmx\d+[kmgt]?").expect("regex");
    if !re.is_match(line) {
        return None;
    }
    let new_line = re.replace_all(line, format!("-Xmx{}", super::jvm::format_mb(mb)).as_str()).into_owned();
    (new_line != line).then(|| text.replacen(line, &new_line, 1))
}

/// Points the launch line at another java, keeping everything else.
pub fn rewrite_java(text: &str, java: &Path) -> Option<String> {
    let line = launch_line(text)?;
    let rest = if let Some(r) = line.strip_prefix('"') {
        &r[r.find('"')? + 1..]
    } else {
        &line[line.find(char::is_whitespace).unwrap_or(line.len())..]
    };
    let new_line = format!("\"{}\"{rest}", java.to_string_lossy());
    Some(text.replacen(line, &new_line, 1))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hosting::jvm::JvmPreset;

    #[test]
    fn folder_problem_names_a_missing_jar() {
        let root = std::env::temp_dir().join(format!("hopper-folder-problem-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        assert!(folder_problem(&root).unwrap().contains("can't tell how this server starts"));
        fs::write(root.join("run.bat"), "java -Xmx2G -jar server.jar nogui\r\n").unwrap();
        assert!(folder_problem(&root).unwrap().starts_with("server.jar is missing"));
        fs::write(root.join("server.jar"), b"PK").unwrap();
        assert_eq!(folder_problem(&root), None);
        // NeoForge: the args file under libraries.
        fs::write(root.join("run.bat"), "java @libraries/net/neoforged/neoforge/21.1.1/win_args.txt %*\r\n").unwrap();
        assert!(folder_problem(&root).unwrap().contains("win_args.txt is missing"));
        let _ = fs::remove_dir_all(&root);
    }

    fn args_fixture(tag: &str, loader_dir: &str, files: &[&str]) -> PathBuf {
        let root = std::env::temp_dir().join(format!("hopper-args-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join(loader_dir)).unwrap();
        for f in files {
            fs::write(root.join(loader_dir).join(f), "x").unwrap();
        }
        root
    }

    #[test]
    fn args_file_follows_the_host_os_for_neoforge_and_forge() {
        for (tag, dir) in [
            ("neo", "libraries/net/neoforged/neoforge/21.1.265"),
            ("forge", "libraries/net/minecraftforge/forge/1.20.1-47.3.0"),
        ] {
            let root = args_fixture(tag, dir, &["win_args.txt", "unix_args.txt"]);
            let (win, unix) = (format!("{dir}/win_args.txt"), format!("{dir}/unix_args.txt"));
            assert_eq!(args_file_for_host(&root, &win, false), unix, "{tag}: windows pack on linux");
            assert_eq!(args_file_for_host(&root, &win, true), win, "{tag}: windows pack on windows");
            assert_eq!(args_file_for_host(&root, &unix, true), win, "{tag}: linux pack on windows");
            assert_eq!(args_file_for_host(&root, &unix, false), unix, "{tag}: linux pack on linux");
            // Backslashes in a hand-written script still find the sibling.
            assert_eq!(args_file_for_host(&root, &win.replace('/', "\\"), false), unix);
            let _ = fs::remove_dir_all(&root);
        }
    }

    #[test]
    fn args_file_falls_back_to_the_named_one_when_the_other_is_missing() {
        let dir = "libraries/net/neoforged/neoforge/21.1.265";
        let root = args_fixture("only-win", dir, &["win_args.txt"]);
        let win = format!("{dir}/win_args.txt");
        assert_eq!(args_file_for_host(&root, &win, false), win);
        let _ = fs::remove_dir_all(&root);
        let root = args_fixture("only-unix", dir, &["unix_args.txt"]);
        let unix = format!("{dir}/unix_args.txt");
        assert_eq!(args_file_for_host(&root, &unix, true), unix);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn args_file_leaves_other_arguments_alone() {
        let root = args_fixture("other", "libraries", &["win_args.txt", "unix_args.txt"]);
        assert_eq!(args_file_for_host(&root, "user_jvm_args.txt", false), "user_jvm_args.txt");
        assert_eq!(args_file_for_host(&root, "libraries/my_win_args.txt", false), "libraries/my_win_args.txt");
        // A bare name in the server folder.
        fs::write(root.join("win_args.txt"), "x").unwrap();
        fs::write(root.join("unix_args.txt"), "x").unwrap();
        assert_eq!(args_file_for_host(&root, "win_args.txt", false), "unix_args.txt");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn launch_uses_the_args_file_for_this_os() {
        let dir = "libraries/net/neoforged/neoforge/21.1.265";
        let root = args_fixture("launch", dir, &["win_args.txt", "unix_args.txt"]);
        fs::write(root.join("run.bat"), "java @user_jvm_args.txt @libraries/net/neoforged/neoforge/21.1.265/win_args.txt nogui %*\r\n").unwrap();
        let (l, text) = read_launch(&root).unwrap();
        let want = if cfg!(windows) { "win_args.txt" } else { "unix_args.txt" };
        assert!(l.args.contains(&format!("@{dir}/{want}")), "{:?}", l.args);
        // The script on disk is left as written, and folder_problem agrees.
        assert!(text.contains("win_args.txt"));
        assert_eq!(folder_problem(&root), None);
        let _ = fs::remove_dir_all(&root);
    }

    fn jvm() -> JvmArgs {
        JvmArgs::new(4096, JvmPreset::Plain, 21)
    }

    #[test]
    fn neoforge_versions_name_their_minecraft() {
        let mc = |v: &str| minecraft_version(Path::new(""), &format!("java @libraries/net/neoforged/neoforge/{v}/win_args.txt nogui"));
        for (v, want) in [("21.1.200", "1.21.1"), ("21.0.167", "1.21"), ("26.1.0.5-beta", "26.1"), ("26.1.2.130", "26.1.2")] {
            assert_eq!(mc(v).as_deref(), Some(want), "{v}");
            assert_eq!(crate::server::loader_facts(&format!("neoforge {v}")).1.as_deref(), Some(want), "{v}");
        }
    }

    #[test]
    fn neoforge_script_matches_what_server_rs_reads() {
        let t = LaunchTarget::ArgsFile("libraries/net/neoforged/neoforge/21.1.256/win_args.txt".into());
        let bat = run_bat(Path::new(r"G:\jdk 21\bin\java.exe"), &t, 21);
        assert!(bat.contains("\"G:\\jdk 21\\bin\\java.exe\" @user_jvm_args.txt @libraries/net/neoforged/neoforge/21.1.256/win_args.txt nogui %*"));
        // server_update finds and rewrites the version token in it.
        let l = parse_launch(&bat, &jvm()).unwrap();
        assert_eq!(l.java, PathBuf::from(r"G:\jdk 21\bin\java.exe"));
        assert_eq!(
            l.args,
            ["-Xms4G", "-Xmx4G", "@libraries/net/neoforged/neoforge/21.1.256/win_args.txt", "nogui"]
        );
    }

    #[test]
    fn memory_set_in_the_panel_reaches_a_start_bat() {
        let dir = std::env::temp_dir().join(format!("hopper-scriptmem-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let crlf = "\r\n";
        fs::write(dir.join("start.bat"), format!("java -Dfabric.log.level=DEBUG -Xmx8G -jar fabric-server-launch.jar nogui{crlf}pause{crlf}")).unwrap();
        assert!(set_script_memory(&dir, 4096).unwrap());
        let text = fs::read_to_string(dir.join("start.bat")).unwrap();
        assert!(text.starts_with("java -Dfabric.log.level=DEBUG -Xmx4G -jar fabric-server-launch.jar nogui"), "{text}");
        // A script that reads user_jvm_args.txt has no -Xmx of its own.
        fs::write(dir.join("start.bat"), "java @user_jvm_args.txt -jar server.jar nogui").unwrap();
        assert!(!set_script_memory(&dir, 4096).unwrap());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn jar_script_and_java8() {
        let t = LaunchTarget::Jar("fabric-server-launch.jar".into());
        let l = parse_launch(&run_bat(Path::new("java"), &t, 21), &jvm()).unwrap();
        assert_eq!(l.args, ["-Xms4G", "-Xmx4G", "-jar", "fabric-server-launch.jar", "nogui"]);

        let old = run_bat(Path::new(r"C:\jre8\bin\java.exe"), &LaunchTarget::Jar("forge-1.12.2-14.23.5.2860.jar".into()), 8);
        assert!(old.contains("!ARGS!"));
        assert!(!old.contains("@user_jvm_args"));
        let l = parse_launch(&old, &jvm()).unwrap();
        assert_eq!(l.java, PathBuf::from(r"C:\jre8\bin\java.exe"));
        assert_eq!(l.args, ["-Xms4G", "-Xmx4G", "-jar", "forge-1.12.2-14.23.5.2860.jar", "nogui"]);
    }

    #[test]
    fn start_preview_keeps_the_args_file_apart() {
        let root = std::env::temp_dir().join(format!("hopper-start-preview-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let line = r#""G:\jdk\bin\java.exe" @user_jvm_args.txt @libraries/net/neoforged/neoforge/21.1.259/win_args.txt nogui%*"#;
        fs::write(root.join("run.bat"), format!("@echo off\r\n{line}\r\npause\r\n")).unwrap();
        jvm().save(&root).unwrap();

        // NeoForge's run.bat: its line as it is, the flags only in the args file.
        let p = start_preview(&root, &jvm()).unwrap();
        assert_eq!(p.script.as_deref(), Some("run.bat"));
        assert_eq!(p.line, line);
        assert!(p.reads_args_file && !p.args_changed && !p.line_changed);
        assert_eq!(p.args, ["-Xms4G", "-Xmx4G"]);
        let mut more = jvm();
        more.set_memory(8192);
        let p = start_preview(&root, &more).unwrap();
        assert!(p.args_changed && !p.line_changed, "{p:?}");
        assert_eq!(p.line, line);

        // A start.bat with its flags inline: shown as it will be saved (the
        // new -Xmx), and it doesn't read the args file.
        fs::remove_file(root.join("run.bat")).unwrap();
        fs::write(root.join("start.bat"), "java -Dfabric.log.level=DEBUG -Xmx8G -jar fabric-server-launch.jar nogui\r\npause\r\n").unwrap();
        let p = start_preview(&root, &jvm()).unwrap();
        assert_eq!(p.script.as_deref(), Some("start.bat"));
        assert_eq!(p.line, "java -Dfabric.log.level=DEBUG -Xmx4G -jar fabric-server-launch.jar nogui");
        assert!(!p.reads_args_file && p.line_changed);

        // No script: Hopper starts the jar with the args file.
        fs::remove_file(root.join("start.bat")).unwrap();
        fs::write(root.join("server.jar"), "").unwrap();
        let p = start_preview(&root, &jvm()).unwrap();
        assert_eq!(p.script, None);
        assert_eq!(p.line, "java @user_jvm_args.txt -jar server.jar nogui");
        assert!(p.reads_args_file);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn start_preview_reads_the_java8_loop() {
        let root = std::env::temp_dir().join(format!("hopper-start-preview8-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let bat = run_bat(Path::new(r"C:\jre8\bin\java.exe"), &LaunchTarget::Jar("forge.jar".into()), 8);
        fs::write(root.join("run.bat"), bat).unwrap();
        let p = start_preview(&root, &jvm()).unwrap();
        assert!(p.reads_args_file && p.line.contains("!ARGS!"), "{p:?}");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn reads_installer_scripts_too() {
        // NeoForge's own script: nogui glued to %*, a trailing pause.
        let bat = "@echo off\r\nREM Forge requires a configured set of both JVM and program arguments.\r\njava @user_jvm_args.txt @libraries/net/neoforged/neoforge/21.1.256/win_args.txt nogui%*\r\npause\r\n";
        let l = parse_launch(bat, &JvmArgs::default()).unwrap();
        assert_eq!(l.java, PathBuf::from("java"));
        assert_eq!(l.args, ["@libraries/net/neoforged/neoforge/21.1.256/win_args.txt", "nogui"]);
    }

    #[test]
    fn swaps_the_java() {
        let bat = "@echo off\r\njava @user_jvm_args.txt -jar server.jar nogui %*\r\n";
        let out = rewrite_java(bat, Path::new(r"C:\j\bin\java.exe")).unwrap();
        assert!(out.contains("\"C:\\j\\bin\\java.exe\" @user_jvm_args.txt -jar server.jar nogui %*"));
        let again = rewrite_java(&out, Path::new("java")).unwrap();
        assert!(again.contains("\"java\" @user_jvm_args.txt -jar"));
    }

    #[test]
    fn finds_minecraft_versions() {
        let r = Path::new("Z:/nowhere");
        let v = |c: &str| minecraft_version(r, c);
        assert_eq!(v("java @libraries/net/minecraftforge/forge/1.20.1-47.4.10/win_args.txt").as_deref(), Some("1.20.1"));
        assert_eq!(v("java @libraries/net/neoforged/neoforge/21.1.219/win_args.txt").as_deref(), Some("1.21.1"));
        assert_eq!(v("java @libraries/net/neoforged/neoforge/20.4.237/win_args.txt").as_deref(), Some("1.20.4"));
        assert_eq!(v("java @libraries/net/neoforged/neoforge/21.0.167/win_args.txt").as_deref(), Some("1.21"));
        assert_eq!(v("java @libraries/net/neoforged/neoforge/26.3.0.97/win_args.txt").as_deref(), Some("26.3"));
        assert_eq!(v("java -jar server.jar"), None);
        assert!(is_bare_java(Path::new("java")) && is_bare_java(Path::new("JAVA.EXE")));
        assert!(!is_bare_java(Path::new(r"G:\jdk\bin\java.exe")));
    }

    #[test]
    fn reads_start_bat_and_fabric_versions() {
        let root = std::env::temp_dir().join(format!("hopper-script-start-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join(".fabric/server")).unwrap();
        fs::write(root.join(".fabric/server/1.20.1-server.jar"), "").unwrap();
        // A pack's own script, as another panel or the pack left it.
        fs::write(root.join("start.bat"), "java -Dfabric.log.level=DEBUG -Xmx8G -jar fabric-server-launch.jar nogui\r\npause\r\n").unwrap();
        let l = launch_command(&root).unwrap();
        assert!(l.args.contains(&"-Xmx8G".to_string()) && l.args.contains(&"fabric-server-launch.jar".to_string()), "{:?}", l.args);
        assert_eq!(minecraft_version(&root, ""), Some("1.20.1".into()));
        // With a Java for 1.20.1 installed, plain java was swapped for it.
        if l.note.is_some() {
            assert!(!is_bare_java(&l.java), "{:?}", l.java);
        }
        let _ = fs::remove_dir_all(&root);
    }
}
