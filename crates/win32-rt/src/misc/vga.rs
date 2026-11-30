// Ported from Wine 11.23 dlls/vga/ (LGPL-2.1-or-later)
//! `vga.dll`: Legacy Windows NT standard VGA GDI display driver entry points
//! (`DrvEnableDriver`, `DrvDisableDriver`, `DrvQueryDriverInfo`).

#![allow(non_camel_case_types, non_snake_case)]

use crate::teb::set_last_error;
use crate::types::err::{ERROR_INSUFFICIENT_BUFFER, ERROR_INVALID_PARAMETER};
use crate::types::{BOOL, DWORD, FALSE, TRUE};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

pub const DDI_DRIVER_VERSION_NT4: DWORD = 0x0002_0000;
pub const DDI_DRIVER_VERSION_NT5: DWORD = 0x0003_0000;
pub const DDI_DRIVER_VERSION_NT5_01: DWORD = 0x0003_0100;
pub const DRVQUERY_USERMODE: DWORD = 1;

/// Exact x64 layout of `DRVENABLEDATA` (`<winddi.h>`): 16 bytes (`u32`, `u32`, `usize`).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct DRVENABLEDATA {
    pub iDriverVersion: DWORD,
    pub c: DWORD,
    pub pdrvfn: usize,
}
const _: () = assert!(std::mem::size_of::<DRVENABLEDATA>() == 16);

pub unsafe extern "win64" fn DrvEnableDriver(
    i_engine_version: DWORD,
    cj: DWORD,
    pded: *mut DRVENABLEDATA,
) -> BOOL {
    if pded.is_null() || (cj as usize) < std::mem::size_of::<DRVENABLEDATA>() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    if i_engine_version < DDI_DRIVER_VERSION_NT4 {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    pded.write_unaligned(DRVENABLEDATA {
        iDriverVersion: DDI_DRIVER_VERSION_NT5_01,
        c: 0,
        pdrvfn: 0,
    });
    TRUE
}

pub unsafe extern "win64" fn DrvDisableDriver() {}

pub unsafe extern "win64" fn DrvQueryDriverInfo(
    dw_mode: DWORD,
    p_buffer: *mut u8,
    cb_buf: DWORD,
    pcb_needed: *mut DWORD,
) -> BOOL {
    if dw_mode != DRVQUERY_USERMODE {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    if !pcb_needed.is_null() {
        pcb_needed.write_unaligned(4);
    }
    if p_buffer.is_null() || cb_buf < 4 {
        set_last_error(ERROR_INSUFFICIENT_BUFFER);
        return FALSE;
    }
    // VGA display driver is kernel-mode (0 = not user-mode printer driver).
    std::ptr::copy_nonoverlapping(0u32.to_le_bytes().as_ptr(), p_buffer, 4);
    TRUE
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exports_present_in_vga_table() {
        for sym in ["DrvDisableDriver", "DrvEnableDriver", "DrvQueryDriverInfo"] {
            assert!(
                crate::lookup("vga.dll", sym).is_some(),
                "missing vga.dll!{sym}"
            );
        }
    }

    #[test]
    fn drv_enable_and_query_info() {
        unsafe {
            assert_eq!(DrvEnableDriver(DDI_DRIVER_VERSION_NT5, 16, std::ptr::null_mut()), FALSE);

            let mut ded = DRVENABLEDATA::default();
            assert_eq!(DrvEnableDriver(0x0001_0000, 16, &mut ded), FALSE);
            assert_eq!(DrvEnableDriver(DDI_DRIVER_VERSION_NT5, 8, &mut ded), FALSE);
            assert_eq!(
                DrvEnableDriver(
                    DDI_DRIVER_VERSION_NT5_01,
                    std::mem::size_of::<DRVENABLEDATA>() as DWORD,
                    &mut ded
                ),
                TRUE
            );
            assert_eq!(ded.iDriverVersion, DDI_DRIVER_VERSION_NT5_01);
            assert_eq!(ded.c, 0);

            let mut needed = 0u32;
            let mut val = 0xFFFF_FFFFu32.to_le_bytes();
            assert_eq!(DrvQueryDriverInfo(DRVQUERY_USERMODE, val.as_mut_ptr(), 4, &mut needed), TRUE);
            assert_eq!(needed, 4);
            assert_eq!(u32::from_le_bytes(val), 0);
            assert_eq!(DrvQueryDriverInfo(99, val.as_mut_ptr(), 4, &mut needed), FALSE);

            DrvDisableDriver();
        }
    }
}
