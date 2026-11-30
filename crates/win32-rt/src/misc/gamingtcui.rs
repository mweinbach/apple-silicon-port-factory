// Ported from Wine 11.23 dlls/gamingtcui/ (LGPL-2.1-or-later)
//! `gamingtcui.dll`: Windows Xbox Title Callable UI (TCUI) exports.
//!
//! Implements `ProcessPendingGameUI`, `TryCancelPendingGameUI`, privilege checks
//! (`CheckGamingPrivilegeSilently*`, `CheckGamingPrivilegeWithUI*`), and Xbox Live /
//! Game UI async completion exports (`ShowPlayerPickerUI*`, `ShowProfileCardUI*`,
//! `ShowGameInviteUI*`, `ShowChangeFriendRelationshipUI*`, `ShowTitleAchievementsUI*`,
//! `ShowGameInfoUI*`, `ShowCustomizeUserProfileUI*`, `ShowFindFriendsUI*`,
//! `ShowUserSettingsUI*`).

use crate::types::*;
use std::ffi::c_void;

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// ---------------------------------------------------------------------------
// Completion callback helpers
// ---------------------------------------------------------------------------

/// Invoke a `GameUICompletionRoutine(HRESULT returnCode, void *context)` safely outside any lock.
unsafe fn invoke_game_ui_completion(routine: *const c_void, hr: HRESULT, context: *mut c_void) {
    let addr = routine as usize;
    if addr != 0 {
        let _ = crate::call_guest8(addr, (hr as u32) as u64, context as u64, 0, 0, 0, 0, 0, 0);
    }
}

/// Invoke a `PlayerPickerUICompletionRoutine(HRESULT, void*, const HSTRING*, size_t)` safely outside any lock.
unsafe fn invoke_player_picker_completion(
    routine: *const c_void,
    hr: HRESULT,
    context: *mut c_void,
    selected_xuids: *const usize,
    selected_count: usize,
) {
    let addr = routine as usize;
    if addr != 0 {
        let _ = crate::call_guest8(
            addr,
            (hr as u32) as u64,
            context as u64,
            selected_xuids as u64,
            selected_count as u64,
            0,
            0,
            0,
            0,
        );
    }
}

// ---------------------------------------------------------------------------
// Exported gamingtcui.dll functions (26 exports matching gamingtcui.spec)
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn ProcessPendingGameUI(_wait_for_completion: BOOL) -> HRESULT {
    // All Show*UI exports dispatch their completion callbacks immediately (matching Wine),
    // so there are no pending UI completions left to drain.
    S_OK
}

pub unsafe extern "win64" fn TryCancelPendingGameUI() -> HRESULT {
    S_OK
}

pub unsafe extern "win64" fn CheckGamingPrivilegeSilently(
    _privilege_id: u32,
    _scope: usize,
    _policy: usize,
    has_privilege: *mut BOOL,
) -> HRESULT {
    if has_privilege.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(has_privilege, TRUE);
    S_OK
}

pub unsafe extern "win64" fn CheckGamingPrivilegeSilentlyForUser(
    _user: *mut c_void,
    privilege_id: u32,
    scope: usize,
    policy: usize,
    has_privilege: *mut BOOL,
) -> HRESULT {
    CheckGamingPrivilegeSilently(privilege_id, scope, policy, has_privilege)
}

pub unsafe extern "win64" fn CheckGamingPrivilegeWithUI(
    _privilege_id: u32,
    _scope: usize,
    _policy: usize,
    _friendly_message: usize,
    completion_routine: *const c_void,
    context: *mut c_void,
) -> HRESULT {
    invoke_game_ui_completion(completion_routine, S_OK, context);
    S_OK
}

