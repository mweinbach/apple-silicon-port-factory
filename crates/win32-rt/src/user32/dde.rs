//! Dynamic Data Exchange. The wire LPARAM formats and DDEML handle rules
//! follow Wine 12.0-rc2 dlls/user32/dde_misc.c, dde_private.h and tests/dde.c.
//! Copyright 1997 Alexandre Julliard and Len White, 1999 Keith Matthews,
//! 2000 Corel, 2001 Eric Pouech, 2003-2005 Dmitry Timoshkov.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::{e, guest, set_error, LPARAM};
use crate::kernel32::memory::{
    GlobalAlloc, GlobalFree, GlobalHandle, GlobalLock, GlobalSize, GlobalUnlock,
};
use crate::types::{BOOL, FALSE, HANDLE, TRUE};

mod manager;
pub(super) mod quality;
// @exports DdeGetQualityOfService DdeImpersonateClient DdeSetQualityOfService ImpersonateDdeClientWindow
pub use manager::conversation::DdeImpersonateClient;
pub(crate) use manager::conversation::monitor_error;
pub use quality::{DdeGetQualityOfService, DdeSetQualityOfService, ImpersonateDdeClientWindow};
pub(crate) use manager::initialize_service;
// @exports DdeClientTransaction DdeAbandonTransaction DdeEnableCallback DdePostAdvise DdeReconnect
pub use manager::conversation::transaction::{
    DdeAbandonTransaction, DdeClientTransaction, DdeEnableCallback, DdePostAdvise, DdeReconnect,
};
// @exports DdeNameService DdeConnect DdeDisconnect DdeConnectList DdeQueryNextServer DdeDisconnectList
// @exports DdeSetUserHandle DdeQueryConvInfo
pub use manager::conversation::{
    DdeConnect, DdeConnectList, DdeDisconnect, DdeDisconnectList, DdeNameService, DdeQueryConvInfo,
    DdeQueryNextServer, DdeSetUserHandle,
};
// @exports DdeInitializeA DdeInitializeW DdeUninitialize DdeGetLastError
// @exports DdeCreateStringHandleA DdeCreateStringHandleW DdeKeepStringHandle DdeFreeStringHandle
// @exports DdeQueryStringA DdeQueryStringW DdeCmpStringHandles
// @exports DdeCreateDataHandle DdeAddData DdeGetData DdeAccessData DdeUnaccessData DdeFreeDataHandle
pub use manager::{
    DdeAccessData, DdeAddData, DdeCmpStringHandles, DdeCreateDataHandle, DdeCreateStringHandleA,
    DdeCreateStringHandleW, DdeFreeDataHandle, DdeFreeStringHandle, DdeGetData, DdeGetLastError,
    DdeInitializeA, DdeInitializeW, DdeKeepStringHandle, DdeQueryStringA, DdeQueryStringW,
    DdeUnaccessData, DdeUninitialize,
};

const WM_DDE_ADVISE: u32 = 0x03e2;
const WM_DDE_ACK: u32 = 0x03e4;
const WM_DDE_DATA: u32 = 0x03e5;
const WM_DDE_POKE: u32 = 0x03e7;
const WM_DDE_EXECUTE: u32 = 0x03e8;
const GMEM_DDESHARE: u32 = 0x2000;
const PAIR_SIZE: usize = std::mem::size_of::<[usize; 2]>();

fn packed(message: u32) -> bool {
    matches!(
        message,
        WM_DDE_ADVISE | WM_DDE_ACK | WM_DDE_DATA | WM_DDE_POKE
    )
}

fn words(lo: usize, hi: usize) -> u32 {
    (lo as u16 as u32) | ((hi as u16 as u32) << 16)
}

unsafe fn pair(parameter: LPARAM, replacement: Option<[usize; 2]>) -> Option<[usize; 2]> {
    let h = parameter as HANDLE;
    if h.is_null() || GlobalSize(h) < PAIR_SIZE {
        return None;
    }
    let p = GlobalLock(h).cast::<[usize; 2]>();
    if p.is_null() {
        return None;
    }
    let data = if !guest::valid(p as usize, PAIR_SIZE, replacement.is_some()) {
        None
    } else if let Some(new) = replacement {
        p.write_unaligned(new);
        Some(new)
    } else {
        Some(p.read_unaligned())
    };
    GlobalUnlock(h);
    data
}

pub unsafe extern "win64" fn PackDDElParam(msg: u32, lo: usize, hi: usize) -> LPARAM {
    if packed(msg) {
        let h = GlobalAlloc(GMEM_DDESHARE, PAIR_SIZE);
        if h.is_null() {
            return 0;
        }
        if pair(h as LPARAM, Some([lo, hi])).is_none() {
            GlobalFree(h);
            return 0;
        }
        h as LPARAM
    } else if msg == WM_DDE_EXECUTE {
        hi as LPARAM
    } else {
        // MAKELONG sign extends the 32-bit LONG on Win64.
        words(lo, hi) as i32 as LPARAM
    }
}

