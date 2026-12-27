//! Hopper Server as a [`ServerPanel`]: the Servers page and Library's
//! Server tab drive it like Crafty or MCSS, through hopperd's API.

use super::{Moved, PanelAction, PanelServer, PanelStats, ServerPanel};
use crate::hopperd::Client;
use anyhow::Context as _;
use serde_json::Value;

pub struct HopperServer {
    client: Client,
    /// The whole log read so far, by server id, so each read fetches only
    /// what was added.
    logs: std::sync::Mutex<std::collections::HashMap<String, (u64, Vec<String>)>>,
}

impl HopperServer {
    pub fn new(url: &str, token: &str, ca: &str) -> Self {
        Self::from_client(Client::new(url, token, ca))
    }

    pub fn from_client(client: Client) -> Self {
        HopperServer { client, logs: Default::default() }
    }

    /// Every server's stats in two calls (the list and the host), by id.
    pub fn all_stats(&self) -> anyhow::Result<Vec<(String, PanelStats)>> {
        let list = self.client.get("/servers")?;
        let total = self.client.get("/host").ok().and_then(|h| h["mem_total"].as_u64()).unwrap_or(0);
        let alerts = self.client.get("/alerts").ok();
        let via = self.client.get("/hello").ok().and_then(|h| h["via"].as_str().and_then(super::route_label));
        Ok(list
            .as_array()
            .into_iter()
            .flatten()
            .map(|v| {
                let id = v["id"].as_str().unwrap_or("").to_string();
                let mut st = stats_from(v, total);
                st.via = via;
                if let Some(a) = &alerts {
                    add_tps(&mut st, a, &id);
                }
                (id, st)
            })
            .collect())
    }
}

/// The TPS the panel last read for a server (its alerts list carries it),
/// or why it has none. Panels older than alerts leave both empty.
fn add_tps(st: &mut PanelStats, alerts: &Value, id: &str) {
    let t = &alerts["tps"][id];
    let source = if t["source"].as_str() == Some("console") { super::TpsSource::Console } else { super::TpsSource::Rcon };
    st.tps = t["tps"].as_f64().map(|tps| super::Tps { tps: tps as f32, mspt: t["mspt"].as_f64().map(|m| m as f32), source });
    st.no_tps = alerts["no_tps"][id].as_str().map(str::to_string);
}