pub unsafe extern "win64" fn CheckGamingPrivilegeWithUIForUser(
    _user: *mut c_void,
    privilege_id: u32,
    scope: usize,
    policy: usize,
    friendly_message: usize,
    completion_routine: *const c_void,
    context: *mut c_void,
) -> HRESULT {
    CheckGamingPrivilegeWithUI(
        privilege_id,
        scope,
        policy,
        friendly_message,
        completion_routine,
        context,
    )
}

pub unsafe extern "win64" fn ShowChangeFriendRelationshipUI(
    _target_user_xuid: usize,
    completion_routine: *const c_void,
    context: *mut c_void,
) -> HRESULT {
    invoke_game_ui_completion(completion_routine, S_OK, context);
    S_OK
}

pub unsafe extern "win64" fn ShowChangeFriendRelationshipUIForUser(
    _user: *mut c_void,
    target_user_xuid: usize,
    completion_routine: *const c_void,
    context: *mut c_void,
) -> HRESULT {
    ShowChangeFriendRelationshipUI(target_user_xuid, completion_routine, context)
}

pub unsafe extern "win64" fn ShowCustomizeUserProfileUI(
    completion_routine: *const c_void,
    context: *mut c_void,
) -> HRESULT {
    invoke_game_ui_completion(completion_routine, S_OK, context);
    S_OK
}

pub unsafe extern "win64" fn ShowCustomizeUserProfileUIForUser(
    _user: *mut c_void,
    completion_routine: *const c_void,
    context: *mut c_void,
) -> HRESULT {
    ShowCustomizeUserProfileUI(completion_routine, context)
}

pub unsafe extern "win64" fn ShowFindFriendsUI(
    completion_routine: *const c_void,
    context: *mut c_void,
) -> HRESULT {
    invoke_game_ui_completion(completion_routine, S_OK, context);
    S_OK
}

pub unsafe extern "win64" fn ShowFindFriendsUIForUser(
    _user: *mut c_void,
    completion_routine: *const c_void,
    context: *mut c_void,
) -> HRESULT {
    ShowFindFriendsUI(completion_routine, context)
}

pub unsafe extern "win64" fn ShowGameInfoUI(
    _target_title_id: usize,
    completion_routine: *const c_void,
    context: *mut c_void,
) -> HRESULT {
    invoke_game_ui_completion(completion_routine, S_OK, context);
    S_OK
}

pub unsafe extern "win64" fn ShowGameInfoUIForUser(
    _user: *mut c_void,
    target_title_id: usize,
    completion_routine: *const c_void,
    context: *mut c_void,
) -> HRESULT {
    ShowGameInfoUI(target_title_id, completion_routine, context)
}

pub unsafe extern "win64" fn ShowGameInviteUI(
    _service_configuration_id: usize,
    _session_template_name: usize,
    _session_id: usize,
    _invitation_display_text: usize,
    completion_routine: *const c_void,
    context: *mut c_void,
) -> HRESULT {
    invoke_game_ui_completion(completion_routine, S_OK, context);
    S_OK
}

pub unsafe extern "win64" fn ShowGameInviteUIForUser(
    _user: *mut c_void,
    service_configuration_id: usize,
    session_template_name: usize,
    session_id: usize,
    invitation_display_text: usize,
    completion_routine: *const c_void,
    context: *mut c_void,
) -> HRESULT {
    ShowGameInviteUI(
        service_configuration_id,
        session_template_name,
        session_id,
        invitation_display_text,
        completion_routine,
        context,
    )
}

pub unsafe extern "win64" fn ShowGameInviteUIWithContext(
    _connection_string: usize,
    _invite_display_text: usize,
    _custom_activation_context: usize,
    completion_routine: *const c_void,
    context: *mut c_void,
) -> HRESULT {
    invoke_game_ui_completion(completion_routine, S_OK, context);
    S_OK
}

pub unsafe extern "win64" fn ShowGameInviteUIWithContextForUser(
    _user: *mut c_void,
    connection_string: usize,
    invite_display_text: usize,
    custom_activation_context: usize,
    completion_routine: *const c_void,
    context: *mut c_void,
) -> HRESULT {
    ShowGameInviteUIWithContext(
        connection_string,
        invite_display_text,
        custom_activation_context,
        completion_routine,
        context,
    )
}

