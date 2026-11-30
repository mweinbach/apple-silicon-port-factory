// Ported from Wine 11.23 dlls/dmusic32/ (LGPL-2.1-or-later)

//! `dmusic32.dll`: DirectMusic legacy MIDI port enumeration and emulation helper.
//!
//! Exports `CreateCDirectMusicEmulatePort` (ordinal 1), `EnumLegacyDevices`
//! (ordinal 2), and `CreateDMusicPort`. Delegates emulated port creation to
//! `crate::misc::dmusic::create_default_port`.

use std::ffi::c_void;
use std::ptr;

use crate::com::write_null_out;
use crate::misc::dmusic::common::DmusPortParams8;
use crate::misc::dmusic::create_default_port;
use crate::types::{E_OUTOFMEMORY, E_POINTER, HRESULT, S_OK};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[
    (1, "CreateCDirectMusicEmulatePort"),
    (2, "EnumLegacyDevices"),
];

/// Create an emulated DirectMusic port (`dmusic32.dll` ordinal 1).
pub unsafe extern "win64" fn CreateCDirectMusicEmulatePort(
    _p_port_caps: *const c_void,
    _p_dmusic: *mut c_void,
    pp_port: *mut *mut c_void,
) -> HRESULT {
    if pp_port.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_port);
    let port = create_default_port(None);
    if port.is_null() {
        return E_OUTOFMEMORY;
    }
    ptr::write_unaligned(pp_port, port);
    S_OK
}

/// Create a DirectMusic port backed by the builtin software synthesizer.
pub unsafe extern "win64" fn CreateDMusicPort(
    _p_dmusic: *mut c_void,
    p_port_params: *const DmusPortParams8,
    pp_port: *mut *mut c_void,
) -> HRESULT {
    if pp_port.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_port);
    let params = if !p_port_params.is_null() {
        let dw_size = ptr::read_unaligned(p_port_params as *const u32) as usize;
        if dw_size >= std::mem::size_of::<DmusPortParams8>() {
            Some(ptr::read_unaligned(p_port_params))
        } else {
            None
        }
    } else {
        None
    };
    let port = create_default_port(params.as_ref());
    if port.is_null() {
        return E_OUTOFMEMORY;
    }
    ptr::write_unaligned(pp_port, port);
    S_OK
}

/// Enumerate legacy WinMM/VxD MIDI devices for DirectMusic (`dmusic32.dll` ordinal 2).
///
/// Built-in software synthesizer ports are already enumerated directly by `dmusic.dll`,
/// so no additional legacy kernel/VxD ports exist to report.
pub unsafe extern "win64" fn EnumLegacyDevices(
    _p_context: *mut c_void,
    _p_callback: *mut c_void,
) -> HRESULT {
    log::debug!(target: "audio", "dmusic32!EnumLegacyDevices -> S_OK (0 legacy VxD MIDI devices)");
    S_OK
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{com_call_qi, com_call_release};
    use crate::misc::dmusic::common::IID_IDirectMusicPort;

    #[test]
    fn create_emulate_and_direct_ports_and_enum_legacy() {
        unsafe {
            assert_eq!(EnumLegacyDevices(ptr::null_mut(), ptr::null_mut()), S_OK);

            // Null out-pointer checks
            assert_eq!(
                CreateCDirectMusicEmulatePort(ptr::null(), ptr::null_mut(), ptr::null_mut()),
                E_POINTER
            );
            assert_eq!(
                CreateDMusicPort(ptr::null_mut(), ptr::null(), ptr::null_mut()),
                E_POINTER
            );

            // CreateCDirectMusicEmulatePort returns a real IDirectMusicPort
            let mut port1: *mut c_void = ptr::null_mut();
            assert_eq!(
                CreateCDirectMusicEmulatePort(ptr::null(), ptr::null_mut(), &mut port1),
                S_OK
            );
            assert!(!port1.is_null());
            let mut qi_port: *mut c_void = ptr::null_mut();
            assert_eq!(com_call_qi(port1, &IID_IDirectMusicPort, &mut qi_port), S_OK);
            assert!(!qi_port.is_null());
            com_call_release(qi_port);
            com_call_release(port1);

            // CreateDMusicPort works with unaligned output pointer
            let mut raw = [0u8; 16];
            let unaligned_out = raw.as_mut_ptr().add(1) as *mut *mut c_void;
            assert_eq!(
                CreateDMusicPort(ptr::null_mut(), ptr::null(), unaligned_out),
                S_OK
            );
            let port2 = ptr::read_unaligned(unaligned_out);
            assert!(!port2.is_null());
            com_call_release(port2);
        }
    }
}
