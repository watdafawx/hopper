//! Hand-written declarations for the parts of the SDK's C API (`cdiscord.h`,
//! SDK 1.11.24259) Hopper uses, loaded with libloading so the DLL stays
//! optional. Taken from the spike in X:\Dev\discord-sdk\spike, which ran them
//! against two real accounts.
//!
//! Every SDK object is `struct { void* opaque; }`, so one `H` type stands in
//! for all of them. Ownership (from the C++ wrapper `discordpp.h`): strings
//! and spans the SDK returns are freed with `Discord_Free`; handles returned
//! through out-params, and the ClientResult / ActivityInvite passed into
//! callbacks, are ours to drop; strings passed into callbacks are ours to free.
#![allow(non_snake_case)]

use std::ffi::c_void;
use std::path::Path;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct H {
    pub opaque: *mut c_void,
}
impl H {
    pub const fn null() -> H {
        H { opaque: std::ptr::null_mut() }
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DString {
    pub ptr: *mut u8,
    pub size: usize,
}
impl DString {
    pub const fn empty() -> DString {
        DString { ptr: std::ptr::null_mut(), size: 0 }
    }
    /// Borrowed view of a Rust str; the SDK copies inputs.
    pub fn from_str(s: &str) -> DString {
        DString { ptr: s.as_ptr() as *mut u8, size: s.len() }
    }
}

#[repr(C)]
pub struct Span {
    pub ptr: *mut H,
    pub size: usize,
}

pub type Ud = *mut c_void;
pub type FreeFn = unsafe extern "C" fn(Ud);
pub type StatusCb = unsafe extern "C" fn(i32, i32, i32, Ud);
pub type AuthCb = unsafe extern "C" fn(*mut H, DString, DString, Ud);
pub type TokenCb = unsafe extern "C" fn(*mut H, DString, DString, i32, i32, DString, Ud);
pub type ResultCb = unsafe extern "C" fn(*mut H, Ud);
pub type InviteCb = unsafe extern "C" fn(*mut H, Ud);
pub type JoinCb = unsafe extern "C" fn(DString, Ud);
pub type AcceptCb = unsafe extern "C" fn(*mut H, DString, Ud);
pub type IdCb = unsafe extern "C" fn(u64, Ud);
pub type RelCb = unsafe extern "C" fn(u64, bool, Ud);
pub type VoidCb = unsafe extern "C" fn(Ud);

// Enum values used (all C enums are int-sized: they carry a 0x7FFFFFFF member).
pub const TOKEN_BEARER: i32 = 1;
pub const ACTIVITY_PLAYING: i32 = 0;
pub const PARTY_PRIVATE: i32 = 0;
pub const PLATFORM_DESKTOP: i32 = 1;
pub const RELATIONSHIP_FRIEND: i32 = 1;
// Discord_StatusType: Online 0, Offline 1, Blocked 2, Idle 3, Dnd 4, Invisible 5, Streaming 6.
pub const PRESENCE_ONLINE: [i32; 4] = [0, 3, 4, 6];
// Discord_ErrorType: HTTPError 2, Aborted 7, AuthorizationFailed 8.
pub const ERROR_HTTP: i32 = 2;
pub const ERROR_ABORTED: i32 = 7;
pub const ERROR_AUTHORIZATION: i32 = 8;

macro_rules! api {
    ($($name:ident : fn($($arg:ty),*) $(-> $ret:ty)?;)*) => {
        pub struct Api {
            _lib: libloading::Library,
            $(pub $name: unsafe extern "C" fn($($arg),*) $(-> $ret)?,)*
        }
        impl Api {
            /// Safety: `path` must be the Discord Social SDK whose C API matches these declarations.
            pub unsafe fn load(path: &Path) -> Result<Api, String> {
                let lib = unsafe { libloading::Library::new(path) }.map_err(|e| e.to_string())?;
                $(
                    let $name = *unsafe {
                        lib.get::<unsafe extern "C" fn($($arg),*) $(-> $ret)?>(
                            concat!("Discord_", stringify!($name), "\0").as_bytes(),
                        )
                    }
                    .map_err(|e| format!("Discord_{}: {e}", stringify!($name)))?;
                )*
                Ok(Api { _lib: lib, $($name,)* })
            }
        }
    };
}

api! {
    Free: fn(*mut c_void);
    RunCallbacks: fn();

    ClientResult_Drop: fn(*mut H);
    ClientResult_ToString: fn(*mut H, *mut DString);
    ClientResult_Successful: fn(*mut H) -> bool;
    ClientResult_Error: fn(*mut H, *mut DString);
    ClientResult_Type: fn(*mut H) -> i32;
    ClientResult_Status: fn(*mut H) -> i32;

    Client_Init: fn(*mut H);
    Client_Drop: fn(*mut H);
    Client_SetApplicationId: fn(*mut H, u64);
    Client_SetStatusChangedCallback: fn(*mut H, StatusCb, FreeFn, Ud);
    Client_ErrorToString: fn(i32, *mut DString);
    Client_Connect: fn(*mut H);
    Client_Disconnect: fn(*mut H);
    Client_GetStatus: fn(*mut H) -> i32;
    Client_GetCurrentUserV2: fn(*mut H, *mut H) -> bool;
    Client_GetUser: fn(*mut H, u64, *mut H) -> bool;

    // Auth (PKCE via the SDK)
    Client_CreateAuthorizationCodeVerifier: fn(*mut H, *mut H);
    AuthorizationCodeVerifier_Drop: fn(*mut H);
    AuthorizationCodeVerifier_Challenge: fn(*mut H, *mut H);
    AuthorizationCodeVerifier_Verifier: fn(*mut H, *mut DString);
    AuthorizationCodeChallenge_Drop: fn(*mut H);
    AuthorizationArgs_Init: fn(*mut H);
    AuthorizationArgs_Drop: fn(*mut H);
    AuthorizationArgs_SetClientId: fn(*mut H, u64);
    AuthorizationArgs_SetScopes: fn(*mut H, DString);
    AuthorizationArgs_SetCodeChallenge: fn(*mut H, *mut H);
    Client_Authorize: fn(*mut H, *mut H, AuthCb, FreeFn, Ud);
    Client_AbortAuthorize: fn(*mut H);
    Client_GetToken: fn(*mut H, u64, DString, DString, DString, TokenCb, FreeFn, Ud);
    Client_RefreshToken: fn(*mut H, u64, DString, TokenCb, FreeFn, Ud);
    Client_RevokeToken: fn(*mut H, u64, DString, ResultCb, FreeFn, Ud);
    Client_UpdateToken: fn(*mut H, i32, DString, ResultCb, FreeFn, Ud);
    Client_SetTokenExpirationCallback: fn(*mut H, VoidCb, FreeFn, Ud);

    // Relationships / users
    Client_GetRelationships: fn(*mut H, *mut Span);
    RelationshipHandle_Drop: fn(*mut H);
    RelationshipHandle_DiscordRelationshipType: fn(*mut H) -> i32;
    RelationshipHandle_GameRelationshipType: fn(*mut H) -> i32;
    RelationshipHandle_User: fn(*mut H, *mut H) -> bool;
    UserHandle_Drop: fn(*mut H);
    UserHandle_Username: fn(*mut H, *mut DString);
    UserHandle_DisplayName: fn(*mut H, *mut DString);
    UserHandle_Id: fn(*mut H) -> u64;
    UserHandle_Status: fn(*mut H) -> i32;
    Client_SetRelationshipCreatedCallback: fn(*mut H, RelCb, FreeFn, Ud);
    Client_SetRelationshipDeletedCallback: fn(*mut H, RelCb, FreeFn, Ud);
    Client_SetUserUpdatedCallback: fn(*mut H, IdCb, FreeFn, Ud);

    // Rich presence
    Activity_Init: fn(*mut H);
    Activity_Drop: fn(*mut H);
    Activity_SetName: fn(*mut H, DString);
    Activity_SetType: fn(*mut H, i32);
    Activity_SetState: fn(*mut H, *mut DString);
    Activity_SetDetails: fn(*mut H, *mut DString);
    Activity_SetParty: fn(*mut H, *mut H);
    Activity_SetSecrets: fn(*mut H, *mut H);
    Activity_SetSupportedPlatforms: fn(*mut H, i32);
    ActivityParty_Init: fn(*mut H);
    ActivityParty_Drop: fn(*mut H);
    ActivityParty_SetId: fn(*mut H, DString);
    ActivityParty_SetCurrentSize: fn(*mut H, i32);
    ActivityParty_SetMaxSize: fn(*mut H, i32);
    ActivityParty_SetPrivacy: fn(*mut H, i32);
    ActivitySecrets_Init: fn(*mut H);
    ActivitySecrets_Drop: fn(*mut H);
    ActivitySecrets_SetJoin: fn(*mut H, DString);
    Client_UpdateRichPresence: fn(*mut H, *mut H, ResultCb, FreeFn, Ud);
    Client_ClearRichPresence: fn(*mut H);
    Client_RegisterLaunchCommand: fn(*mut H, u64, DString) -> bool;

    // Invites
    Client_SendActivityInvite: fn(*mut H, u64, DString, ResultCb, FreeFn, Ud);
    Client_SetActivityInviteCreatedCallback: fn(*mut H, InviteCb, FreeFn, Ud);
    Client_SetActivityInviteUpdatedCallback: fn(*mut H, InviteCb, FreeFn, Ud);
    Client_SetActivityJoinCallback: fn(*mut H, JoinCb, FreeFn, Ud);
    Client_AcceptActivityInvite: fn(*mut H, *mut H, AcceptCb, FreeFn, Ud);
    ActivityInvite_Init: fn(*mut H);
    ActivityInvite_Drop: fn(*mut H);
    ActivityInvite_SenderId: fn(*mut H) -> u64;
    ActivityInvite_SetSenderId: fn(*mut H, u64);
    ActivityInvite_ChannelId: fn(*mut H) -> u64;
    ActivityInvite_SetChannelId: fn(*mut H, u64);
    ActivityInvite_MessageId: fn(*mut H) -> u64;
    ActivityInvite_SetMessageId: fn(*mut H, u64);
    ActivityInvite_Type: fn(*mut H) -> i32;
    ActivityInvite_SetType: fn(*mut H, i32);
    ActivityInvite_ApplicationId: fn(*mut H) -> u64;
    ActivityInvite_SetApplicationId: fn(*mut H, u64);
    ActivityInvite_ParentApplicationId: fn(*mut H) -> u64;
    ActivityInvite_SetParentApplicationId: fn(*mut H, u64);
    ActivityInvite_PartyId: fn(*mut H, *mut DString);
    ActivityInvite_SetPartyId: fn(*mut H, DString);
    ActivityInvite_SessionId: fn(*mut H, *mut DString);
    ActivityInvite_SetSessionId: fn(*mut H, DString);
    ActivityInvite_IsValid: fn(*mut H) -> bool;
    ActivityInvite_SetIsValid: fn(*mut H, bool);
}
