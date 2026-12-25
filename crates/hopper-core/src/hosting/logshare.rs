//! Getting a server log ready to share publicly (on mclo.gs): the logs and
//! crash reports a server has, read (gzipped ones too), and cleaned of what
//! shouldn't be public: IP addresses, tokens and keys, the server's folder
//! and the Windows user name. Player names stay; they help read a log.

use regex::Regex;
use serde::{Deserialize, Serialize};
use std::fs;
use std::io::{Read as _, Seek as _, SeekFrom};
use std::path::Path;
use std::sync::LazyLock;

/// What was hidden, by kind.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Hidden {
    pub ips: usize,
    pub tokens: usize,
    pub paths: usize,
    pub users: usize,
}

/// A log or crash report on the server.
#[derive(Clone, Debug, Serialize)]
pub struct LogFile {
    /// Relative to the server folder, with `/`.
    pub path: String,
    pub size: u64,
    /// Unix seconds.
    pub modified: u64,
    pub crash: bool,
    /// Still being written; only filled in where the list is shown.
    pub busy: bool,
}

/// The server's logs (`logs/`) and crash reports, newest first.
pub fn list(root: &Path) -> Vec<LogFile> {
    let mut out = Vec::new();
    for (dir, crash) in [("logs", false), ("crash-reports", true)] {
        let Ok(rd) = fs::read_dir(root.join(dir)) else { continue };
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            let l = name.to_ascii_lowercase();
            if !(l.ends_with(".log") || l.ends_with(".log.gz") || l.ends_with(".txt")) {
                continue;
            }
            let Ok(m) = e.metadata() else { continue };
            if !m.is_file() {
                continue;
            }
            let modified = m.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |d| d.as_secs());
            out.push(LogFile { path: format!("{dir}/{name}"), size: m.len(), modified, crash, busy: false });
        }
    }
    // latest.log first, then newest.
    out.sort_by_key(|f| (!f.path.ends_with("/latest.log"), std::cmp::Reverse(f.modified)));
    out
}

/// Checks `rel` is one of [`list`]'s files and reads it (unzipping .gz).
pub fn read(root: &Path, rel: &str) -> anyhow::Result<String> {
    let rel = rel.replace('\\', "/");
    if !list(root).iter().any(|f| f.path == rel) {
        anyhow::bail!("That isn't one of this server's logs.");
    }
    let bytes = fs::read(root.join(&rel))?;
    let bytes = if rel.ends_with(".gz") {
        let mut out = Vec::new();
        flate2::read::GzDecoder::new(&bytes[..]).read_to_end(&mut out)?;
        out
    } else {
        bytes
    };
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

static IPV4: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\b(25[0-5]|2[0-4]\d|1?\d?\d)\.(25[0-5]|2[0-4]\d|1?\d?\d)\.(25[0-5]|2[0-4]\d|1?\d?\d)\.(25[0-5]|2[0-4]\d|1?\d?\d)\b").unwrap()
});
static IPV6: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\b(?:[0-9a-f]{1,4}:)+:(?:[0-9a-f]{1,4}(?::[0-9a-f]{1,4})*)?|\b(?:[0-9a-f]{1,4}:){2,7}[0-9a-f]{1,4}\b").unwrap());
static SECRETS: LazyLock<Vec<Regex>> = LazyLock::new(|| {
    [
        // Discord webhooks carry their secret in the URL.
        r"https?://(?:[\w-]+\.)?discord(?:app)?\.com/api/webhooks/\S+",
        r"(?i)\bBearer\s+[A-Za-z0-9._~+/=-]{8,}",
        r"(?i)--(?:accessToken|session|clientId|xuid)\s+\S+",
        r#"(?i)\b(?:token|secret|password|passwd|pass|api[_-]?key|apikey|access[_-]?key|rcon\.password|private[_-]?key)\b\s*[=:]\s*["']?[^\s"',;]{3,}"#,
        // JSON web tokens and long hex / base64 secrets after "key".
        r"\beyJ[A-Za-z0-9_-]{10,}\.[A-Za-z0-9_-]{10,}\.[A-Za-z0-9_-]{5,}",
    ]
    .iter()
    .map(|r| Regex::new(r).unwrap())
    .collect()
});
static WIN_USER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"(?i)([A-Z]:[\\/]+Users[\\/]+)[^\\/\r\n"' ]+"#).unwrap());

/// Addresses that say nothing about anyone.
fn harmless_ip(ip: &str) -> bool {
    ip.starts_with("127.") || ip == "0.0.0.0" || ip.starts_with("255.")
}

/// `text` cleaned for sharing, and what was hidden. `root` is the server's
/// folder, written as `<server>` instead.
pub fn redact(text: &str, root: Option<&Path>) -> (String, Hidden) {
    redact_as(text, root, false)
}

