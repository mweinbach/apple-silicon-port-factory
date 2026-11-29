// Ported from Wine 11.23 dlls/msvcp_win/ (LGPL-2.1-or-later)
//! `msvcp_win.dll` — Windows 10+ system inbox C++ standard library runtime.
//!
//! On Windows 10/11 and in Wine 11.23, `msvcp_win.dll` exports the same ABI surface as
//! `msvcp140.dll`. All C++ stream, locale, facet, mutex, condvar, thread, and concurrency
//! runtime functions already implemented in [`crate::misc::msvcp140`] are forwarded directly
//! without duplicating C++ runtime logic; the remaining unmangled `msvcp_win` C/math/locale/
//! threading/filesystem exports (and standard stream statics) are implemented cleanly here.

#![allow(non_snake_case, non_camel_case_types, non_upper_case_globals)]

use std::cell::UnsafeCell;
use std::ffi::c_void;
use std::ptr;
use std::sync::OnceLock;

use super::msvcp140::{
    self, BasicIos, BasicIosW, BasicStreambuf, BasicStreambufW, CndInternal, Collvec, Cvtvec,
    MtxInternal, StaticOstream, ThrdT, Xtime,
};
use crate::kernel32::file::{
    CopyFileW, CreateDirectoryW, CreateFileW, CreateHardLinkW, CreateSymbolicLinkW, DeleteFileW,
    FindClose, FindFirstFileW, FindNextFileW, GetCurrentDirectoryW, GetFileAttributesExW,
    GetFileAttributesW, GetFileInformationByHandle, GetFileTime, GetTempPathW, MoveFileExW,
    RemoveDirectoryW, SetCurrentDirectoryW, SetEndOfFile, SetFilePointerEx, SetFileTime,
};
use crate::kernel32::process::GetLastError;
use crate::kernel32::string::{
    CompareStringA, CompareStringW, LCMapStringA, LCMapStringW, MultiByteToWideChar,
    WideCharToMultiByte,
};
use crate::kernel32::threads::{CloseHandle, GetCurrentThread, GetCurrentThreadId};
use crate::types::{FILETIME, INVALID_HANDLE_VALUE};
use crate::{Export, Ptr};

pub static ORDINALS: &[(u16, &str)] = &[];

// ---------------------------------------------------------------------------
// Runtime-cached pointer forwarding to `crate::misc::msvcp140::EXTRA_EXPORTS`
// ---------------------------------------------------------------------------

#[inline]
fn resolve_msvcp140(name: &str) -> usize {
    static STREAM_VTBLS_REG: std::sync::Once = std::sync::Once::new();
    STREAM_VTBLS_REG.call_once(|| {
        crate::com::register_vtbl_struct(&MPW_BASIC_IOS_VTABLE);
        crate::com::register_vtbl_struct(&MPW_BASIC_IOS_W_VTABLE);
        crate::com::register_vtbl_struct(&MPW_STREAMBUF_VTABLE);
        crate::com::register_vtbl_struct(&MPW_STREAMBUF_W_VTABLE);
    });
    for exp in msvcp140::EXTRA_EXPORTS {
        if exp.name == name {
            return exp.ptr.0 as usize;
        }
    }
    0
}

macro_rules! fwd_mp {
    ($fn_name:ident, $sym:literal, 0) => {
        unsafe extern "win64" fn $fn_name() -> u64 {
            static SLOT: OnceLock<usize> = OnceLock::new();
            let p = *SLOT.get_or_init(|| resolve_msvcp140($sym));
            if p == 0 {
                return 0;
            }
            let f: unsafe extern "win64" fn() -> u64 = unsafe { std::mem::transmute(p) };
            unsafe { f() }
        }
    };
    ($fn_name:ident, $sym:literal, 1) => {
        unsafe extern "win64" fn $fn_name(a0: u64) -> u64 {
            static SLOT: OnceLock<usize> = OnceLock::new();
            let p = *SLOT.get_or_init(|| resolve_msvcp140($sym));
            if p == 0 {
                return 0;
            }
            let f: unsafe extern "win64" fn(u64) -> u64 = unsafe { std::mem::transmute(p) };
            unsafe { f(a0) }
        }
    };
    ($fn_name:ident, $sym:literal, 2) => {
        unsafe extern "win64" fn $fn_name(a0: u64, a1: u64) -> u64 {
            static SLOT: OnceLock<usize> = OnceLock::new();
            let p = *SLOT.get_or_init(|| resolve_msvcp140($sym));
            if p == 0 {
                return 0;
            }
            let f: unsafe extern "win64" fn(u64, u64) -> u64 = unsafe { std::mem::transmute(p) };
            unsafe { f(a0, a1) }
        }
    };
    ($fn_name:ident, $sym:literal, 3) => {
        unsafe extern "win64" fn $fn_name(a0: u64, a1: u64, a2: u64) -> u64 {
            static SLOT: OnceLock<usize> = OnceLock::new();
            let p = *SLOT.get_or_init(|| resolve_msvcp140($sym));
            if p == 0 {
                return 0;
            }
            let f: unsafe extern "win64" fn(u64, u64, u64) -> u64 = unsafe { std::mem::transmute(p) };
            unsafe { f(a0, a1, a2) }
        }
    };
    ($fn_name:ident, $sym:literal, 4) => {
        unsafe extern "win64" fn $fn_name(a0: u64, a1: u64, a2: u64, a3: u64) -> u64 {
            static SLOT: OnceLock<usize> = OnceLock::new();
            let p = *SLOT.get_or_init(|| resolve_msvcp140($sym));
            if p == 0 {
                return 0;
            }
            let f: unsafe extern "win64" fn(u64, u64, u64, u64) -> u64 =
                unsafe { std::mem::transmute(p) };
            unsafe { f(a0, a1, a2, a3) }
        }
    };
    ($fn_name:ident, $sym:literal, 5) => {
        unsafe extern "win64" fn $fn_name(a0: u64, a1: u64, a2: u64, a3: u64, a4: u64) -> u64 {
            static SLOT: OnceLock<usize> = OnceLock::new();
            let p = *SLOT.get_or_init(|| resolve_msvcp140($sym));
            if p == 0 {
                return 0;
            }
            let f: unsafe extern "win64" fn(u64, u64, u64, u64, u64) -> u64 =
                unsafe { std::mem::transmute(p) };
            unsafe { f(a0, a1, a2, a3, a4) }
        }
    };
    ($fn_name:ident, $sym:literal, 7) => {
        unsafe extern "win64" fn $fn_name(
            a0: u64,
            a1: u64,
            a2: u64,
            a3: u64,
            a4: u64,
            a5: u64,
            a6: u64,
        ) -> u64 {
            static SLOT: OnceLock<usize> = OnceLock::new();
            let p = *SLOT.get_or_init(|| resolve_msvcp140($sym));
            if p == 0 {
                return 0;
            }
            let f: unsafe extern "win64" fn(u64, u64, u64, u64, u64, u64, u64) -> u64 =
                unsafe { std::mem::transmute(p) };
            unsafe { f(a0, a1, a2, a3, a4, a5, a6) }
        }
    };
    ($fn_name:ident, $sym:literal, 8) => {
        unsafe extern "win64" fn $fn_name(
            a0: u64,
            a1: u64,
            a2: u64,
            a3: u64,
            a4: u64,
            a5: u64,
            a6: u64,
            a7: u64,
        ) -> u64 {
            static SLOT: OnceLock<usize> = OnceLock::new();
            let p = *SLOT.get_or_init(|| resolve_msvcp140($sym));
            if p == 0 {
                return 0;
            }
            let f: unsafe extern "win64" fn(u64, u64, u64, u64, u64, u64, u64, u64) -> u64 =
                unsafe { std::mem::transmute(p) };
            unsafe { f(a0, a1, a2, a3, a4, a5, a6, a7) }
        }
    };
}

// ---------------------------------------------------------------------------
// Forwarded `win64_bridge!` float helpers from `msvcp140`
// ---------------------------------------------------------------------------

unsafe extern "win64" fn mpw_ostream_shl_f32(this: *mut u8, v: f32) -> *mut u8 {
    static SLOT: OnceLock<usize> = OnceLock::new();
    let p = *SLOT
        .get_or_init(|| resolve_msvcp140("??6?$basic_ostream@DU?$char_traits@D@std@@@std@@QEAAAEAV01@M@Z"));
    if p == 0 {
        return this;
    }
    #[cfg(target_arch = "aarch64")]
    {
        type BridgeFn = unsafe extern "C" fn(
            u64, u64, u64, u64, u64, u64, u64, u64,
            u64, u64, u64, u64, u64, u64, u64, u64,
            f64, f64, f64, f64,
        ) -> *mut u8;
        let f: BridgeFn = unsafe { std::mem::transmute(p) };
        unsafe {
            f(
                this as u64, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
                0.0, f64::from_bits(v.to_bits() as u64), 0.0, 0.0,
            )
        }
    }
    #[cfg(not(target_arch = "aarch64"))]
    {
        let f: unsafe extern "win64" fn(*mut u8, f32) -> *mut u8 = unsafe { std::mem::transmute(p) };
        unsafe { f(this, v) }
    }
}
crate::win64_bridge!(fn mpw_ostream_shl_f32(*mut u8, f32) -> *mut u8);

unsafe extern "win64" fn mpw_ostream_shl_f64(this: *mut u8, v: f64) -> *mut u8 {
    static SLOT: OnceLock<usize> = OnceLock::new();
    let p = *SLOT
        .get_or_init(|| resolve_msvcp140("??6?$basic_ostream@DU?$char_traits@D@std@@@std@@QEAAAEAV01@N@Z"));
    if p == 0 {
        return this;
    }
    #[cfg(target_arch = "aarch64")]
    {
        type BridgeFn = unsafe extern "C" fn(
            u64, u64, u64, u64, u64, u64, u64, u64,
            u64, u64, u64, u64, u64, u64, u64, u64,
            f64, f64, f64, f64,
        ) -> *mut u8;
        let f: BridgeFn = unsafe { std::mem::transmute(p) };
        unsafe {
            f(
                this as u64, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
                0.0, v, 0.0, 0.0,
            )
        }
    }
    #[cfg(not(target_arch = "aarch64"))]
    {
        let f: unsafe extern "win64" fn(*mut u8, f64) -> *mut u8 = unsafe { std::mem::transmute(p) };
        unsafe { f(this, v) }
    }
}
crate::win64_bridge!(fn mpw_ostream_shl_f64(*mut u8, f64) -> *mut u8);

unsafe extern "win64" fn mpw_fexp_impl(px: *mut f32, y: f32, eoff: i16) -> i16 {
    static SLOT: OnceLock<usize> = OnceLock::new();
    let p = *SLOT.get_or_init(|| resolve_msvcp140("_FExp"));
    if p == 0 {
        return 0;
    }
    #[cfg(target_arch = "aarch64")]
    {
        type BridgeFn = unsafe extern "C" fn(
            u64, u64, u64, u64, u64, u64, u64, u64,
            u64, u64, u64, u64, u64, u64, u64, u64,
            f64, f64, f64, f64,
        ) -> i16;
        let f: BridgeFn = unsafe { std::mem::transmute(p) };
        unsafe {
            f(
                px as u64, 0, eoff as u16 as u64, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
                0.0, f64::from_bits(y.to_bits() as u64), 0.0, 0.0,
            )
        }
    }
    #[cfg(not(target_arch = "aarch64"))]
    {
        let f: unsafe extern "win64" fn(*mut f32, f32, i16) -> i16 = unsafe { std::mem::transmute(p) };
        unsafe { f(px, y, eoff) }
    }
}
crate::win64_bridge!(fn mpw_fexp_impl(*mut f32, f32, i16) -> i16);

// ---------------------------------------------------------------------------
// Forwarded `msvcp140` C++ methods (220 symbols matching `msvcp_win.spec`)
// ---------------------------------------------------------------------------