#[allow(clippy::too_many_arguments)]
pub unsafe extern "win64" fn ShowPlayerPickerUI(
    _prompt_display_text: usize,
    _xuids: *const usize,
    _xuid_count: usize,
    preselected_xuids: *const usize,
    preselected_xuid_count: usize,
    min_selection_count: usize,
    max_selection_count: usize,
    completion_routine: *const c_void,
    context: *mut c_void,
) -> HRESULT {
    if max_selection_count < min_selection_count {
        return E_INVALIDARG;
    }
    invoke_player_picker_completion(
        completion_routine,
        S_OK,
        context,
        preselected_xuids,
        preselected_xuid_count,
    );
    S_OK
}

#[allow(clippy::too_many_arguments)]
pub unsafe extern "win64" fn ShowPlayerPickerUIForUser(
    _user: *mut c_void,
    prompt_display_text: usize,
    xuids: *const usize,
    xuid_count: usize,
    preselected_xuids: *const usize,
    preselected_xuid_count: usize,
    min_selection_count: usize,
    max_selection_count: usize,
    completion_routine: *const c_void,
    context: *mut c_void,
) -> HRESULT {
    ShowPlayerPickerUI(
        prompt_display_text,
        xuids,
        xuid_count,
        preselected_xuids,
        preselected_xuid_count,
        min_selection_count,
        max_selection_count,
        completion_routine,
        context,
    )
}

pub unsafe extern "win64" fn ShowProfileCardUI(
    _target_user_xuid: usize,
    completion_routine: *const c_void,
    context: *mut c_void,
) -> HRESULT {
    invoke_game_ui_completion(completion_routine, S_OK, context);
    S_OK
}

pub unsafe extern "win64" fn ShowProfileCardUIForUser(
    _user: *mut c_void,
    target_user_xuid: usize,
    completion_routine: *const c_void,
    context: *mut c_void,
) -> HRESULT {
    ShowProfileCardUI(target_user_xuid, completion_routine, context)
}

pub unsafe extern "win64" fn ShowTitleAchievementsUI(
    _title_id: u32,
    completion_routine: *const c_void,
    context: *mut c_void,
) -> HRESULT {
    invoke_game_ui_completion(completion_routine, S_OK, context);
    S_OK
}

pub unsafe extern "win64" fn ShowTitleAchievementsUIForUser(
    _user: *mut c_void,
    title_id: u32,
    completion_routine: *const c_void,
    context: *mut c_void,
) -> HRESULT {
    ShowTitleAchievementsUI(title_id, completion_routine, context)
}

pub unsafe extern "win64" fn ShowUserSettingsUI(
    completion_routine: *const c_void,
    context: *mut c_void,
) -> HRESULT {
    invoke_game_ui_completion(completion_routine, S_OK, context);
    S_OK
}

