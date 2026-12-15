//! Verified Cicero / TSF IMM32 bridge controls.
//!
//! ABI and behavioral contracts follow ReactOS `win32ss/user/imm32/ctf.c` and
//! `imm32_undoc.h` (GPL/LGPL-compatible clean-room Windows API reference) paired
//! with our guest-local `msctf.dll` thread manager and `imm32.dll` input context
//! tables. No external/host IME modules, host sessions, or remote layouts are used.

use super::*;
use crate::misc::msctf;
use crate::user32::{guest, message, window};
use std::sync::atomic::AtomicU32;

const CTF_COMPAT_INVALID_MASK: u32 = 0xF0FF_FFFF;

static APP_COMPAT_FLAGS: AtomicU32 = AtomicU32::new(0);

thread_local! {
    /// Explicit per-thread override from `CtfImmSetCiceroStartInThread`.
    static CICERO_STARTED_OVERRIDE: Cell<Option<bool>> = const { Cell::new(None) };
    // TEB Win32ClientInfo bit 13 belongs to the TIM activation, independent
    // of the Cicero override and any external ITfThreadMgr references.
    static TIM_COMLESS: Cell<bool> = const { Cell::new(false) };
    static TIM: Cell<Option<msctf::TimLease>> = const { Cell::new(None) };
    static TIM_DEPTH: Cell<u32> = const { Cell::new(0) };
    static TIM_EXITING: Cell<bool> = const { Cell::new(false) };
    /// Nesting count for `CtfImmEnterCoInitCountSkipMode` / `CtfImmLeaveCoInitCountSkipMode`.
    static CO_INIT_SKIP_DEPTH: Cell<u32> = const { Cell::new(0) };
    /// Balanced COM initialization count acquired by this thread's CTF bridge.
    static CTF_CO_INIT_COUNT: Cell<u32> = const { Cell::new(0) };
}

pub(super) fn tim_comless() -> bool {
    TIM_COMLESS.get()
}

fn release_tim() {
    TIM_DEPTH.set(0);
    TIM_COMLESS.set(false);
    // Take the lease before deactivation can re-enter IMM via a focus sink.
    CICERO_STARTED_OVERRIDE.set(None);
    drop(TIM.take());
}

pub(crate) fn clear_thread_state() {
    TIM_EXITING.set(true);
    if TIM_DEPTH.get() != 0 {
        release_tim();
    }
}

pub(super) fn cicero_started_in_thread() -> bool {
    match CICERO_STARTED_OVERRIDE.get() {
        Some(v) => v,
        None => msctf::text_services_started(),
    }
}

pub unsafe extern "win64" fn CtfImmSetCiceroStartInThread(b_started: BOOL) {
    CICERO_STARTED_OVERRIDE.set(Some(b_started != FALSE));
}

pub unsafe extern "win64" fn CtfImmSetAppCompatFlags(dw_flags: u32) {
    // ReactOS `win32ss/user/imm32/ctf.c`: only bits 24..=27 are valid appcompat flags.
    if (dw_flags & CTF_COMPAT_INVALID_MASK) == 0 {
        APP_COMPAT_FLAGS.store(dw_flags, Ordering::Release);
    }
}

pub unsafe extern "win64" fn CtfImmGenerateMessage(himc: usize, b_send: BOOL) -> BOOL {
    if himc == 0 {
        return FALSE;
    }
    loop {
        let result = update_input(himc, |input| {
            if input.message_count == 0 {
                return Ok(None);
            }
            if input.hwnd == 0 {
                return Err(());
            }
            let msg = blocks::pop_message(input).ok_or(())?;
            Ok(Some((input.hwnd, msg)))
        });
        match result {
            Some(Ok(Some((hwnd, (msg, wp, lp))))) => {
                if b_send != FALSE {
                    message::SendMessageW(hwnd as HWND, msg, wp, lp);
                } else {
                    message::PostMessageW(hwnd as HWND, msg, wp, lp);
                }
            }
            Some(Ok(None)) => return TRUE,
            _ => return FALSE,
        }
    }
}

pub unsafe extern "win64" fn CtfImmDispatchDefImeMessage(
    hwnd: HWND,
    msg: u32,
    wp: usize,
    lp: isize,
) -> isize {
    if legacy::CtfImmIsCiceroEnabled() == FALSE
        || hwnd.is_null()
        || window::IsWindow(hwnd) == FALSE
    {
        return 0;
    }
    legacy::__wine_ime_wnd_proc(hwnd, msg, wp, lp, FALSE)
}