fwd_mp!(mp_000, "??0?$basic_ios@DU?$char_traits@D@std@@@std@@IEAA@XZ", 1);
fwd_mp!(mp_001, "??0?$basic_ios@DU?$char_traits@D@std@@@std@@QEAA@PEAV?$basic_streambuf@DU?$char_traits@D@std@@@1@@Z", 2);
fwd_mp!(mp_002, "??0?$basic_ios@_WU?$char_traits@_W@std@@@std@@IEAA@XZ", 1);
fwd_mp!(mp_003, "??0?$basic_iostream@DU?$char_traits@D@std@@@std@@QEAA@PEAV?$basic_streambuf@DU?$char_traits@D@std@@@1@@Z", 3);
fwd_mp!(mp_004, "??0?$basic_iostream@_WU?$char_traits@_W@std@@@std@@QEAA@PEAV?$basic_streambuf@_WU?$char_traits@_W@std@@@1@@Z", 3);
fwd_mp!(mp_005, "??0?$basic_istream@DU?$char_traits@D@std@@@std@@QEAA@PEAV?$basic_streambuf@DU?$char_traits@D@std@@@1@_N@Z", 4);
fwd_mp!(mp_006, "??0?$basic_ostream@DU?$char_traits@D@std@@@std@@QEAA@PEAV?$basic_streambuf@DU?$char_traits@D@std@@@1@_N@Z", 4);
fwd_mp!(mp_007, "??0?$basic_streambuf@DU?$char_traits@D@std@@@std@@IEAA@XZ", 1);
fwd_mp!(mp_008, "??0?$basic_streambuf@_WU?$char_traits@_W@std@@@std@@IEAA@XZ", 1);
fwd_mp!(mp_009, "??0?$codecvt@_UDU_Mbstatet@@@std@@QEAA@_K@Z", 2);
fwd_mp!(mp_010, "??0?$codecvt@_WDU_Mbstatet@@@std@@QEAA@_K@Z", 2);
fwd_mp!(mp_011, "??0_Locinfo@std@@QEAA@HPEBD@Z", 3);
fwd_mp!(mp_012, "??0_Locinfo@std@@QEAA@PEBD@Z", 2);
fwd_mp!(mp_013, "??0_Lockit@std@@QEAA@H@Z", 2);
fwd_mp!(mp_014, "??0facet@locale@std@@IEAA@_K@Z", 2);
fwd_mp!(mp_015, "??0task_continuation_context@Concurrency@@AEAA@XZ", 1);
fwd_mp!(mp_016, "??1?$basic_ios@DU?$char_traits@D@std@@@std@@UEAA@XZ", 1);
fwd_mp!(mp_017, "??1?$basic_ios@_WU?$char_traits@_W@std@@@std@@UEAA@XZ", 1);
fwd_mp!(mp_018, "??1?$basic_iostream@DU?$char_traits@D@std@@@std@@UEAA@XZ", 1);
fwd_mp!(mp_019, "??1?$basic_iostream@_WU?$char_traits@_W@std@@@std@@UEAA@XZ", 1);
fwd_mp!(mp_020, "??1?$basic_istream@DU?$char_traits@D@std@@@std@@UEAA@XZ", 1);
fwd_mp!(mp_021, "??1?$basic_ostream@DU?$char_traits@D@std@@@std@@UEAA@XZ", 1);
fwd_mp!(mp_022, "??1?$basic_streambuf@DU?$char_traits@D@std@@@std@@UEAA@XZ", 1);
fwd_mp!(mp_023, "??1?$basic_streambuf@_WU?$char_traits@_W@std@@@std@@UEAA@XZ", 1);
fwd_mp!(mp_024, "??1?$codecvt@_UDU_Mbstatet@@@std@@MEAA@XZ", 1);
fwd_mp!(mp_025, "??1?$codecvt@_WDU_Mbstatet@@@std@@MEAA@XZ", 1);
fwd_mp!(mp_026, "??1_Locinfo@std@@QEAA@XZ", 1);
fwd_mp!(mp_027, "??1_Lockit@std@@QEAA@XZ", 1);
fwd_mp!(mp_028, "??1facet@locale@std@@MEAA@XZ", 1);
fwd_mp!(mp_029, "??4?$_Yarn@D@std@@QEAAAEAV01@PEBD@Z", 2);
fwd_mp!(mp_030, "??6?$basic_ostream@DU?$char_traits@D@std@@@std@@QEAAAEAV01@F@Z", 2);
fwd_mp!(mp_031, "??6?$basic_ostream@DU?$char_traits@D@std@@@std@@QEAAAEAV01@G@Z", 2);
fwd_mp!(mp_032, "??6?$basic_ostream@DU?$char_traits@D@std@@@std@@QEAAAEAV01@H@Z", 2);
fwd_mp!(mp_033, "??6?$basic_ostream@DU?$char_traits@D@std@@@std@@QEAAAEAV01@I@Z", 2);
fwd_mp!(mp_034, "??6?$basic_ostream@DU?$char_traits@D@std@@@std@@QEAAAEAV01@J@Z", 2);
fwd_mp!(mp_035, "??6?$basic_ostream@DU?$char_traits@D@std@@@std@@QEAAAEAV01@K@Z", 2);
fwd_mp!(mp_036, "??6?$basic_ostream@DU?$char_traits@D@std@@@std@@QEAAAEAV01@P6AAEAV01@AEAV01@@Z@Z", 2);
fwd_mp!(mp_037, "??6?$basic_ostream@DU?$char_traits@D@std@@@std@@QEAAAEAV01@P6AAEAVios_base@1@AEAV21@@Z@Z", 2);
fwd_mp!(mp_038, "??6?$basic_ostream@DU?$char_traits@D@std@@@std@@QEAAAEAV01@PEBX@Z", 2);
fwd_mp!(mp_039, "??6?$basic_ostream@DU?$char_traits@D@std@@@std@@QEAAAEAV01@_J@Z", 2);
fwd_mp!(mp_040, "??6?$basic_ostream@DU?$char_traits@D@std@@@std@@QEAAAEAV01@_K@Z", 2);
fwd_mp!(mp_041, "??6?$basic_ostream@DU?$char_traits@D@std@@@std@@QEAAAEAV01@_N@Z", 2);
fwd_mp!(mp_042, "??6?$basic_ostream@_WU?$char_traits@_W@std@@@std@@QEAAAEAV01@I@Z", 2);
fwd_mp!(mp_043, "??6?$basic_ostream@_WU?$char_traits@_W@std@@@std@@QEAAAEAV01@P6AAEAVios_base@1@AEAV21@@Z@Z", 2);
fwd_mp!(mp_044, "??Bid@locale@std@@QEAA_KXZ", 1);
fwd_mp!(mp_045, "??Bios_base@std@@QEBA_NXZ", 1);
fwd_mp!(mp_046, "?GetCurrentThreadId@platform@details@Concurrency@@YAJXZ", 0);
fwd_mp!(mp_047, "?ReportUnhandledError@_ExceptionHolder@details@Concurrency@@AEAAXXZ", 0);
fwd_mp!(mp_048, "?_Addfac@_Locimp@locale@std@@AEAAXPEAVfacet@23@_K@Z", 3);
fwd_mp!(mp_049, "?_CallInContext@_ContextCallback@details@Concurrency@@QEBAXV?$function@$$A6AXXZ@std@@_N@Z", 3);
fwd_mp!(mp_050, "?_Capture@_ContextCallback@details@Concurrency@@AEAAXXZ", 0);
fwd_mp!(mp_051, "?_Decref@facet@locale@std@@UEAAPEAV_Facet_base@3@XZ", 1);
fwd_mp!(mp_052, "?_Execute_once@std@@YAHAEAUonce_flag@1@P6AHPEAX1PEAPEAX@Z1@Z", 3);
fwd_mp!(mp_053, "?_Fiopen@std@@YAPEAU_iobuf@@PEBDHH@Z", 3);
fwd_mp!(mp_054, "?_Fiopen@std@@YAPEAU_iobuf@@PEB_WHH@Z", 3);
fwd_mp!(mp_055, "?_Getcat@?$codecvt@DDU_Mbstatet@@@std@@SA_KPEAPEBVfacet@locale@2@PEBV42@@Z", 2);
fwd_mp!(mp_056, "?_Getcat@?$codecvt@_WDU_Mbstatet@@@std@@SA_KPEAPEBVfacet@locale@2@PEBV42@@Z", 2);
fwd_mp!(mp_057, "?_Getcat@?$ctype@D@std@@SA_KPEAPEBVfacet@locale@2@PEBV42@@Z", 2);
fwd_mp!(mp_058, "?_Getcat@?$ctype@_W@std@@SA_KPEAPEBVfacet@locale@2@PEBV42@@Z", 2);
fwd_mp!(mp_059, "?_Getcat@?$time_put@DV?$ostreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@SA_KPEAPEBVfacet@locale@2@PEBV42@@Z", 2);
fwd_mp!(mp_060, "?_Getcoll@_Locinfo@std@@QEBA?AU_Collvec@@XZ", 2);
fwd_mp!(mp_061, "?_Getcvt@_Locinfo@std@@QEBA?AU_Cvtvec@@XZ", 2);
fwd_mp!(mp_062, "?_Getfalse@_Locinfo@std@@QEBAPEBDXZ", 1);
fwd_mp!(mp_063, "?_Getgloballocale@locale@std@@CAPEAV_Locimp@12@XZ", 0);
fwd_mp!(mp_064, "?_Getlconv@_Locinfo@std@@QEBAPEBUlconv@@XZ", 1);
fwd_mp!(mp_065, "?_Getname@_Locinfo@std@@QEBAPEBDXZ", 1);
fwd_mp!(mp_066, "?_Gettrue@_Locinfo@std@@QEBAPEBDXZ", 1);
fwd_mp!(mp_067, "?_Gnavail@?$basic_streambuf@DU?$char_traits@D@std@@@std@@IEBA_JXZ", 1);
fwd_mp!(mp_068, "?_Gndec@?$basic_streambuf@DU?$char_traits@D@std@@@std@@IEAAPEADXZ", 1);
fwd_mp!(mp_069, "?_Gninc@?$basic_streambuf@DU?$char_traits@D@std@@@std@@IEAAPEADXZ", 1);
fwd_mp!(mp_070, "?_Incref@facet@locale@std@@UEAAXXZ", 1);
fwd_mp!(mp_071, "?_Init@?$basic_streambuf@DU?$char_traits@D@std@@@std@@IEAAXPEAPEAD0PEAH001@Z", 7);
fwd_mp!(mp_072, "?_Init@?$basic_streambuf@DU?$char_traits@D@std@@@std@@IEAAXXZ", 1);
fwd_mp!(mp_073, "?_Init@locale@std@@CAPEAV_Locimp@12@_N@Z", 1);
fwd_mp!(mp_074, "?_Ipfx@?$basic_istream@DU?$char_traits@D@std@@@std@@QEAA_N_N@Z", 2);
fwd_mp!(mp_075, "?_IsCurrentOriginSTA@_ContextCallback@details@Concurrency@@CA_NXZ", 0);
fwd_mp!(mp_076, "?_Locimp_Addfac@_Locimp@locale@std@@CAXPEAV123@PEAVfacet@23@_K@Z", 3);
fwd_mp!(mp_077, "?_Lock@?$basic_streambuf@DU?$char_traits@D@std@@@std@@UEAAXXZ", 1);
fwd_mp!(mp_078, "?_Lock@?$basic_streambuf@_WU?$char_traits@_W@std@@@std@@UEAAXXZ", 1);
fwd_mp!(mp_079, "?_LogCancelTask@_TaskEventLogger@details@Concurrency@@QEAAXXZ", 0);
fwd_mp!(mp_080, "?_LogScheduleTask@_TaskEventLogger@details@Concurrency@@QEAAX_N@Z", 0);
fwd_mp!(mp_081, "?_LogTaskCompleted@_TaskEventLogger@details@Concurrency@@QEAAXXZ", 0);
fwd_mp!(mp_082, "?_LogTaskExecutionCompleted@_TaskEventLogger@details@Concurrency@@QEAAXXZ", 0);
fwd_mp!(mp_083, "?_LogWorkItemCompleted@_TaskEventLogger@details@Concurrency@@QEAAXXZ", 0);
fwd_mp!(mp_084, "?_LogWorkItemStarted@_TaskEventLogger@details@Concurrency@@QEAAXXZ", 0);
fwd_mp!(mp_085, "?_Makeloc@_Locimp@locale@std@@CAPEAV123@AEBV_Locinfo@3@HPEAV123@PEBV23@@Z", 4);
fwd_mp!(mp_086, "?_New_Locimp@_Locimp@locale@std@@CAPEAV123@AEBV123@@Z", 1);
fwd_mp!(mp_087, "?_New_Locimp@_Locimp@locale@std@@CAPEAV123@_N@Z", 1);
fwd_mp!(mp_088, "?_Osfx@?$basic_ostream@DU?$char_traits@D@std@@@std@@QEAAXXZ", 1);
fwd_mp!(mp_089, "?_Osfx@?$basic_ostream@_WU?$char_traits@_W@std@@@std@@QEAAXXZ", 1);
fwd_mp!(mp_090, "?_Pnavail@?$basic_streambuf@DU?$char_traits@D@std@@@std@@IEBA_JXZ", 1);
fwd_mp!(mp_091, "?_Pninc@?$basic_streambuf@DU?$char_traits@D@std@@@std@@IEAAPEADXZ", 1);
fwd_mp!(mp_092, "?_Pninc@?$basic_streambuf@_WU?$char_traits@_W@std@@@std@@IEAAPEA_WXZ", 1);
fwd_mp!(mp_093, "?_Random_device@std@@YAIXZ", 0);
fwd_mp!(mp_094, "?_Release_chore@details@Concurrency@@YAXPEAU_Threadpool_chore@12@@Z", 1);
fwd_mp!(mp_095, "?_Reset@_ContextCallback@details@Concurrency@@AEAAXXZ", 0);
fwd_mp!(mp_096, "?_Rethrow_future_exception@std@@YAXVexception_ptr@1@@Z", 1);
fwd_mp!(mp_097, "?_Schedule_chore@details@Concurrency@@YAHPEAU_Threadpool_chore@12@@Z", 1);
fwd_mp!(mp_098, "?_Syserror_map@std@@YAPEBDH@Z", 1);
fwd_mp!(mp_099, "?_Throw_C_error@std@@YAXH@Z", 1);
fwd_mp!(mp_100, "?_Throw_future_error@std@@YAXAEBVerror_code@1@@Z", 1);
fwd_mp!(mp_101, "?_Unlock@?$basic_streambuf@DU?$char_traits@D@std@@@std@@UEAAXXZ", 1);
fwd_mp!(mp_102, "?_Unlock@?$basic_streambuf@_WU?$char_traits@_W@std@@@std@@UEAAXXZ", 1);
fwd_mp!(mp_103, "?_W_Getdays@_Locinfo@std@@QEBAPEBGXZ", 1);
fwd_mp!(mp_104, "?_W_Getmonths@_Locinfo@std@@QEBAPEBGXZ", 1);
fwd_mp!(mp_105, "?_Winerror_map@std@@YAHH@Z", 1);
fwd_mp!(mp_106, "?_XGetLastError@std@@YAXXZ", 0);
fwd_mp!(mp_107, "?_Xbad_alloc@std@@YAXXZ", 0);
fwd_mp!(mp_108, "?_Xbad_function_call@std@@YAXXZ", 0);
fwd_mp!(mp_109, "?_Xinvalid_argument@std@@YAXPEBD@Z", 1);
fwd_mp!(mp_110, "?_Xlength_error@std@@YAXPEBD@Z", 1);
fwd_mp!(mp_111, "?_Xout_of_range@std@@YAXPEBD@Z", 1);
fwd_mp!(mp_112, "?_Xregex_error@std@@YAXW4error_type@regex_constants@1@@Z", 1);
fwd_mp!(mp_113, "?_Xruntime_error@std@@YAXPEBD@Z", 1);
fwd_mp!(mp_114, "?__ExceptionPtrAssign@@YAXPEAXPEBX@Z", 2);
fwd_mp!(mp_115, "?__ExceptionPtrCopy@@YAXPEAXPEBX@Z", 2);
fwd_mp!(mp_116, "?__ExceptionPtrCopyException@@YAXPEAXPEBX1@Z", 3);
fwd_mp!(mp_117, "?__ExceptionPtrCreate@@YAXPEAX@Z", 1);
fwd_mp!(mp_118, "?__ExceptionPtrCurrentException@@YAXPEAX@Z", 1);
fwd_mp!(mp_119, "?__ExceptionPtrDestroy@@YAXPEAX@Z", 1);
fwd_mp!(mp_120, "?__ExceptionPtrRethrow@@YAXPEBX@Z", 1);
fwd_mp!(mp_121, "?__ExceptionPtrToBool@@YA_NPEBX@Z", 1);
fwd_mp!(mp_122, "?always_noconv@codecvt_base@std@@QEBA_NXZ", 1);
fwd_mp!(mp_123, "?c_str@?$_Yarn@D@std@@QEBAPEBDXZ", 1);
fwd_mp!(mp_124, "?clear@?$basic_ios@DU?$char_traits@D@std@@@std@@QEAAXH_N@Z", 3);
fwd_mp!(mp_125, "?copyfmt@?$basic_ios@DU?$char_traits@D@std@@@std@@QEAAAEAV12@AEBV12@@Z", 2);
fwd_mp!(mp_126, "?eback@?$basic_streambuf@DU?$char_traits@D@std@@@std@@IEBAPEADXZ", 1);
fwd_mp!(mp_127, "?eback@?$basic_streambuf@_WU?$char_traits@_W@std@@@std@@IEBAPEA_WXZ", 1);
fwd_mp!(mp_128, "?egptr@?$basic_streambuf@DU?$char_traits@D@std@@@std@@IEBAPEADXZ", 1);
fwd_mp!(mp_129, "?egptr@?$basic_streambuf@_WU?$char_traits@_W@std@@@std@@IEBAPEA_WXZ", 1);
fwd_mp!(mp_130, "?epptr@?$basic_streambuf@DU?$char_traits@D@std@@@std@@IEBAPEADXZ", 1);
fwd_mp!(mp_131, "?epptr@?$basic_streambuf@_WU?$char_traits@_W@std@@@std@@IEBAPEA_WXZ", 1);
fwd_mp!(mp_132, "?fill@?$basic_ios@DU?$char_traits@D@std@@@std@@QEAADD@Z", 2);
fwd_mp!(mp_133, "?fill@?$basic_ios@DU?$char_traits@D@std@@@std@@QEBADXZ", 1);
fwd_mp!(mp_134, "?fill@?$basic_ios@_WU?$char_traits@_W@std@@@std@@QEAA_W_W@Z", 2);
fwd_mp!(mp_135, "?fill@?$basic_ios@_WU?$char_traits@_W@std@@@std@@QEBA_WXZ", 1);
fwd_mp!(mp_136, "?flags@ios_base@std@@QEBAHXZ", 1);
fwd_mp!(mp_137, "?flush@?$basic_ostream@DU?$char_traits@D@std@@@std@@QEAAAEAV12@XZ", 1);
fwd_mp!(mp_138, "?flush@?$basic_ostream@_WU?$char_traits@_W@std@@@std@@QEAAAEAV12@XZ", 1);
fwd_mp!(mp_139, "?gbump@?$basic_streambuf@DU?$char_traits@D@std@@@std@@IEAAXH@Z", 2);
fwd_mp!(mp_140, "?gbump@?$basic_streambuf@_WU?$char_traits@_W@std@@@std@@IEAAXH@Z", 2);
fwd_mp!(mp_141, "?getloc@?$basic_streambuf@DU?$char_traits@D@std@@@std@@QEBA?AVlocale@2@XZ", 2);
fwd_mp!(mp_142, "?getloc@ios_base@std@@QEBA?AVlocale@2@XZ", 2);
fwd_mp!(mp_143, "?good@ios_base@std@@QEBA_NXZ", 1);
fwd_mp!(mp_144, "?gptr@?$basic_streambuf@DU?$char_traits@D@std@@@std@@IEBAPEADXZ", 1);
fwd_mp!(mp_145, "?gptr@?$basic_streambuf@_WU?$char_traits@_W@std@@@std@@IEBAPEA_WXZ", 1);
fwd_mp!(mp_146, "?imbue@?$basic_streambuf@DU?$char_traits@D@std@@@std@@MEAAXAEBVlocale@2@@Z", 2);
fwd_mp!(mp_147, "?imbue@?$basic_streambuf@_WU?$char_traits@_W@std@@@std@@MEAAXAEBVlocale@2@@Z", 2);
fwd_mp!(mp_148, "?in@?$codecvt@DDU_Mbstatet@@@std@@QEBAHAEAU_Mbstatet@@PEBD1AEAPEBDPEAD3AEAPEAD@Z", 8);
fwd_mp!(mp_149, "?in@?$codecvt@_UDU_Mbstatet@@@std@@QEBAHAEAU_Mbstatet@@PEBD1AEAPEBDPEA_U3AEAPEA_U@Z", 8);
fwd_mp!(mp_150, "?in@?$codecvt@_WDU_Mbstatet@@@std@@QEBAHAEAU_Mbstatet@@PEBD1AEAPEBDPEA_W3AEAPEA_W@Z", 8);
fwd_mp!(mp_151, "?init@?$basic_ios@DU?$char_traits@D@std@@@std@@IEAAXPEAV?$basic_streambuf@DU?$char_traits@D@std@@@2@_N@Z", 3);
fwd_mp!(mp_152, "?out@?$codecvt@DDU_Mbstatet@@@std@@QEBAHAEAU_Mbstatet@@PEBD1AEAPEBDPEAD3AEAPEAD@Z", 8);
fwd_mp!(mp_153, "?out@?$codecvt@_UDU_Mbstatet@@@std@@QEBAHAEAU_Mbstatet@@PEB_U1AEAPEB_UPEAD3AEAPEAD@Z", 8);
fwd_mp!(mp_154, "?out@?$codecvt@_WDU_Mbstatet@@@std@@QEBAHAEAU_Mbstatet@@PEB_W1AEAPEB_WPEAD3AEAPEAD@Z", 8);
fwd_mp!(mp_155, "?pbackfail@?$basic_streambuf@DU?$char_traits@D@std@@@std@@MEAAHH@Z", 2);
fwd_mp!(mp_156, "?pbase@?$basic_streambuf@DU?$char_traits@D@std@@@std@@IEBAPEADXZ", 1);
fwd_mp!(mp_157, "?pbase@?$basic_streambuf@_WU?$char_traits@_W@std@@@std@@IEBAPEA_WXZ", 1);
fwd_mp!(mp_158, "?pbump@?$basic_streambuf@DU?$char_traits@D@std@@@std@@IEAAXH@Z", 2);
fwd_mp!(mp_159, "?pptr@?$basic_streambuf@DU?$char_traits@D@std@@@std@@IEBAPEADXZ", 1);
fwd_mp!(mp_160, "?pptr@?$basic_streambuf@_WU?$char_traits@_W@std@@@std@@IEBAPEA_WXZ", 1);
fwd_mp!(mp_161, "?put@?$basic_ostream@DU?$char_traits@D@std@@@std@@QEAAAEAV12@D@Z", 2);
fwd_mp!(mp_162, "?put@?$time_put@DV?$ostreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@QEBA?AV?$ostreambuf_iterator@DU?$char_traits@D@std@@@2@V32@AEAVios_base@2@DPEBUtm@@PEBD3@Z", 3);
fwd_mp!(mp_163, "?rdbuf@?$basic_ios@DU?$char_traits@D@std@@@std@@QEAAPEAV?$basic_streambuf@DU?$char_traits@D@std@@@2@PEAV32@@Z", 2);
fwd_mp!(mp_164, "?rdbuf@?$basic_ios@DU?$char_traits@D@std@@@std@@QEBAPEAV?$basic_streambuf@DU?$char_traits@D@std@@@2@XZ", 1);
fwd_mp!(mp_165, "?rdbuf@?$basic_ios@_WU?$char_traits@_W@std@@@std@@QEBAPEAV?$basic_streambuf@_WU?$char_traits@_W@std@@@2@XZ", 1);
fwd_mp!(mp_166, "?read@?$basic_istream@DU?$char_traits@D@std@@@std@@QEAAAEAV12@PEAD_J@Z", 3);
fwd_mp!(mp_167, "?sbumpc@?$basic_streambuf@DU?$char_traits@D@std@@@std@@QEAAHXZ", 1);
fwd_mp!(mp_168, "?seekg@?$basic_istream@DU?$char_traits@D@std@@@std@@QEAAAEAV12@V?$fpos@U_Mbstatet@@@2@@Z", 2);
fwd_mp!(mp_169, "?seekg@?$basic_istream@DU?$char_traits@D@std@@@std@@QEAAAEAV12@_JH@Z", 3);
fwd_mp!(mp_170, "?seekoff@?$basic_streambuf@DU?$char_traits@D@std@@@std@@MEAA?AV?$fpos@U_Mbstatet@@@2@_JHH@Z", 5);
fwd_mp!(mp_171, "?seekpos@?$basic_streambuf@DU?$char_traits@D@std@@@std@@MEAA?AV?$fpos@U_Mbstatet@@@2@V32@H@Z", 4);
fwd_mp!(mp_172, "?setbuf@?$basic_streambuf@DU?$char_traits@D@std@@@std@@MEAAPEAV12@PEAD_J@Z", 3);
fwd_mp!(mp_173, "?setbuf@?$basic_streambuf@_WU?$char_traits@_W@std@@@std@@MEAAPEAV12@PEA_W_J@Z", 3);
fwd_mp!(mp_174, "?setf@ios_base@std@@QEAAHH@Z", 2);
fwd_mp!(mp_175, "?setf@ios_base@std@@QEAAHHH@Z", 3);
fwd_mp!(mp_176, "?setg@?$basic_streambuf@DU?$char_traits@D@std@@@std@@IEAAXPEAD00@Z", 4);
fwd_mp!(mp_177, "?setg@?$basic_streambuf@_WU?$char_traits@_W@std@@@std@@IEAAXPEA_W00@Z", 4);
fwd_mp!(mp_178, "?setp@?$basic_streambuf@DU?$char_traits@D@std@@@std@@IEAAXPEAD00@Z", 4);
fwd_mp!(mp_179, "?setp@?$basic_streambuf@DU?$char_traits@D@std@@@std@@IEAAXPEAD0@Z", 3);
fwd_mp!(mp_180, "?setp@?$basic_streambuf@_WU?$char_traits@_W@std@@@std@@IEAAXPEA_W00@Z", 4);
fwd_mp!(mp_181, "?setp@?$basic_streambuf@_WU?$char_traits@_W@std@@@std@@IEAAXPEA_W0@Z", 3);
fwd_mp!(mp_182, "?setprecision@std@@YA?AU?$_Smanip@_J@1@_J@Z", 2);
fwd_mp!(mp_183, "?setstate@?$basic_ios@DU?$char_traits@D@std@@@std@@QEAAXH_N@Z", 3);
fwd_mp!(mp_184, "?setstate@?$basic_ios@_WU?$char_traits@_W@std@@@std@@QEAAXH_N@Z", 3);
fwd_mp!(mp_185, "?setw@std@@YA?AU?$_Smanip@_J@1@_J@Z", 2);
fwd_mp!(mp_186, "?sgetc@?$basic_streambuf@DU?$char_traits@D@std@@@std@@QEAAHXZ", 1);
fwd_mp!(mp_187, "?showmanyc@?$basic_streambuf@DU?$char_traits@D@std@@@std@@MEAA_JXZ", 1);
fwd_mp!(mp_188, "?showmanyc@?$basic_streambuf@_WU?$char_traits@_W@std@@@std@@MEAA_JXZ", 1);
fwd_mp!(mp_189, "?snextc@?$basic_streambuf@DU?$char_traits@D@std@@@std@@QEAAHXZ", 1);
fwd_mp!(mp_190, "?sputc@?$basic_streambuf@DU?$char_traits@D@std@@@std@@QEAAHD@Z", 2);
fwd_mp!(mp_191, "?sputc@?$basic_streambuf@_WU?$char_traits@_W@std@@@std@@QEAAG_W@Z", 2);
fwd_mp!(mp_192, "?sputn@?$basic_streambuf@DU?$char_traits@D@std@@@std@@QEAA_JPEBD_J@Z", 3);
fwd_mp!(mp_193, "?sputn@?$basic_streambuf@_WU?$char_traits@_W@std@@@std@@QEAA_JPEB_W_J@Z", 3);
fwd_mp!(mp_194, "?swap@?$basic_iostream@DU?$char_traits@D@std@@@std@@IEAAXAEAV12@@Z", 0);
fwd_mp!(mp_195, "?swap@?$basic_streambuf@DU?$char_traits@D@std@@@std@@IEAAXAEAV12@@Z", 0);
fwd_mp!(mp_196, "?sync@?$basic_streambuf@DU?$char_traits@D@std@@@std@@MEAAHXZ", 1);
fwd_mp!(mp_197, "?sync@?$basic_streambuf@_WU?$char_traits@_W@std@@@std@@MEAAHXZ", 1);
fwd_mp!(mp_198, "?tellg@?$basic_istream@DU?$char_traits@D@std@@@std@@QEAA?AV?$fpos@U_Mbstatet@@@2@XZ", 2);
fwd_mp!(mp_199, "?tellp@?$basic_ostream@DU?$char_traits@D@std@@@std@@QEAA?AV?$fpos@U_Mbstatet@@@2@XZ", 2);
fwd_mp!(mp_200, "?tie@?$basic_ios@DU?$char_traits@D@std@@@std@@QEBAPEAV?$basic_ostream@DU?$char_traits@D@std@@@2@XZ", 1);
fwd_mp!(mp_201, "?tie@?$basic_ios@_WU?$char_traits@_W@std@@@std@@QEBAPEAV?$basic_ostream@_WU?$char_traits@_W@std@@@2@XZ", 1);
fwd_mp!(mp_202, "?tolower@?$ctype@D@std@@QEBADD@Z", 2);
fwd_mp!(mp_203, "?tolower@?$ctype@D@std@@QEBAPEBDPEADPEBD@Z", 3);
fwd_mp!(mp_204, "?toupper@?$ctype@_W@std@@QEBAPEB_WPEA_WPEB_W@Z", 3);
fwd_mp!(mp_205, "?uflow@?$basic_streambuf@DU?$char_traits@D@std@@@std@@MEAAHXZ", 1);
fwd_mp!(mp_206, "?uflow@?$basic_streambuf@_WU?$char_traits@_W@std@@@std@@MEAAGXZ", 1);
fwd_mp!(mp_207, "?uncaught_exception@std@@YA_NXZ", 0);
fwd_mp!(mp_208, "?uncaught_exceptions@std@@YAHXZ", 0);
fwd_mp!(mp_209, "?underflow@?$basic_streambuf@DU?$char_traits@D@std@@@std@@MEAAHXZ", 1);
fwd_mp!(mp_210, "?unshift@?$codecvt@DDU_Mbstatet@@@std@@QEBAHAEAU_Mbstatet@@PEAD1AEAPEAD@Z", 5);
fwd_mp!(mp_211, "?widen@?$basic_ios@DU?$char_traits@D@std@@@std@@QEBADD@Z", 2);
fwd_mp!(mp_212, "?widen@?$ctype@_W@std@@QEBA_WD@Z", 2);
fwd_mp!(mp_213, "?width@ios_base@std@@QEAA_J_J@Z", 2);
fwd_mp!(mp_214, "?width@ios_base@std@@QEBA_JXZ", 1);
fwd_mp!(mp_215, "?write@?$basic_ostream@DU?$char_traits@D@std@@@std@@QEAAAEAV12@PEBD_J@Z", 3);
fwd_mp!(mp_216, "?xsgetn@?$basic_streambuf@DU?$char_traits@D@std@@@std@@MEAA_JPEAD_J@Z", 3);
fwd_mp!(mp_217, "?xsgetn@?$basic_streambuf@_WU?$char_traits@_W@std@@@std@@MEAA_JPEA_W_J@Z", 3);
fwd_mp!(mp_218, "?xsputn@?$basic_streambuf@DU?$char_traits@D@std@@@std@@MEAA_JPEBD_J@Z", 3);
fwd_mp!(mp_219, "?xsputn@?$basic_streambuf@_WU?$char_traits@_W@std@@@std@@MEAA_JPEB_W_J@Z", 3);

