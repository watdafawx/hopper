//! Errors for players. A failed web call reaches the screen as the library
//! wrote it ("POST /v1/mods: http status: 404"), which says nothing a player
//! can act on. [`plain`] turns those into a sentence of what happened and
//! what to do; text that already reads as a sentence passes through, so it
//! is safe to wrap any error text. The raw text belongs in the log.

/// `raw` for a player: a plain sentence when it's a raw network or HTTP
/// error, else `raw` as it was.
pub fn plain(raw: impl AsRef<str>) -> String {
    let raw = raw.as_ref();
    if let Some(code) = status_of(raw) {
        return match code {
            401 | 403 => "The website turned the request down. Check the key or sign-in it needs, then try again.".into(),
            404 | 410 => "The website doesn't have what Hopper asked for. It may have been removed. Try again later.".into(),
            408 | 504 => "The website took too long to answer. Try again in a moment.".into(),
            429 => "The website says there were too many requests. Wait a minute, then try again.".into(),
            500..=599 => "The website had a problem on its end. Try again in a few minutes.".into(),
            _ => "The website answered with something Hopper didn't expect. Try again later.".into(),
        };
    }
    let low = raw.to_ascii_lowercase();
    // The player's own server, so "check your internet" would mislead. A
    // certificate problem needs pairing again and keeps its own words.
    if low.contains("can't reach hopper server") && !low.contains("certificate") {
        return "Hopper Server didn't answer. Check that it's running, then try again.".into();
    }
    const OFFLINE: [&str; 8] = [
        "timed out",
        "timeout",
        "dns error",
        "failed to lookup address",
        "connection refused",
        "connection failed",
        "error sending request",
        "connection reset",
    ];
    if OFFLINE.iter().any(|m| low.contains(m)) {
        return "Couldn't connect. Check your internet connection, then try again.".into();
    }
    // Windows' own words for it, whatever language they are in.
    if low.contains("(os error 32)") {
        let what = raw.rsplit_once(": ").map_or(String::new(), |(what, _)| format!("{what}: "));
        return format!("{what}it's open in another program. Close that program, then try again.");
    }
    raw.to_string()
}

/// Whether `raw` is one of the raw errors [`plain`] rewrites (and so worth
/// logging in full).
pub fn is_raw(raw: &str) -> bool {
    plain(raw) != raw
}

/// The status code in "http status: 404", when the text has one.
fn status_of(raw: &str) -> Option<u16> {
    let rest = raw.split("http status:").nth(1)?;
    let digits: String = rest.trim_start().chars().take_while(char::is_ascii_digit).collect();
    digits.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rewrites_http_statuses() {
        let p = plain("POST /v1/mods: http status: 404");
        assert!(p.contains("doesn't have") && !p.contains("http"), "{p}");
        assert!(plain("GET x: http status: 503").contains("on its end"));
        assert!(plain("http status: 429").contains("too many"));
        assert!(plain("a: b: http status: 403").contains("turned the request down"));
        assert!(plain("http status: 418").contains("didn't expect"));
    }

    #[test]
    fn rewrites_connection_failures() {
        for raw in [
            "GET https://x: io: timed out",
            "error sending request for url (https://x)",
            "dns error: failed to lookup address information",
        ] {
            assert!(plain(raw).starts_with("Couldn't connect"), "{raw}");
        }
    }

    #[test]
    fn a_hopper_server_that_is_down_is_not_an_internet_problem() {
        let raw = "can't reach Hopper Server at https://x:1: the connection didn't open after 2.0 s (io: refused (os error 10061)), tried 3 times";
        for raw in [raw, "can't reach Hopper Server at https://x:1: timeout: global"] {
            assert_eq!(plain(raw), "Hopper Server didn't answer. Check that it's running, then try again.");
        }
        let cert = "can't reach Hopper Server at https://x:1: invalid peer certificate: UnknownIssuer";
        assert_eq!(plain(cert), cert);
    }

    #[test]
    fn leaves_sentences_alone() {
        for s in ["Accept the Minecraft EULA to start this server.", "That instance is gone.", ""] {
            assert_eq!(plain(s), s);
            assert!(!is_raw(s));
        }
        assert!(is_raw("x: http status: 500"));
    }
}
