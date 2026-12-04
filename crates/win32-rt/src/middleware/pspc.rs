//! Signed-out hooks for the PlayStation PC SDK 3.50 ABI.
//!
//! The loader maps the original verified PE and substitutes only these
//! entry points at import and GetProcAddress resolution. The controller
//! driver and platform check run as guest code. There is no account, RPC
//! server, overlay, or telemetry transport in the offline session.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

pub static HOOKS: &[crate::Export] = crate::exports![
    scePsPcHookApiCall,
    scePsPcInitializeInternal,
    scePsPcTerminate,
    scePsPcSetDeviceDataCollectionSetting,
    sceCommonDialogInitialize,
    sceCommonDialogIsUsed,
    sceNpRegisterStateCallbackA,
    sceNpUnregisterStateCallbackA,
    sceNpCheckCallback,
    sceNpGetState,
    sceUserServiceLoadLastSignInUser,
    sceSigninDialogInitialize,
    sceSigninDialogOpen,
    sceSigninDialogGetStatus,
    sceSigninDialogUpdateStatus,
    sceSigninDialogGetResult,
    sceSigninDialogTerminate,
];

// The dispatch library returns SDK_UNAVAILABLE for an absent optional API.
const SDK_INVALID_ARGUMENT: i32 = 0x8a800104u32 as i32;
const SDK_FAILED: i32 = 0x8a800106u32 as i32;
const SDK_UNAVAILABLE: i32 = 0x8a80010eu32 as i32;
const NP_NOT_INITIALIZED: i32 = 0x80550002u32 as i32;
const NP_INVALID_ARGUMENT: i32 = 0x80550003u32 as i32;
const NP_NO_USER: i32 = 0x80550007u32 as i32;
const NP_ALREADY_REGISTERED: i32 = 0x80550008u32 as i32;
const NP_NOT_REGISTERED: i32 = 0x80550009u32 as i32;
const NP_INVALID_ID: i32 = 0x80550015u32 as i32;
const NP_CALLBACK_LIMIT: i32 = 0x8055001du32 as i32;
const DIALOG_ALREADY_INITIALIZED: i32 = 0x80b80002u32 as i32;
const SIGNIN_NOT_INITIALIZED: i32 = 0x80b80003u32 as i32;
const SIGNIN_ALREADY_INITIALIZED: i32 = 0x80b80004u32 as i32;
const SIGNIN_NO_RESULT: i32 = 0x80b80005u32 as i32;
const DIALOG_NULL: i32 = 0x80b8000du32 as i32;

#[derive(Default)]
enum SignIn {
    #[default]
    Closed,
    Ready,
    Dialog(Arc<AtomicBool>),
}

#[derive(Default)]
struct Session {
    common_dialog: bool,
    signin_dialog: SignIn,
    // This preference is local to the session. Neither value sends data.
    collection: Option<i32>,
    // Win64 guest callback and its opaque context. IDs are one-based.
    callbacks: [Option<(usize, usize)>; 8],
}

static SESSION: Mutex<Option<Session>> = Mutex::new(None);

// The dispatch library calls this diagnostic hook before each API, even
// when no observer is installed. Use the host trace subscriber as the observer.
unsafe extern "win64" fn scePsPcHookApiCall(name: *const u8) {
    if log::log_enabled!(log::Level::Trace) && !name.is_null() {
        let api = crate::strings::read_ansi_z(name, 128);
        log::trace!("PlayStation PC call {api}");
    }
}

unsafe extern "win64" fn scePsPcInitializeInternal(options: *const u8, title: *const u8) -> i32 {
    // The 3.50 dispatch library passes the option vector and opaque title
    // metadata separately. The offline provider does not retain guest pointers
    // to either block, install a crash reporter, or inspect account material.
    if options.is_null() || title.is_null() {
        return SDK_INVALID_ARGUMENT;
    }
    let entries = options.cast::<*const u8>().read_unaligned();
    let count = options.add(8).cast::<u32>().read_unaligned();
    if count != 0 && entries.is_null() {
        return SDK_INVALID_ARGUMENT;
    }
    let mut current = SESSION.lock().unwrap();
    if current.is_some() {
        return SDK_FAILED;
    }
    *current = Some(Session::default());
    log::info!(
        "PlayStation PC SDK initialized in offline mode (signed out, no overlay or telemetry)"
    );
    0
}

unsafe extern "win64" fn scePsPcTerminate() -> i32 {
    if SESSION.lock().unwrap().take().is_none() {
        return SDK_FAILED;
    }
    0
}

