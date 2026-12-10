//! The real [`Backend`]: the SDK's C API through [`ffi`]. Everything here runs
//! on the worker thread; SDK callbacks only fire inside `RunCallbacks` there.

use crate::ffi::*;
use crate::token::{TokenRecord, now};
use crate::worker::{AuthCode, Backend, ErrorKind, Raw, SDK_DISCONNECTED, SdkError};
use crate::{Friend, Invite, LoadError, Presence, User};
use std::path::Path;
use std::ptr::null_mut;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

/// The SDK's functions, loaded once per process. The DLL stays loaded for the
/// life of the process: callbacks the SDK still holds must never point at
/// unloaded code.
static API: OnceLock<Api> = OnceLock::new();
/// What callbacks reported since the last pump. A static because SDK
/// callbacks are plain C functions; the user-data pointer stays unused.
static QUEUE: Mutex<Vec<Raw>> = Mutex::new(Vec::new());

/// How long dropping the client waits for the SDK to say it's disconnected.
const DISCONNECT_WAIT: Duration = Duration::from_secs(2);

pub(crate) fn load_api(path: &Path) -> Result<(), LoadError> {
    if API.get().is_some() {
        return Ok(());
    }
    if !path.is_file() {
        return Err(LoadError::Missing);
    }
    // Safety: the file is Discord's SDK DLL that Hopper ships beside itself.
    let api = unsafe { Api::load(path) }.map_err(LoadError::Failed)?;
    let _ = API.set(api);
    Ok(())
}

fn api() -> &'static Api {
    API.get().expect("load_api runs before the worker starts")
}

fn push(raw: Raw) {
    QUEUE.lock().unwrap_or_else(|e| e.into_inner()).push(raw);
}

// ---------- string / handle helpers ----------

/// Copies an SDK-owned string and frees it.
unsafe fn take(s: DString) -> String {
    if s.ptr.is_null() {
        return String::new();
    }
    let v = String::from_utf8_lossy(unsafe { std::slice::from_raw_parts(s.ptr, s.size) }).into_owned();
    unsafe { (api().Free)(s.ptr as *mut _) };
    v
}

/// Calls a string getter on handle `h`.
unsafe fn get(f: unsafe extern "C" fn(*mut H, *mut DString), h: *mut H) -> String {
    let mut s = DString::empty();
    unsafe {
        f(h, &mut s);
        take(s)
    }
}

/// A callback's ClientResult as Ok or what went wrong; drops it.
unsafe fn result(r: *mut H) -> Result<(), SdkError> {
    let a = api();
    unsafe {
        let out = if (a.ClientResult_Successful)(r) {
            Ok(())
        } else {
            let e = get(a.ClientResult_Error, r);
            let text = if e.is_empty() { get(a.ClientResult_ToString, r) } else { e };
            let ty = (a.ClientResult_Type)(r);
            // A refused token answers 400 (invalid_grant), 401 or 403.
            let refused = ty == ERROR_AUTHORIZATION
                || (ty == ERROR_HTTP && matches!((a.ClientResult_Status)(r), 400 | 401 | 403));
            let kind = if ty == ERROR_ABORTED {
                ErrorKind::Aborted
            } else if refused {
                ErrorKind::Refused
            } else {
                ErrorKind::Other
            };
            Err(SdkError { kind, text })
        };
        (a.ClientResult_Drop)(r);
        out
    }
}

unsafe fn user_of(u: *mut H) -> User {
    let a = api();
    unsafe {
        User {
            id: (a.UserHandle_Id)(u),
            username: get(a.UserHandle_Username, u),
            display: get(a.UserHandle_DisplayName, u),
        }
    }
}

unsafe fn invite_of(inv: *mut H) -> Invite {
    let a = api();
    unsafe {
        Invite {
            sender_id: (a.ActivityInvite_SenderId)(inv),
            channel_id: (a.ActivityInvite_ChannelId)(inv),
            message_id: (a.ActivityInvite_MessageId)(inv),
            application_id: (a.ActivityInvite_ApplicationId)(inv),
            parent_application_id: (a.ActivityInvite_ParentApplicationId)(inv),
            party_id: get(a.ActivityInvite_PartyId, inv),
            session_id: get(a.ActivityInvite_SessionId, inv),
            valid: (a.ActivityInvite_IsValid)(inv),
            kind: (a.ActivityInvite_Type)(inv),
        }
    }
}

// ---------- callbacks (run inside RunCallbacks on the worker thread) ----------

unsafe extern "C" fn noop_free(_: Ud) {}

