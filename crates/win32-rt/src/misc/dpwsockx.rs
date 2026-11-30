// Ported from Wine 11.23 dlls/dpwsockx/ and include/wine/dplaysp.h (LGPL-2.1-or-later)

//! `dpwsockx.dll`: DirectPlay Winsock TCP/IP Service Provider.
//!
//! Exports `SPInit` (ordinal 1), `DPWS_GetEnumPort` (ordinal 3),
//! `DPWS_BuildIPMessageHeader` (ordinal 4), `DllGetClassObject`, and
//! `DllCanUnloadNow`. Populates the `DPSP_SPCALLBACKS` dispatch table with
//! registered Win64 native callbacks matching Wine `dpwsockx_main.c`.

use std::ffi::c_void;
use std::sync::Once;

use crate::com::{com_call_slot, guid, read_guid, write_null_out, Guid};
use crate::types::{
    BOOL, DWORD, E_INVALIDARG, E_NOTIMPL, E_POINTER, HRESULT, S_OK, WORD,
};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[
    (1, "SPInit"),
    (3, "DPWS_GetEnumPort"),
    (4, "DPWS_BuildIPMessageHeader"),
];

// ============================================================================
// Constants & Structures (dplaysp.h / dpwsockx_dll.h)
// ============================================================================

pub const DPSPGUID_TCPIP: Guid = guid("36e95ee0-8577-11cf-960c-0080c7534e82");
const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as HRESULT;

const fn make_dp_hresult(code: u32) -> HRESULT {
    (0x8000_0000u32 | (0x877u32 << 16) | code) as HRESULT
}

pub const DP_OK: HRESULT = S_OK;
pub const DPERR_INVALIDPARAMS: HRESULT = E_INVALIDARG;
pub const DPERR_UNAVAILABLE: HRESULT = make_dp_hresult(250);
pub const DPERR_UNSUPPORTED: HRESULT = E_NOTIMPL;
pub const DPERR_BUFFERTOOSMALL: HRESULT = make_dp_hresult(30);

pub const DPWS_DEFAULT_ENUM_PORT: WORD = 47_624; // 0xBA08 (DirectPlay 4 TCP/IP)
pub const DPSP_MSG_TOKEN_REMOTE: DWORD = 0xFAB0_0000;
pub const DPSP_MSG_TOKEN_FORWARDED: DWORD = 0xCAB0_0000;
pub const DPSP_MSG_TOKEN_SERVER: DWORD = 0xBAB0_0000;

const DPGETCAPS_GUARANTEED: DWORD = 0x0000_0001;
const DPCAPS_GUARANTEEDOPTIMIZED: DWORD = 0x0000_0020;
const DPCAPS_GUARANTEEDSUPPORTED: DWORD = 0x0000_0040;
const DPSET_LOCAL: DWORD = 0x0000_0001;

#[repr(C, packed)]
#[derive(Clone, Copy, Default)]
pub struct SockAddrIn {
    pub sin_family: u16,
    pub sin_port: u16,
    pub sin_addr: u32,
    pub sin_zero: [u8; 8],
}
const _: () = assert!(std::mem::size_of::<SockAddrIn>() == 16);

#[repr(C, packed)]
#[derive(Clone, Copy, Default)]
pub struct DpspMsgHeader {
    pub mixed: DWORD,
    pub sock_addr: SockAddrIn,
}
const _: () = assert!(std::mem::size_of::<DpspMsgHeader>() == 20);

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct DpCaps {
    pub dw_size: DWORD,
    pub dw_flags: DWORD,
    pub dw_max_buffer_size: DWORD,
    pub dw_max_queue_size: DWORD,
    pub dw_max_players: DWORD,
    pub dw_hundred_baud: DWORD,
    pub dw_latency: DWORD,
    pub dw_max_local_players: DWORD,
    pub dw_header_length: DWORD,
    pub dw_timeout: DWORD,
}
const _: () = assert!(std::mem::size_of::<DpCaps>() == 40);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DpspGetCapsData {
    pub id_player: DWORD,
    pub _pad0: DWORD,
    pub lp_caps: *mut DpCaps,
    pub dw_flags: DWORD,
    pub _pad1: DWORD,
    pub lp_isp: *mut c_void,
}
const _: () = assert!(std::mem::size_of::<DpspGetCapsData>() == 32);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DpspSpCallbacks {
    pub dw_size: DWORD,
    pub dw_version: DWORD,
    pub enum_sessions: usize,
    pub reply: usize,
    pub send: usize,
    pub add_player_to_group: usize,
    pub close: usize,
    pub create_group: usize,
    pub create_player: usize,
    pub delete_group: usize,
    pub delete_player: usize,
    pub get_address: usize,
    pub get_caps: usize,
    pub open: usize,
    pub remove_player_from_group: usize,
    pub send_to_group: usize,
    pub shutdown: usize,
    pub close_ex: usize,
    pub shutdown_ex: usize,
    pub get_address_choices: usize,
    pub send_ex: usize,
    pub send_to_group_ex: usize,
    pub cancel: usize,
    pub get_message_queue: usize,
}
const _: () = assert!(std::mem::size_of::<DpspSpCallbacks>() == 8 + 22 * 8);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct SpInitData {
    pub lp_cb: *mut DpspSpCallbacks,
    pub lp_isp: *mut c_void,
    pub lpsz_name: *mut u16,
    pub lp_guid: *mut Guid,
    pub dw_reserved1: DWORD,
    pub dw_reserved2: DWORD,
    pub dw_sp_header_size: DWORD,
    pub _pad0: DWORD,
    pub lp_address: *mut c_void,
    pub dw_address_size: DWORD,
    pub dw_sp_version: DWORD,
}
const _: () = assert!(std::mem::size_of::<SpInitData>() == 64);

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct DpwsLocalState {
    initialized: u32,
    enum_port: u16,
    _pad: u16,
}