unsafe extern "win64" fn scePsPcSetDeviceDataCollectionSetting(value: i32) -> i32 {
    if !matches!(value, 0 | 1) {
        return SDK_INVALID_ARGUMENT;
    }
    let mut current = SESSION.lock().unwrap();
    let Some(session) = current.as_mut() else {
        return SDK_FAILED;
    };
    session.collection = Some(value);
    0
}

unsafe extern "win64" fn sceCommonDialogInitialize() -> i32 {
    let mut current = SESSION.lock().unwrap();
    let Some(session) = current.as_mut() else {
        return SDK_FAILED;
    };
    if session.common_dialog {
        return DIALOG_ALREADY_INITIALIZED;
    }
    session.common_dialog = true;
    0
}

unsafe extern "win64" fn sceCommonDialogIsUsed() -> i32 {
    i32::from(sceSigninDialogGetStatus() == 2)
}

unsafe extern "win64" fn sceNpRegisterStateCallbackA(callback: usize, context: usize) -> i32 {
    let mut current = SESSION.lock().unwrap();
    let Some(session) = current.as_mut() else {
        return NP_NOT_INITIALIZED;
    };
    if callback == 0 {
        return NP_INVALID_ARGUMENT;
    }
    if session
        .callbacks
        .iter()
        .flatten()
        .any(|&(f, _)| f == callback)
    {
        return NP_ALREADY_REGISTERED;
    }
    let Some(index) = session.callbacks.iter().position(Option::is_none) else {
        return NP_CALLBACK_LIMIT;
    };
    session.callbacks[index] = Some((callback, context));
    log::debug!("PlayStation PC SDK registered state callback {}", index + 1);
    (index + 1) as i32
}

unsafe extern "win64" fn sceNpUnregisterStateCallbackA(id: i32) -> i32 {
    let mut current = SESSION.lock().unwrap();
    let Some(session) = current.as_mut() else {
        return NP_NOT_INITIALIZED;
    };
    let Some(slot) = session.callbacks.get_mut((id as usize).wrapping_sub(1)) else {
        return NP_INVALID_ID;
    };
    if slot.take().is_none() {
        return NP_NOT_REGISTERED;
    }
    0
}

unsafe extern "win64" fn sceNpCheckCallback() -> i32 {
    // No transitions can be pending while signed out for the entire session.
    if SESSION.lock().unwrap().is_none() {
        return NP_NOT_INITIALIZED;
    }
    0
}

unsafe extern "win64" fn sceNpGetState(user: i32, state: *mut i32) -> i32 {
    if SESSION.lock().unwrap().is_none() {
        return NP_NOT_INITIALIZED;
    }
    if user == -1 || state.is_null() {
        return NP_INVALID_ARGUMENT;
    }
    // There is no valid local PSN user ID. Leave the output untouched on error.
    NP_NO_USER
}

unsafe extern "win64" fn sceUserServiceLoadLastSignInUser(out: *mut i32) -> i32 {
    if out.is_null() {
        return 0x80960005u32 as i32;
    }
    if SESSION.lock().unwrap().is_none() {
        return 0x80960001u32 as i32;
    }
    0x8096a802u32 as i32 // Cannot load the requested user.
}

unsafe extern "win64" fn sceSigninDialogInitialize() -> i32 {
    let mut current = SESSION.lock().unwrap();
    let Some(session) = current.as_mut().filter(|s| s.common_dialog) else {
        return SIGNIN_NOT_INITIALIZED;
    };
    if !matches!(session.signin_dialog, SignIn::Closed) {
        return SIGNIN_ALREADY_INITIALIZED;
    }
    session.signin_dialog = SignIn::Ready;
    0
}

unsafe extern "win64" fn sceSigninDialogOpen(params: *const u8) -> i32 {
    open_signin_dialog(params, crate::macos::active())
}

