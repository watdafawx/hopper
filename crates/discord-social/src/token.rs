//! The linked account's tokens and where they are kept (the OS credential
//! store, never settings.json).

use serde::{Deserialize, Serialize};

/// Refresh this long before the access token runs out, so a connect never
/// starts with a token that dies a moment later.
const REFRESH_MARGIN_SECS: u64 = 3600;

/// The tokens Discord gave for the linked account. `Debug` hides both tokens:
/// they are secrets and must never reach a log.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TokenRecord {
    pub access: String,
    pub refresh: String,
    /// Unix seconds when `access` stops working.
    pub expires_at: u64,
    pub scopes: String,
}

impl std::fmt::Debug for TokenRecord {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TokenRecord")
            .field("access", &"<hidden>")
            .field("refresh", &"<hidden>")
            .field("expires_at", &self.expires_at)
            .field("scopes", &self.scopes)
            .finish()
    }
}

impl TokenRecord {
    /// From a token exchange: `expires_in` seconds counted from `now`.
    pub fn new(access: String, refresh: String, expires_in: i32, scopes: String, now: u64) -> Self {
        Self { access, refresh, expires_at: now + expires_in.max(0) as u64, scopes }
    }

    /// The access token is gone or nearly so: refresh before using it.
    pub fn needs_refresh(&self, now: u64) -> bool {
        now + REFRESH_MARGIN_SECS >= self.expires_at
    }
}

pub(crate) fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Where the worker keeps the tokens; tests use an in-memory one.
pub(crate) trait TokenStore {
    fn load(&self) -> Result<Option<TokenRecord>, String>;
    fn save(&self, token: &TokenRecord) -> Result<(), String>;
    fn delete(&self) -> Result<(), String>;
}

/// The credential entry's user name: plain `token` for a normal install (so
/// links made before stay), and one per data folder for a copy started with
/// `HOPPER_DATA_DIR`, so two test copies never share or delete one sign-in.
pub(crate) fn keyring_user(data_dir: Option<&str>) -> String {
    let dir = data_dir.map(|d| d.trim().trim_end_matches(['\\', '/']).to_lowercase()).filter(|d| !d.is_empty());
    match dir {
        None => "token".into(),
        // Windows paths ignore case; a short hash keeps the path itself out
        // of Credential Manager.
        Some(d) => format!("token:{:016x}", d.bytes().fold(0xcbf2_9ce4_8422_2325u64, |h, b| (h ^ u64::from(b)).wrapping_mul(0x100_0000_01b3))),
    }
}

/// Windows Credential Manager, one entry holding the record as JSON.
#[cfg(windows)]
pub(crate) struct KeyringStore {
    /// From [`keyring_user`].
    pub user: String,
}

#[cfg(windows)]
impl KeyringStore {
    const SERVICE: &'static str = "hopper-discord";

    fn entry(&self) -> Result<keyring::Entry, String> {
        keyring::Entry::new(Self::SERVICE, &self.user).map_err(|e| format!("Credential Manager: {e}"))
    }
}

#[cfg(windows)]
impl TokenStore for KeyringStore {
    fn load(&self) -> Result<Option<TokenRecord>, String> {
        match self.entry()?.get_password() {
            Ok(json) => serde_json::from_str(&json)
                .map(Some)
                // serde's message can quote the input; keep it out of the error.
                .map_err(|_| "The saved Discord sign-in can't be read; link Discord again.".to_string()),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(e) => Err(format!("Credential Manager: {e}")),
        }
    }

    fn save(&self, token: &TokenRecord) -> Result<(), String> {
        let json = serde_json::to_string(token).map_err(|e| e.to_string())?;
        self.entry()?.set_password(&json).map_err(|e| format!("Credential Manager: {e}"))
    }

    fn delete(&self) -> Result<(), String> {
        match self.entry()?.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(e) => Err(format!("Credential Manager: {e}")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> TokenRecord {
        TokenRecord::new("ACCESS-SECRET-123".into(), "REFRESH-SECRET-456".into(), 604800, "openid".into(), 1000)
    }

    #[test]
    fn debug_hides_tokens() {
        let s = format!("{:?}", sample());
        assert!(!s.contains("ACCESS-SECRET"), "{s}");
        assert!(!s.contains("REFRESH-SECRET"), "{s}");
        assert!(s.contains("605800"), "{s}");
    }

    #[test]
    fn json_round_trip() {
        let t = sample();
        let json = serde_json::to_string(&t).unwrap();
        assert_eq!(serde_json::from_str::<TokenRecord>(&json).unwrap(), t);
    }

    #[test]
    fn refresh_an_hour_before_expiry() {
        let t = sample(); // expires at 605800
        assert!(!t.needs_refresh(1000));
        assert!(!t.needs_refresh(605800 - 3601));
        assert!(t.needs_refresh(605800 - 3600));
        assert!(t.needs_refresh(700000));
    }

    #[test]
    fn each_data_folder_gets_its_own_sign_in() {
        // A normal install keeps the entry links were saved under before.
        assert_eq!(keyring_user(None), "token");
        assert_eq!(keyring_user(Some("  ")), "token");
        let a = keyring_user(Some(r"C:\Temp\hv-a"));
        assert!(a.starts_with("token:") && a.len() == "token:".len() + 16, "{a}");
        assert!(!a.contains("hv-a"), "the path stays out of the entry: {a}");
        // The same folder however it's written; another folder, another entry.
        assert_eq!(keyring_user(Some(r"c:\temp\HV-A\")), a);
        assert_ne!(keyring_user(Some(r"C:\Temp\hv-b")), a);
    }

    #[test]
    fn negative_lifetime_counts_as_expired() {
        let t = TokenRecord::new("a".into(), "r".into(), -5, String::new(), 50);
        assert!(t.needs_refresh(50));
    }
}