pub unsafe extern "win64" fn CtfImmTIMActivate(_hkl: usize) -> HRESULT {
    if TIM_EXITING.get() || legacy::CtfImmIsCiceroEnabled() == FALSE {
        return S_OK;
    }
    let Some(depth) = TIM_DEPTH.get().checked_add(1) else {
        return E_OUTOFMEMORY;
    };
    if depth == 1 {
        TIM_COMLESS.set(super::flags273::is_explicit_mta_apartment());
        match msctf::activate_text_services(super::CtfImmGetTMAEFlags()) {
            Ok(lease) => TIM.set(Some(lease)),
            Err(hr) => {
                TIM_COMLESS.set(false);
                return hr;
            }
        }
    }
    TIM_DEPTH.set(depth);
    CICERO_STARTED_OVERRIDE.set(Some(true));
    S_OK
}

pub unsafe extern "win64" fn CtfImmLastEnabledWndDestroy(b_create: BOOL) -> HRESULT {
    if b_create != FALSE {
        return CtfImmTIMActivate(0);
    }
    match TIM_DEPTH.get() {
        0 => {}
        1 => release_tim(),
        depth => TIM_DEPTH.set(depth - 1),
    }
    S_OK
}

pub unsafe extern "win64" fn CtfImmEnterCoInitCountSkipMode() {
    CO_INIT_SKIP_DEPTH.set(CO_INIT_SKIP_DEPTH.get().saturating_add(1));
}

pub unsafe extern "win64" fn CtfImmLeaveCoInitCountSkipMode() -> BOOL {
    let depth = CO_INIT_SKIP_DEPTH.get();
    if depth == 0 {
        return FALSE;
    }
    CO_INIT_SKIP_DEPTH.set(depth - 1);
    TRUE
}

pub unsafe extern "win64" fn CtfImmCoUninitialize() {
    if CO_INIT_SKIP_DEPTH.get() != 0 {
        return;
    }
    let count = CTF_CO_INIT_COUNT.get();
    if count != 0 {
        CTF_CO_INIT_COUNT.set(count - 1);
        crate::misc::ole32::CoUninitialize();
    }
}

pub unsafe extern "win64" fn CtfImmIsGuidMapEnable(himc: usize) -> BOOL {
    if himc == 0 || legacy::CtfImmIsCiceroEnabled() == FALSE {
        return FALSE;
    }
    // Validate the HIMC exists; no external TIP GUID map is attached in the
    // guest-local Unicode fallback, so return FALSE honestly.
    let _ = read_input(himc, |_| ());
    FALSE
}