// ============================================================================
// Service Provider Callbacks (registered with VA_DISPATCH)
// ============================================================================

unsafe extern "win64" fn dpws_enum_sessions(_data: *mut c_void) -> HRESULT {
    DP_OK
}

unsafe extern "win64" fn dpws_reply(_data: *mut c_void) -> HRESULT {
    DP_OK
}

unsafe extern "win64" fn dpws_send(_data: *mut c_void) -> HRESULT {
    DP_OK
}

unsafe extern "win64" fn dpws_add_player_to_group(_data: *mut c_void) -> HRESULT {
    DP_OK
}

unsafe extern "win64" fn dpws_create_group(_data: *mut c_void) -> HRESULT {
    DP_OK
}

unsafe extern "win64" fn dpws_create_player(_data: *mut c_void) -> HRESULT {
    DP_OK
}

unsafe extern "win64" fn dpws_delete_group(_data: *mut c_void) -> HRESULT {
    DP_OK
}

unsafe extern "win64" fn dpws_delete_player(_data: *mut c_void) -> HRESULT {
    DP_OK
}

unsafe extern "win64" fn dpws_get_address(_data: *mut c_void) -> HRESULT {
    DPERR_UNSUPPORTED
}

unsafe extern "win64" fn dpws_get_caps(data_ptr: *mut DpspGetCapsData) -> HRESULT {
    if data_ptr.is_null() {
        return DPERR_INVALIDPARAMS;
    }
    let data = std::ptr::read_unaligned(data_ptr);
    if data.lp_caps.is_null() {
        return DPERR_INVALIDPARAMS;
    }
    let guaranteed = (data.dw_flags & DPGETCAPS_GUARANTEED) != 0;
    let caps = DpCaps {
        dw_size: std::mem::size_of::<DpCaps>() as DWORD,
        dw_flags: DPCAPS_GUARANTEEDSUPPORTED | DPCAPS_GUARANTEEDOPTIMIZED,
        dw_max_buffer_size: if guaranteed { 1_048_547 } else { 65_479 },
        dw_max_queue_size: 0,
        dw_max_players: if guaranteed { 64 } else { 65_536 },
        dw_hundred_baud: 0,
        dw_latency: 500,
        dw_max_local_players: 65_536,
        dw_header_length: std::mem::size_of::<DpspMsgHeader>() as DWORD,
        dw_timeout: 5_000,
    };
    std::ptr::write_unaligned(data.lp_caps, caps);
    DP_OK
}

unsafe extern "win64" fn dpws_open(_data: *mut c_void) -> HRESULT {
    DP_OK
}

unsafe extern "win64" fn dpws_remove_player_from_group(_data: *mut c_void) -> HRESULT {
    DP_OK
}

unsafe extern "win64" fn dpws_close_ex(_data: *mut c_void) -> HRESULT {
    DP_OK
}

unsafe extern "win64" fn dpws_shutdown_ex(_data: *mut c_void) -> HRESULT {
    DP_OK
}

unsafe extern "win64" fn dpws_get_address_choices(_data: *mut c_void) -> HRESULT {
    DPERR_UNSUPPORTED
}

unsafe extern "win64" fn dpws_send_ex(_data: *mut c_void) -> HRESULT {
    DP_OK
}