fn enc(id: &str) -> String {
    id.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

fn mem(bytes: u64) -> String {
    if bytes == 0 {
        String::new()
    } else {
        crate::hosting::local_panel::format_bytes(bytes)
    }
}

/// Why Start is off for this server, in the panel page's words (the panel
/// refuses it too).
fn start_blocked(v: &Value) -> Option<String> {
    if v["sending"].as_bool() == Some(true) {
        return Some("Its files are being sent to another panel. Start it once that's done.".into());
    }
    moved(v).map(|m| crate::hosting::process::moved_why(&m.to))
}

/// The summary's moved mark.
fn moved(v: &Value) -> Option<Moved> {
    v["moved"].is_object().then(|| Moved::read(&v["moved"]))
}

/// hopperd's server summary as Hopper's stats.
fn stats_from(v: &Value, total_mem: u64) -> PanelStats {
    let state = v["state"].as_str().unwrap_or("stopped");
    let bytes = v["mem_bytes"].as_u64().unwrap_or(0);
    let players: Vec<String> = v["players"].as_array().into_iter().flatten().filter_map(|p| p.as_str().map(str::to_string)).collect();
    PanelStats {
        stuck: v.get("stuck").and_then(|s| serde_json::from_value(s.clone()).ok()),
        running: matches!(state, "running" | "starting" | "stopping"),
        crashed: state == "crashed",
        starting: state == "starting",
        updating: false,
        cpu: v["cpu"].as_f64().unwrap_or(0.0) as f32,
        mem: mem(bytes),
        mem_percent: if total_mem > 0 { bytes as f32 * 100.0 / total_mem as f32 } else { 0.0 },
        online: players.len() as u32,
        max: v["max_players"].as_u64().unwrap_or(20) as u32,
        players,
        addresses: v["addresses"].as_array().into_iter().flatten().filter_map(|a| a.as_str().map(str::to_string)).collect(),
        sleep_minutes: v["sleep_after_minutes"].as_u64().unwrap_or(0) as u32,
        // Older Hopper Servers don't say: they always wake on join.
        wakes_on_join: v["wakes_on_join"].as_bool().unwrap_or(v["sleep_after_minutes"].as_u64().unwrap_or(0) > 0),
        wake_failed: v["wake_failed"].as_bool().unwrap_or(false),
        tps: None,
        no_tps: None,
        via: None,
        icon: v["icon"].as_u64(),
        stopping: state == "stopping",
        start_blocked: start_blocked(v),
        moved: moved(v),
        world_check: serde_json::from_value(v["world_check"].clone()).ok(),
        mods_stamp: v["mods_stamp"].as_u64(),
        // Older Hopper Servers don't say: no notice for them.
        rcon_off: v["rcon"].as_bool() == Some(false),
        // Older Hopper Servers send only `boot`: their starts still show.
        progress: serde_json::from_value(v["progress"].clone()).ok().or_else(|| old_boot(&v["boot"])),
        finished: serde_json::from_value(v["finished"].clone()).ok(),
        version: v["version"].as_str().unwrap_or("").to_string(),
        world_size: String::new(),
        uptime: v["uptime_secs"].as_u64(),
        changed: v["changed_since_start"].as_bool(),
        started: v["uptime_secs"]
            .as_u64()
            .map(|s| format!("up {}", crate::hosting::local_panel::uptime(s)))
            .unwrap_or_default(),
    }
}

/// A start from a Hopper Server older than `progress`: its `boot`.
fn old_boot(b: &Value) -> Option<crate::hosting::progress::Progress> {
    let percent = b["percent"].as_u64()? as u8;
    let left = b["left_secs"].as_u64().map(|l| l as u32);
    Some(crate::hosting::progress::Progress {
        percent,
        label: b["label"].as_str().unwrap_or("Starting").to_string(),
        short: left.map(|l| format!("~{} left", crate::hosting::boot::short_time(l))).unwrap_or_default(),
        elapsed_secs: b["elapsed_secs"].as_u64().unwrap_or(0) as u32,
        left_secs: left,
        steps: serde_json::from_value(b["steps"].clone()).unwrap_or_default(),
        ..Default::default()
    })
}

impl ServerPanel for HopperServer {
    fn name(&self) -> &'static str {
        "Hopper Server"
    }

    fn servers(&self) -> anyhow::Result<Vec<PanelServer>> {
        let list = self.client.get("/servers")?;
        Ok(list
            .as_array()
            .into_iter()
            .flatten()
            .map(|s| PanelServer {
                id: s["id"].as_str().unwrap_or("").to_string(),
                name: s["name"].as_str().unwrap_or("").to_string(),
                path: s["path"].as_str().unwrap_or("").to_string(),
                port: s["port"].as_u64().unwrap_or(0) as u16,
            })
            .collect())
    }

    fn stats(&self, id: &str) -> anyhow::Result<PanelStats> {
        let v = self.client.get(&format!("/servers/{}", enc(id)))?;
        let total = self.client.get("/host").ok().and_then(|h| h["mem_total"].as_u64()).unwrap_or(0);
        let mut st = stats_from(&v, total);
        if let Ok(a) = self.client.get("/alerts") {
            add_tps(&mut st, &a, id);
        }
        Ok(st)
    }

    fn act(&self, id: &str, action: PanelAction) -> anyhow::Result<()> {
        let a = match action {
            PanelAction::Start => "start",
            PanelAction::Stop => "stop",
            PanelAction::Restart => "restart",
            PanelAction::Kill => "kill",
            PanelAction::Backup => anyhow::bail!("Backups come to Hopper Server in a later version."),
        };
        self.client.post(&format!("/servers/{}/power", enc(id)), serde_json::json!({ "action": a }))?;
        Ok(())
    }

    fn keep_copy(&self, id: &str) -> anyhow::Result<()> {
        self.client.delete(&format!("/servers/{}/moved", enc(id)))?;
        Ok(())
    }

    fn world_check(&self, id: &str, choice: crate::worldcheck::Choice) -> anyhow::Result<()> {
        self.client.post(&format!("/servers/{}/world-check", enc(id)), serde_json::to_value(choice)?)?;
        Ok(())
    }

    fn accept_eula(&self, id: &str) -> anyhow::Result<()> {
        self.client.post(&format!("/servers/{}/eula", enc(id)), serde_json::json!({}))?;
        Ok(())
    }

    fn console(&self, id: &str) -> anyhow::Result<Vec<String>> {
        let v = self.client.get(&format!("/servers/{}/console?since=0", enc(id)))?;
        Ok(v["lines"].as_array().into_iter().flatten().filter_map(|l| l.as_str().map(str::to_string)).collect())
    }

    fn has_log_file(&self) -> bool {
        true
    }

    fn log_file(&self, id: &str) -> anyhow::Result<Vec<String>> {
        let from = self.logs.lock().unwrap_or_else(|e| e.into_inner()).get(id).map_or(0, |l| l.0);
        let v = self.client.get(&format!("/servers/{}/console/log?from={from}", enc(id)))?;
        let tail: crate::hosting::logshare::Tail = serde_json::from_value(v).context("reading the log")?;
        let mut logs = self.logs.lock().unwrap_or_else(|e| e.into_inner());
        let (end, lines) = logs.entry(id.to_string()).or_default();
        // Another read got here first: what it added is already in.
        if tail.reset || *end == from {
            crate::hosting::logshare::add_tail(lines, &tail);
            *end = tail.end;
        }
        Ok(lines.clone())
    }

    fn command(&self, id: &str, line: &str) -> anyhow::Result<()> {
        self.client
            .post(&format!("/servers/{}/command", enc(id)), serde_json::json!({ "line": line }))
            .context("sending the command")?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn start_is_off_for_a_sent_or_moved_server() {
        use serde_json::json;
        assert_eq!(start_blocked(&json!({ "moved": null, "sending": false })), None);
        assert_eq!(start_blocked(&json!({})), None);
        assert!(start_blocked(&json!({ "sending": true })).unwrap().contains("being sent"));
        assert_eq!(
            start_blocked(&json!({ "moved": { "to": "vm-a", "at": 1 } })).unwrap(),
            "This copy was moved to vm-a. Choose Keep using this copy to start it here."
        );
        assert_eq!(moved(&json!({ "moved": null })), None);
        assert_eq!(moved(&json!({ "moved": { "to": "vm-a", "at": 7 } })), Some(Moved { to: "vm-a".into(), at: 7 }));
    }

    #[test]
    fn tps_from_alerts() {
        let a = serde_json::json!({
            "tps": { "a": { "tps": 19.9, "mspt": 12.4, "at": 1 }, "b": { "tps": 14.0 } },
            "no_tps": { "c": "rcon_off" }
        });
        let mut st = PanelStats::default();
        add_tps(&mut st, &a, "a");
        let t = st.tps.unwrap();
        assert!((t.tps - 19.9).abs() < 0.01 && (t.mspt.unwrap() - 12.4).abs() < 0.01);
        add_tps(&mut st, &a, "b");
        assert_eq!(st.tps.unwrap().mspt, None);
        add_tps(&mut st, &a, "c");
        assert_eq!((st.tps, st.no_tps.as_deref()), (None, Some("rcon_off")));
        add_tps(&mut st, &serde_json::json!({}), "a");
        assert_eq!((st.tps, st.no_tps), (None, None));
    }

    #[test]
    fn stats_map() {
        let v = serde_json::json!({
            "state": "running", "cpu": 12.5, "mem_bytes": 4294967296u64, "players": ["Steve", "Alex"],
            "max_players": 10, "version": "1.21.1", "uptime_secs": 3700
        });
        let s = stats_from(&v, 17179869184);
        assert_eq!(s.state(), "Running");
        assert_eq!((s.online, s.max), (2, 10));
        assert!((s.mem_percent - 25.0).abs() < 0.01);
        assert_eq!(s.started, "up 1h 01m");
        let c = stats_from(&serde_json::json!({ "state": "crashed" }), 0);
        assert_eq!(c.state(), "Crashed");
    }

    /// A start or stop under way comes across as the panel sends it; an
    /// older panel's `boot` still shows as a start.
    #[test]
    fn progress_from_summary() {
        let p = crate::hosting::progress::Progress { percent: 45, label: "Loading 40 mods".into(), restarting: true, ..Default::default() };
        let f = crate::hosting::progress::Finished { kind: crate::hosting::progress::ProgressKind::Stop, secs: 8, ago_secs: 2, restarting: false };
        let v = serde_json::json!({ "state": "starting", "progress": p, "finished": f });
        let s = stats_from(&v, 0);
        assert_eq!(s.progress.as_ref().unwrap().pill(), "Restarting 45%");
        assert_eq!(s.finished.unwrap().text(), "Stopped in 8s");
        let old = serde_json::json!({ "state": "starting", "boot": { "percent": 31, "label": "Preparing mods", "elapsed_secs": 20, "left_secs": 60, "steps": [] } });
        let s = stats_from(&old, 0);
        assert_eq!((s.progress.as_ref().unwrap().percent, s.progress.unwrap().short.as_str()), (31, "~1m left"));
        let st = stats_from(&serde_json::json!({ "state": "stopping" }), 0);
        assert_eq!(st.state(), "Stopping");
    }
}