unsafe extern "C" fn on_status(status: i32, error: i32, detail: i32, _: Ud) {
    let error = if error == 0 {
        String::new()
    } else {
        let mut s = DString::empty();
        let name = unsafe {
            (api().Client_ErrorToString)(error, &mut s);
            take(s)
        };
        format!("{name} ({detail})")
    };
    push(Raw::Status { status, error, detail });
}

unsafe extern "C" fn on_auth(r: *mut H, code: DString, redirect: DString, _: Ud) {
    let (res, code, redirect) = unsafe { (result(r), take(code), take(redirect)) };
    push(Raw::Authorized(res.map(|()| AuthCode { code, redirect })));
}

unsafe extern "C" fn on_token(
    r: *mut H,
    access: DString,
    refresh: DString,
    _ty: i32,
    expires_in: i32,
    scopes: DString,
    _: Ud,
) {
    let (res, access, refresh, scopes) = unsafe { (result(r), take(access), take(refresh), take(scopes)) };
    push(Raw::Token(res.map(|()| TokenRecord::new(access, refresh, expires_in, scopes, now()))));
}

unsafe extern "C" fn on_token_set(r: *mut H, _: Ud) {
    push(Raw::TokenSet(unsafe { result(r) }));
}

unsafe extern "C" fn on_done(r: *mut H, _: Ud) {
    push(Raw::Done(unsafe { result(r) }));
}

unsafe extern "C" fn on_token_expiring(_: Ud) {
    push(Raw::TokenExpiring);
}

unsafe extern "C" fn on_relationship(_: u64, _: bool, _: Ud) {
    push(Raw::FriendsChanged);
}

unsafe extern "C" fn on_user_updated(_: u64, _: Ud) {
    push(Raw::FriendsChanged);
}

unsafe extern "C" fn on_invite_created(inv: *mut H, _: Ud) {
    let invite = unsafe {
        let i = invite_of(inv);
        (api().ActivityInvite_Drop)(inv);
        i
    };
    push(Raw::InviteCreated(invite));
}

unsafe extern "C" fn on_invite_updated(inv: *mut H, _: Ud) {
    let invite = unsafe {
        let i = invite_of(inv);
        (api().ActivityInvite_Drop)(inv);
        i
    };
    push(Raw::InviteUpdated(invite));
}

unsafe extern "C" fn on_accept(r: *mut H, secret: DString, _: Ud) {
    let (res, secret) = unsafe { (result(r), take(secret)) };
    push(Raw::Join(res.map(|()| secret)));
}

unsafe extern "C" fn on_join(secret: DString, _: Ud) {
    push(Raw::Join(Ok(unsafe { take(secret) })));
}

// ---------- the backend ----------

pub(crate) struct SdkBackend {
    /// Boxed so its address stays put: the SDK keeps a pointer to it.
    client: Box<H>,
    app_id: u64,
    /// The PKCE verifier of the sign-in running now; GetToken needs it.
    verifier: Option<String>,
}

impl SdkBackend {
    pub(crate) fn new(app_id: u64) -> Self {
        let a = api();
        let mut client = Box::new(H::null());
        let c: *mut H = &mut *client;
        unsafe {
            (a.Client_Init)(c);
            (a.Client_SetApplicationId)(c, app_id);
            (a.Client_SetStatusChangedCallback)(c, on_status, noop_free, null_mut());
            (a.Client_SetTokenExpirationCallback)(c, on_token_expiring, noop_free, null_mut());
            (a.Client_SetRelationshipCreatedCallback)(c, on_relationship, noop_free, null_mut());
            (a.Client_SetRelationshipDeletedCallback)(c, on_relationship, noop_free, null_mut());
            (a.Client_SetUserUpdatedCallback)(c, on_user_updated, noop_free, null_mut());
            (a.Client_SetActivityInviteCreatedCallback)(c, on_invite_created, noop_free, null_mut());
            (a.Client_SetActivityInviteUpdatedCallback)(c, on_invite_updated, noop_free, null_mut());
            (a.Client_SetActivityJoinCallback)(c, on_join, noop_free, null_mut());
        }
        Self { client, app_id, verifier: None }
    }

    fn c(&mut self) -> *mut H {
        &mut *self.client
    }
}

impl Drop for SdkBackend {
    fn drop(&mut self) {
        let a = api();
        let c = self.c();
        unsafe {
            if (a.Client_GetStatus)(c) != SDK_DISCONNECTED {
                (a.Client_Disconnect)(c);
                // Give the SDK a moment to close cleanly; it is dropped either way.
                let deadline = Instant::now() + DISCONNECT_WAIT;
                while (a.Client_GetStatus)(c) != SDK_DISCONNECTED && Instant::now() < deadline {
                    (a.RunCallbacks)();
                    std::thread::sleep(Duration::from_millis(10)); // pump interval, not a wait
                }
            }
            (a.Client_Drop)(c);
        }
        // Nobody reads what came in after the worker stopped.
        QUEUE.lock().unwrap_or_else(|e| e.into_inner()).clear();
    }
}