// ---------------------------------------------------------------------------
// Additional standard stream objects (`cin`, `clog`, `wcin`, `wcout`, `wcerr`, `wclog`)
// ---------------------------------------------------------------------------

static MPW_ISTREAM_VBTABLE: [i32; 2] = [0, 0x18];
static MPW_OSTREAM_VBTABLE: [i32; 2] = [0, 0x10];

unsafe extern "win64" fn mpw_stream_dtor(_this: *mut c_void, _flags: u32) -> *mut c_void {
    _this
}
unsafe extern "win64" fn mpw_sb_noop(_this: *mut c_void) {}
unsafe extern "win64" fn mpw_sb_eof(_this: *mut c_void) -> i32 { -1 }
unsafe extern "win64" fn mpw_sb_weof(_this: *mut c_void) -> u16 { 0xFFFF }
unsafe extern "win64" fn mpw_sb_zero(_this: *mut c_void) -> i64 { 0 }
unsafe extern "win64" fn mpw_sb_seekoff(
    _this: *mut c_void,
    out: *mut [i64; 3],
    _off: i64,
    _way: i32,
    _mode: i32,
) -> *mut [i64; 3] {
    if !out.is_null() {
        ptr::write_unaligned(out, [-1, 0, 0]);
    }
    out
}
unsafe extern "win64" fn mpw_sb_seekpos(
    _this: *mut c_void,
    out: *mut [i64; 3],
    _pos: *const [i64; 3],
    _mode: i32,
) -> *mut [i64; 3] {
    if !out.is_null() {
        ptr::write_unaligned(out, [-1, 0, 0]);
    }
    out
}
unsafe extern "win64" fn mpw_sb_sync(_this: *mut c_void) -> i32 { 0 }
unsafe extern "win64" fn mpw_sb_self(this: *mut c_void, _buf: *mut c_void, _n: i64) -> *mut c_void {
    this
}
unsafe extern "win64" fn mpw_sb_overflow(_this: *mut c_void, ch: i32) -> i32 {
    if ch == -1 { 0 } else { ch }
}
unsafe extern "win64" fn mpw_sb_w_overflow(_this: *mut c_void, ch: u16) -> u16 {
    if ch == 0xFFFF { 0 } else { ch }
}
unsafe extern "win64" fn mpw_sb_xsputn(_this: *mut c_void, _src: *const u8, count: i64) -> i64 {
    count.max(0)
}
unsafe extern "win64" fn mpw_sb_w_xsputn(_this: *mut c_void, _src: *const u16, count: i64) -> i64 {
    count.max(0)
}

static MPW_BASIC_IOS_VTABLE: [Ptr; 1] = [Ptr(mpw_stream_dtor as *const ())];
static MPW_BASIC_IOS_W_VTABLE: [Ptr; 1] = [Ptr(mpw_stream_dtor as *const ())];

static MPW_STREAMBUF_VTABLE: [Ptr; 15] = [
    Ptr(mpw_stream_dtor as *const ()),
    Ptr(mpw_sb_noop as *const ()),
    Ptr(mpw_sb_noop as *const ()),
    Ptr(mpw_sb_overflow as *const ()),
    Ptr(mpw_sb_eof as *const ()),
    Ptr(mpw_sb_zero as *const ()),
    Ptr(mpw_sb_eof as *const ()),
    Ptr(mpw_sb_eof as *const ()),
    Ptr(mpw_sb_zero as *const ()),
    Ptr(mpw_sb_xsputn as *const ()),
    Ptr(mpw_sb_seekoff as *const ()),
    Ptr(mpw_sb_seekpos as *const ()),
    Ptr(mpw_sb_self as *const ()),
    Ptr(mpw_sb_sync as *const ()),
    Ptr(mpw_sb_noop as *const ()),
];

static MPW_STREAMBUF_W_VTABLE: [Ptr; 15] = [
    Ptr(mpw_stream_dtor as *const ()),
    Ptr(mpw_sb_noop as *const ()),
    Ptr(mpw_sb_noop as *const ()),
    Ptr(mpw_sb_w_overflow as *const ()),
    Ptr(mpw_sb_weof as *const ()),
    Ptr(mpw_sb_zero as *const ()),
    Ptr(mpw_sb_weof as *const ()),
    Ptr(mpw_sb_weof as *const ()),
    Ptr(mpw_sb_zero as *const ()),
    Ptr(mpw_sb_w_xsputn as *const ()),
    Ptr(mpw_sb_seekoff as *const ()),
    Ptr(mpw_sb_seekpos as *const ()),
    Ptr(mpw_sb_self as *const ()),
    Ptr(mpw_sb_sync as *const ()),
    Ptr(mpw_sb_noop as *const ()),
];

struct SyncSb(UnsafeCell<BasicStreambuf>);
unsafe impl Sync for SyncSb {}

struct SyncSbW(UnsafeCell<BasicStreambufW>);
unsafe impl Sync for SyncSbW {}

const fn empty_sb() -> BasicStreambuf {
    BasicStreambuf {
        vtable: MPW_STREAMBUF_VTABLE.as_ptr(),
        gfirst: ptr::null_mut(),
        pfirst: ptr::null_mut(),
        igfirst: ptr::null_mut(),
        ipfirst: ptr::null_mut(),
        gnext: ptr::null_mut(),
        pnext: ptr::null_mut(),
        ignext: ptr::null_mut(),
        ipnext: ptr::null_mut(),
        gcount: 0,
        pcount: 0,
        igcount: ptr::null_mut(),
        ipcount: ptr::null_mut(),
        plocale: ptr::null_mut(),
    }
}

const fn empty_sb_w() -> BasicStreambufW {
    BasicStreambufW {
        vtable: MPW_STREAMBUF_W_VTABLE.as_ptr(),
        gfirst: ptr::null_mut(),
        pfirst: ptr::null_mut(),
        igfirst: ptr::null_mut(),
        ipfirst: ptr::null_mut(),
        gnext: ptr::null_mut(),
        pnext: ptr::null_mut(),
        ignext: ptr::null_mut(),
        ipnext: ptr::null_mut(),
        gcount: 0,
        pcount: 0,
        igcount: ptr::null_mut(),
        ipcount: ptr::null_mut(),
        plocale: ptr::null_mut(),
    }
}

static CIN_BUF: SyncSb = SyncSb(UnsafeCell::new(empty_sb()));
static CLOG_BUF: SyncSb = SyncSb(UnsafeCell::new(empty_sb()));
static WCIN_BUF: SyncSbW = SyncSbW(UnsafeCell::new(empty_sb_w()));
static WCOUT_BUF: SyncSbW = SyncSbW(UnsafeCell::new(empty_sb_w()));
static WCERR_BUF: SyncSbW = SyncSbW(UnsafeCell::new(empty_sb_w()));
static WCLOG_BUF: SyncSbW = SyncSbW(UnsafeCell::new(empty_sb_w()));

#[repr(C, align(16))]
struct StaticIstream {
    vbtable: *const i32,
    chcount: i64,
    vtordisp: u64,
    ios: BasicIos,
}
unsafe impl Sync for StaticIstream {}

#[repr(C, align(16))]
struct StaticIstreamW {
    vbtable: *const i32,
    chcount: i64,
    vtordisp: u64,
    ios: BasicIosW,
}
unsafe impl Sync for StaticIstreamW {}

#[repr(C, align(16))]
struct StaticOstreamW {
    vbtable: *const i32,
    vtordisp: u64,
    ios: BasicIosW,
}
unsafe impl Sync for StaticOstreamW {}

const fn init_basic_ios(sb: *mut BasicStreambuf, fmtfl: i32, tie: *mut c_void) -> BasicIos {
    BasicIos {
        vtable: MPW_BASIC_IOS_VTABLE.as_ptr(),
        stdstr: 0,
        mystate: 0,
        except: 0,
        fmtfl,
        _pad0: 0,
        prec: 6,
        wide: 0,
        arr: ptr::null_mut(),
        calls: ptr::null_mut(),
        ploc: ptr::null_mut(),
        mystrbuf: sb,
        tiestr: tie,
        fillch: b' ',
        _pad1: [0; 7],
    }
}

const fn init_basic_ios_w(sb: *mut BasicStreambufW, fmtfl: i32, tie: *mut c_void) -> BasicIosW {
    BasicIosW {
        vtable: MPW_BASIC_IOS_W_VTABLE.as_ptr(),
        stdstr: 0,
        mystate: 0,
        except: 0,
        fmtfl,
        _pad0: 0,
        prec: 6,
        wide: 0,
        arr: ptr::null_mut(),
        calls: ptr::null_mut(),
        ploc: ptr::null_mut(),
        mystrbuf: sb,
        tiestr: tie,
        fillch: b' ' as u16,
        _pad1: [0; 6],
    }
}

static STD_CIN: StaticIstream = StaticIstream {
    vbtable: MPW_ISTREAM_VBTABLE.as_ptr(),
    chcount: 0,
    vtordisp: 0,
    ios: init_basic_ios(CIN_BUF.0.get(), 0x201, &msvcp140::COUT as *const StaticOstream as *mut c_void),
};

static STD_CLOG: StaticOstream = StaticOstream {
    vbtable: MPW_OSTREAM_VBTABLE.as_ptr(),
    vtordisp: 0,
    ios: init_basic_ios(CLOG_BUF.0.get(), 0x201, ptr::null_mut()),
};

static STD_WCOUT: StaticOstreamW = StaticOstreamW {
    vbtable: MPW_OSTREAM_VBTABLE.as_ptr(),
    vtordisp: 0,
    ios: init_basic_ios_w(WCOUT_BUF.0.get(), 0x201, ptr::null_mut()),
};

static STD_WCIN: StaticIstreamW = StaticIstreamW {
    vbtable: MPW_ISTREAM_VBTABLE.as_ptr(),
    chcount: 0,
    vtordisp: 0,
    ios: init_basic_ios_w(WCIN_BUF.0.get(), 0x201, &STD_WCOUT as *const StaticOstreamW as *mut c_void),
};

static STD_WCERR: StaticOstreamW = StaticOstreamW {
    vbtable: MPW_OSTREAM_VBTABLE.as_ptr(),
    vtordisp: 0,
    ios: init_basic_ios_w(WCERR_BUF.0.get(), 0x203, &STD_WCOUT as *const StaticOstreamW as *mut c_void),
};

static STD_WCLOG: StaticOstreamW = StaticOstreamW {
    vbtable: MPW_OSTREAM_VBTABLE.as_ptr(),
    vtordisp: 0,
    ios: init_basic_ios_w(WCLOG_BUF.0.get(), 0x201, ptr::null_mut()),
};

// ---------------------------------------------------------------------------
// IEEE 754 floating-point constant data exports (`_Denorm` .. `_LSnan`)
// ---------------------------------------------------------------------------

#[repr(C)]
struct FpConst64(u64);
#[repr(C)]
struct FpConst32(u32);

static CONST_DENORM: FpConst64 = FpConst64(0x0000_0000_0000_0001);
static CONST_HUGEVAL: FpConst64 = FpConst64(0x7ff0_0000_0000_0000);
static CONST_INF: FpConst64 = FpConst64(0x7ff0_0000_0000_0000);
static CONST_NAN: FpConst64 = FpConst64(0x7ff8_0000_0000_0000);
static CONST_SNAN: FpConst64 = FpConst64(0x7ff0_0000_0000_0001);

static CONST_FDENORM: FpConst32 = FpConst32(0x0000_0001);
static CONST_FINF: FpConst32 = FpConst32(0x7f80_0000);
static CONST_FNAN: FpConst32 = FpConst32(0x7fc0_0000);
static CONST_FSNAN: FpConst32 = FpConst32(0x7f80_0001);

// ---------------------------------------------------------------------------
// Threading & synchronization extensions (`_Mtx_*`, `_Cnd_*`, `_Thrd_*`, `xtime`)
// ---------------------------------------------------------------------------

unsafe extern "win64" fn mpw_mtx_init(out: *mut *mut MtxInternal, ty: i32) -> i32 {
    if out.is_null() {
        return 4; // _Thrd_error
    }
    let mem = crate::ucrt::heap::calloc(1, std::mem::size_of::<MtxInternal>()) as *mut MtxInternal;
    if mem.is_null() {
        return 1; // _Thrd_nomem
    }
    msvcp140::_Mtx_init_in_situ(mem, ty);
    ptr::write_unaligned(out, mem);
    0 // _Thrd_success
}

unsafe extern "win64" fn mpw_mtx_destroy(mtx: *mut MtxInternal) {
    if mtx.is_null() {
        return;
    }
    msvcp140::_Mtx_destroy_in_situ(mtx);
    crate::ucrt::heap::free(mtx.cast());
}

unsafe extern "win64" fn mpw_mtx_clear_owner(mtx: *mut MtxInternal) {
    if !mtx.is_null() {
        let mut m = ptr::read_unaligned(mtx);
        m.thread_id = u32::MAX;
        m.count = m.count.saturating_sub(1);
        ptr::write_unaligned(mtx, m);
    }
}