pub unsafe extern "win64" fn UnpackDDElParam(
    msg: u32,
    parameter: LPARAM,
    lo: *mut usize,
    hi: *mut usize,
) -> BOOL {
    if (!lo.is_null() && !guest::valid(lo as usize, 8, true))
        || (!hi.is_null() && !guest::valid(hi as usize, 8, true))
    {
        set_error(e::NOACCESS);
        return FALSE;
    }
    let pair = if packed(msg) {
        pair(parameter, None)
    } else if msg == WM_DDE_EXECUTE {
        Some([0, parameter as usize])
    } else {
        Some([parameter as u16 as usize, (parameter >> 16) as u16 as usize])
    };
    let [low, high] = pair.unwrap_or_default();
    if !lo.is_null() {
        lo.write_unaligned(low);
    }
    if !hi.is_null() {
        hi.write_unaligned(high);
    }
    pair.is_some() as BOOL
}

pub unsafe extern "win64" fn FreeDDElParam(msg: u32, parameter: LPARAM) -> BOOL {
    if !packed(msg) || parameter == 0 || GlobalHandle(parameter as *const _).is_null() {
        return TRUE;
    }
    GlobalFree(parameter as HANDLE).is_null() as BOOL
}

pub unsafe extern "win64" fn ReuseDDElParam(
    parameter: LPARAM,
    from: u32,
    to: u32,
    lo: usize,
    hi: usize,
) -> LPARAM {
    if !packed(from) {
        return PackDDElParam(to, lo, hi);
    }
    if packed(to) {
        return pair(parameter, Some([lo, hi])).map_or(0, |_| parameter);
    }
    if FreeDDElParam(from, parameter) == FALSE {
        return 0;
    }
    if to == WM_DDE_EXECUTE {
        hi as LPARAM
    } else {
        // The packed-to-immediate reuse case uses MAKELPARAM (DWORD).
        words(lo, hi) as LPARAM
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::null_mut;

    #[test]
    fn dde_packed_parameters_reuse_full_width_and_immediate_signed_words() {
        unsafe {
            for (name, address) in [
                ("PackDDElParam", PackDDElParam as *const ()),
                ("UnpackDDElParam", UnpackDDElParam as *const ()),
                ("ReuseDDElParam", ReuseDDElParam as *const ()),
                ("FreeDDElParam", FreeDDElParam as *const ()),
            ] {
                assert_eq!(crate::lookup("user32.dll", name), Some(address), "{name}");
            }
            const LO: usize = 0x1122_3344_5566_cafe;
            const HI: usize = 0x7788_99aa_bbcc_beef;
            let mut out = [0xafu8; 18];
            let lo = out.as_mut_ptr().add(1).cast::<usize>();
            let hi = out.as_mut_ptr().add(9).cast::<usize>();
            for msg in [0x3e0, 0x3e1, 0x3e3, 0x3e6] {
                let p = PackDDElParam(msg, LO, HI);
                assert_eq!(p, 0xbeef_cafeu32 as i32 as isize);
                assert_eq!(UnpackDDElParam(msg, p, lo, hi), TRUE);
                assert_eq!((lo.read_unaligned(), hi.read_unaligned()), (0xcafe, 0xbeef));
                assert_eq!(FreeDDElParam(msg, p), TRUE);
            }
            for msg in [WM_DDE_ADVISE, WM_DDE_ACK, WM_DDE_DATA, WM_DDE_POKE] {
                let p = PackDDElParam(msg, LO, HI);
                assert_ne!(p, 0);
                assert_eq!(GlobalSize(p as HANDLE), PAIR_SIZE);
                assert_eq!(UnpackDDElParam(msg, p, lo, hi), TRUE);
                assert_eq!((lo.read_unaligned(), hi.read_unaligned()), (LO, HI));
                assert_eq!(ReuseDDElParam(p, msg, WM_DDE_ACK, HI, LO), p);
                assert_eq!(UnpackDDElParam(WM_DDE_ACK, p, lo, null_mut()), TRUE);
                assert_eq!(lo.read_unaligned(), HI);
                let q = ReuseDDElParam(p, WM_DDE_ACK, WM_DDE_EXECUTE, LO, HI);
                assert_eq!(q, HI as LPARAM);
                assert_eq!(UnpackDDElParam(WM_DDE_EXECUTE, q, lo, hi), TRUE);
                assert_eq!((lo.read_unaligned(), hi.read_unaligned()), (0, HI));
                assert_eq!(FreeDDElParam(WM_DDE_EXECUTE, q), TRUE);
                assert_eq!(UnpackDDElParam(msg, 0, lo, hi), FALSE);
                assert_eq!((lo.read_unaligned(), hi.read_unaligned()), (0, 0));
            }
            let small = GlobalAlloc(GMEM_DDESHARE, PAIR_SIZE - 1);
            assert_eq!(UnpackDDElParam(WM_DDE_DATA, small as LPARAM, lo, hi), FALSE);
            assert_eq!(
                ReuseDDElParam(small as LPARAM, WM_DDE_DATA, WM_DDE_ACK, LO, HI),
                0
            );
            assert_eq!(FreeDDElParam(WM_DDE_DATA, small as LPARAM), TRUE);
            assert_eq!((out[0], out[17]), (0xaf, 0xaf));
        }
    }
}