unsafe fn open_signin_dialog(params: *const u8, has_window: bool) -> i32 {
    if params.is_null() {
        return DIALOG_NULL;
    }
    // The S22 header contains the common size, a window handle, reserved
    // bytes, and a tag relative to the caller's buffer. The full request is
    // 80 bytes. It must not be retained across the asynchronous UI call.
    if params.cast::<u64>().read_unaligned() != 0x38
        || params.add(0x34).cast::<u32>().read_unaligned()
            != (params as u32).wrapping_sub(0x3f2e5ef7)
        || params.add(0x38).cast::<u32>().read_unaligned() != 0x50
        || std::slice::from_raw_parts(params.add(0x10), 0x24)
            .iter()
            .any(|&v| v != 0)
        || params.add(0x48).cast::<u64>().read_unaligned() != 0
    {
        return 0x80b8000au32 as i32; // invalid dialog parameters
    }
    let mut current = SESSION.lock().unwrap();
    let Some(session) = current.as_mut() else {
        return SIGNIN_NOT_INITIALIZED;
    };
    match session.signin_dialog {
        SignIn::Closed => return SIGNIN_NOT_INITIALIZED,
        SignIn::Dialog(_) => return 0x80b8000bu32 as i32,
        SignIn::Ready => {}
    }
    log::warn!("PlayStation Network sign-in requested in offline mode");
    if !has_window {
        return SDK_UNAVAILABLE;
    }
    // Open succeeds only for the local explanation dialog. Its result reports
    // the service failure. Closing the notice never signs in or impersonates
    // a user cancellation. Each dialog owns a separate completion flag.
    let done = Arc::new(AtomicBool::new(false));
    let pending = Arc::downgrade(&done);
    session.signin_dialog = SignIn::Dialog(done);
    drop(current);
    crate::macos::run_async(move || {
        // Termination can win the race with dispatch to the AppKit thread.
        let Some(done) = pending.upgrade() else {
            return;
        };
        crate::macos::alert(
            "PlayStation Network is unavailable".into(),
            "This port runs in offline mode. You can continue playing signed out. Account linking, the PlayStation overlay and PlayStation trophies are unavailable.".into(),
            vec!["OK".into()],
            false,
        );
        done.store(true, Ordering::Release);
    });
    0
}

unsafe extern "win64" fn sceSigninDialogGetStatus() -> i32 {
    match SESSION.lock().unwrap().as_ref().map(|s| &s.signin_dialog) {
        None | Some(SignIn::Closed) => 0,
        Some(SignIn::Ready) => 1,
        Some(SignIn::Dialog(done)) if !done.load(Ordering::Acquire) => 2,
        Some(SignIn::Dialog(_)) => 3,
    }
}

unsafe extern "win64" fn sceSigninDialogUpdateStatus() -> i32 {
    sceSigninDialogGetStatus()
}

unsafe extern "win64" fn sceSigninDialogGetResult(out: *mut u8) -> i32 {
    if out.is_null() {
        return DIALOG_NULL;
    }
    match sceSigninDialogGetStatus() {
        0 => SIGNIN_NOT_INITIALIZED,
        3 => {
            // Win64 result is 32 bytes. Report failure, invalid user, and
            // zero reserved fields. The return value describes the copy.
            out.write_bytes(0, 32);
            out.cast::<i32>().write_unaligned(SDK_UNAVAILABLE);
            out.add(4).cast::<i32>().write_unaligned(-1);
            0
        }
        _ => SIGNIN_NO_RESULT,
    }
}