unsafe extern "win64" fn mpw_mtx_reset_owner(mtx: *mut MtxInternal) {
    if !mtx.is_null() {
        let mut m = ptr::read_unaligned(mtx);
        m.thread_id = GetCurrentThreadId();
        m.count = m.count.saturating_add(1);
        ptr::write_unaligned(mtx, m);
    }
}

unsafe extern "win64" fn mpw_mtx_getconcrtcs(mtx: *mut MtxInternal) -> *mut c_void {
    if mtx.is_null() {
        ptr::null_mut()
    } else {
        (mtx as *mut u8).add(std::mem::offset_of!(MtxInternal, cs_pad0)).cast()
    }
}

unsafe extern "win64" fn mpw_cnd_init(out: *mut *mut CndInternal) -> i32 {
    if out.is_null() {
        return 4;
    }
    let mem = crate::ucrt::heap::calloc(1, std::mem::size_of::<CndInternal>()) as *mut CndInternal;
    if mem.is_null() {
        return 1;
    }
    msvcp140::_Cnd_init_in_situ(mem);
    ptr::write_unaligned(out, mem);
    0
}

unsafe extern "win64" fn mpw_cnd_destroy(cnd: *mut CndInternal) {
    if cnd.is_null() {
        return;
    }
    msvcp140::_Cnd_destroy_in_situ(cnd);
    crate::ucrt::heap::free(cnd.cast());
}

unsafe extern "win64" fn mpw_thrd_current(out: *mut ThrdT) -> *mut ThrdT {
    if !out.is_null() {
        ptr::write_unaligned(
            out,
            ThrdT {
                hnd: GetCurrentThread(),
                id: GetCurrentThreadId(),
            },
        );
    }
    out
}

unsafe extern "win64" fn mpw_thrd_equal(a: *const ThrdT, b: *const ThrdT) -> i32 {
    if a.is_null() || b.is_null() {
        return 0;
    }
    let ta = ptr::read_unaligned(a);
    let tb = ptr::read_unaligned(b);
    i32::from(ta.id == tb.id)
}

unsafe extern "win64" fn mpw_thrd_start(
    thr: *mut ThrdT,
    entry: *mut c_void,
    arg: *mut c_void,
) -> i32 {
    if thr.is_null() || entry.is_null() {
        return 4;
    }
    let mut tid: u32 = 0;
    let h = crate::kernel32::threads::CreateThread(
        ptr::null_mut(),
        0,
        Some(std::mem::transmute(entry)),
        arg,
        0,
        &mut tid,
    );
    if h.is_null() {
        return 4;
    }
    ptr::write_unaligned(thr, ThrdT { hnd: h, id: tid });
    0
}

unsafe extern "win64" fn mpw_thrd_create(
    thr: *mut ThrdT,
    entry: *mut c_void,
    arg: *mut c_void,
) -> i32 {
    mpw_thrd_start(thr, entry, arg)
}

const TICKS_PER_SEC: i64 = 10_000_000;
const NANOS_PER_SEC: i64 = 1_000_000_000;

unsafe extern "win64" fn mpw_xtime_get(t: *mut Xtime, base: i32) -> i32 {
    if t.is_null() || base != 1 {
        return 0;
    }
    let ticks = msvcp140::_Xtime_get_ticks();
    ptr::write_unaligned(
        t,
        Xtime {
            sec: ticks / TICKS_PER_SEC,
            nsec: ((ticks % TICKS_PER_SEC) * 100) as i32,
        },
    );
    1
}

unsafe extern "win64" fn mpw_xtime_diff_to_millis2(t1: *const Xtime, t2: *const Xtime) -> i32 {
    if t1.is_null() || t2.is_null() {
        return 0;
    }
    let a = ptr::read_unaligned(t1);
    let b = ptr::read_unaligned(t2);
    let mut diff_sec = a.sec.saturating_sub(b.sec);
    let mut diff_nsec = (a.nsec as i64) - (b.nsec as i64);
    diff_sec += diff_nsec / NANOS_PER_SEC;
    diff_nsec %= NANOS_PER_SEC;
    if diff_nsec < 0 {
        diff_sec -= 1;
        diff_nsec += NANOS_PER_SEC;
    }
    if diff_sec < 0 || (diff_sec == 0 && diff_nsec <= 0) {
        return 0;
    }
    let ms = diff_sec
        .saturating_mul(1000)
        .saturating_add((diff_nsec + 999_999) / 1_000_000);
    ms.min(i32::MAX as i64) as i32
}

unsafe extern "win64" fn mpw_xtime_diff_to_millis(t: *const Xtime) -> i32 {
    if t.is_null() {
        return 0;
    }
    let mut now = Xtime { sec: 0, nsec: 0 };
    mpw_xtime_get(&mut now, 1);
    mpw_xtime_diff_to_millis2(t, &now)
}

// ---------------------------------------------------------------------------
// Locale & character helpers (`_Getctype`, `_Getcvt`, `_Getcoll`, `_To*`, ...)
// ---------------------------------------------------------------------------

#[repr(C)]
struct Ctypevec {
    page: u32,
    _pad0: u32,
    table: *const i16,
    delfl: i32,
    _pad1: u32,
    locale_name: *mut u16,
}

unsafe extern "win64" fn mpw_getctype(out: *mut Ctypevec) -> *mut Ctypevec {
    if !out.is_null() {
        ptr::write_unaligned(
            out,
            Ctypevec {
                page: 0,
                _pad0: 0,
                table: crate::ucrt::string::__pctype_func() as *const i16,
                delfl: 0,
                _pad1: 0,
                locale_name: ptr::null_mut(),
            },
        );
    }
    out
}

unsafe extern "win64" fn mpw_getcvt(out: *mut Cvtvec) -> *mut Cvtvec {
    if !out.is_null() {
        ptr::write_unaligned(
            out,
            Cvtvec {
                page: 0,
                mb_cur_max: 1,
                is_clocale: 1,
                is_lead_byte: [0u8; 32],
            },
        );
    }
    out
}

unsafe extern "win64" fn mpw_getcoll(out: *mut Collvec) -> *mut Collvec {
    if !out.is_null() {
        ptr::write_unaligned(
            out,
            Collvec {
                page: 0,
                _pad: 0,
                locale_name: ptr::null_mut(),
            },
        );
    }
    out
}

unsafe extern "win64" fn mpw_getdateorder() -> i32 {
    1 // std::time_base::mdy
}

#[inline]
fn classify_wchar(ch: u32) -> i16 {
    if ch > 0x7f {
        return 0;
    }
    let b = ch as u8;
    let mut m: i16 = 0;
    if b.is_ascii_uppercase() {
        m |= 0x0001;
    }
    if b.is_ascii_lowercase() {
        m |= 0x0002;
    }
    if b.is_ascii_digit() {
        m |= 0x0004;
    }
    if matches!(b, b' ' | b'\t' | b'\n' | 0x0b | 0x0c | b'\r') {
        m |= 0x0008;
    }
    if b.is_ascii_punctuation() {
        m |= 0x0010;
    }
    if b.is_ascii_control() {
        m |= 0x0020;
    }
    if b == b' ' {
        m |= 0x0040;
    }
    if b.is_ascii_hexdigit() {
        m |= 0x0080;
    }
    if b.is_ascii_alphabetic() {
        m |= 0x0100;
    }
    m
}

unsafe extern "win64" fn mpw_getwctype(ch: u16, _cvt: *const c_void) -> i16 {
    classify_wchar(ch as u32)
}

unsafe extern "win64" fn mpw_getwctypes(
    first: *const u16,
    last: *const u16,
    dest: *mut i16,
    _cvt: *const c_void,
) -> *const u16 {
    if first.is_null() || last.is_null() || dest.is_null() {
        return last;
    }
    let mut cur = first;
    let mut out = dest;
    while (cur as usize) < (last as usize) {
        let ch = ptr::read_unaligned(cur);
        ptr::write_unaligned(out, classify_wchar(ch as u32));
        cur = cur.add(1);
        out = out.add(1);
    }
    last
}

unsafe extern "win64" fn mpw_tolower(ch: i32, _cvt: *const c_void) -> i32 {
    if (b'A' as i32..=b'Z' as i32).contains(&ch) {
        ch + 32
    } else {
        ch
    }
}

unsafe extern "win64" fn mpw_toupper(ch: i32, _cvt: *const c_void) -> i32 {
    if (b'a' as i32..=b'z' as i32).contains(&ch) {
        ch - 32
    } else {
        ch
    }
}

unsafe extern "win64" fn mpw_towlower(ch: u16, _cvt: *const c_void) -> u16 {
    if (b'A' as u16..=b'Z' as u16).contains(&ch) {
        ch + 32
    } else {
        ch
    }
}

unsafe extern "win64" fn mpw_towupper(ch: u16, _cvt: *const c_void) -> u16 {
    if (b'a' as u16..=b'z' as u16).contains(&ch) {
        ch - 32
    } else {
        ch
    }
}

unsafe extern "win64" fn mpw_wcrtomb(
    dst: *mut u8,
    wc: u16,
    ps: *mut u64,
    _cvt: *const c_void,
) -> i32 {
    crate::ucrt::convert::wcrtomb(dst, wc, ps.cast()) as i32
}

unsafe extern "win64" fn mpw_wcscoll(
    a_beg: *const u16,
    a_end: *const u16,
    b_beg: *const u16,
    b_end: *const u16,
    _coll: *const c_void,
) -> i32 {
    let mut pa = a_beg;
    let mut pb = b_beg;
    while (pa as usize) < (a_end as usize) && (pb as usize) < (b_end as usize) {
        let ca = ptr::read_unaligned(pa);
        let cb = ptr::read_unaligned(pb);
        if ca != cb {
            return if ca < cb { -1 } else { 1 };
        }
        pa = pa.add(1);
        pb = pb.add(1);
    }
    let a_rem = (pa as usize) < (a_end as usize);
    let b_rem = (pb as usize) < (b_end as usize);
    match (a_rem, b_rem) {
        (true, false) => 1,
        (false, true) => -1,
        _ => 0,
    }
}

unsafe extern "win64" fn mpw_wcsxfrm(
    dst_beg: *mut u16,
    dst_end: *mut u16,
    src_beg: *const u16,
    src_end: *const u16,
    _coll: *const c_void,
) -> usize {
    let src_len = if src_beg.is_null() || src_end.is_null() || (src_end as usize) < (src_beg as usize) {
        0
    } else {
        (src_end as usize - src_beg as usize) / 2
    };
    let dst_len = if dst_beg.is_null() || dst_end.is_null() || (dst_end as usize) < (dst_beg as usize) {
        0
    } else {
        (dst_end as usize - dst_beg as usize) / 2
    };
    let n = src_len.min(dst_len);
    if n > 0 {
        ptr::copy_nonoverlapping(src_beg as *const u8, dst_beg as *mut u8, n * 2);
    }
    src_len
}

unsafe extern "win64" fn mpw_crt_compare_string_a(
    lcid: u32,
    flags: u32,
    s1: *const u8,
    n1: i32,
    s2: *const u8,
    n2: i32,
) -> i32 {
    CompareStringA(lcid, flags, s1, n1, s2, n2)
}

unsafe extern "win64" fn mpw_crt_compare_string_w(
    lcid: u32,
    flags: u32,
    s1: *const u16,
    n1: i32,
    s2: *const u16,
    n2: i32,
) -> i32 {
    CompareStringW(lcid, flags, s1, n1, s2, n2)
}

unsafe extern "win64" fn mpw_crt_lcmap_string_a(
    lcid: u32,
    flags: u32,
    src: *const u8,
    src_len: i32,
    dst: *mut u8,
    dst_len: i32,
    _cp: u32,
    _b_error: i32,
) -> i32 {
    LCMapStringA(lcid, flags, src, src_len, dst, dst_len)
}

unsafe extern "win64" fn mpw_crt_lcmap_string_w(
    lcid: u32,
    flags: u32,
    src: *const u16,
    src_len: i32,
    dst: *mut u16,
    dst_len: i32,
    _cp: u32,
    _b_error: i32,
) -> i32 {
    LCMapStringW(lcid, flags, src, src_len, dst, dst_len)
}

// ---------------------------------------------------------------------------
// Math & string-to-number helpers (`_Exp`, `_Cosh`, `_Sinh`, `_Dtest`, `_Sto*`)
// ---------------------------------------------------------------------------

mod host_libm {
    extern "C" {
        pub fn ldexp(x: f64, exp: i32) -> f64;
    }
}

/// MSVC Dinkumware `short _Exp(double *px, double y, short eoff)`:
/// computes `*px = y * exp(*px) * 2^eoff` without spurious intermediate overflow/NaN
/// and returns the MSVC FP class code (`0` = zero, `-1` = finite, `1` = inf, `2` = NaN).
unsafe extern "win64" fn mpw_exp(px: *mut f64, y: f64, eoff: i16) -> i16 {
    if px.is_null() {
        return 0;
    }
    let x = ptr::read_unaligned(px);
    if x.is_nan() || y.is_nan() {
        ptr::write_unaligned(px, f64::NAN);
        return 2;
    }
    if y == 0.0 {
        ptr::write_unaligned(px, 0.0f64.copysign(y));
        return 0;
    }
    if x.is_infinite() {
        let v = if x.is_sign_negative() {
            0.0f64.copysign(y)
        } else {
            f64::INFINITY.copysign(y)
        };
        ptr::write_unaligned(px, v);
        return if v == 0.0 { 0 } else { 1 };
    }
    // Split x / ln(2) into integer k + fractional remainder so frac.exp() stays in [1, 2).
    let scaled_log2 = x / std::f64::consts::LN_2;
    let v = if scaled_log2 > 1e6 {
        f64::INFINITY.copysign(y)
    } else if scaled_log2 < -1e6 {
        0.0f64.copysign(y)
    } else {
        let k = scaled_log2.floor();
        let frac = x - k * std::f64::consts::LN_2;
        let total_exp = (k as i64)
            .saturating_add(eoff as i64)
            .clamp(i32::MIN as i64, i32::MAX as i64) as i32;
        host_libm::ldexp(y * frac.exp(), total_exp)
    };
    ptr::write_unaligned(px, v);
    if v.is_nan() {
        2
    } else if v.is_infinite() {
        1
    } else if v == 0.0 {
        0
    } else {
        -1
    }
}
crate::win64_bridge!(fn mpw_exp(*mut f64, f64, i16) -> i16);

unsafe extern "win64" fn mpw_cosh(x: f64, y: f64) -> f64 {
    y * x.cosh()
}
crate::win64_bridge!(fn mpw_cosh(f64, f64) -> f64);

unsafe extern "win64" fn mpw_sinh(x: f64, y: f64) -> f64 {
    y * x.sinh()
}
crate::win64_bridge!(fn mpw_sinh(f64, f64) -> f64);

unsafe extern "win64" fn mpw_fcosh(x: f32, y: f32) -> f32 {
    y * x.cosh()
}
crate::win64_bridge!(fn mpw_fcosh(f32, f32) -> f32);

unsafe extern "win64" fn mpw_fsinh(x: f32, y: f32) -> f32 {
    y * x.sinh()
}
crate::win64_bridge!(fn mpw_fsinh(f32, f32) -> f32);

unsafe extern "win64" fn mpw_dtest(px: *const f64) -> i16 {
    if px.is_null() {
        return 0;
    }
    let x = ptr::read_unaligned(px);
    if x.is_nan() {
        2
    } else if x.is_infinite() {
        1
    } else if x == 0.0 {
        0
    } else {
        -1
    }
}

unsafe extern "win64" fn mpw_fdtest(px: *const f32) -> i16 {
    if px.is_null() {
        return 0;
    }
    let x = ptr::read_unaligned(px);
    if x.is_nan() {
        2
    } else if x.is_infinite() {
        1
    } else if x == 0.0 {
        0
    } else {
        -1
    }
}

unsafe extern "win64" fn mpw_stodx(s: *const u8, endp: *mut *mut u8, pten: i32, perr: *mut i32) -> f64 {
    if !perr.is_null() {
        ptr::write_unaligned(perr, 0);
    }
    let v = crate::ucrt::convert::strtod(s, endp.cast());
    let scaled = if pten == 0 { v } else { v * 10.0f64.powi(pten) };
    if scaled.is_infinite() && !perr.is_null() {
        ptr::write_unaligned(perr, 1);
    }
    scaled
}
crate::win64_bridge!(fn mpw_stodx(*const u8, *mut *mut u8, i32, *mut i32) -> f64);

unsafe extern "win64" fn mpw_stod(s: *const u8, endp: *mut *mut u8, pten: i32) -> f64 {
    mpw_stodx(s, endp, pten, ptr::null_mut())
}
crate::win64_bridge!(fn mpw_stod(*const u8, *mut *mut u8, i32) -> f64);

unsafe extern "win64" fn mpw_stofx(s: *const u8, endp: *mut *mut u8, pten: i32, perr: *mut i32) -> f32 {
    mpw_stodx(s, endp, pten, perr) as f32
}
crate::win64_bridge!(fn mpw_stofx(*const u8, *mut *mut u8, i32, *mut i32) -> f32);

unsafe extern "win64" fn mpw_stof(s: *const u8, endp: *mut *mut u8, pten: i32) -> f32 {
    mpw_stodx(s, endp, pten, ptr::null_mut()) as f32
}
crate::win64_bridge!(fn mpw_stof(*const u8, *mut *mut u8, i32) -> f32);

unsafe extern "win64" fn mpw_stolx(s: *const u8, endp: *mut *mut u8, base: i32, perr: *mut i32) -> i32 {
    if !perr.is_null() {
        ptr::write_unaligned(perr, 0);
    }
    crate::ucrt::convert::strtol(s, endp.cast(), base)
}

unsafe extern "win64" fn mpw_stoulx(s: *const u8, endp: *mut *mut u8, base: i32, perr: *mut i32) -> u32 {
    if !perr.is_null() {
        ptr::write_unaligned(perr, 0);
    }
    crate::ucrt::convert::strtoul(s, endp.cast(), base)
}

unsafe extern "win64" fn mpw_stoul(s: *const u8, endp: *mut *mut u8, base: i32) -> u32 {
    crate::ucrt::convert::strtoul(s, endp.cast(), base)
}

unsafe extern "win64" fn mpw_stollx(s: *const u8, endp: *mut *mut u8, base: i32, perr: *mut i32) -> i64 {
    if !perr.is_null() {
        ptr::write_unaligned(perr, 0);
    }
    crate::ucrt::convert::_strtoi64(s, endp.cast(), base)
}

unsafe extern "win64" fn mpw_stoll(s: *const u8, endp: *mut *mut u8, base: i32) -> i64 {
    crate::ucrt::convert::_strtoi64(s, endp.cast(), base)
}

unsafe extern "win64" fn mpw_stoullx(s: *const u8, endp: *mut *mut u8, base: i32, perr: *mut i32) -> u64 {
    if !perr.is_null() {
        ptr::write_unaligned(perr, 0);
    }
    crate::ucrt::convert::_strtoui64(s, endp.cast(), base)
}

unsafe extern "win64" fn mpw_stoull(s: *const u8, endp: *mut *mut u8, base: i32) -> u64 {
    crate::ucrt::convert::_strtoui64(s, endp.cast(), base)
}