unsafe extern "win64" fn dpws_send_to_group_ex(_data: *mut c_void) -> HRESULT {
    DP_OK
}

unsafe extern "win64" fn dpws_cancel(_data: *mut c_void) -> HRESULT {
    DPERR_UNSUPPORTED
}

unsafe extern "win64" fn dpws_get_message_queue(_data: *mut c_void) -> HRESULT {
    DPERR_UNSUPPORTED
}

fn register_sp_callbacks_once() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        let ptrs: &[usize] = &[
            dpws_enum_sessions as *const () as usize,
            dpws_reply as *const () as usize,
            dpws_send as *const () as usize,
            dpws_add_player_to_group as *const () as usize,
            dpws_create_group as *const () as usize,
            dpws_create_player as *const () as usize,
            dpws_delete_group as *const () as usize,
            dpws_delete_player as *const () as usize,
            dpws_get_address as *const () as usize,
            dpws_get_caps as *const () as usize,
            dpws_open as *const () as usize,
            dpws_remove_player_from_group as *const () as usize,
            dpws_close_ex as *const () as usize,
            dpws_shutdown_ex as *const () as usize,
            dpws_get_address_choices as *const () as usize,
            dpws_send_ex as *const () as usize,
            dpws_send_to_group_ex as *const () as usize,
            dpws_cancel as *const () as usize,
            dpws_get_message_queue as *const () as usize,
        ];
        crate::com::register_vtable_ptrs(ptrs);
    });
}

// ============================================================================
// DLL Exports (dpwsockx.dll)
// ============================================================================

pub unsafe extern "win64" fn SPInit(lpsp_data: *mut SpInitData) -> HRESULT {
    if lpsp_data.is_null() {
        return DPERR_INVALIDPARAMS;
    }
    let mut init = std::ptr::read_unaligned(lpsp_data);
    let Some(sp_guid) = read_guid(init.lp_guid) else {
        return DPERR_INVALIDPARAMS;
    };
    if sp_guid != DPSPGUID_TCPIP {
        return DPERR_UNAVAILABLE;
    }
    if init.lp_cb.is_null() {
        return DPERR_INVALIDPARAMS;
    }

    register_sp_callbacks_once();

    let mut cb = std::ptr::read_unaligned(init.lp_cb);
    cb.enum_sessions = dpws_enum_sessions as *const () as usize;
    cb.reply = dpws_reply as *const () as usize;
    cb.send = dpws_send as *const () as usize;
    cb.add_player_to_group = dpws_add_player_to_group as *const () as usize;
    cb.create_group = dpws_create_group as *const () as usize;
    cb.create_player = dpws_create_player as *const () as usize;
    cb.delete_group = dpws_delete_group as *const () as usize;
    cb.delete_player = dpws_delete_player as *const () as usize;
    cb.get_address = dpws_get_address as *const () as usize;
    cb.get_caps = dpws_get_caps as *const () as usize;
    cb.open = dpws_open as *const () as usize;
    cb.remove_player_from_group = dpws_remove_player_from_group as *const () as usize;
    cb.close_ex = dpws_close_ex as *const () as usize;
    cb.shutdown_ex = dpws_shutdown_ex as *const () as usize;
    cb.get_address_choices = dpws_get_address_choices as *const () as usize;
    cb.send_ex = dpws_send_ex as *const () as usize;
    cb.send_to_group_ex = dpws_send_to_group_ex as *const () as usize;
    cb.cancel = dpws_cancel as *const () as usize;
    cb.get_message_queue = dpws_get_message_queue as *const () as usize;
    cb.close = 0;
    cb.send_to_group = 0;
    cb.shutdown = 0;
    std::ptr::write_unaligned(init.lp_cb, cb);

    init.dw_sp_header_size = std::mem::size_of::<DpspMsgHeader>() as DWORD;
    std::ptr::write_unaligned(lpsp_data, init);

    if !init.lp_isp.is_null() {
        let local_state = DpwsLocalState {
            initialized: 1,
            enum_port: DPWS_DEFAULT_ENUM_PORT,
            _pad: 0,
        };
        // IDirectPlaySP::SetSPData is vtable slot 13.
        let _ = com_call_slot(
            init.lp_isp,
            13,
            (&local_state as *const DpwsLocalState) as u64,
            std::mem::size_of::<DpwsLocalState>() as u64,
            DPSET_LOCAL as u64,
        );
    }

    DP_OK
}

pub unsafe extern "win64" fn DPWS_GetEnumPort(
    _unused: *mut c_void,
    out_port: *mut WORD,
) -> HRESULT {
    if !out_port.is_null() {
        std::ptr::write_unaligned(out_port, DPWS_DEFAULT_ENUM_PORT);
        DP_OK
    } else {
        DPWS_DEFAULT_ENUM_PORT as HRESULT
    }
}