impl Backend for SdkBackend {
    fn run_callbacks(&mut self) -> Vec<Raw> {
        unsafe { (api().RunCallbacks)() };
        std::mem::take(&mut *QUEUE.lock().unwrap_or_else(|e| e.into_inner()))
    }

    fn authorize(&mut self, scopes: &str) {
        let a = api();
        let c = self.c();
        unsafe {
            let (mut v, mut ch, mut args) = (H::null(), H::null(), H::null());
            (a.Client_CreateAuthorizationCodeVerifier)(c, &mut v);
            (a.AuthorizationCodeVerifier_Challenge)(&mut v, &mut ch);
            self.verifier = Some(get(a.AuthorizationCodeVerifier_Verifier, &mut v));
            (a.AuthorizationArgs_Init)(&mut args);
            (a.AuthorizationArgs_SetClientId)(&mut args, self.app_id);
            (a.AuthorizationArgs_SetScopes)(&mut args, DString::from_str(scopes));
            (a.AuthorizationArgs_SetCodeChallenge)(&mut args, &mut ch);
            // Opens the Discord app's prompt, or the browser when the app isn't running.
            (a.Client_Authorize)(c, &mut args, on_auth, noop_free, null_mut());
            (a.AuthorizationArgs_Drop)(&mut args);
            (a.AuthorizationCodeChallenge_Drop)(&mut ch);
            (a.AuthorizationCodeVerifier_Drop)(&mut v);
        }
    }

    fn abort_authorize(&mut self) {
        self.verifier = None;
        unsafe { (api().Client_AbortAuthorize)(self.c()) };
    }

    fn get_token(&mut self, code: &AuthCode) {
        let verifier = self.verifier.take().unwrap_or_default();
        let (app_id, c) = (self.app_id, self.c());
        unsafe {
            (api().Client_GetToken)(
                c,
                app_id,
                DString::from_str(&code.code),
                DString::from_str(&verifier),
                DString::from_str(&code.redirect),
                on_token,
                noop_free,
                null_mut(),
            )
        };
    }

    fn refresh_token(&mut self, refresh: &str) {
        let (app_id, c) = (self.app_id, self.c());
        unsafe { (api().Client_RefreshToken)(c, app_id, DString::from_str(refresh), on_token, noop_free, null_mut()) };
    }

    fn revoke_token(&mut self, token: &str) {
        let (app_id, c) = (self.app_id, self.c());
        unsafe { (api().Client_RevokeToken)(c, app_id, DString::from_str(token), on_done, noop_free, null_mut()) };
    }

    fn update_token(&mut self, access: &str) {
        let c = self.c();
        unsafe {
            (api().Client_UpdateToken)(c, TOKEN_BEARER, DString::from_str(access), on_token_set, noop_free, null_mut())
        };
    }

    fn connect(&mut self) {
        unsafe { (api().Client_Connect)(self.c()) };
    }

    fn disconnect(&mut self) {
        unsafe { (api().Client_Disconnect)(self.c()) };
    }

    fn current_user(&mut self) -> Option<User> {
        let a = api();
        let mut u = H::null();
        unsafe {
            if !(a.Client_GetCurrentUserV2)(self.c(), &mut u) {
                return None;
            }
            let user = user_of(&mut u);
            (a.UserHandle_Drop)(&mut u);
            Some(user)
        }
    }

    fn user(&mut self, id: u64) -> Option<User> {
        let a = api();
        let mut u = H::null();
        unsafe {
            if !(a.Client_GetUser)(self.c(), id, &mut u) {
                return None;
            }
            let user = user_of(&mut u);
            (a.UserHandle_Drop)(&mut u);
            Some(user)
        }
    }