// ---------------------------------------------------------------------------
// `std::tr2::sys` filesystem helpers (`_Stat`, `_Open_dir`, `_Copy_file`, ...)
// ---------------------------------------------------------------------------

const FILE_TYPE_NOT_FOUND: i32 = -1;
const FILE_TYPE_REGULAR: i32 = 1;
const FILE_TYPE_DIRECTORY: i32 = 2;
const FILE_TYPE_SYMLINK: i32 = 3;
const FILE_TYPE_STATUS_UNKNOWN: i32 = 8;

const INVALID_FILE_ATTRIBUTES: u32 = u32::MAX;
const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x10;
const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
const FILE_ATTRIBUTE_READONLY: u32 = 0x1;
const FILE_SHARE_ALL: u32 = 1 | 2 | 4;
const OPEN_EXISTING: u32 = 3;
const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
const FILE_WRITE_ATTRIBUTES: u32 = 0x0100;
const GENERIC_WRITE: u32 = 0x4000_0000;
const TICKS_1601_TO_1970: i64 = 116_444_736_000_000_000;

unsafe fn attrs_to_file_type(attrs: u32) -> i32 {
    if (attrs & FILE_ATTRIBUTE_REPARSE_POINT) != 0 {
        FILE_TYPE_SYMLINK
    } else if (attrs & FILE_ATTRIBUTE_DIRECTORY) != 0 {
        FILE_TYPE_DIRECTORY
    } else {
        FILE_TYPE_REGULAR
    }
}

unsafe extern "win64" fn mpw_stat(path: *const u16, perms: *mut i32) -> i32 {
    if path.is_null() {
        return FILE_TYPE_STATUS_UNKNOWN;
    }
    let attrs = GetFileAttributesW(path);
    if attrs == INVALID_FILE_ATTRIBUTES {
        return match GetLastError() {
            2 | 3 | 53 | 123 | 161 => FILE_TYPE_NOT_FOUND,
            _ => FILE_TYPE_STATUS_UNKNOWN,
        };
    }
    if !perms.is_null() {
        let mode = if (attrs & FILE_ATTRIBUTE_READONLY) != 0 { 0o555 } else { 0o777 };
        ptr::write_unaligned(perms, mode);
    }
    attrs_to_file_type(attrs)
}

unsafe extern "win64" fn mpw_current_get(dst: *mut u16) -> *mut u16 {
    if dst.is_null() {
        return ptr::null_mut();
    }
    if GetCurrentDirectoryW(260, dst) == 0 {
        ptr::null_mut()
    } else {
        dst
    }
}

unsafe extern "win64" fn mpw_current_set(path: *const u16) -> u8 {
    if path.is_null() {
        return 0;
    }
    u8::from(SetCurrentDirectoryW(path) != 0)
}

unsafe extern "win64" fn mpw_temp_get(dst: *mut u16) -> *mut u16 {
    if !dst.is_null() {
        GetTempPathW(260, dst);
    }
    dst
}

unsafe extern "win64" fn mpw_file_size(path: *const u16) -> u64 {
    if path.is_null() {
        return 0;
    }
    let mut fad = [0u8; 36]; // WIN32_FILE_ATTRIBUTE_DATA
    if GetFileAttributesExW(path, 0, fad.as_mut_ptr()) == 0 {
        return 0;
    }
    let hi = u32::from_le_bytes([fad[28], fad[29], fad[30], fad[31]]) as u64;
    let lo = u32::from_le_bytes([fad[32], fad[33], fad[34], fad[35]]) as u64;
    (hi << 32) | lo
}

unsafe extern "win64" fn mpw_make_dir(path: *const u16) -> i32 {
    if path.is_null() {
        return -1;
    }
    if CreateDirectoryW(path, ptr::null_mut()) != 0 {
        1
    } else if GetLastError() == 183 {
        0 // already exists
    } else {
        -1
    }
}

unsafe extern "win64" fn mpw_remove_dir(path: *const u16) -> u8 {
    if path.is_null() {
        return 0;
    }
    u8::from(RemoveDirectoryW(path) != 0)
}

unsafe extern "win64" fn mpw_unlink(path: *const u16) -> i32 {
    if path.is_null() {
        return 87; // ERROR_INVALID_PARAMETER
    }
    if DeleteFileW(path) != 0 {
        0
    } else {
        GetLastError() as i32
    }
}

unsafe extern "win64" fn mpw_rename(old: *const u16, new: *const u16) -> i32 {
    if old.is_null() || new.is_null() {
        return 87;
    }
    if MoveFileExW(old, new, 1) != 0 {
        0
    } else {
        GetLastError() as i32
    }
}

unsafe extern "win64" fn mpw_copy_file(src: *const u16, dst: *const u16) -> i32 {
    if src.is_null() || dst.is_null() {
        return 87;
    }
    if CopyFileW(src, dst, 0) != 0 {
        0
    } else {
        GetLastError() as i32
    }
}

unsafe extern "win64" fn mpw_resize(path: *const u16, size: u64) -> i32 {
    if path.is_null() {
        return 87;
    }
    let h = CreateFileW(
        path,
        GENERIC_WRITE,
        FILE_SHARE_ALL,
        ptr::null_mut(),
        OPEN_EXISTING,
        0,
        ptr::null_mut(),
    );
    if h == INVALID_HANDLE_VALUE {
        return GetLastError() as i32;
    }
    let mut new_pos: i64 = 0;
    let ok = SetFilePointerEx(h, size as i64, &mut new_pos, 0) != 0 && SetEndOfFile(h) != 0;
    let err = if ok { 0 } else { GetLastError() as i32 };
    CloseHandle(h);
    err
}

unsafe extern "win64" fn mpw_last_write_time(path: *const u16) -> i64 {
    if path.is_null() {
        return 0;
    }
    let h = CreateFileW(
        path,
        0,
        FILE_SHARE_ALL,
        ptr::null_mut(),
        OPEN_EXISTING,
        FILE_FLAG_BACKUP_SEMANTICS,
        ptr::null_mut(),
    );
    if h == INVALID_HANDLE_VALUE {
        return 0;
    }
    let mut ft = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
    let ok = GetFileTime(h, ptr::null_mut(), ptr::null_mut(), &mut ft) != 0;
    CloseHandle(h);
    if !ok {
        return 0;
    }
    let ticks = ((ft.dwHighDateTime as u64) << 32 | (ft.dwLowDateTime as u64)) as i64;
    ticks.saturating_sub(TICKS_1601_TO_1970)
}

unsafe extern "win64" fn mpw_set_last_write_time(path: *const u16, ticks_1970: i64) -> i32 {
    if path.is_null() {
        return 0;
    }
    let h = CreateFileW(
        path,
        FILE_WRITE_ATTRIBUTES,
        FILE_SHARE_ALL,
        ptr::null_mut(),
        OPEN_EXISTING,
        FILE_FLAG_BACKUP_SEMANTICS,
        ptr::null_mut(),
    );
    if h == INVALID_HANDLE_VALUE {
        return 0;
    }
    let ticks = ticks_1970.saturating_add(TICKS_1601_TO_1970) as u64;
    let ft = FILETIME {
        dwLowDateTime: ticks as u32,
        dwHighDateTime: (ticks >> 32) as u32,
    };
    let ok = SetFileTime(h, ptr::null(), ptr::null(), &ft);
    CloseHandle(h);
    ok
}

unsafe extern "win64" fn mpw_equivalent(p1: *const u16, p2: *const u16) -> i32 {
    if p1.is_null() || p2.is_null() {
        return -1;
    }
    let h1 = CreateFileW(p1, 0, FILE_SHARE_ALL, ptr::null_mut(), OPEN_EXISTING, FILE_FLAG_BACKUP_SEMANTICS, ptr::null_mut());
    if h1 == INVALID_HANDLE_VALUE {
        return -1;
    }
    let h2 = CreateFileW(p2, 0, FILE_SHARE_ALL, ptr::null_mut(), OPEN_EXISTING, FILE_FLAG_BACKUP_SEMANTICS, ptr::null_mut());
    if h2 == INVALID_HANDLE_VALUE {
        CloseHandle(h1);
        return -1;
    }
    let mut i1 = [0u8; 52];
    let mut i2 = [0u8; 52];
    let ok = GetFileInformationByHandle(h1, i1.as_mut_ptr()) != 0
        && GetFileInformationByHandle(h2, i2.as_mut_ptr()) != 0;
    CloseHandle(h1);
    CloseHandle(h2);
    if !ok {
        return -1;
    }
    // Compare dwVolumeSerialNumber (28..32), nFileIndexHigh (44..48), nFileIndexLow (48..52)
    let same = i1[28..32] == i2[28..32] && i1[44..52] == i2[44..52];
    i32::from(same)
}

unsafe extern "win64" fn mpw_link(existing: *const u16, new_link: *const u16) -> i32 {
    if existing.is_null() || new_link.is_null() {
        return 87;
    }
    if CreateHardLinkW(new_link, existing, ptr::null_mut()) != 0 {
        0
    } else {
        GetLastError() as i32
    }
}

unsafe extern "win64" fn mpw_symlink(target: *const u16, link: *const u16) -> i32 {
    if target.is_null() || link.is_null() {
        return 87;
    }
    if CreateSymbolicLinkW(link, target, 0) != 0 {
        0
    } else {
        GetLastError() as i32
    }
}

unsafe fn copy_find_name(find_data: &[u8; 592], target: *mut u16, ftype: *mut i32) {
    let attrs = u32::from_le_bytes([find_data[0], find_data[1], find_data[2], find_data[3]]);
    if !ftype.is_null() {
        ptr::write_unaligned(ftype, attrs_to_file_type(attrs));
    }
    if !target.is_null() {
        // cFileName sits at byte offset 44 in WIN32_FIND_DATAW (260 WCHARs)
        let mut i = 0usize;
        while i < 259 {
            let off = 44 + i * 2;
            let ch = u16::from_le_bytes([find_data[off], find_data[off + 1]]);
            ptr::write_unaligned(target.add(i), ch);
            if ch == 0 {
                break;
            }
            i += 1;
        }
        ptr::write_unaligned(target.add(i), 0);
    }
}

unsafe fn find_name_is_dots(find_data: &[u8; 592]) -> bool {
    let c0 = u16::from_le_bytes([find_data[44], find_data[45]]);
    let c1 = u16::from_le_bytes([find_data[46], find_data[47]]);
    let c2 = u16::from_le_bytes([find_data[48], find_data[49]]);
    (c0 == b'.' as u16 && c1 == 0) || (c0 == b'.' as u16 && c1 == b'.' as u16 && c2 == 0)
}

unsafe extern "win64" fn mpw_open_dir(
    target: *mut u16,
    dest: *const u16,
    err: *mut i32,
    ftype: *mut i32,
) -> *mut c_void {
    if !err.is_null() {
        ptr::write_unaligned(err, 0);
    }
    if dest.is_null() {
        if !err.is_null() {
            ptr::write_unaligned(err, 87);
        }
        return ptr::null_mut();
    }
    let mut pat = Vec::new();
    let mut i = 0usize;
    loop {
        let ch = ptr::read_unaligned(dest.add(i));
        if ch == 0 {
            break;
        }
        pat.push(ch);
        i += 1;
        if i >= 1024 {
            break;
        }
    }
    if !matches!(pat.last(), Some(&c) if c == b'\\' as u16 || c == b'/' as u16) {
        pat.push(b'\\' as u16);
    }
    pat.push(b'*' as u16);
    pat.push(0);

    let mut data = [0u8; 592];
    let h = FindFirstFileW(pat.as_ptr(), data.as_mut_ptr());
    if h == INVALID_HANDLE_VALUE {
        if !err.is_null() {
            ptr::write_unaligned(err, GetLastError() as i32);
        }
        if !target.is_null() {
            ptr::write_unaligned(target, 0);
        }
        return ptr::null_mut();
    }
    while find_name_is_dots(&data) {
        if FindNextFileW(h, data.as_mut_ptr()) == 0 {
            FindClose(h);
            if !target.is_null() {
                ptr::write_unaligned(target, 0);
            }
            return ptr::null_mut();
        }
    }
    copy_find_name(&data, target, ftype);
    h
}

unsafe extern "win64" fn mpw_read_dir(
    target: *mut u16,
    handle: *mut c_void,
    ftype: *mut i32,
) -> *mut u16 {
    if handle.is_null() || handle == INVALID_HANDLE_VALUE {
        if !target.is_null() {
            ptr::write_unaligned(target, 0);
        }
        return target;
    }
    let mut data = [0u8; 592];
    loop {
        if FindNextFileW(handle, data.as_mut_ptr()) == 0 {
            if !target.is_null() {
                ptr::write_unaligned(target, 0);
            }
            return target;
        }
        if !find_name_is_dots(&data) {
            copy_find_name(&data, target, ftype);
            return target;
        }
    }
}

unsafe extern "win64" fn mpw_close_dir(handle: *mut c_void) {
    if !handle.is_null() && handle != INVALID_HANDLE_VALUE {
        FindClose(handle);
    }
}

unsafe extern "win64" fn mpw_to_byte(src: *const u16, dst: *mut u8) -> i32 {
    if src.is_null() || dst.is_null() {
        return 0;
    }
    let n = WideCharToMultiByte(65001, 0, src, -1, dst, 260, ptr::null(), ptr::null_mut());
    i32::from(n > 0)
}

unsafe extern "win64" fn mpw_to_wide(src: *const u8, dst: *mut u16) -> i32 {
    if src.is_null() || dst.is_null() {
        return 0;
    }
    let n = MultiByteToWideChar(65001, 0, src, -1, dst, 260);
    i32::from(n > 0)
}

// ---------------------------------------------------------------------------
// Export table (all exports in `EXTRA_EXPORTS` — zero duplicates with build.rs)
// ---------------------------------------------------------------------------