pub unsafe extern "win64" fn CtfImmGetGuidAtom(
    himc: usize,
    _attr: u32,
    pdw_guid_atom: *mut u32,
) -> HRESULT {
    if pdw_guid_atom.is_null()
        || !guest::valid(pdw_guid_atom as usize, std::mem::size_of::<u32>(), true)
    {
        return E_INVALIDARG;
    }
    pdw_guid_atom.write_unaligned(0);
    if himc == 0 {
        return E_INVALIDARG;
    }
    if read_input(himc, |_| ()).is_none() {
        return E_INVALIDARG;
    }
    if legacy::CtfImmIsCiceroEnabled() == FALSE {
        return E_FAIL;
    }
    // TF_INVALID_GUIDATOM (0): no TIP attribute atom bound for this context.
    S_OK
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::winnls32::{IMEPROA, IMEPROW};
    use crate::user32::MSG;

    #[test]
    fn verified_imm32_exports_bind_and_blocked_stay_wine_stubs() {
        for (name, expected) in [
            ("ImmIMPGetIMEA", crate::misc::winnls32::IMPGetIMEA as *const ()),
            ("ImmIMPGetIMEW", crate::misc::winnls32::IMPGetIMEW as *const ()),
            ("ImmIMPQueryIMEA", crate::misc::winnls32::IMPQueryIMEA as *const ()),
            ("ImmIMPQueryIMEW", crate::misc::winnls32::IMPQueryIMEW as *const ()),
            ("ImmIMPSetIMEA", crate::misc::winnls32::IMPSetIMEA as *const ()),
            ("ImmIMPSetIMEW", crate::misc::winnls32::IMPSetIMEW as *const ()),
            ("CtfImmSetCiceroStartInThread", CtfImmSetCiceroStartInThread as *const ()),
            ("CtfImmSetAppCompatFlags", CtfImmSetAppCompatFlags as *const ()),
            ("CtfImmGenerateMessage", CtfImmGenerateMessage as *const ()),
            ("CtfImmDispatchDefImeMessage", CtfImmDispatchDefImeMessage as *const ()),
            ("CtfImmTIMActivate", CtfImmTIMActivate as *const ()),
            ("CtfImmLastEnabledWndDestroy", CtfImmLastEnabledWndDestroy as *const ()),
            ("CtfImmEnterCoInitCountSkipMode", CtfImmEnterCoInitCountSkipMode as *const ()),
            ("CtfImmLeaveCoInitCountSkipMode", CtfImmLeaveCoInitCountSkipMode as *const ()),
            ("CtfImmCoUninitialize", CtfImmCoUninitialize as *const ()),
            ("CtfImmIsGuidMapEnable", CtfImmIsGuidMapEnable as *const ()),
            ("CtfImmGetGuidAtom", CtfImmGetGuidAtom as *const ()),
            ("ImmGetImeInfoEx", ImmGetImeInfoEx as *const ()),
            ("ImmLoadLayout", ImmLoadLayout as *const ()),
            ("ImmPutImeMenuItemsIntoMappedFile", ImmPutImeMenuItemsIntoMappedFile as *const ()),
            ("ImmSetActiveContextConsoleIME", ImmSetActiveContextConsoleIME as *const ()),
            ("ImmSystemHandler", ImmSystemHandler as *const ()),
        ] {
            let ptr = crate::lookup("imm32.dll", name).expect(name);
            assert_eq!(ptr, expected, "{name}");
            assert!(!crate::is_wine_stub(ptr), "{name} must not be wine stub");
        }

        for blocked in [
            "ImmPenAuxInput",
            "ImmRegisterClient",
            "ImmSendMessageToActiveDefImeWndW",
        ] {
            let ptr = crate::lookup("imm32.dll", blocked).expect(blocked);
            assert!(crate::is_wine_stub(ptr), "{blocked} must remain wine stub");
        }
    }

    #[test]
    fn ctf_state_skip_mode_appcompat_and_tim_lifecycle_work() {
        std::thread::spawn(|| unsafe {
            // AppCompat flags mask rejects bits outside 0x0F00_0000.
            let before = APP_COMPAT_FLAGS.load(Ordering::Acquire);
            CtfImmSetAppCompatFlags(0x0300_0000);
            assert_eq!(APP_COMPAT_FLAGS.load(Ordering::Acquire), 0x0300_0000);
            CtfImmSetAppCompatFlags(0x0000_0001);
            assert_eq!(APP_COMPAT_FLAGS.load(Ordering::Acquire), 0x0300_0000);
            APP_COMPAT_FLAGS.store(before, Ordering::Release);

            // Thread-local Cicero start toggle + TIM activate/deactivate.
            assert_eq!(legacy::CtfImmIsCiceroStartedInThread(), FALSE);
            CtfImmSetCiceroStartInThread(TRUE);
            assert_eq!(legacy::CtfImmIsCiceroStartedInThread(), TRUE);
            CtfImmSetCiceroStartInThread(FALSE);
            assert_eq!(legacy::CtfImmIsCiceroStartedInThread(), FALSE);

            assert_eq!(CtfImmTIMActivate(0x0409_0409), S_OK);
            assert_eq!(legacy::CtfImmIsCiceroStartedInThread(), TRUE);
            assert_eq!(CtfImmLastEnabledWndDestroy(FALSE), S_OK);
            assert_eq!(legacy::CtfImmIsCiceroStartedInThread(), FALSE);
            assert_eq!(CtfImmLastEnabledWndDestroy(TRUE), S_OK);
            assert_eq!(legacy::CtfImmIsCiceroStartedInThread(), TRUE);
            assert_eq!(CtfImmLastEnabledWndDestroy(FALSE), S_OK);

            // Skip-mode nesting and safe CoUninitialize.
            assert_eq!(CtfImmLeaveCoInitCountSkipMode(), FALSE);
            CtfImmEnterCoInitCountSkipMode();
            CtfImmEnterCoInitCountSkipMode();
            CtfImmCoUninitialize();
            assert_eq!(CtfImmLeaveCoInitCountSkipMode(), TRUE);
            assert_eq!(CtfImmLeaveCoInitCountSkipMode(), TRUE);
            assert_eq!(CtfImmLeaveCoInitCountSkipMode(), FALSE);
            CtfImmCoUninitialize();
        })
        .join()
        .unwrap();
    }

    #[test]
    fn ctf_generate_message_dispatch_and_guid_atom_handle_unaligned_buffers() {
        let _serial = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            let hwnd = window::CreateWindowExW(
                0,
                crate::strings::to_wide_z("Static").as_ptr(),
                ptr::null(),
                0,
                0,
                0,
                10,
                10,
                window::HWND_MESSAGE as HWND,
                0,
                ptr::null_mut(),
                ptr::null_mut(),
            );
            assert!(!hwnd.is_null());

            let himc = ImmCreateContext();
            assert_ne!(himc, 0);

            // Enqueue one TRANSMSG (24 bytes) into input.messages and post via CtfImmGenerateMessage.
            let ok = update_input(himc, |input| {
                input.hwnd = hwnd as usize;
                let resized = ImmReSizeIMCC(input.messages as HANDLE, 24);
                assert!(!resized.is_null());
                input.messages = resized as usize;
                let mut block = blocks::Locked::new(input.messages).unwrap();
                let mut payload = [0u8; 24];
                payload[0..4].copy_from_slice(&WM_IME_NOTIFY.to_le_bytes());
                payload[8..16].copy_from_slice(&0x11usize.to_le_bytes());
                payload[16..24].copy_from_slice(&0x22isize.to_le_bytes());
                block.write(&payload).unwrap();
                input.message_count = 1;
            });
            assert!(ok.is_some());

            assert_eq!(CtfImmGenerateMessage(0, FALSE), FALSE);
            assert_eq!(CtfImmGenerateMessage(himc, FALSE), TRUE);

            let mut msg = MSG::default();
            assert_eq!(
                message::PeekMessageW(&mut msg, hwnd, WM_IME_NOTIFY, WM_IME_NOTIFY, message::PM_REMOVE),
                TRUE
            );
            assert_eq!(msg.wparam, 0x11);
            assert_eq!(msg.lparam, 0x22);

            // CtfImmDispatchDefImeMessage routes IME messages safely.
            assert_eq!(CtfImmDispatchDefImeMessage(ptr::null_mut(), WM_IME_NOTIFY, 0, 0), 0);
            assert_eq!(CtfImmDispatchDefImeMessage(hwnd, WM_IME_NOTIFY, 0, 0), 0);

            // CtfImmIsGuidMapEnable & CtfImmGetGuidAtom with unaligned output.
            assert_eq!(CtfImmIsGuidMapEnable(0), FALSE);
            assert_eq!(CtfImmIsGuidMapEnable(himc), FALSE);
            assert_eq!(CtfImmGetGuidAtom(himc, 0, ptr::null_mut()), E_INVALIDARG);
            let mut raw = [0x99u8; 8];
            let atom_ptr = raw.as_mut_ptr().add(1).cast::<u32>();
            assert_eq!(CtfImmGetGuidAtom(0, 0, atom_ptr), E_INVALIDARG);
            assert_eq!(atom_ptr.read_unaligned(), 0);
            atom_ptr.write_unaligned(0xdead_beef);
            assert_eq!(CtfImmGetGuidAtom(himc, 0, atom_ptr), S_OK);
            assert_eq!(atom_ptr.read_unaligned(), 0);
            assert_eq!((raw[0], raw[5]), (0x99, 0x99));

            // ImmIMP* profile round-trip via winnls32 backing store.
            let mut pro_w = std::mem::zeroed::<IMEPROW>();
            let name = crate::strings::to_wide_z("TestIme");
            pro_w.szName[..name.len()].copy_from_slice(&name);
            let desc = crate::strings::to_wide_z("Test Description");
            pro_w.szDescription[..desc.len()].copy_from_slice(&desc);
            assert_eq!(crate::misc::winnls32::IMPSetIMEW(hwnd, &mut pro_w), TRUE);
            let mut pro_a = std::mem::zeroed::<IMEPROA>();
            assert_eq!(crate::misc::winnls32::IMPGetIMEA(hwnd, &mut pro_a), TRUE);
            assert!(pro_a.szName.starts_with(b"TestIme\0"));
            // Clear profile so sibling tests see clean state.
            let mut clear = std::mem::zeroed::<IMEPROW>();
            assert_eq!(crate::misc::winnls32::IMPSetIMEW(hwnd, &mut clear), TRUE);

            assert_eq!(ImmDestroyContext(himc), TRUE);
            window::DestroyWindow(hwnd);
        }
    }
}