pub unsafe extern "win64" fn ShowUserSettingsUIForUser(
    _user: *mut c_void,
    completion_routine: *const c_void,
    context: *mut c_void,
) -> HRESULT {
    ShowUserSettingsUI(completion_routine, context)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicI32, AtomicUsize, Ordering};

    struct CallbackCtx {
        calls: AtomicUsize,
        last_hr: AtomicI32,
        last_count: AtomicUsize,
    }

    unsafe extern "win64" fn game_ui_cb(hr: HRESULT, ctx: *mut c_void) {
        let c = &*(ctx as *const CallbackCtx);
        c.last_hr.store(hr, Ordering::Release);
        c.calls.fetch_add(1, Ordering::AcqRel);
    }

    unsafe extern "win64" fn picker_cb(
        hr: HRESULT,
        ctx: *mut c_void,
        _xuids: *const usize,
        count: usize,
    ) {
        let c = &*(ctx as *const CallbackCtx);
        c.last_hr.store(hr, Ordering::Release);
        c.last_count.store(count, Ordering::Release);
        c.calls.fetch_add(1, Ordering::AcqRel);
    }

    #[test]
    fn gamingtcui_completions_and_privileges() {
        unsafe {
            let cb_addr = game_ui_cb as *const () as usize;
            let picker_addr = picker_cb as *const () as usize;
            crate::register_native_va(cb_addr as u64, cb_addr);
            crate::register_native_va(picker_addr as u64, picker_addr);

            let ctx = CallbackCtx {
                calls: AtomicUsize::new(0),
                last_hr: AtomicI32::new(-1),
                last_count: AtomicUsize::new(0),
            };
            let ctx_ptr = &ctx as *const CallbackCtx as *mut c_void;

            assert_eq!(ProcessPendingGameUI(TRUE), S_OK);
            assert_eq!(TryCancelPendingGameUI(), S_OK);

            // Privilege check
            assert_eq!(
                CheckGamingPrivilegeSilently(254, 0, 0, std::ptr::null_mut()),
                E_POINTER
            );
            let mut has_priv: BOOL = FALSE;
            assert_eq!(CheckGamingPrivilegeSilently(254, 0, 0, &mut has_priv), S_OK);
            assert_eq!(has_priv, TRUE);

            // UI completion routines
            assert_eq!(
                ShowProfileCardUI(0, cb_addr as *const c_void, ctx_ptr),
                S_OK
            );
            assert_eq!(
                ShowGameInviteUI(0, 0, 0, 0, cb_addr as *const c_void, ctx_ptr),
                S_OK
            );
            assert_eq!(
                ShowChangeFriendRelationshipUI(0, cb_addr as *const c_void, ctx_ptr),
                S_OK
            );
            assert_eq!(
                ShowTitleAchievementsUI(0x1234, cb_addr as *const c_void, ctx_ptr),
                S_OK
            );
            assert_eq!(
                CheckGamingPrivilegeWithUI(254, 0, 0, 0, cb_addr as *const c_void, ctx_ptr),
                S_OK
            );
            assert_eq!(ctx.calls.load(Ordering::Acquire), 5);
            assert_eq!(ctx.last_hr.load(Ordering::Acquire), S_OK);

            // ShowPlayerPickerUI passes through preselected count and validates min <= max
            let preselected = [0usize; 2];
            assert_eq!(
                ShowPlayerPickerUI(
                    0,
                    std::ptr::null(),
                    0,
                    preselected.as_ptr(),
                    2,
                    5,
                    2,
                    picker_addr as *const c_void,
                    ctx_ptr
                ),
                E_INVALIDARG
            );
            assert_eq!(
                ShowPlayerPickerUI(
                    0,
                    std::ptr::null(),
                    0,
                    preselected.as_ptr(),
                    2,
                    1,
                    4,
                    picker_addr as *const c_void,
                    ctx_ptr
                ),
                S_OK
            );
            assert_eq!(ctx.calls.load(Ordering::Acquire), 6);
            assert_eq!(ctx.last_count.load(Ordering::Acquire), 2);
        }
    }

    #[test]
    fn exports_present_in_gamingtcui_table() {
        for name in [
            "ProcessPendingGameUI",
            "TryCancelPendingGameUI",
            "CheckGamingPrivilegeSilently",
            "CheckGamingPrivilegeWithUI",
            "ShowPlayerPickerUI",
            "ShowProfileCardUI",
            "ShowGameInviteUI",
            "ShowChangeFriendRelationshipUI",
            "ShowTitleAchievementsUI",
            "ShowUserSettingsUI",
        ] {
            assert!(
                crate::lookup("gamingtcui.dll", name).is_some(),
                "missing gamingtcui.dll export {name}"
            );
        }
    }
}