/// [`redact`], keeping user names and folders when `keep_names` (IPs and
/// secrets always go).
pub fn redact_as(text: &str, root: Option<&Path>, keep_names: bool) -> (String, Hidden) {
    let mut h = Hidden::default();
    let mut s = text.to_string();
    for re in SECRETS.iter() {
        let n = re.find_iter(&s).count();
        if n > 0 {
            h.tokens += n;
            s = re.replace_all(&s, "<hidden>").into_owned();
        }
    }
    if let Some(root) = root.filter(|_| !keep_names) {
        let full = root.to_string_lossy().into_owned();
        for form in [full.clone(), full.replace('\\', "/")] {
            // Windows paths ignore case: "E:\Dev" and "e:\dev" are one folder.
            if form.len() > 3
                && let Ok(re) = Regex::new(&format!("(?i){}", regex::escape(&form)))
            {
                let n = re.find_iter(&s).count();
                if n > 0 {
                    h.paths += n;
                    s = re.replace_all(&s, "<server>").into_owned();
                }
            }
        }
    }
    let n = if keep_names { 0 } else { WIN_USER.find_iter(&s).count() };
    if n > 0 {
        h.users += n;
        s = WIN_USER.replace_all(&s, "${1}<user>").into_owned();
    }
    s = IPV4
        .replace_all(&s, |c: &regex::Captures| {
            let ip = &c[0];
            if harmless_ip(ip) {
                ip.to_string()
            } else {
                h.ips += 1;
                "<ip>".to_string()
            }
        })
        .into_owned();
    s = IPV6
        .replace_all(&s, |c: &regex::Captures| {
            let ip = &c[0];
            // "12:04:55" is a time, not an address: an address has a letter,
            // a "::" or more than three groups.
            let groups = ip.split(':').filter(|g| !g.is_empty()).count();
            let looks = ip.contains("::") && groups >= 1 || ip.chars().any(|c| c.is_ascii_alphabetic()) || groups > 3;
            if !looks || ip == "::1" || ip == "::" {
                ip.to_string()
            } else {
                h.ips += 1;
                "<ip>".to_string()
            }
        })
        .into_owned();
    (s, h)
}

/// The most of latest.log one read sends (its end, when it's longer).
const MAX_TAIL: u64 = 8 << 20;

/// A read of this run's latest.log from a byte offset.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Tail {
    /// Whole lines only.
    pub text: String,
    /// Where they end: the next read's `from`.
    pub end: u64,
    /// The file started over (a new run) or its start is left out: drop
    /// what was read before.
    pub reset: bool,
    pub cut: bool,
    pub missing: bool,
}

/// The lines of `logs/latest.log` after `from` (0: from the start), for the
/// console's "Whole log file" view.
pub fn tail(root: &Path, from: u64) -> anyhow::Result<Tail> {
    // Inside the server folder, also when logs is a link (resolve follows
    // links and refuses one that leads out).
    let path = super::files::resolve(root, "logs/latest.log")?;
    let Ok(mut f) = fs::File::open(&path) else {
        return Ok(Tail { reset: from > 0, missing: true, ..Default::default() });
    };
    let len = f.metadata()?.len();
    // A new run truncates the file: read it again from the start. A run
    // that already wrote past `from` is caught too: every read ends on a
    // whole line, so the byte before `from` must be a newline.
    let mut reset = from == 0 || from > len;
    if !reset {
        let mut b = [0u8; 1];
        f.seek(SeekFrom::Start(from - 1))?;
        reset = f.read_exact(&mut b).is_err() || b[0] != b'\n';
    }
    let mut start = if reset { 0 } else { from };
    let cut = len - start > MAX_TAIL;
    if cut {
        start = len - MAX_TAIL;
    }
    f.seek(SeekFrom::Start(start))?;
    let mut buf = Vec::with_capacity((len - start) as usize);
    f.take(len - start).read_to_end(&mut buf)?;
    // The last line may still be being written.
    let keep = buf.iter().rposition(|b| *b == b'\n').map_or(0, |i| i + 1);
    buf.truncate(keep);
    let mut text = String::from_utf8_lossy(&buf).into_owned();
    if cut {
        // Starts mid-line: drop the partial first line.
        text = text.split_once('\n').map(|(_, r)| r.to_string()).unwrap_or_default();
    }
    Ok(Tail { text, end: start + keep as u64, reset: reset || cut, cut, missing: false })
}

/// Adds `tail` to the lines read so far.
pub fn add_tail(lines: &mut Vec<String>, tail: &Tail) {
    if tail.reset {
        lines.clear();
    }
    lines.extend(tail.text.lines().map(str::to_string));
}