pub static EXTRA_EXPORTS: &[Export] = &[
    // 29 direct `msvcp140` pub function forwards
    Export { name: "_Mtx_init_in_situ", ptr: Ptr(msvcp140::_Mtx_init_in_situ as *const ()) },
    Export { name: "_Mtx_destroy_in_situ", ptr: Ptr(msvcp140::_Mtx_destroy_in_situ as *const ()) },
    Export { name: "_Mtx_current_owns", ptr: Ptr(msvcp140::_Mtx_current_owns as *const ()) },
    Export { name: "_Mtx_lock", ptr: Ptr(msvcp140::_Mtx_lock as *const ()) },
    Export { name: "_Mtx_trylock", ptr: Ptr(msvcp140::_Mtx_trylock as *const ()) },
    Export { name: "_Mtx_unlock", ptr: Ptr(msvcp140::_Mtx_unlock as *const ()) },
    Export { name: "_Cnd_init_in_situ", ptr: Ptr(msvcp140::_Cnd_init_in_situ as *const ()) },
    Export { name: "_Cnd_destroy_in_situ", ptr: Ptr(msvcp140::_Cnd_destroy_in_situ as *const ()) },
    Export { name: "_Cnd_signal", ptr: Ptr(msvcp140::_Cnd_signal as *const ()) },
    Export { name: "_Cnd_broadcast", ptr: Ptr(msvcp140::_Cnd_broadcast as *const ()) },
    Export { name: "_Cnd_wait", ptr: Ptr(msvcp140::_Cnd_wait as *const ()) },
    Export { name: "_Cnd_timedwait", ptr: Ptr(msvcp140::_Cnd_timedwait as *const ()) },
    Export { name: "_Cnd_register_at_thread_exit", ptr: Ptr(msvcp140::_Cnd_register_at_thread_exit as *const ()) },
    Export { name: "_Cnd_unregister_at_thread_exit", ptr: Ptr(msvcp140::_Cnd_unregister_at_thread_exit as *const ()) },
    Export { name: "_Cnd_do_broadcast_at_thread_exit", ptr: Ptr(msvcp140::_Cnd_do_broadcast_at_thread_exit as *const ()) },
    Export { name: "_Thrd_id", ptr: Ptr(msvcp140::_Thrd_id as *const ()) },
    Export { name: "_Thrd_join", ptr: Ptr(msvcp140::_Thrd_join as *const ()) },
    Export { name: "_Thrd_detach", ptr: Ptr(msvcp140::_Thrd_detach as *const ()) },
    Export { name: "_Thrd_yield", ptr: Ptr(msvcp140::_Thrd_yield as *const ()) },
    Export { name: "_Thrd_hardware_concurrency", ptr: Ptr(msvcp140::_Thrd_hardware_concurrency as *const ()) },
    Export { name: "_Lock_shared_ptr_spin_lock", ptr: Ptr(msvcp140::_Lock_shared_ptr_spin_lock as *const ()) },
    Export { name: "_Unlock_shared_ptr_spin_lock", ptr: Ptr(msvcp140::_Unlock_shared_ptr_spin_lock as *const ()) },
    Export { name: "_Thrd_sleep", ptr: Ptr(msvcp140::_Thrd_sleep as *const ()) },
    Export { name: "_Mbrtowc", ptr: Ptr(msvcp140::_Mbrtowc as *const ()) },
    Export { name: "_Query_perf_counter", ptr: Ptr(msvcp140::_Query_perf_counter as *const ()) },
    Export { name: "_Query_perf_frequency", ptr: Ptr(msvcp140::_Query_perf_frequency as *const ()) },
    Export { name: "_Xtime_get_ticks", ptr: Ptr(msvcp140::_Xtime_get_ticks as *const ()) },
    Export { name: "_Strcoll", ptr: Ptr(msvcp140::_Strcoll as *const ()) },
    Export { name: "_Strxfrm", ptr: Ptr(msvcp140::_Strxfrm as *const ()) },

    // 12 direct `msvcp140` pub static data exports + 10 standard streams
    Export { name: "?_Id_cnt@id@locale@std@@0HA", ptr: Ptr(&msvcp140::LOCALE_ID_CNT as *const _ as *const ()) },
    Export { name: "?_Raise_handler@std@@3P6AXAEBVexception@stdext@@@ZEA", ptr: Ptr(&msvcp140::RAISE_HANDLER as *const _ as *const ()) },
    Export { name: "?cerr@std@@3V?$basic_ostream@DU?$char_traits@D@std@@@1@A", ptr: Ptr(&msvcp140::CERR as *const _ as *const ()) },
    Export { name: "?cout@std@@3V?$basic_ostream@DU?$char_traits@D@std@@@1@A", ptr: Ptr(&msvcp140::COUT as *const _ as *const ()) },
    Export { name: "?cin@std@@3V?$basic_istream@DU?$char_traits@D@std@@@1@A", ptr: Ptr(&STD_CIN as *const _ as *const ()) },
    Export { name: "?clog@std@@3V?$basic_ostream@DU?$char_traits@D@std@@@1@A", ptr: Ptr(&STD_CLOG as *const _ as *const ()) },
    Export { name: "?wcin@std@@3V?$basic_istream@_WU?$char_traits@_W@std@@@1@A", ptr: Ptr(&STD_WCIN as *const _ as *const ()) },
    Export { name: "?wcin@std@@3V?$basic_istream@GU?$char_traits@G@std@@@1@A", ptr: Ptr(&STD_WCIN as *const _ as *const ()) },
    Export { name: "?wcout@std@@3V?$basic_ostream@_WU?$char_traits@_W@std@@@1@A", ptr: Ptr(&STD_WCOUT as *const _ as *const ()) },
    Export { name: "?wcout@std@@3V?$basic_ostream@GU?$char_traits@G@std@@@1@A", ptr: Ptr(&STD_WCOUT as *const _ as *const ()) },
    Export { name: "?wcerr@std@@3V?$basic_ostream@_WU?$char_traits@_W@std@@@1@A", ptr: Ptr(&STD_WCERR as *const _ as *const ()) },
    Export { name: "?wcerr@std@@3V?$basic_ostream@GU?$char_traits@G@std@@@1@A", ptr: Ptr(&STD_WCERR as *const _ as *const ()) },
    Export { name: "?wclog@std@@3V?$basic_ostream@_WU?$char_traits@_W@std@@@1@A", ptr: Ptr(&STD_WCLOG as *const _ as *const ()) },
    Export { name: "?wclog@std@@3V?$basic_ostream@GU?$char_traits@G@std@@@1@A", ptr: Ptr(&STD_WCLOG as *const _ as *const ()) },
    Export { name: "?id@?$codecvt@DDU_Mbstatet@@@std@@2V0locale@2@A", ptr: Ptr(&msvcp140::ID_CODECVT_D as *const _ as *const ()) },
    Export { name: "?id@?$codecvt@_WDU_Mbstatet@@@std@@2V0locale@2@A", ptr: Ptr(&msvcp140::ID_CODECVT_W as *const _ as *const ()) },
    Export { name: "?id@?$collate@D@std@@2V0locale@2@A", ptr: Ptr(&msvcp140::ID_COLLATE_D as *const _ as *const ()) },
    Export { name: "?id@?$ctype@D@std@@2V0locale@2@A", ptr: Ptr(&msvcp140::ID_CTYPE_D as *const _ as *const ()) },
    Export { name: "?id@?$ctype@_W@std@@2V0locale@2@A", ptr: Ptr(&msvcp140::ID_CTYPE_W as *const _ as *const ()) },
    Export { name: "?id@?$numpunct@D@std@@2V0locale@2@A", ptr: Ptr(&msvcp140::ID_NUMPUNCT_D as *const _ as *const ()) },
    Export { name: "?id@?$numpunct@_W@std@@2V0locale@2@A", ptr: Ptr(&msvcp140::ID_NUMPUNCT_W as *const _ as *const ()) },
    Export { name: "?id@?$time_put@DV?$ostreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@2V0locale@2@A", ptr: Ptr(&msvcp140::ID_TIME_PUT_D as *const _ as *const ()) },

    // 3 bridged float forwards to `msvcp140`
    Export { name: "??6?$basic_ostream@DU?$char_traits@D@std@@@std@@QEAAAEAV01@M@Z", ptr: Ptr(crate::bridge_entry!(mpw_ostream_shl_f32)) },
    Export { name: "??6?$basic_ostream@DU?$char_traits@D@std@@@std@@QEAAAEAV01@N@Z", ptr: Ptr(crate::bridge_entry!(mpw_ostream_shl_f64)) },
    Export { name: "_FExp", ptr: Ptr(crate::bridge_entry!(mpw_fexp_impl)) },

    // 89 additional `msvcp_win` unmangled C/math/locale/threading/filesystem exports
    Export { name: "_Mtx_init", ptr: Ptr(mpw_mtx_init as *const ()) },
    Export { name: "_Mtx_destroy", ptr: Ptr(mpw_mtx_destroy as *const ()) },
    Export { name: "_Mtx_clear_owner", ptr: Ptr(mpw_mtx_clear_owner as *const ()) },
    Export { name: "_Mtx_reset_owner", ptr: Ptr(mpw_mtx_reset_owner as *const ()) },
    Export { name: "_Mtx_getconcrtcs", ptr: Ptr(mpw_mtx_getconcrtcs as *const ()) },
    Export { name: "_Cnd_init", ptr: Ptr(mpw_cnd_init as *const ()) },
    Export { name: "_Cnd_destroy", ptr: Ptr(mpw_cnd_destroy as *const ()) },
    Export { name: "_Thrd_current", ptr: Ptr(mpw_thrd_current as *const ()) },
    Export { name: "_Thrd_equal", ptr: Ptr(mpw_thrd_equal as *const ()) },
    Export { name: "_Thrd_create", ptr: Ptr(mpw_thrd_create as *const ()) },
    Export { name: "_Thrd_start", ptr: Ptr(mpw_thrd_start as *const ()) },
    Export { name: "xtime_get", ptr: Ptr(mpw_xtime_get as *const ()) },
    Export { name: "_Xtime_diff_to_millis", ptr: Ptr(mpw_xtime_diff_to_millis as *const ()) },
    Export { name: "_Xtime_diff_to_millis2", ptr: Ptr(mpw_xtime_diff_to_millis2 as *const ()) },
    Export { name: "_Getctype", ptr: Ptr(mpw_getctype as *const ()) },
    Export { name: "_Getcvt", ptr: Ptr(mpw_getcvt as *const ()) },
    Export { name: "_Getcoll", ptr: Ptr(mpw_getcoll as *const ()) },
    Export { name: "_Getdateorder", ptr: Ptr(mpw_getdateorder as *const ()) },
    Export { name: "_Getwctype", ptr: Ptr(mpw_getwctype as *const ()) },
    Export { name: "_Getwctypes", ptr: Ptr(mpw_getwctypes as *const ()) },
    Export { name: "_Tolower", ptr: Ptr(mpw_tolower as *const ()) },
    Export { name: "_Toupper", ptr: Ptr(mpw_toupper as *const ()) },
    Export { name: "_Towlower", ptr: Ptr(mpw_towlower as *const ()) },
    Export { name: "_Towupper", ptr: Ptr(mpw_towupper as *const ()) },
    Export { name: "_Wcrtomb", ptr: Ptr(mpw_wcrtomb as *const ()) },
    Export { name: "_Wcscoll", ptr: Ptr(mpw_wcscoll as *const ()) },
    Export { name: "_Wcsxfrm", ptr: Ptr(mpw_wcsxfrm as *const ()) },
    Export { name: "__crtCompareStringA", ptr: Ptr(mpw_crt_compare_string_a as *const ()) },
    Export { name: "__crtCompareStringW", ptr: Ptr(mpw_crt_compare_string_w as *const ()) },
    Export { name: "__crtLCMapStringA", ptr: Ptr(mpw_crt_lcmap_string_a as *const ()) },
    Export { name: "__crtLCMapStringW", ptr: Ptr(mpw_crt_lcmap_string_w as *const ()) },
    Export { name: "_Denorm", ptr: Ptr(&CONST_DENORM as *const _ as *const ()) },
    Export { name: "_Hugeval", ptr: Ptr(&CONST_HUGEVAL as *const _ as *const ()) },
    Export { name: "_Inf", ptr: Ptr(&CONST_INF as *const _ as *const ()) },
    Export { name: "_Nan", ptr: Ptr(&CONST_NAN as *const _ as *const ()) },
    Export { name: "_Snan", ptr: Ptr(&CONST_SNAN as *const _ as *const ()) },
    Export { name: "_FDenorm", ptr: Ptr(&CONST_FDENORM as *const _ as *const ()) },
    Export { name: "_FInf", ptr: Ptr(&CONST_FINF as *const _ as *const ()) },
    Export { name: "_FNan", ptr: Ptr(&CONST_FNAN as *const _ as *const ()) },
    Export { name: "_FSnan", ptr: Ptr(&CONST_FSNAN as *const _ as *const ()) },
    Export { name: "_LDenorm", ptr: Ptr(&CONST_DENORM as *const _ as *const ()) },
    Export { name: "_LInf", ptr: Ptr(&CONST_INF as *const _ as *const ()) },
    Export { name: "_LNan", ptr: Ptr(&CONST_NAN as *const _ as *const ()) },
    Export { name: "_LSnan", ptr: Ptr(&CONST_SNAN as *const _ as *const ()) },
    Export { name: "_Exp", ptr: Ptr(crate::bridge_entry!(mpw_exp)) },
    Export { name: "_Cosh", ptr: Ptr(crate::bridge_entry!(mpw_cosh)) },
    Export { name: "_Sinh", ptr: Ptr(crate::bridge_entry!(mpw_sinh)) },
    Export { name: "_FCosh", ptr: Ptr(crate::bridge_entry!(mpw_fcosh)) },
    Export { name: "_FSinh", ptr: Ptr(crate::bridge_entry!(mpw_fsinh)) },
    Export { name: "_LCosh", ptr: Ptr(crate::bridge_entry!(mpw_cosh)) },
    Export { name: "_LSinh", ptr: Ptr(crate::bridge_entry!(mpw_sinh)) },
    Export { name: "_Dtest", ptr: Ptr(mpw_dtest as *const ()) },
    Export { name: "_FDtest", ptr: Ptr(mpw_fdtest as *const ()) },
    Export { name: "_LDtest", ptr: Ptr(mpw_dtest as *const ()) },
    Export { name: "_Stod", ptr: Ptr(crate::bridge_entry!(mpw_stod)) },
    Export { name: "_Stodx", ptr: Ptr(crate::bridge_entry!(mpw_stodx)) },
    Export { name: "_Stof", ptr: Ptr(crate::bridge_entry!(mpw_stof)) },
    Export { name: "_Stofx", ptr: Ptr(crate::bridge_entry!(mpw_stofx)) },
    Export { name: "_Stold", ptr: Ptr(crate::bridge_entry!(mpw_stod)) },
    Export { name: "_Stoldx", ptr: Ptr(crate::bridge_entry!(mpw_stodx)) },
    Export { name: "_Stolx", ptr: Ptr(mpw_stolx as *const ()) },
    Export { name: "_Stoul", ptr: Ptr(mpw_stoul as *const ()) },
    Export { name: "_Stoulx", ptr: Ptr(mpw_stoulx as *const ()) },
    Export { name: "_Stoll", ptr: Ptr(mpw_stoll as *const ()) },
    Export { name: "_Stollx", ptr: Ptr(mpw_stollx as *const ()) },
    Export { name: "_Stoull", ptr: Ptr(mpw_stoull as *const ()) },
    Export { name: "_Stoullx", ptr: Ptr(mpw_stoullx as *const ()) },
    Export { name: "_Stat", ptr: Ptr(mpw_stat as *const ()) },
    Export { name: "_Lstat", ptr: Ptr(mpw_stat as *const ()) },
    Export { name: "_Current_get", ptr: Ptr(mpw_current_get as *const ()) },
    Export { name: "_Current_set", ptr: Ptr(mpw_current_set as *const ()) },
    Export { name: "_Temp_get", ptr: Ptr(mpw_temp_get as *const ()) },
    Export { name: "_File_size", ptr: Ptr(mpw_file_size as *const ()) },
    Export { name: "_Make_dir", ptr: Ptr(mpw_make_dir as *const ()) },
    Export { name: "_Remove_dir", ptr: Ptr(mpw_remove_dir as *const ()) },
    Export { name: "_Unlink", ptr: Ptr(mpw_unlink as *const ()) },
    Export { name: "_Rename", ptr: Ptr(mpw_rename as *const ()) },
    Export { name: "_Copy_file", ptr: Ptr(mpw_copy_file as *const ()) },
    Export { name: "_Resize", ptr: Ptr(mpw_resize as *const ()) },
    Export { name: "_Last_write_time", ptr: Ptr(mpw_last_write_time as *const ()) },
    Export { name: "_Set_last_write_time", ptr: Ptr(mpw_set_last_write_time as *const ()) },
    Export { name: "_Equivalent", ptr: Ptr(mpw_equivalent as *const ()) },
    Export { name: "_Link", ptr: Ptr(mpw_link as *const ()) },
    Export { name: "_Symlink", ptr: Ptr(mpw_symlink as *const ()) },
    Export { name: "_Open_dir", ptr: Ptr(mpw_open_dir as *const ()) },
    Export { name: "_Read_dir", ptr: Ptr(mpw_read_dir as *const ()) },
    Export { name: "_Close_dir", ptr: Ptr(mpw_close_dir as *const ()) },
    Export { name: "_To_byte", ptr: Ptr(mpw_to_byte as *const ()) },
    Export { name: "_To_wide", ptr: Ptr(mpw_to_wide as *const ()) },

    // 220 forwarded `msvcp140` C++ methods
    Export { name: "??0?$basic_ios@DU?$char_traits@D@std@@@std@@IEAA@XZ", ptr: Ptr(mp_000 as *const ()) },
    Export { name: "??0?$basic_ios@DU?$char_traits@D@std@@@std@@QEAA@PEAV?$basic_streambuf@DU?$char_traits@D@std@@@1@@Z", ptr: Ptr(mp_001 as *const ()) },
    Export { name: "??0?$basic_ios@_WU?$char_traits@_W@std@@@std@@IEAA@XZ", ptr: Ptr(mp_002 as *const ()) },
    Export { name: "??0?$basic_iostream@DU?$char_traits@D@std@@@std@@QEAA@PEAV?$basic_streambuf@DU?$char_traits@D@std@@@1@@Z", ptr: Ptr(mp_003 as *const ()) },
    Export { name: "??0?$basic_iostream@_WU?$char_traits@_W@std@@@std@@QEAA@PEAV?$basic_streambuf@_WU?$char_traits@_W@std@@@1@@Z", ptr: Ptr(mp_004 as *const ()) },
    Export { name: "??0?$basic_istream@DU?$char_traits@D@std@@@std@@QEAA@PEAV?$basic_streambuf@DU?$char_traits@D@std@@@1@_N@Z", ptr: Ptr(mp_005 as *const ()) },
    Export { name: "??0?$basic_ostream@DU?$char_traits@D@std@@@std@@QEAA@PEAV?$basic_streambuf@DU?$char_traits@D@std@@@1@_N@Z", ptr: Ptr(mp_006 as *const ()) },
    Export { name: "??0?$basic_streambuf@DU?$char_traits@D@std@@@std@@IEAA@XZ", ptr: Ptr(mp_007 as *const ()) },
    Export { name: "??0?$basic_streambuf@_WU?$char_traits@_W@std@@@std@@IEAA@XZ", ptr: Ptr(mp_008 as *const ()) },
    Export { name: "??0?$codecvt@_UDU_Mbstatet@@@std@@QEAA@_K@Z", ptr: Ptr(mp_009 as *const ()) },
    Export { name: "??0?$codecvt@_WDU_Mbstatet@@@std@@QEAA@_K@Z", ptr: Ptr(mp_010 as *const ()) },
    Export { name: "??0_Locinfo@std@@QEAA@HPEBD@Z", ptr: Ptr(mp_011 as *const ()) },
    Export { name: "??0_Locinfo@std@@QEAA@PEBD@Z", ptr: Ptr(mp_012 as *const ()) },
    Export { name: "??0_Lockit@std@@QEAA@H@Z", ptr: Ptr(mp_013 as *const ()) },
    Export { name: "??0facet@locale@std@@IEAA@_K@Z", ptr: Ptr(mp_014 as *const ()) },
    Export { name: "??0task_continuation_context@Concurrency@@AEAA@XZ", ptr: Ptr(mp_015 as *const ()) },
    Export { name: "??1?$basic_ios@DU?$char_traits@D@std@@@std@@UEAA@XZ", ptr: Ptr(mp_016 as *const ()) },
    Export { name: "??1?$basic_ios@_WU?$char_traits@_W@std@@@std@@UEAA@XZ", ptr: Ptr(mp_017 as *const ()) },
    Export { name: "??1?$basic_iostream@DU?$char_traits@D@std@@@std@@UEAA@XZ", ptr: Ptr(mp_018 as *const ()) },
    Export { name: "??1?$basic_iostream@_WU?$char_traits@_W@std@@@std@@UEAA@XZ", ptr: Ptr(mp_019 as *const ()) },
    Export { name: "??1?$basic_istream@DU?$char_traits@D@std@@@std@@UEAA@XZ", ptr: Ptr(mp_020 as *const ()) },
    Export { name: "??1?$basic_ostream@DU?$char_traits@D@std@@@std@@UEAA@XZ", ptr: Ptr(mp_021 as *const ()) },
    Export { name: "??1?$basic_streambuf@DU?$char_traits@D@std@@@std@@UEAA@XZ", ptr: Ptr(mp_022 as *const ()) },
    Export { name: "??1?$basic_streambuf@_WU?$char_traits@_W@std@@@std@@UEAA@XZ", ptr: Ptr(mp_023 as *const ()) },
    Export { name: "??1?$codecvt@_UDU_Mbstatet@@@std@@MEAA@XZ", ptr: Ptr(mp_024 as *const ()) },
    Export { name: "??1?$codecvt@_WDU_Mbstatet@@@std@@MEAA@XZ", ptr: Ptr(mp_025 as *const ()) },
    Export { name: "??1_Locinfo@std@@QEAA@XZ", ptr: Ptr(mp_026 as *const ()) },
    Export { name: "??1_Lockit@std@@QEAA@XZ", ptr: Ptr(mp_027 as *const ()) },
    Export { name: "??1facet@locale@std@@MEAA@XZ", ptr: Ptr(mp_028 as *const ()) },
    Export { name: "??4?$_Yarn@D@std@@QEAAAEAV01@PEBD@Z", ptr: Ptr(mp_029 as *const ()) },
    Export { name: "??6?$basic_ostream@DU?$char_traits@D@std@@@std@@QEAAAEAV01@F@Z", ptr: Ptr(mp_030 as *const ()) },
    Export { name: "??6?$basic_ostream@DU?$char_traits@D@std@@@std@@QEAAAEAV01@G@Z", ptr: Ptr(mp_031 as *const ()) },
    Export { name: "??6?$basic_ostream@DU?$char_traits@D@std@@@std@@QEAAAEAV01@H@Z", ptr: Ptr(mp_032 as *const ()) },
    Export { name: "??6?$basic_ostream@DU?$char_traits@D@std@@@std@@QEAAAEAV01@I@Z", ptr: Ptr(mp_033 as *const ()) },
    Export { name: "??6?$basic_ostream@DU?$char_traits@D@std@@@std@@QEAAAEAV01@J@Z", ptr: Ptr(mp_034 as *const ()) },
    Export { name: "??6?$basic_ostream@DU?$char_traits@D@std@@@std@@QEAAAEAV01@K@Z", ptr: Ptr(mp_035 as *const ()) },
    Export { name: "??6?$basic_ostream@DU?$char_traits@D@std@@@std@@QEAAAEAV01@P6AAEAV01@AEAV01@@Z@Z", ptr: Ptr(mp_036 as *const ()) },
    Export { name: "??6?$basic_ostream@DU?$char_traits@D@std@@@std@@QEAAAEAV01@P6AAEAVios_base@1@AEAV21@@Z@Z", ptr: Ptr(mp_037 as *const ()) },
    Export { name: "??6?$basic_ostream@DU?$char_traits@D@std@@@std@@QEAAAEAV01@PEBX@Z", ptr: Ptr(mp_038 as *const ()) },
    Export { name: "??6?$basic_ostream@DU?$char_traits@D@std@@@std@@QEAAAEAV01@_J@Z", ptr: Ptr(mp_039 as *const ()) },
    Export { name: "??6?$basic_ostream@DU?$char_traits@D@std@@@std@@QEAAAEAV01@_K@Z", ptr: Ptr(mp_040 as *const ()) },
    Export { name: "??6?$basic_ostream@DU?$char_traits@D@std@@@std@@QEAAAEAV01@_N@Z", ptr: Ptr(mp_041 as *const ()) },
    Export { name: "??6?$basic_ostream@_WU?$char_traits@_W@std@@@std@@QEAAAEAV01@I@Z", ptr: Ptr(mp_042 as *const ()) },
    Export { name: "??6?$basic_ostream@_WU?$char_traits@_W@std@@@std@@QEAAAEAV01@P6AAEAVios_base@1@AEAV21@@Z@Z", ptr: Ptr(mp_043 as *const ()) },
    Export { name: "??Bid@locale@std@@QEAA_KXZ", ptr: Ptr(mp_044 as *const ()) },
    Export { name: "??Bios_base@std@@QEBA_NXZ", ptr: Ptr(mp_045 as *const ()) },
    Export { name: "?GetCurrentThreadId@platform@details@Concurrency@@YAJXZ", ptr: Ptr(mp_046 as *const ()) },
    Export { name: "?ReportUnhandledError@_ExceptionHolder@details@Concurrency@@AEAAXXZ", ptr: Ptr(mp_047 as *const ()) },
    Export { name: "?_Addfac@_Locimp@locale@std@@AEAAXPEAVfacet@23@_K@Z", ptr: Ptr(mp_048 as *const ()) },
    Export { name: "?_CallInContext@_ContextCallback@details@Concurrency@@QEBAXV?$function@$$A6AXXZ@std@@_N@Z", ptr: Ptr(mp_049 as *const ()) },
    Export { name: "?_Capture@_ContextCallback@details@Concurrency@@AEAAXXZ", ptr: Ptr(mp_050 as *const ()) },
    Export { name: "?_Decref@facet@locale@std@@UEAAPEAV_Facet_base@3@XZ", ptr: Ptr(mp_051 as *const ()) },
    Export { name: "?_Execute_once@std@@YAHAEAUonce_flag@1@P6AHPEAX1PEAPEAX@Z1@Z", ptr: Ptr(mp_052 as *const ()) },
    Export { name: "?_Fiopen@std@@YAPEAU_iobuf@@PEBDHH@Z", ptr: Ptr(mp_053 as *const ()) },
    Export { name: "?_Fiopen@std@@YAPEAU_iobuf@@PEB_WHH@Z", ptr: Ptr(mp_054 as *const ()) },
    Export { name: "?_Getcat@?$codecvt@DDU_Mbstatet@@@std@@SA_KPEAPEBVfacet@locale@2@PEBV42@@Z", ptr: Ptr(mp_055 as *const ()) },
    Export { name: "?_Getcat@?$codecvt@_WDU_Mbstatet@@@std@@SA_KPEAPEBVfacet@locale@2@PEBV42@@Z", ptr: Ptr(mp_056 as *const ()) },
    Export { name: "?_Getcat@?$ctype@D@std@@SA_KPEAPEBVfacet@locale@2@PEBV42@@Z", ptr: Ptr(mp_057 as *const ()) },
    Export { name: "?_Getcat@?$ctype@_W@std@@SA_KPEAPEBVfacet@locale@2@PEBV42@@Z", ptr: Ptr(mp_058 as *const ()) },
    Export { name: "?_Getcat@?$time_put@DV?$ostreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@SA_KPEAPEBVfacet@locale@2@PEBV42@@Z", ptr: Ptr(mp_059 as *const ()) },
    Export { name: "?_Getcoll@_Locinfo@std@@QEBA?AU_Collvec@@XZ", ptr: Ptr(mp_060 as *const ()) },
    Export { name: "?_Getcvt@_Locinfo@std@@QEBA?AU_Cvtvec@@XZ", ptr: Ptr(mp_061 as *const ()) },
    Export { name: "?_Getfalse@_Locinfo@std@@QEBAPEBDXZ", ptr: Ptr(mp_062 as *const ()) },
    Export { name: "?_Getgloballocale@locale@std@@CAPEAV_Locimp@12@XZ", ptr: Ptr(mp_063 as *const ()) },
    Export { name: "?_Getlconv@_Locinfo@std@@QEBAPEBUlconv@@XZ", ptr: Ptr(mp_064 as *const ()) },
    Export { name: "?_Getname@_Locinfo@std@@QEBAPEBDXZ", ptr: Ptr(mp_065 as *const ()) },
    Export { name: "?_Gettrue@_Locinfo@std@@QEBAPEBDXZ", ptr: Ptr(mp_066 as *const ()) },
    Export { name: "?_Gnavail@?$basic_streambuf@DU?$char_traits@D@std@@@std@@IEBA_JXZ", ptr: Ptr(mp_067 as *const ()) },
    Export { name: "?_Gndec@?$basic_streambuf@DU?$char_traits@D@std@@@std@@IEAAPEADXZ", ptr: Ptr(mp_068 as *const ()) },
    Export { name: "?_Gninc@?$basic_streambuf@DU?$char_traits@D@std@@@std@@IEAAPEADXZ", ptr: Ptr(mp_069 as *const ()) },
    Export { name: "?_Incref@facet@locale@std@@UEAAXXZ", ptr: Ptr(mp_070 as *const ()) },
    Export { name: "?_Init@?$basic_streambuf@DU?$char_traits@D@std@@@std@@IEAAXPEAPEAD0PEAH001@Z", ptr: Ptr(mp_071 as *const ()) },
    Export { name: "?_Init@?$basic_streambuf@DU?$char_traits@D@std@@@std@@IEAAXXZ", ptr: Ptr(mp_072 as *const ()) },
    Export { name: "?_Init@locale@std@@CAPEAV_Locimp@12@_N@Z", ptr: Ptr(mp_073 as *const ()) },
    Export { name: "?_Ipfx@?$basic_istream@DU?$char_traits@D@std@@@std@@QEAA_N_N@Z", ptr: Ptr(mp_074 as *const ()) },
    Export { name: "?_IsCurrentOriginSTA@_ContextCallback@details@Concurrency@@CA_NXZ", ptr: Ptr(mp_075 as *const ()) },
    Export { name: "?_Locimp_Addfac@_Locimp@locale@std@@CAXPEAV123@PEAVfacet@23@_K@Z", ptr: Ptr(mp_076 as *const ()) },
    Export { name: "?_Lock@?$basic_streambuf@DU?$char_traits@D@std@@@std@@UEAAXXZ", ptr: Ptr(mp_077 as *const ()) },
    Export { name: "?_Lock@?$basic_streambuf@_WU?$char_traits@_W@std@@@std@@UEAAXXZ", ptr: Ptr(mp_078 as *const ()) },
    Export { name: "?_LogCancelTask@_TaskEventLogger@details@Concurrency@@QEAAXXZ", ptr: Ptr(mp_079 as *const ()) },
    Export { name: "?_LogScheduleTask@_TaskEventLogger@details@Concurrency@@QEAAX_N@Z", ptr: Ptr(mp_080 as *const ()) },
    Export { name: "?_LogTaskCompleted@_TaskEventLogger@details@Concurrency@@QEAAXXZ", ptr: Ptr(mp_081 as *const ()) },
    Export { name: "?_LogTaskExecutionCompleted@_TaskEventLogger@details@Concurrency@@QEAAXXZ", ptr: Ptr(mp_082 as *const ()) },
    Export { name: "?_LogWorkItemCompleted@_TaskEventLogger@details@Concurrency@@QEAAXXZ", ptr: Ptr(mp_083 as *const ()) },
    Export { name: "?_LogWorkItemStarted@_TaskEventLogger@details@Concurrency@@QEAAXXZ", ptr: Ptr(mp_084 as *const ()) },
    Export { name: "?_Makeloc@_Locimp@locale@std@@CAPEAV123@AEBV_Locinfo@3@HPEAV123@PEBV23@@Z", ptr: Ptr(mp_085 as *const ()) },
    Export { name: "?_New_Locimp@_Locimp@locale@std@@CAPEAV123@AEBV123@@Z", ptr: Ptr(mp_086 as *const ()) },
    Export { name: "?_New_Locimp@_Locimp@locale@std@@CAPEAV123@_N@Z", ptr: Ptr(mp_087 as *const ()) },
    Export { name: "?_Osfx@?$basic_ostream@DU?$char_traits@D@std@@@std@@QEAAXXZ", ptr: Ptr(mp_088 as *const ()) },
    Export { name: "?_Osfx@?$basic_ostream@_WU?$char_traits@_W@std@@@std@@QEAAXXZ", ptr: Ptr(mp_089 as *const ()) },
    Export { name: "?_Pnavail@?$basic_streambuf@DU?$char_traits@D@std@@@std@@IEBA_JXZ", ptr: Ptr(mp_090 as *const ()) },
    Export { name: "?_Pninc@?$basic_streambuf@DU?$char_traits@D@std@@@std@@IEAAPEADXZ", ptr: Ptr(mp_091 as *const ()) },
    Export { name: "?_Pninc@?$basic_streambuf@_WU?$char_traits@_W@std@@@std@@IEAAPEA_WXZ", ptr: Ptr(mp_092 as *const ()) },
    Export { name: "?_Random_device@std@@YAIXZ", ptr: Ptr(mp_093 as *const ()) },
    Export { name: "?_Release_chore@details@Concurrency@@YAXPEAU_Threadpool_chore@12@@Z", ptr: Ptr(mp_094 as *const ()) },
    Export { name: "?_Reset@_ContextCallback@details@Concurrency@@AEAAXXZ", ptr: Ptr(mp_095 as *const ()) },
    Export { name: "?_Rethrow_future_exception@std@@YAXVexception_ptr@1@@Z", ptr: Ptr(mp_096 as *const ()) },
    Export { name: "?_Schedule_chore@details@Concurrency@@YAHPEAU_Threadpool_chore@12@@Z", ptr: Ptr(mp_097 as *const ()) },
    Export { name: "?_Syserror_map@std@@YAPEBDH@Z", ptr: Ptr(mp_098 as *const ()) },
    Export { name: "?_Throw_C_error@std@@YAXH@Z", ptr: Ptr(mp_099 as *const ()) },
    Export { name: "?_Throw_future_error@std@@YAXAEBVerror_code@1@@Z", ptr: Ptr(mp_100 as *const ()) },
    Export { name: "?_Unlock@?$basic_streambuf@DU?$char_traits@D@std@@@std@@UEAAXXZ", ptr: Ptr(mp_101 as *const ()) },
    Export { name: "?_Unlock@?$basic_streambuf@_WU?$char_traits@_W@std@@@std@@UEAAXXZ", ptr: Ptr(mp_102 as *const ()) },
    Export { name: "?_W_Getdays@_Locinfo@std@@QEBAPEBGXZ", ptr: Ptr(mp_103 as *const ()) },
    Export { name: "?_W_Getmonths@_Locinfo@std@@QEBAPEBGXZ", ptr: Ptr(mp_104 as *const ()) },
    Export { name: "?_Winerror_map@std@@YAHH@Z", ptr: Ptr(mp_105 as *const ()) },
    Export { name: "?_XGetLastError@std@@YAXXZ", ptr: Ptr(mp_106 as *const ()) },
    Export { name: "?_Xbad_alloc@std@@YAXXZ", ptr: Ptr(mp_107 as *const ()) },
    Export { name: "?_Xbad_function_call@std@@YAXXZ", ptr: Ptr(mp_108 as *const ()) },
    Export { name: "?_Xinvalid_argument@std@@YAXPEBD@Z", ptr: Ptr(mp_109 as *const ()) },
    Export { name: "?_Xlength_error@std@@YAXPEBD@Z", ptr: Ptr(mp_110 as *const ()) },
    Export { name: "?_Xout_of_range@std@@YAXPEBD@Z", ptr: Ptr(mp_111 as *const ()) },
    Export { name: "?_Xregex_error@std@@YAXW4error_type@regex_constants@1@@Z", ptr: Ptr(mp_112 as *const ()) },
    Export { name: "?_Xruntime_error@std@@YAXPEBD@Z", ptr: Ptr(mp_113 as *const ()) },
    Export { name: "?__ExceptionPtrAssign@@YAXPEAXPEBX@Z", ptr: Ptr(mp_114 as *const ()) },
    Export { name: "?__ExceptionPtrCopy@@YAXPEAXPEBX@Z", ptr: Ptr(mp_115 as *const ()) },
    Export { name: "?__ExceptionPtrCopyException@@YAXPEAXPEBX1@Z", ptr: Ptr(mp_116 as *const ()) },
    Export { name: "?__ExceptionPtrCreate@@YAXPEAX@Z", ptr: Ptr(mp_117 as *const ()) },
    Export { name: "?__ExceptionPtrCurrentException@@YAXPEAX@Z", ptr: Ptr(mp_118 as *const ()) },
    Export { name: "?__ExceptionPtrDestroy@@YAXPEAX@Z", ptr: Ptr(mp_119 as *const ()) },
    Export { name: "?__ExceptionPtrRethrow@@YAXPEBX@Z", ptr: Ptr(mp_120 as *const ()) },
    Export { name: "?__ExceptionPtrToBool@@YA_NPEBX@Z", ptr: Ptr(mp_121 as *const ()) },
    Export { name: "?always_noconv@codecvt_base@std@@QEBA_NXZ", ptr: Ptr(mp_122 as *const ()) },
    Export { name: "?c_str@?$_Yarn@D@std@@QEBAPEBDXZ", ptr: Ptr(mp_123 as *const ()) },
    Export { name: "?clear@?$basic_ios@DU?$char_traits@D@std@@@std@@QEAAXH_N@Z", ptr: Ptr(mp_124 as *const ()) },
    Export { name: "?copyfmt@?$basic_ios@DU?$char_traits@D@std@@@std@@QEAAAEAV12@AEBV12@@Z", ptr: Ptr(mp_125 as *const ()) },
    Export { name: "?eback@?$basic_streambuf@DU?$char_traits@D@std@@@std@@IEBAPEADXZ", ptr: Ptr(mp_126 as *const ()) },
    Export { name: "?eback@?$basic_streambuf@_WU?$char_traits@_W@std@@@std@@IEBAPEA_WXZ", ptr: Ptr(mp_127 as *const ()) },
    Export { name: "?egptr@?$basic_streambuf@DU?$char_traits@D@std@@@std@@IEBAPEADXZ", ptr: Ptr(mp_128 as *const ()) },
    Export { name: "?egptr@?$basic_streambuf@_WU?$char_traits@_W@std@@@std@@IEBAPEA_WXZ", ptr: Ptr(mp_129 as *const ()) },
    Export { name: "?epptr@?$basic_streambuf@DU?$char_traits@D@std@@@std@@IEBAPEADXZ", ptr: Ptr(mp_130 as *const ()) },
    Export { name: "?epptr@?$basic_streambuf@_WU?$char_traits@_W@std@@@std@@IEBAPEA_WXZ", ptr: Ptr(mp_131 as *const ()) },
    Export { name: "?fill@?$basic_ios@DU?$char_traits@D@std@@@std@@QEAADD@Z", ptr: Ptr(mp_132 as *const ()) },
    Export { name: "?fill@?$basic_ios@DU?$char_traits@D@std@@@std@@QEBADXZ", ptr: Ptr(mp_133 as *const ()) },
    Export { name: "?fill@?$basic_ios@_WU?$char_traits@_W@std@@@std@@QEAA_W_W@Z", ptr: Ptr(mp_134 as *const ()) },
    Export { name: "?fill@?$basic_ios@_WU?$char_traits@_W@std@@@std@@QEBA_WXZ", ptr: Ptr(mp_135 as *const ()) },
    Export { name: "?flags@ios_base@std@@QEBAHXZ", ptr: Ptr(mp_136 as *const ()) },
    Export { name: "?flush@?$basic_ostream@DU?$char_traits@D@std@@@std@@QEAAAEAV12@XZ", ptr: Ptr(mp_137 as *const ()) },
    Export { name: "?flush@?$basic_ostream@_WU?$char_traits@_W@std@@@std@@QEAAAEAV12@XZ", ptr: Ptr(mp_138 as *const ()) },
    Export { name: "?gbump@?$basic_streambuf@DU?$char_traits@D@std@@@std@@IEAAXH@Z", ptr: Ptr(mp_139 as *const ()) },
    Export { name: "?gbump@?$basic_streambuf@_WU?$char_traits@_W@std@@@std@@IEAAXH@Z", ptr: Ptr(mp_140 as *const ()) },
    Export { name: "?getloc@?$basic_streambuf@DU?$char_traits@D@std@@@std@@QEBA?AVlocale@2@XZ", ptr: Ptr(mp_141 as *const ()) },
    Export { name: "?getloc@ios_base@std@@QEBA?AVlocale@2@XZ", ptr: Ptr(mp_142 as *const ()) },
    Export { name: "?good@ios_base@std@@QEBA_NXZ", ptr: Ptr(mp_143 as *const ()) },
    Export { name: "?gptr@?$basic_streambuf@DU?$char_traits@D@std@@@std@@IEBAPEADXZ", ptr: Ptr(mp_144 as *const ()) },
    Export { name: "?gptr@?$basic_streambuf@_WU?$char_traits@_W@std@@@std@@IEBAPEA_WXZ", ptr: Ptr(mp_145 as *const ()) },
    Export { name: "?imbue@?$basic_streambuf@DU?$char_traits@D@std@@@std@@MEAAXAEBVlocale@2@@Z", ptr: Ptr(mp_146 as *const ()) },
    Export { name: "?imbue@?$basic_streambuf@_WU?$char_traits@_W@std@@@std@@MEAAXAEBVlocale@2@@Z", ptr: Ptr(mp_147 as *const ()) },
    Export { name: "?in@?$codecvt@DDU_Mbstatet@@@std@@QEBAHAEAU_Mbstatet@@PEBD1AEAPEBDPEAD3AEAPEAD@Z", ptr: Ptr(mp_148 as *const ()) },
    Export { name: "?in@?$codecvt@_UDU_Mbstatet@@@std@@QEBAHAEAU_Mbstatet@@PEBD1AEAPEBDPEA_U3AEAPEA_U@Z", ptr: Ptr(mp_149 as *const ()) },
    Export { name: "?in@?$codecvt@_WDU_Mbstatet@@@std@@QEBAHAEAU_Mbstatet@@PEBD1AEAPEBDPEA_W3AEAPEA_W@Z", ptr: Ptr(mp_150 as *const ()) },
    Export { name: "?init@?$basic_ios@DU?$char_traits@D@std@@@std@@IEAAXPEAV?$basic_streambuf@DU?$char_traits@D@std@@@2@_N@Z", ptr: Ptr(mp_151 as *const ()) },
    Export { name: "?out@?$codecvt@DDU_Mbstatet@@@std@@QEBAHAEAU_Mbstatet@@PEBD1AEAPEBDPEAD3AEAPEAD@Z", ptr: Ptr(mp_152 as *const ()) },
    Export { name: "?out@?$codecvt@_UDU_Mbstatet@@@std@@QEBAHAEAU_Mbstatet@@PEB_U1AEAPEB_UPEAD3AEAPEAD@Z", ptr: Ptr(mp_153 as *const ()) },
    Export { name: "?out@?$codecvt@_WDU_Mbstatet@@@std@@QEBAHAEAU_Mbstatet@@PEB_W1AEAPEB_WPEAD3AEAPEAD@Z", ptr: Ptr(mp_154 as *const ()) },
    Export { name: "?pbackfail@?$basic_streambuf@DU?$char_traits@D@std@@@std@@MEAAHH@Z", ptr: Ptr(mp_155 as *const ()) },
    Export { name: "?pbase@?$basic_streambuf@DU?$char_traits@D@std@@@std@@IEBAPEADXZ", ptr: Ptr(mp_156 as *const ()) },
    Export { name: "?pbase@?$basic_streambuf@_WU?$char_traits@_W@std@@@std@@IEBAPEA_WXZ", ptr: Ptr(mp_157 as *const ()) },
    Export { name: "?pbump@?$basic_streambuf@DU?$char_traits@D@std@@@std@@IEAAXH@Z", ptr: Ptr(mp_158 as *const ()) },
    Export { name: "?pptr@?$basic_streambuf@DU?$char_traits@D@std@@@std@@IEBAPEADXZ", ptr: Ptr(mp_159 as *const ()) },
    Export { name: "?pptr@?$basic_streambuf@_WU?$char_traits@_W@std@@@std@@IEBAPEA_WXZ", ptr: Ptr(mp_160 as *const ()) },
    Export { name: "?put@?$basic_ostream@DU?$char_traits@D@std@@@std@@QEAAAEAV12@D@Z", ptr: Ptr(mp_161 as *const ()) },
    Export { name: "?put@?$time_put@DV?$ostreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@QEBA?AV?$ostreambuf_iterator@DU?$char_traits@D@std@@@2@V32@AEAVios_base@2@DPEBUtm@@PEBD3@Z", ptr: Ptr(mp_162 as *const ()) },
    Export { name: "?rdbuf@?$basic_ios@DU?$char_traits@D@std@@@std@@QEAAPEAV?$basic_streambuf@DU?$char_traits@D@std@@@2@PEAV32@@Z", ptr: Ptr(mp_163 as *const ()) },
    Export { name: "?rdbuf@?$basic_ios@DU?$char_traits@D@std@@@std@@QEBAPEAV?$basic_streambuf@DU?$char_traits@D@std@@@2@XZ", ptr: Ptr(mp_164 as *const ()) },
    Export { name: "?rdbuf@?$basic_ios@_WU?$char_traits@_W@std@@@std@@QEBAPEAV?$basic_streambuf@_WU?$char_traits@_W@std@@@2@XZ", ptr: Ptr(mp_165 as *const ()) },
    Export { name: "?read@?$basic_istream@DU?$char_traits@D@std@@@std@@QEAAAEAV12@PEAD_J@Z", ptr: Ptr(mp_166 as *const ()) },
    Export { name: "?sbumpc@?$basic_streambuf@DU?$char_traits@D@std@@@std@@QEAAHXZ", ptr: Ptr(mp_167 as *const ()) },
    Export { name: "?seekg@?$basic_istream@DU?$char_traits@D@std@@@std@@QEAAAEAV12@V?$fpos@U_Mbstatet@@@2@@Z", ptr: Ptr(mp_168 as *const ()) },
    Export { name: "?seekg@?$basic_istream@DU?$char_traits@D@std@@@std@@QEAAAEAV12@_JH@Z", ptr: Ptr(mp_169 as *const ()) },
    Export { name: "?seekoff@?$basic_streambuf@DU?$char_traits@D@std@@@std@@MEAA?AV?$fpos@U_Mbstatet@@@2@_JHH@Z", ptr: Ptr(mp_170 as *const ()) },
    Export { name: "?seekpos@?$basic_streambuf@DU?$char_traits@D@std@@@std@@MEAA?AV?$fpos@U_Mbstatet@@@2@V32@H@Z", ptr: Ptr(mp_171 as *const ()) },
    Export { name: "?setbuf@?$basic_streambuf@DU?$char_traits@D@std@@@std@@MEAAPEAV12@PEAD_J@Z", ptr: Ptr(mp_172 as *const ()) },
    Export { name: "?setbuf@?$basic_streambuf@_WU?$char_traits@_W@std@@@std@@MEAAPEAV12@PEA_W_J@Z", ptr: Ptr(mp_173 as *const ()) },
    Export { name: "?setf@ios_base@std@@QEAAHH@Z", ptr: Ptr(mp_174 as *const ()) },
    Export { name: "?setf@ios_base@std@@QEAAHHH@Z", ptr: Ptr(mp_175 as *const ()) },
    Export { name: "?setg@?$basic_streambuf@DU?$char_traits@D@std@@@std@@IEAAXPEAD00@Z", ptr: Ptr(mp_176 as *const ()) },
    Export { name: "?setg@?$basic_streambuf@_WU?$char_traits@_W@std@@@std@@IEAAXPEA_W00@Z", ptr: Ptr(mp_177 as *const ()) },
    Export { name: "?setp@?$basic_streambuf@DU?$char_traits@D@std@@@std@@IEAAXPEAD00@Z", ptr: Ptr(mp_178 as *const ()) },
    Export { name: "?setp@?$basic_streambuf@DU?$char_traits@D@std@@@std@@IEAAXPEAD0@Z", ptr: Ptr(mp_179 as *const ()) },
    Export { name: "?setp@?$basic_streambuf@_WU?$char_traits@_W@std@@@std@@IEAAXPEA_W00@Z", ptr: Ptr(mp_180 as *const ()) },
    Export { name: "?setp@?$basic_streambuf@_WU?$char_traits@_W@std@@@std@@IEAAXPEA_W0@Z", ptr: Ptr(mp_181 as *const ()) },
    Export { name: "?setprecision@std@@YA?AU?$_Smanip@_J@1@_J@Z", ptr: Ptr(mp_182 as *const ()) },
    Export { name: "?setstate@?$basic_ios@DU?$char_traits@D@std@@@std@@QEAAXH_N@Z", ptr: Ptr(mp_183 as *const ()) },
    Export { name: "?setstate@?$basic_ios@_WU?$char_traits@_W@std@@@std@@QEAAXH_N@Z", ptr: Ptr(mp_184 as *const ()) },
    Export { name: "?setw@std@@YA?AU?$_Smanip@_J@1@_J@Z", ptr: Ptr(mp_185 as *const ()) },
    Export { name: "?sgetc@?$basic_streambuf@DU?$char_traits@D@std@@@std@@QEAAHXZ", ptr: Ptr(mp_186 as *const ()) },
    Export { name: "?showmanyc@?$basic_streambuf@DU?$char_traits@D@std@@@std@@MEAA_JXZ", ptr: Ptr(mp_187 as *const ()) },
    Export { name: "?showmanyc@?$basic_streambuf@_WU?$char_traits@_W@std@@@std@@MEAA_JXZ", ptr: Ptr(mp_188 as *const ()) },
    Export { name: "?snextc@?$basic_streambuf@DU?$char_traits@D@std@@@std@@QEAAHXZ", ptr: Ptr(mp_189 as *const ()) },
    Export { name: "?sputc@?$basic_streambuf@DU?$char_traits@D@std@@@std@@QEAAHD@Z", ptr: Ptr(mp_190 as *const ()) },
    Export { name: "?sputc@?$basic_streambuf@_WU?$char_traits@_W@std@@@std@@QEAAG_W@Z", ptr: Ptr(mp_191 as *const ()) },
    Export { name: "?sputn@?$basic_streambuf@DU?$char_traits@D@std@@@std@@QEAA_JPEBD_J@Z", ptr: Ptr(mp_192 as *const ()) },
    Export { name: "?sputn@?$basic_streambuf@_WU?$char_traits@_W@std@@@std@@QEAA_JPEB_W_J@Z", ptr: Ptr(mp_193 as *const ()) },
    Export { name: "?swap@?$basic_iostream@DU?$char_traits@D@std@@@std@@IEAAXAEAV12@@Z", ptr: Ptr(mp_194 as *const ()) },
    Export { name: "?swap@?$basic_streambuf@DU?$char_traits@D@std@@@std@@IEAAXAEAV12@@Z", ptr: Ptr(mp_195 as *const ()) },
    Export { name: "?sync@?$basic_streambuf@DU?$char_traits@D@std@@@std@@MEAAHXZ", ptr: Ptr(mp_196 as *const ()) },
    Export { name: "?sync@?$basic_streambuf@_WU?$char_traits@_W@std@@@std@@MEAAHXZ", ptr: Ptr(mp_197 as *const ()) },
    Export { name: "?tellg@?$basic_istream@DU?$char_traits@D@std@@@std@@QEAA?AV?$fpos@U_Mbstatet@@@2@XZ", ptr: Ptr(mp_198 as *const ()) },
    Export { name: "?tellp@?$basic_ostream@DU?$char_traits@D@std@@@std@@QEAA?AV?$fpos@U_Mbstatet@@@2@XZ", ptr: Ptr(mp_199 as *const ()) },
    Export { name: "?tie@?$basic_ios@DU?$char_traits@D@std@@@std@@QEBAPEAV?$basic_ostream@DU?$char_traits@D@std@@@2@XZ", ptr: Ptr(mp_200 as *const ()) },
    Export { name: "?tie@?$basic_ios@_WU?$char_traits@_W@std@@@std@@QEBAPEAV?$basic_ostream@_WU?$char_traits@_W@std@@@2@XZ", ptr: Ptr(mp_201 as *const ()) },
    Export { name: "?tolower@?$ctype@D@std@@QEBADD@Z", ptr: Ptr(mp_202 as *const ()) },
    Export { name: "?tolower@?$ctype@D@std@@QEBAPEBDPEADPEBD@Z", ptr: Ptr(mp_203 as *const ()) },
    Export { name: "?toupper@?$ctype@_W@std@@QEBAPEB_WPEA_WPEB_W@Z", ptr: Ptr(mp_204 as *const ()) },
    Export { name: "?uflow@?$basic_streambuf@DU?$char_traits@D@std@@@std@@MEAAHXZ", ptr: Ptr(mp_205 as *const ()) },
    Export { name: "?uflow@?$basic_streambuf@_WU?$char_traits@_W@std@@@std@@MEAAGXZ", ptr: Ptr(mp_206 as *const ()) },
    Export { name: "?uncaught_exception@std@@YA_NXZ", ptr: Ptr(mp_207 as *const ()) },
    Export { name: "?uncaught_exceptions@std@@YAHXZ", ptr: Ptr(mp_208 as *const ()) },
    Export { name: "?underflow@?$basic_streambuf@DU?$char_traits@D@std@@@std@@MEAAHXZ", ptr: Ptr(mp_209 as *const ()) },
    Export { name: "?unshift@?$codecvt@DDU_Mbstatet@@@std@@QEBAHAEAU_Mbstatet@@PEAD1AEAPEAD@Z", ptr: Ptr(mp_210 as *const ()) },
    Export { name: "?widen@?$basic_ios@DU?$char_traits@D@std@@@std@@QEBADD@Z", ptr: Ptr(mp_211 as *const ()) },
    Export { name: "?widen@?$ctype@_W@std@@QEBA_WD@Z", ptr: Ptr(mp_212 as *const ()) },
    Export { name: "?width@ios_base@std@@QEAA_J_J@Z", ptr: Ptr(mp_213 as *const ()) },
    Export { name: "?width@ios_base@std@@QEBA_JXZ", ptr: Ptr(mp_214 as *const ()) },
    Export { name: "?write@?$basic_ostream@DU?$char_traits@D@std@@@std@@QEAAAEAV12@PEBD_J@Z", ptr: Ptr(mp_215 as *const ()) },
    Export { name: "?xsgetn@?$basic_streambuf@DU?$char_traits@D@std@@@std@@MEAA_JPEAD_J@Z", ptr: Ptr(mp_216 as *const ()) },
    Export { name: "?xsgetn@?$basic_streambuf@_WU?$char_traits@_W@std@@@std@@MEAA_JPEA_W_J@Z", ptr: Ptr(mp_217 as *const ()) },
    Export { name: "?xsputn@?$basic_streambuf@DU?$char_traits@D@std@@@std@@MEAA_JPEBD_J@Z", ptr: Ptr(mp_218 as *const ()) },
    Export { name: "?xsputn@?$basic_streambuf@_WU?$char_traits@_W@std@@@std@@MEAA_JPEB_W_J@Z", ptr: Ptr(mp_219 as *const ()) },
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extra_exports_unique_and_non_null() {
        let mut seen = std::collections::HashSet::new();
        for e in EXTRA_EXPORTS {
            assert!(seen.insert(e.name), "duplicate export: {}", e.name);
            assert!(!e.ptr.0.is_null(), "null export: {}", e.name);
        }
        assert!(EXTRA_EXPORTS.len() >= 350);
    }

    #[test]
    fn forwarded_msvcp140_entries_resolve() {
        assert_ne!(resolve_msvcp140("?_Syserror_map@std@@YAPEBDH@Z"), 0);
        assert_ne!(resolve_msvcp140("_FExp"), 0);
        let msg = unsafe { mp_098(2) } as *const u8;
        assert!(!msg.is_null());
    }

    #[test]
    fn mtx_cnd_and_xtime_work() {
        unsafe {
            let mut mtx: *mut MtxInternal = ptr::null_mut();
            assert_eq!(mpw_mtx_init(&mut mtx, 0), 0);
            assert!(!mtx.is_null());
            assert_eq!(msvcp140::_Mtx_lock(mtx), 0);
            assert_eq!(msvcp140::_Mtx_current_owns(mtx), 1);
            assert_eq!(msvcp140::_Mtx_unlock(mtx), 0);
            mpw_mtx_destroy(mtx);

            let mut cnd: *mut CndInternal = ptr::null_mut();
            assert_eq!(mpw_cnd_init(&mut cnd), 0);
            assert!(!cnd.is_null());
            mpw_cnd_destroy(cnd);

            let mut t1 = Xtime { sec: 0, nsec: 0 };
            assert_eq!(mpw_xtime_get(&mut t1, 1), 1);
            assert!(t1.sec > 1_000_000_000);
            let t2 = Xtime { sec: t1.sec + 2, nsec: t1.nsec + 500_000_000 };
            assert_eq!(mpw_xtime_diff_to_millis2(&t2, &t1), 2500);
        }
    }

    #[test]
    fn math_locale_and_string_helpers() {
        unsafe {
            let mut x = 0.0f64;
            assert_eq!(mpw_exp(&mut x, 2.0, 3), -1);
            assert!((x - 16.0).abs() < 1e-12);
            // Negative i16 eoff and large cancelling scale (no spurious overflow/NaN)
            let mut x_neg = 0.0f64;
            assert_eq!(mpw_exp(&mut x_neg, 1.0, -1i16), -1);
            assert!((x_neg - 0.5).abs() < 1e-12);
            let mut x_cancel = -1000.0 * std::f64::consts::LN_2;
            assert_eq!(mpw_exp(&mut x_cancel, 1.0, 1024i16), -1);
            assert!((x_cancel - 16_777_216.0).abs() < 1e-6);
            let mut x_tiny = 0.0f64;
            assert_eq!(mpw_exp(&mut x_tiny, 1e-300, 1024i16), -1);
            assert!(x_tiny.is_finite() && x_tiny > 0.0);

            // Standard streams have valid non-null vbtables pointing to BasicIos / BasicIosW
            assert!(!STD_CIN.vbtable.is_null());
            assert_eq!(*STD_CIN.vbtable.add(1), 0x18);
            assert!(!STD_CLOG.vbtable.is_null());
            assert_eq!(*STD_CLOG.vbtable.add(1), 0x10);
            assert!(!STD_WCIN.vbtable.is_null());
            assert_eq!(*STD_WCIN.vbtable.add(1), 0x18);
            assert!(!STD_WCOUT.vbtable.is_null());
            assert_eq!(*STD_WCOUT.vbtable.add(1), 0x10);
            assert!(!STD_WCERR.vbtable.is_null());
            assert!(!STD_WCLOG.vbtable.is_null());

            // Streambuf slots 10 (seekoff) & 11 (seekpos) honor 24-byte sret ABI: write [-1, 0, 0] and return `out`
            let mut pos = [0x1234i64; 3];
            let ret_off = mpw_sb_seekoff(CIN_BUF.0.get().cast(), &mut pos, 0, 1, 1);
            assert_eq!(ret_off, &mut pos as *mut [i64; 3]);
            assert_eq!(pos, [-1, 0, 0]);
            let mut pos2 = [0x5678i64; 3];
            let ret_pos = mpw_sb_seekpos(WCOUT_BUF.0.get().cast(), &mut pos2, &pos, 2);
            assert_eq!(ret_pos, &mut pos2 as *mut [i64; 3]);
            assert_eq!(pos2, [-1, 0, 0]);
            assert_eq!(MPW_STREAMBUF_VTABLE[10].0, mpw_sb_seekoff as *const ());
            assert_eq!(MPW_STREAMBUF_VTABLE[11].0, mpw_sb_seekpos as *const ());
            assert_eq!(MPW_STREAMBUF_W_VTABLE[10].0, mpw_sb_seekoff as *const ());
            assert_eq!(MPW_STREAMBUF_W_VTABLE[11].0, mpw_sb_seekpos as *const ());
            assert_eq!(mpw_dtest(&x), -1);
            let inf = f64::INFINITY;
            assert_eq!(mpw_dtest(&inf), 1);
            let nan = f64::NAN;
            assert_eq!(mpw_dtest(&nan), 2);
            assert!((mpw_cosh(0.0, 3.0) - 3.0).abs() < 1e-12);
            assert!((mpw_sinh(0.0, 3.0)).abs() < 1e-12);

            let mut end: *mut u8 = ptr::null_mut();
            let mut err: i32 = -1;
            let v = mpw_stodx(b"3.5\0".as_ptr(), &mut end, 1, &mut err);
            assert_eq!(err, 0);
            assert!((v - 35.0).abs() < 1e-9);
            assert_eq!(mpw_stollx(b"-12345\0".as_ptr(), &mut end, 10, &mut err), -12345);

            assert_eq!(mpw_tolower(b'Z' as i32, ptr::null()), b'z' as i32);
            assert_eq!(mpw_toupper(b'a' as i32, ptr::null()), b'A' as i32);
            assert_eq!(mpw_towlower(b'B' as u16, ptr::null()), b'b' as u16);
            assert_eq!(mpw_towupper(b'q' as u16, ptr::null()), b'Q' as u16);

            let a: [u16; 3] = [b'a' as u16, b'b' as u16, b'c' as u16];
            let b: [u16; 3] = [b'a' as u16, b'b' as u16, b'd' as u16];
            assert_eq!(mpw_wcscoll(a.as_ptr(), a.as_ptr().add(3), b.as_ptr(), b.as_ptr().add(3), ptr::null()), -1);
            let mut dst = [0u16; 4];
            assert_eq!(mpw_wcsxfrm(dst.as_mut_ptr(), dst.as_mut_ptr().add(4), a.as_ptr(), a.as_ptr().add(3), ptr::null()), 3);
            assert_eq!(&dst[..3], &a);
        }
    }
}