    fn friends(&mut self) -> Vec<Friend> {
        let a = api();
        let mut out = Vec::new();
        unsafe {
            let mut span = Span { ptr: null_mut(), size: 0 };
            (a.Client_GetRelationships)(self.c(), &mut span);
            for i in 0..span.size {
                let r = span.ptr.add(i);
                let discord_friend = (a.RelationshipHandle_DiscordRelationshipType)(r) == RELATIONSHIP_FRIEND;
                let game_friend = (a.RelationshipHandle_GameRelationshipType)(r) == RELATIONSHIP_FRIEND;
                let mut u = H::null();
                // Blocked and pending people aren't friends; a row without a user has no name to show.
                if (discord_friend || game_friend) && (a.RelationshipHandle_User)(r, &mut u) {
                    let user = user_of(&mut u);
                    let online = PRESENCE_ONLINE.contains(&(a.UserHandle_Status)(&mut u));
                    (a.UserHandle_Drop)(&mut u);
                    out.push(Friend {
                        id: user.id,
                        username: user.username,
                        display: user.display,
                        online,
                        discord_friend,
                        game_friend,
                    });
                }
                (a.RelationshipHandle_Drop)(r);
            }
            if !span.ptr.is_null() {
                (a.Free)(span.ptr as *mut _);
            }
        }
        out
    }

    fn set_presence(&mut self, p: &Presence) {
        let a = api();
        let c = self.c();
        unsafe {
            let mut act = H::null();
            (a.Activity_Init)(&mut act);
            (a.Activity_SetName)(&mut act, DString::from_str("Hopper"));
            (a.Activity_SetType)(&mut act, ACTIVITY_PLAYING);
            if let Some(s) = &p.state {
                (a.Activity_SetState)(&mut act, &mut DString::from_str(s));
            }
            if let Some(d) = &p.details {
                (a.Activity_SetDetails)(&mut act, &mut DString::from_str(d));
            }
            if let Some(party) = &p.party {
                let mut h = H::null();
                (a.ActivityParty_Init)(&mut h);
                (a.ActivityParty_SetId)(&mut h, DString::from_str(&party.id));
                (a.ActivityParty_SetCurrentSize)(&mut h, party.size.min(i32::MAX as u32) as i32);
                (a.ActivityParty_SetMaxSize)(&mut h, party.max.min(i32::MAX as u32) as i32);
                (a.ActivityParty_SetPrivacy)(&mut h, PARTY_PRIVATE);
                (a.Activity_SetParty)(&mut act, &mut h);
                (a.ActivityParty_Drop)(&mut h);
            }
            if let Some(secret) = &p.join_secret {
                let mut h = H::null();
                (a.ActivitySecrets_Init)(&mut h);
                (a.ActivitySecrets_SetJoin)(&mut h, DString::from_str(secret));
                (a.Activity_SetSecrets)(&mut act, &mut h);
                (a.ActivitySecrets_Drop)(&mut h);
            }
            // Desktop only: Join in Discord launches Hopper on a PC.
            (a.Activity_SetSupportedPlatforms)(&mut act, PLATFORM_DESKTOP);
            (a.Client_UpdateRichPresence)(c, &mut act, on_done, noop_free, null_mut());
            (a.Activity_Drop)(&mut act);
        }
    }

    fn clear_presence(&mut self) {
        unsafe { (api().Client_ClearRichPresence)(self.c()) };
    }

    fn send_invite(&mut self, user_id: u64, message: &str) {
        let c = self.c();
        unsafe {
            (api().Client_SendActivityInvite)(c, user_id, DString::from_str(message), on_done, noop_free, null_mut())
        };
    }

    fn accept_invite(&mut self, i: &Invite) {
        let a = api();
        let c = self.c();
        unsafe {
            // Rebuilt from its fields, so the UI never holds an SDK handle.
            let mut h = H::null();
            (a.ActivityInvite_Init)(&mut h);
            (a.ActivityInvite_SetSenderId)(&mut h, i.sender_id);
            (a.ActivityInvite_SetChannelId)(&mut h, i.channel_id);
            (a.ActivityInvite_SetMessageId)(&mut h, i.message_id);
            (a.ActivityInvite_SetType)(&mut h, i.kind);
            (a.ActivityInvite_SetApplicationId)(&mut h, i.application_id);
            (a.ActivityInvite_SetParentApplicationId)(&mut h, i.parent_application_id);
            (a.ActivityInvite_SetPartyId)(&mut h, DString::from_str(&i.party_id));
            (a.ActivityInvite_SetSessionId)(&mut h, DString::from_str(&i.session_id));
            (a.ActivityInvite_SetIsValid)(&mut h, i.valid);
            (a.Client_AcceptActivityInvite)(c, &mut h, on_accept, noop_free, null_mut());
            (a.ActivityInvite_Drop)(&mut h);
        }
    }

    fn register_launch_command(&mut self, command: &str) -> bool {
        let (app_id, c) = (self.app_id, self.c());
        unsafe { (api().Client_RegisterLaunchCommand)(c, app_id, DString::from_str(command)) }
    }
}