unsafe extern "win64" fn sceSigninDialogTerminate() -> i32 {
    let mut current = SESSION.lock().unwrap();
    let Some(session) = current.as_mut() else {
        return SIGNIN_NOT_INITIALIZED;
    };
    if matches!(session.signin_dialog, SignIn::Closed) {
        return SIGNIN_NOT_INITIALIZED;
    }
    session.signin_dialog = SignIn::Closed;
    0
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::{null, null_mut};

    #[test]
    fn signed_out_lifecycle_is_reversible_and_never_fabricates_an_account() {
        // Use a deliberately unaligned Win64 option header and result buffer.
        let mut options = [0u8; 33];
        let mut out = [0x5au8; 96];
        let user = unsafe { out.as_mut_ptr().add(1).cast::<i32>() };
        let title = [0u8; 64];
        let title = title.as_ptr();
        unsafe {
            let header = options.as_mut_ptr().add(1);
            assert_eq!(sceNpCheckCallback(), NP_NOT_INITIALIZED);
            assert_eq!(
                scePsPcInitializeInternal(null(), title),
                SDK_INVALID_ARGUMENT
            );
            header.add(8).cast::<u32>().write_unaligned(1);
            assert_eq!(
                scePsPcInitializeInternal(header, title),
                SDK_INVALID_ARGUMENT
            );
            header.add(8).cast::<u32>().write_unaligned(0);
            assert_eq!(scePsPcInitializeInternal(header, title), 0);
            assert!(scePsPcInitializeInternal(header, title) < 0);
            assert_eq!(sceCommonDialogInitialize(), 0);
            assert_eq!(sceCommonDialogInitialize(), DIALOG_ALREADY_INITIALIZED);
            assert_eq!(scePsPcSetDeviceDataCollectionSetting(0), 0);
            assert_eq!(scePsPcSetDeviceDataCollectionSetting(1), 0);
            assert_eq!(
                scePsPcSetDeviceDataCollectionSetting(2),
                SDK_INVALID_ARGUMENT
            );
            assert_eq!(
                SESSION.lock().unwrap().as_ref().unwrap().collection,
                Some(1)
            );

            assert_eq!(sceNpRegisterStateCallbackA(0, 0), NP_INVALID_ARGUMENT);
            for i in 1..=8 {
                assert_eq!(sceNpRegisterStateCallbackA(i, 100 + i), i as i32);
            }
            assert_eq!(sceNpRegisterStateCallbackA(1, 0), NP_ALREADY_REGISTERED);
            assert_eq!(sceNpRegisterStateCallbackA(9, 0), NP_CALLBACK_LIMIT);
            assert_eq!(sceNpUnregisterStateCallbackA(-1), NP_INVALID_ID);
            assert_eq!(sceNpUnregisterStateCallbackA(3), 0);
            assert_eq!(sceNpUnregisterStateCallbackA(3), NP_NOT_REGISTERED);
            assert_eq!(sceNpRegisterStateCallbackA(9, 0), 3);
            // The deliberately invalid callback addresses must never be called.
            assert_eq!(sceNpCheckCallback(), 0);
            assert_eq!(sceNpGetState(0, null_mut()), NP_INVALID_ARGUMENT);
            assert_eq!(sceNpGetState(-1, user), NP_INVALID_ARGUMENT);
            assert_eq!(sceNpGetState(0, user), NP_NO_USER);
            assert!(sceUserServiceLoadLastSignInUser(user) < 0);

            assert_eq!(sceSigninDialogUpdateStatus(), 0);
            assert_eq!(sceSigninDialogInitialize(), 0);
            assert_eq!(sceSigninDialogInitialize(), SIGNIN_ALREADY_INITIALIZED);
            assert_eq!(sceSigninDialogOpen(null()), DIALOG_NULL);
            assert_eq!(sceSigninDialogOpen(out.as_ptr()), 0x80b8000au32 as i32);
            let mut request = [0u8; 81];
            let params = request.as_mut_ptr().add(1);
            params.cast::<u64>().write_unaligned(0x38);
            params
                .add(0x34)
                .cast::<u32>()
                .write_unaligned((params as u32).wrapping_sub(0x3f2e5ef7));
            params.add(0x38).cast::<u32>().write_unaligned(0x50);
            params.add(0x3c).cast::<i32>().write_unaligned(-1);
            assert_eq!(open_signin_dialog(params, false), SDK_UNAVAILABLE);
            assert_eq!(sceSigninDialogUpdateStatus(), 1);
            assert_eq!(sceCommonDialogIsUsed(), 0);
            assert_eq!(sceSigninDialogGetResult(user.cast()), SIGNIN_NO_RESULT);
            assert_eq!(out, [0x5a; 96]);

            let done = Arc::new(AtomicBool::new(false));
            SESSION.lock().unwrap().as_mut().unwrap().signin_dialog = SignIn::Dialog(done.clone());
            assert_eq!(sceCommonDialogIsUsed(), 1);
            assert_eq!(sceSigninDialogGetResult(user.cast()), SIGNIN_NO_RESULT);
            done.store(true, Ordering::Release);
            assert_eq!(sceSigninDialogUpdateStatus(), 3);
            assert_eq!(sceSigninDialogGetResult(user.cast()), 0);
            assert_eq!(user.read_unaligned(), SDK_UNAVAILABLE);
            assert_eq!(user.add(1).read_unaligned(), -1);
            assert_eq!(&out[9..33], &[0; 24]);
            assert_eq!((out[0], out[33]), (0x5a, 0x5a));
            assert_eq!(sceSigninDialogTerminate(), 0);
            assert_eq!(sceSigninDialogTerminate(), SIGNIN_NOT_INITIALIZED);
            assert_eq!(scePsPcTerminate(), 0);
            assert_eq!(sceNpCheckCallback(), NP_NOT_INITIALIZED);
            assert_eq!(scePsPcInitializeInternal(header, title), 0);
            assert_eq!(sceCommonDialogInitialize(), 0);
            assert_eq!(sceNpRegisterStateCallbackA(1, 0), 1);
            assert_eq!(SESSION.lock().unwrap().as_ref().unwrap().collection, None);
            assert_eq!(scePsPcTerminate(), 0);
        }
    }

    #[test]
    fn provider_exports_only_supported_entry_points() {
        for name in [
            "scePsPcInitializeInternal",
            "scePsPcTerminate",
            "sceCommonDialogInitialize",
            "sceNpRegisterStateCallbackA",
            "sceNpCheckCallback",
            "sceNpGetState",
            "scePsPcSetDeviceDataCollectionSetting",
            "sceSigninDialogOpen",
        ] {
            assert!(HOOKS.iter().any(|e| e.name == name), "{name}");
        }
        assert!(!HOOKS
            .iter()
            .any(|e| e.name == "sceNpAuthGetAuthorizationCodeV3"));
        assert!(!HOOKS.iter().any(|e| e.name == "sceNpTrophy2CreateContext"));
    }
}