/// A game's or server's log or crash report as it goes to mclo.gs: IPs and
/// secrets hidden, and unless `keep_names`, the user folder, the folder it
/// is in and the player's name (`player`) too. Both apps share this way.
pub fn for_share(text: &str, root: Option<&Path>, keep_names: bool, player: Option<&str>) -> String {
    let (s, _) = redact_as(text, root, keep_names);
    if keep_names { s } else { crate::mclogs::scrub(&s, player) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tail_follows_latest_log_and_starts_over() {
        let root = std::env::temp_dir().join(format!("hopper-tail-{}", std::process::id()));
        fs::create_dir_all(root.join("logs")).unwrap();
        let log = root.join("logs/latest.log");
        let mut lines = vec!["old".to_string()];
        let missing = tail(&root, 3).unwrap();
        assert!(missing.missing && missing.reset);

        fs::write(&log, "one\r\ntwo\nhal").unwrap();
        let a = tail(&root, 0).unwrap();
        add_tail(&mut lines, &a);
        assert_eq!(lines, ["one", "two"]);

        fs::write(&log, "one\r\ntwo\nhalf\n").unwrap();
        let b = tail(&root, a.end).unwrap();
        assert!(!b.reset);
        add_tail(&mut lines, &b);
        assert_eq!(lines, ["one", "two", "half"]);

        // A new run that already wrote past the old end.
        fs::write(&log, "a new run with a longer first line\n").unwrap();
        let c = tail(&root, b.end).unwrap();
        assert!(c.reset);
        add_tail(&mut lines, &c);
        assert_eq!(lines, ["a new run with a longer first line"]);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn keep_names_keeps_user_folders_but_never_ips() {
        let t = r"C:\Users\mikey\server at 203.0.113.5 by Steve";
        let off = for_share(t, None, false, Some("Steve"));
        assert!(off.contains("<user>") && off.contains("<ip>") && off.contains("<player>"), "{off}");
        let on = for_share(t, None, true, Some("Steve"));
        assert!(on.contains("mikey") && on.contains("<ip>") && on.contains("Steve"), "{on}");
    }

    #[test]
    fn hides_what_should_not_be_public() {
        let root = Path::new(r"E:\dev\servers\survival");
        let log = concat!(
            "[01:54:24] [Server thread/INFO]: Steve[/192.168.50.20:51234] logged in\n",
            "[01:54:25] [Server thread/INFO]: Starting minecraft server on 0.0.0.0:25565\n",
            "[01:54:25] [main/INFO]: Loading from E:\\Dev\\Servers\\survival\\mods and C:\\Users\\MIcha\\AppData\n",
            "[01:54:26] webhook https://discord.com/api/webhooks/123/abcDEF failed\n",
            "rcon.password=hunter22 token: abcdef123 Authorization: Bearer abc.def-ghi_jkl\n",
            "Joined from 2001:db8:85a3::8a2e:370:7334 at 12:04:55, mod version 1.21.1, 4.1.97.Final\n",
        );
        let (s, h) = redact(log, Some(root));
        assert!(!s.contains("192.168.50.20") && s.contains("0.0.0.0:25565"), "{s}");
        assert!(!s.contains("MIcha") && s.contains(r"C:\Users\<user>"), "{s}");
        assert!(s.contains(r"<server>\mods"), "{s}");
        assert!(!s.contains("abcDEF") && !s.contains("hunter22") && !s.contains("abcdef123") && !s.contains("abc.def"), "{s}");
        assert!(!s.contains("2001:db8"), "{s}");
        assert!(s.contains("12:04:55") && s.contains("[01:54:24]") && s.contains("1.21.1") && s.contains("4.1.97.Final"), "{s}");
        assert!(s.contains("Steve"));
        assert_eq!(h.ips, 2);
        assert_eq!(h.users, 1);
        assert_eq!(h.paths, 1);
        assert!(h.tokens >= 4, "{h:?}");
    }

    #[test]
    fn lists_and_reads_logs() {
        let d = std::env::temp_dir().join(format!("hopper-logshare-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(d.join("logs")).unwrap();
        fs::create_dir_all(d.join("crash-reports")).unwrap();
        fs::write(d.join("logs/latest.log"), "hello").unwrap();
        {
            use std::io::Write as _;
            let mut z = flate2::write::GzEncoder::new(fs::File::create(d.join("logs/2026-10-01-1.log.gz")).unwrap(), flate2::Compression::fast());
            z.write_all(b"old log").unwrap();
            z.finish().unwrap();
        }
        fs::write(d.join("crash-reports/crash-x-server.txt"), "boom").unwrap();
        fs::write(d.join("logs/notes.bin"), "x").unwrap();
        let l = list(&d);
        assert_eq!(l.len(), 3);
        assert_eq!(l[0].path, "logs/latest.log");
        assert_eq!(read(&d, "logs/2026-10-01-1.log.gz").unwrap(), "old log");
        assert!(read(&d, "server.properties").is_err());
        assert!(read(&d, "logs/../server.properties").is_err());
        let _ = fs::remove_dir_all(&d);
    }
}