pub unsafe extern "win64" fn DPWS_BuildIPMessageHeader(
    out_header: *mut DpspMsgHeader,
    msg_size: DWORD,
    token: DWORD,
    sock_addr: *const SockAddrIn,
) -> BOOL {
    if out_header.is_null() {
        return 0;
    }
    let sa = if sock_addr.is_null() {
        SockAddrIn::default()
    } else {
        std::ptr::read_unaligned(sock_addr)
    };
    let effective_token = if (token & 0xFFF0_0000) == 0 {
        DPSP_MSG_TOKEN_REMOTE
    } else {
        token & 0xFFF0_0000
    };
    let hdr = DpspMsgHeader {
        mixed: (msg_size & 0x000F_FFFF) | effective_token,
        sock_addr: sa,
    };
    std::ptr::write_unaligned(out_header, hdr);
    1
}

pub unsafe extern "win64" fn DllGetClassObject(
    _rclsid: *const Guid,
    _riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    CLASS_E_CLASSNOTAVAILABLE
}

pub unsafe extern "win64" fn DllCanUnloadNow() -> HRESULT {
    S_OK
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dpwsockx_spinit_caps_and_header() {
        unsafe {
            assert_eq!(SPInit(std::ptr::null_mut()), DPERR_INVALIDPARAMS);

            let mut bad_guid = Guid::ZERO;
            let mut cbs: DpspSpCallbacks = std::mem::zeroed();
            cbs.dw_size = std::mem::size_of::<DpspSpCallbacks>() as DWORD;
            let mut init = SpInitData {
                lp_cb: &mut cbs,
                lp_isp: std::ptr::null_mut(),
                lpsz_name: std::ptr::null_mut(),
                lp_guid: &mut bad_guid,
                dw_reserved1: 0,
                dw_reserved2: 0,
                dw_sp_header_size: 0,
                _pad0: 0,
                lp_address: std::ptr::null_mut(),
                dw_address_size: 0,
                dw_sp_version: 0,
            };
            assert_eq!(SPInit(&mut init), DPERR_UNAVAILABLE);

            let mut tcp_guid = DPSPGUID_TCPIP;
            init.lp_guid = &mut tcp_guid;
            assert_eq!(SPInit(&mut init), DP_OK);
            assert_eq!(init.dw_sp_header_size, 20);
            assert_ne!(cbs.send, 0);
            assert_ne!(cbs.get_caps, 0);
            assert_ne!(cbs.open, 0);

            // Invoke the returned GetCaps callback directly.
            let get_caps_fn: unsafe extern "win64" fn(*mut DpspGetCapsData) -> HRESULT =
                std::mem::transmute(cbs.get_caps);
            let mut caps = DpCaps::default();
            let mut caps_data = DpspGetCapsData {
                id_player: 0,
                _pad0: 0,
                lp_caps: &mut caps,
                dw_flags: DPGETCAPS_GUARANTEED,
                _pad1: 0,
                lp_isp: std::ptr::null_mut(),
            };
            assert_eq!(get_caps_fn(&mut caps_data), DP_OK);
            assert_eq!(caps.dw_max_buffer_size, 1_048_547);
            assert_eq!(caps.dw_header_length, 20);

            let mut port = 0u16;
            assert_eq!(DPWS_GetEnumPort(std::ptr::null_mut(), &mut port), DP_OK);
            assert_eq!(port, 47_624);

            let mut hdr = DpspMsgHeader::default();
            let sa = SockAddrIn {
                sin_family: 2,
                sin_port: 47_624u16.to_be(),
                sin_addr: u32::from_be_bytes([127, 0, 0, 1]).to_be(),
                sin_zero: [0; 8],
            };
            assert_eq!(DPWS_BuildIPMessageHeader(&mut hdr, 128, DPSP_MSG_TOKEN_SERVER, &sa), 1);
            let mixed = hdr.mixed;
            assert_eq!(mixed & 0x000F_FFFF, 128);
            assert_eq!(mixed & 0xFFF0_0000, DPSP_MSG_TOKEN_SERVER);

            let mut out: *mut c_void = 1usize as *mut c_void;
            assert_eq!(DllGetClassObject(&DPSPGUID_TCPIP, &DPSPGUID_TCPIP, &mut out), CLASS_E_CLASSNOTAVAILABLE);
            assert!(out.is_null());
            assert_eq!(DllCanUnloadNow(), S_OK);
        }
    }
}
