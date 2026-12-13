// Ported from Wine 11.23 dlls/msvcr120/ (LGPL-2.1-or-later)
//! `msvcr120.dll` — Visual C++ 2013 (MSVC 12.0) C Runtime & Concurrency Runtime.
//!
//! Core C, heap, stdio, string, math, locale, and time exports forward directly to
//! `crate::ucrt`, `crate::msvcrt`, `crate::misc::vcruntime140`, `crate::misc::crtdll`,
//! and `crate::misc::msvcm80`. `Concurrency::*` runtime exports forward to
//! `crate::misc::concrt140`. MSVCR120-specific APIs (`__crtCreateSymbolicLinkW` /
//! `_crtCreateSymbolicLinkW`, `_set_FMA3_enable`, `__crt*` WinRT/CRT wrappers,
//! `std::exception` / `type_info` / `bad_cast` / `bad_typeid` / `__non_rtti_object`,
//! C99 complex/float math, and Concurrency cancellation/task helpers) live here.

#![allow(non_snake_case, non_camel_case_types, non_upper_case_globals)]

use std::ffi::c_void;
use std::ptr;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicI32, AtomicUsize, Ordering};

use crate::kernel32::file::CreateSymbolicLinkW;
use crate::kernel32::process::{GetCurrentProcess, TerminateProcess};
use crate::kernel32::string::{LCMapStringA, LCMapStringW};
use crate::kernel32::threads::GetCurrentThreadId;
use crate::ucrt::printf::{
    LEGACY_MSVCRT_COMPATIBILITY, LEGACY_THREE_DIGIT_EXPONENTS, LEGACY_WIDE_SPECIFIERS, __stdio_common_vsprintf_s,
    __stdio_common_vswprintf_s,
};
use crate::ucrt::scanf::{
    __stdio_common_vfscanf, __stdio_common_vsscanf, __stdio_common_vswscanf, LEGACY_WIDE,
};
use crate::va::win64_varargs_thunk;
use crate::{Export, Ptr};

pub static ORDINALS: &[(u16, &str)] = &[];

macro_rules! crtdll_bridge_ptr {
    ($f:ident) => {{
        #[cfg(target_arch = "aarch64")]
        let p = super::crtdll::$f::bridge as *const ();
        #[cfg(not(target_arch = "aarch64"))]
        let p = super::crtdll::$f as *const ();
        p
    }};
}

mod host_libm {
    extern "C" {
        pub fn scalbln(x: f64, exp: libc::c_long) -> f64;
        pub fn scalblnf(x: f32, exp: libc::c_long) -> f32;
    }
}

// ---------------------------------------------------------------------------
// Runtime-cached forwarding to `concrt140::EXTRA_EXPORTS` and `msvcp140::EXTRA_EXPORTS`
// ---------------------------------------------------------------------------

#[inline]
fn resolve_concrt140(name: &str) -> usize {
    for exp in super::concrt140::EXTRA_EXPORTS {
        if exp.name == name {
            return exp.ptr.0 as usize;
        }
    }
    0
}

#[inline]
fn resolve_msvcp140(name: &str) -> usize {
    for exp in super::msvcp140::EXTRA_EXPORTS {
        if exp.name == name {
            return exp.ptr.0 as usize;
        }
    }
    0
}

macro_rules! fwd_cc {
    ($fn_name:ident, $sym:literal, 0) => {
        unsafe extern "win64" fn $fn_name() -> u64 {
            static SLOT: OnceLock<usize> = OnceLock::new();
            let p = *SLOT.get_or_init(|| resolve_concrt140($sym));
            if p == 0 { return 0; }
            let f: unsafe extern "win64" fn() -> u64 = unsafe { std::mem::transmute(p) };
            unsafe { f() }
        }
    };
    ($fn_name:ident, $sym:literal, 1) => {
        unsafe extern "win64" fn $fn_name(a0: u64) -> u64 {
            static SLOT: OnceLock<usize> = OnceLock::new();
            let p = *SLOT.get_or_init(|| resolve_concrt140($sym));
            if p == 0 { return 0; }
            let f: unsafe extern "win64" fn(u64) -> u64 = unsafe { std::mem::transmute(p) };
            unsafe { f(a0) }
        }
    };
    ($fn_name:ident, $sym:literal, 2) => {
        unsafe extern "win64" fn $fn_name(a0: u64, a1: u64) -> u64 {
            static SLOT: OnceLock<usize> = OnceLock::new();
            let p = *SLOT.get_or_init(|| resolve_concrt140($sym));
            if p == 0 { return 0; }
            let f: unsafe extern "win64" fn(u64, u64) -> u64 = unsafe { std::mem::transmute(p) };
            unsafe { f(a0, a1) }
        }
    };
    ($fn_name:ident, $sym:literal, 3) => {
        unsafe extern "win64" fn $fn_name(a0: u64, a1: u64, a2: u64) -> u64 {
            static SLOT: OnceLock<usize> = OnceLock::new();
            let p = *SLOT.get_or_init(|| resolve_concrt140($sym));
            if p == 0 { return 0; }
            let f: unsafe extern "win64" fn(u64, u64, u64) -> u64 = unsafe { std::mem::transmute(p) };
            unsafe { f(a0, a1, a2) }
        }
    };
    ($fn_name:ident, $sym:literal, 4) => {
        unsafe extern "win64" fn $fn_name(a0: u64, a1: u64, a2: u64, a3: u64) -> u64 {
            static SLOT: OnceLock<usize> = OnceLock::new();
            let p = *SLOT.get_or_init(|| resolve_concrt140($sym));
            if p == 0 { return 0; }
            let f: unsafe extern "win64" fn(u64, u64, u64, u64) -> u64 = unsafe { std::mem::transmute(p) };
            unsafe { f(a0, a1, a2, a3) }
        }
    };
    ($fn_name:ident, $sym:literal, 12) => {
        unsafe extern "win64" fn $fn_name(
            a0: u64, a1: u64, a2: u64, a3: u64, a4: u64, a5: u64,
            a6: u64, a7: u64, a8: u64, a9: u64, a10: u64, a11: u64,
        ) -> u64 {
            static SLOT: OnceLock<usize> = OnceLock::new();
            let p = *SLOT.get_or_init(|| resolve_concrt140($sym));
            if p == 0 { return 0; }
            let f: unsafe extern "win64" fn(
                u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64,
            ) -> u64 = unsafe { std::mem::transmute(p) };
            unsafe { f(a0, a1, a2, a3, a4, a5, a6, a7, a8, a9, a10, a11) }
        }
    };
}

fwd_cc!(cc_000, "??0?$_SpinWait@$00@details@Concurrency@@QEAA@P6AXXZ@Z", 2);
fwd_cc!(cc_001, "??0?$_SpinWait@$0A@@details@Concurrency@@QEAA@P6AXXZ@Z", 2);
fwd_cc!(cc_002, "??0SchedulerPolicy@Concurrency@@QEAA@_KZZ", 12);
fwd_cc!(cc_003, "??0SchedulerPolicy@Concurrency@@QEAA@AEBV01@@Z", 2);
fwd_cc!(cc_004, "??0SchedulerPolicy@Concurrency@@QEAA@XZ", 1);
fwd_cc!(cc_005, "??0_Condition_variable@details@Concurrency@@QEAA@XZ", 1);
fwd_cc!(cc_006, "??0_NonReentrantBlockingLock@details@Concurrency@@QEAA@XZ", 1);
fwd_cc!(cc_007, "??0_NonReentrantPPLLock@details@Concurrency@@QEAA@XZ", 1);
fwd_cc!(cc_008, "??0_ReaderWriterLock@details@Concurrency@@QEAA@XZ", 1);
fwd_cc!(cc_009, "??0_ReentrantBlockingLock@details@Concurrency@@QEAA@XZ", 1);
fwd_cc!(cc_010, "??0_ReentrantPPLLock@details@Concurrency@@QEAA@XZ", 1);
fwd_cc!(cc_011, "??0_Scheduler@details@Concurrency@@QEAA@PEAVScheduler@2@@Z", 2);
fwd_cc!(cc_012, "??0_Scoped_lock@_NonReentrantPPLLock@details@Concurrency@@QEAA@AEAV123@@Z", 2);
fwd_cc!(cc_013, "??0_Scoped_lock@_ReentrantPPLLock@details@Concurrency@@QEAA@AEAV123@@Z", 2);
fwd_cc!(cc_014, "??0_Timer@details@Concurrency@@IEAA@I_N@Z", 3);
fwd_cc!(cc_015, "??0critical_section@Concurrency@@QEAA@XZ", 1);
fwd_cc!(cc_016, "??0event@Concurrency@@QEAA@XZ", 1);
fwd_cc!(cc_017, "??0improper_lock@Concurrency@@QEAA@PEBD@Z", 2);
fwd_cc!(cc_018, "??0improper_lock@Concurrency@@QEAA@XZ", 1);
fwd_cc!(cc_019, "??0improper_scheduler_attach@Concurrency@@QEAA@PEBD@Z", 2);
fwd_cc!(cc_020, "??0improper_scheduler_attach@Concurrency@@QEAA@XZ", 1);
fwd_cc!(cc_021, "??0improper_scheduler_detach@Concurrency@@QEAA@PEBD@Z", 2);
fwd_cc!(cc_022, "??0improper_scheduler_detach@Concurrency@@QEAA@XZ", 1);
fwd_cc!(cc_023, "??0invalid_multiple_scheduling@Concurrency@@QEAA@PEBD@Z", 2);
fwd_cc!(cc_024, "??0invalid_multiple_scheduling@Concurrency@@QEAA@XZ", 1);
fwd_cc!(cc_025, "??0invalid_scheduler_policy_key@Concurrency@@QEAA@PEBD@Z", 2);
fwd_cc!(cc_026, "??0invalid_scheduler_policy_key@Concurrency@@QEAA@XZ", 1);
fwd_cc!(cc_027, "??0invalid_scheduler_policy_thread_specification@Concurrency@@QEAA@PEBD@Z", 2);
fwd_cc!(cc_028, "??0invalid_scheduler_policy_thread_specification@Concurrency@@QEAA@XZ", 1);
fwd_cc!(cc_029, "??0invalid_scheduler_policy_value@Concurrency@@QEAA@PEBD@Z", 2);
fwd_cc!(cc_030, "??0invalid_scheduler_policy_value@Concurrency@@QEAA@XZ", 1);
fwd_cc!(cc_031, "??0missing_wait@Concurrency@@QEAA@PEBD@Z", 2);
fwd_cc!(cc_032, "??0missing_wait@Concurrency@@QEAA@XZ", 1);
fwd_cc!(cc_033, "??0reader_writer_lock@Concurrency@@QEAA@XZ", 1);
fwd_cc!(cc_034, "??0scheduler_resource_allocation_error@Concurrency@@QEAA@J@Z", 2);
fwd_cc!(cc_035, "??0scheduler_resource_allocation_error@Concurrency@@QEAA@PEBDJ@Z", 3);
fwd_cc!(cc_036, "??0scoped_lock@critical_section@Concurrency@@QEAA@AEAV12@@Z", 2);
fwd_cc!(cc_037, "??0scoped_lock@reader_writer_lock@Concurrency@@QEAA@AEAV12@@Z", 2);
fwd_cc!(cc_038, "??0scoped_lock_read@reader_writer_lock@Concurrency@@QEAA@AEAV12@@Z", 2);
fwd_cc!(cc_039, "??1SchedulerPolicy@Concurrency@@QEAA@XZ", 1);
fwd_cc!(cc_040, "??1_Condition_variable@details@Concurrency@@QEAA@XZ", 1);
fwd_cc!(cc_041, "??1_NonReentrantBlockingLock@details@Concurrency@@QEAA@XZ", 1);
fwd_cc!(cc_042, "??1_ReentrantBlockingLock@details@Concurrency@@QEAA@XZ", 1);
fwd_cc!(cc_043, "??1_Scoped_lock@_NonReentrantPPLLock@details@Concurrency@@QEAA@XZ", 1);
fwd_cc!(cc_044, "??1_Scoped_lock@_ReentrantPPLLock@details@Concurrency@@QEAA@XZ", 1);
fwd_cc!(cc_045, "??1_Timer@details@Concurrency@@MEAA@XZ", 1);
fwd_cc!(cc_046, "??1critical_section@Concurrency@@QEAA@XZ", 1);
fwd_cc!(cc_047, "??1event@Concurrency@@QEAA@XZ", 1);
fwd_cc!(cc_048, "??1reader_writer_lock@Concurrency@@QEAA@XZ", 1);
fwd_cc!(cc_049, "??1scoped_lock@critical_section@Concurrency@@QEAA@XZ", 1);
fwd_cc!(cc_050, "??1scoped_lock@reader_writer_lock@Concurrency@@QEAA@XZ", 1);
fwd_cc!(cc_051, "??1scoped_lock_read@reader_writer_lock@Concurrency@@QEAA@XZ", 1);
fwd_cc!(cc_052, "??4SchedulerPolicy@Concurrency@@QEAAAEAV01@AEBV01@@Z", 2);
fwd_cc!(cc_053, "??_F?$_SpinWait@$00@details@Concurrency@@QEAAXXZ", 1);
fwd_cc!(cc_054, "??_F?$_SpinWait@$0A@@details@Concurrency@@QEAAXXZ", 1);
fwd_cc!(cc_055, "??_F_Scheduler@details@Concurrency@@QEAAXXZ", 1);
fwd_cc!(cc_056, "?Alloc@Concurrency@@YAPEAX_K@Z", 1);
fwd_cc!(cc_057, "?Block@Context@Concurrency@@SAXXZ", 0);
fwd_cc!(cc_058, "?Create@CurrentScheduler@Concurrency@@SAXAEBVSchedulerPolicy@2@@Z", 1);
fwd_cc!(cc_059, "?Create@Scheduler@Concurrency@@SAPEAV12@AEBVSchedulerPolicy@2@@Z", 1);
fwd_cc!(cc_060, "?CreateScheduleGroup@CurrentScheduler@Concurrency@@SAPEAVScheduleGroup@2@AEAVlocation@2@@Z", 1);
fwd_cc!(cc_061, "?CreateScheduleGroup@CurrentScheduler@Concurrency@@SAPEAVScheduleGroup@2@XZ", 0);
fwd_cc!(cc_062, "?CurrentContext@Context@Concurrency@@SAPEAV12@XZ", 0);
fwd_cc!(cc_063, "?Detach@CurrentScheduler@Concurrency@@SAXXZ", 0);
fwd_cc!(cc_064, "?Free@Concurrency@@YAXPEAX@Z", 1);
fwd_cc!(cc_065, "?Get@CurrentScheduler@Concurrency@@SAPEAVScheduler@2@XZ", 0);
fwd_cc!(cc_066, "?GetNumberOfVirtualProcessors@CurrentScheduler@Concurrency@@SAIXZ", 0);
fwd_cc!(cc_067, "?GetPolicy@CurrentScheduler@Concurrency@@SA?AVSchedulerPolicy@2@XZ", 1);
fwd_cc!(cc_068, "?GetPolicyValue@SchedulerPolicy@Concurrency@@QEBAIW4PolicyElementKey@2@@Z", 2);
fwd_cc!(cc_069, "?Id@Context@Concurrency@@SAIXZ", 0);
fwd_cc!(cc_070, "?Id@CurrentScheduler@Concurrency@@SAIXZ", 0);
fwd_cc!(cc_071, "?IsAvailableLocation@CurrentScheduler@Concurrency@@SA_NAEBVlocation@2@@Z", 1);
fwd_cc!(cc_072, "?IsCurrentTaskCollectionCanceling@Context@Concurrency@@SA_NXZ", 0);
fwd_cc!(cc_073, "?Oversubscribe@Context@Concurrency@@SAX_N@Z", 1);
fwd_cc!(cc_074, "?RegisterShutdownEvent@CurrentScheduler@Concurrency@@SAXPEAX@Z", 1);
fwd_cc!(cc_075, "?ResetDefaultSchedulerPolicy@Scheduler@Concurrency@@SAXXZ", 0);
fwd_cc!(cc_076, "?ScheduleGroupId@Context@Concurrency@@SAIXZ", 0);
fwd_cc!(cc_077, "?ScheduleTask@CurrentScheduler@Concurrency@@SAXP6AXPEAX@Z0@Z", 2);
fwd_cc!(cc_078, "?ScheduleTask@CurrentScheduler@Concurrency@@SAXP6AXPEAX@Z0AEAVlocation@2@@Z", 3);
fwd_cc!(cc_079, "?SetConcurrencyLimits@SchedulerPolicy@Concurrency@@QEAAXII@Z", 3);
fwd_cc!(cc_080, "?SetDefaultSchedulerPolicy@Scheduler@Concurrency@@SAXAEBVSchedulerPolicy@2@@Z", 1);
fwd_cc!(cc_081, "?SetPolicyValue@SchedulerPolicy@Concurrency@@QEAAIW4PolicyElementKey@2@I@Z", 3);
fwd_cc!(cc_082, "?VirtualProcessorId@Context@Concurrency@@SAIXZ", 0);
fwd_cc!(cc_083, "?Yield@Context@Concurrency@@SAXXZ", 0);
fwd_cc!(cc_084, "?_Acquire@_NonReentrantBlockingLock@details@Concurrency@@QEAAXXZ", 1);
fwd_cc!(cc_085, "?_Acquire@_NonReentrantPPLLock@details@Concurrency@@QEAAXPEAX@Z", 2);
fwd_cc!(cc_086, "?_Acquire@_ReentrantBlockingLock@details@Concurrency@@QEAAXXZ", 1);
fwd_cc!(cc_087, "?_Acquire@_ReentrantPPLLock@details@Concurrency@@QEAAXPEAX@Z", 2);
fwd_cc!(cc_088, "?_CurrentContext@_Context@details@Concurrency@@SA?AV123@XZ", 1);
fwd_cc!(cc_089, "?_DoYield@?$_SpinWait@$00@details@Concurrency@@IEAAXXZ", 1);
fwd_cc!(cc_090, "?_DoYield@?$_SpinWait@$0A@@details@Concurrency@@IEAAXXZ", 1);
fwd_cc!(cc_091, "?_Get@_CurrentScheduler@details@Concurrency@@SA?AV_Scheduler@23@XZ", 1);
fwd_cc!(cc_092, "?_GetConcurrency@details@Concurrency@@YAIXZ", 0);
fwd_cc!(cc_093, "?_GetNumberOfVirtualProcessors@_CurrentScheduler@details@Concurrency@@SAIXZ", 0);
fwd_cc!(cc_094, "?_GetScheduler@_Scheduler@details@Concurrency@@QEAAPEAVScheduler@3@XZ", 1);
fwd_cc!(cc_095, "?_Id@_CurrentScheduler@details@Concurrency@@SAIXZ", 0);
fwd_cc!(cc_096, "?_IsSynchronouslyBlocked@_Context@details@Concurrency@@QEBA_NXZ", 1);
fwd_cc!(cc_097, "?_NumberOfSpins@?$_SpinWait@$00@details@Concurrency@@IEAAKXZ", 1);
fwd_cc!(cc_098, "?_NumberOfSpins@?$_SpinWait@$0A@@details@Concurrency@@IEAAKXZ", 1);
fwd_cc!(cc_099, "?_Reference@_Scheduler@details@Concurrency@@QEAAIXZ", 1);
fwd_cc!(cc_100, "?_Release@_NonReentrantBlockingLock@details@Concurrency@@QEAAXXZ", 1);
fwd_cc!(cc_101, "?_Release@_NonReentrantPPLLock@details@Concurrency@@QEAAXXZ", 1);
fwd_cc!(cc_102, "?_Release@_ReentrantBlockingLock@details@Concurrency@@QEAAXXZ", 1);
fwd_cc!(cc_103, "?_Release@_ReentrantPPLLock@details@Concurrency@@QEAAXXZ", 1);
fwd_cc!(cc_104, "?_Release@_Scheduler@details@Concurrency@@QEAAIXZ", 1);
fwd_cc!(cc_105, "?_Reset@?$_SpinWait@$00@details@Concurrency@@IEAAXXZ", 1);
fwd_cc!(cc_106, "?_Reset@?$_SpinWait@$0A@@details@Concurrency@@IEAAXXZ", 1);
fwd_cc!(cc_107, "?_ScheduleTask@_CurrentScheduler@details@Concurrency@@SAXP6AXPEAX@Z0@Z", 2);
fwd_cc!(cc_108, "?_SetSpinCount@?$_SpinWait@$00@details@Concurrency@@QEAAXI@Z", 2);
fwd_cc!(cc_109, "?_SetSpinCount@?$_SpinWait@$0A@@details@Concurrency@@QEAAXI@Z", 2);
fwd_cc!(cc_110, "?_ShouldSpinAgain@?$_SpinWait@$00@details@Concurrency@@IEAA_NXZ", 1);
fwd_cc!(cc_111, "?_ShouldSpinAgain@?$_SpinWait@$0A@@details@Concurrency@@IEAA_NXZ", 1);
fwd_cc!(cc_112, "?_SpinOnce@?$_SpinWait@$00@details@Concurrency@@QEAA_NXZ", 1);
fwd_cc!(cc_113, "?_SpinOnce@?$_SpinWait@$0A@@details@Concurrency@@QEAA_NXZ", 1);
fwd_cc!(cc_114, "?_SpinYield@Context@Concurrency@@SAXXZ", 0);
fwd_cc!(cc_115, "?_Start@_Timer@details@Concurrency@@IEAAXXZ", 1);
fwd_cc!(cc_116, "?_Stop@_Timer@details@Concurrency@@IEAAXXZ", 1);
fwd_cc!(cc_117, "?_Trace_agents@Concurrency@@YAXW4Agents_EventType@1@_JZZ", 2);
fwd_cc!(cc_118, "?_Trace_ppl_function@Concurrency@@YAXAEBU_GUID@@EW4ConcRT_EventType@1@@Z", 3);
fwd_cc!(cc_119, "?_TryAcquire@_NonReentrantBlockingLock@details@Concurrency@@QEAA_NXZ", 1);
fwd_cc!(cc_120, "?_TryAcquire@_ReentrantBlockingLock@details@Concurrency@@QEAA_NXZ", 1);
fwd_cc!(cc_121, "?_Value@_SpinCount@details@Concurrency@@SAIXZ", 0);
fwd_cc!(cc_122, "?_Yield@_Context@details@Concurrency@@SAXXZ", 0);
fwd_cc!(cc_123, "?get_error_code@scheduler_resource_allocation_error@Concurrency@@QEBAJXZ", 1);
fwd_cc!(cc_124, "?lock@critical_section@Concurrency@@QEAAXXZ", 1);
fwd_cc!(cc_125, "?lock@reader_writer_lock@Concurrency@@QEAAXXZ", 1);
fwd_cc!(cc_126, "?lock_read@reader_writer_lock@Concurrency@@QEAAXXZ", 1);
fwd_cc!(cc_127, "?native_handle@critical_section@Concurrency@@QEAAAEAV12@XZ", 1);
fwd_cc!(cc_128, "?notify_all@_Condition_variable@details@Concurrency@@QEAAXXZ", 1);
fwd_cc!(cc_129, "?notify_one@_Condition_variable@details@Concurrency@@QEAAXXZ", 1);
fwd_cc!(cc_130, "?reset@event@Concurrency@@QEAAXXZ", 1);
fwd_cc!(cc_131, "?set@event@Concurrency@@QEAAXXZ", 1);
fwd_cc!(cc_132, "?try_lock@critical_section@Concurrency@@QEAA_NXZ", 1);
fwd_cc!(cc_133, "?try_lock@reader_writer_lock@Concurrency@@QEAA_NXZ", 1);
fwd_cc!(cc_134, "?try_lock_for@critical_section@Concurrency@@QEAA_NI@Z", 2);
fwd_cc!(cc_135, "?try_lock_read@reader_writer_lock@Concurrency@@QEAA_NXZ", 1);
fwd_cc!(cc_136, "?unlock@critical_section@Concurrency@@QEAAXXZ", 1);
fwd_cc!(cc_137, "?unlock@reader_writer_lock@Concurrency@@QEAAXXZ", 1);
fwd_cc!(cc_138, "?wait@Concurrency@@YAXI@Z", 1);
fwd_cc!(cc_139, "?wait@_Condition_variable@details@Concurrency@@QEAAXAEAVcritical_section@3@@Z", 2);
fwd_cc!(cc_140, "?wait@event@Concurrency@@QEAA_KI@Z", 2);
fwd_cc!(cc_141, "?wait_for@_Condition_variable@details@Concurrency@@QEAA_NAEAVcritical_section@3@I@Z", 3);
fwd_cc!(cc_142, "?wait_for_multiple@event@Concurrency@@SA_KPEAPEAV12@_K_NI@Z", 4);

// ---------------------------------------------------------------------------
// Data exports & global state
// ---------------------------------------------------------------------------

#[repr(C)]
struct SyncStatic<T>(T);
unsafe impl<T> Sync for SyncStatic<T> {}

static FMA3_ENABLED: AtomicI32 = AtomicI32::new(0);
static NEW_HANDLER: AtomicUsize = AtomicUsize::new(0);
static STD_NEW_HANDLER: AtomicUsize = AtomicUsize::new(0);
static NEW_MODE: AtomicI32 = AtomicI32::new(0);
static TERMINATE_HANDLER: AtomicUsize = AtomicUsize::new(0);
static UNEXPECTED_HANDLER: AtomicUsize = AtomicUsize::new(0);
static SE_TRANSLATOR: AtomicUsize = AtomicUsize::new(0);
static WINRT_OOM_CB: AtomicUsize = AtomicUsize::new(0);
static APP_TYPE: AtomicI32 = AtomicI32::new(1);

static HUGE_VAL: f64 = f64::INFINITY;
static DATA_ARGC: AtomicI32 = AtomicI32::new(1);
static STR_PROG_A: &[u8] = b"program.exe\0";
static STR_PROG_W: &[u16] = &[
    b'p' as u16, b'r' as u16, b'o' as u16, b'g' as u16, b'r' as u16, b'a' as u16,
    b'm' as u16, b'.' as u16, b'e' as u16, b'x' as u16, b'e' as u16, 0,
];
static ARR_ARGV_A: SyncStatic<[*const u8; 2]> = SyncStatic([STR_PROG_A.as_ptr(), ptr::null()]);
static ARR_ARGV_W: SyncStatic<[*const u16; 2]> = SyncStatic([STR_PROG_W.as_ptr(), ptr::null()]);
static DATA_ARGV: SyncStatic<*const *const u8> = SyncStatic(ARR_ARGV_A.0.as_ptr());
static DATA_WARGV: SyncStatic<*const *const u16> = SyncStatic(ARR_ARGV_W.0.as_ptr());
static ARR_ENV_A: SyncStatic<[*const u8; 1]> = SyncStatic([ptr::null()]);
static ARR_ENV_W: SyncStatic<[*const u16; 1]> = SyncStatic([ptr::null()]);
static DATA_ENVIRON: SyncStatic<*const *const u8> = SyncStatic(ARR_ENV_A.0.as_ptr());
static DATA_WENVIRON: SyncStatic<*const *const u16> = SyncStatic(ARR_ENV_W.0.as_ptr());
static DATA_ACMDLN: SyncStatic<*const u8> = SyncStatic(STR_PROG_A.as_ptr());
static DATA_WCMDLN: SyncStatic<*const u16> = SyncStatic(STR_PROG_W.as_ptr());
static DATA_PGMPTR: SyncStatic<*const u8> = SyncStatic(STR_PROG_A.as_ptr());
static DATA_WPGMPTR: SyncStatic<*const u16> = SyncStatic(STR_PROG_W.as_ptr());
static DATA_FMODE: AtomicI32 = AtomicI32::new(0x4000);
static DATA_COMMODE: AtomicI32 = AtomicI32::new(0);
static DATA_DAYLIGHT: AtomicI32 = AtomicI32::new(0);
static DATA_DSTBIAS: AtomicI32 = AtomicI32::new(0);
static DATA_TIMEZONE: AtomicI32 = AtomicI32::new(0);
static STR_UTC: &[u8] = b"UTC\0";
static STR_EMPTY: &[u8] = b"\0";
static DATA_TZNAME: SyncStatic<[*const u8; 2]> = SyncStatic([STR_UTC.as_ptr(), STR_EMPTY.as_ptr()]);
static DATA_MB_CUR_MAX: AtomicI32 = AtomicI32::new(1);
static DATA_IOB: SyncStatic<[u8; 48 * 3]> = SyncStatic([0u8; 48 * 3]);
static DATA_WCTYPE: [u16; 257] = super::crtdll::build_ascii_ctype_table();
static DATA_PCTYPE: SyncStatic<*const u16> = SyncStatic(unsafe { DATA_WCTYPE.as_ptr().add(1) });
static DATA_SYS_NERR: AtomicI32 = AtomicI32::new(43);
static DATA_BADIOINFO: SyncStatic<[u8; 64]> = SyncStatic([0u8; 64]);
static DATA_PIOINFO: SyncStatic<[*const u8; 64]> = SyncStatic([ptr::null(); 64]);
static DATA_SETLC_ACTIVE: AtomicI32 = AtomicI32::new(0);
static DATA_UNGUARDED_LC: AtomicI32 = AtomicI32::new(0);

// ---------------------------------------------------------------------------
// MSVCR120-specific CRT / WinRT / FMA3 / Symlink exports
// ---------------------------------------------------------------------------

unsafe extern "win64" fn m120_crt_create_symlink_w(
    link: *const u16,
    target: *const u16,
    flags: u32,
) -> u8 {
    CreateSymbolicLinkW(link, target, flags)
}

unsafe extern "win64" fn m120_set_fma3_enable(flag: i32) -> i32 {
    let v = i32::from(flag != 0);
    FMA3_ENABLED.store(v, Ordering::Release);
    v
}

unsafe extern "win64" fn m120_get_fma3_enable() -> i32 {
    FMA3_ENABLED.load(Ordering::Acquire)
}

unsafe extern "win64" fn m120_set_winrt_oom_cb(cb: usize) {
    WINRT_OOM_CB.store(cb, Ordering::Release);
}

unsafe extern "win64" fn m120_crt_get_show_window_mode() -> u16 {
    1 // SW_SHOWNORMAL
}

unsafe extern "win64" fn m120_crt_is_packaged_app() -> i32 {
    0
}

unsafe extern "win64" fn m120_crt_terminate_process(code: u32) {
    TerminateProcess(GetCurrentProcess(), code);
}

unsafe extern "win64" fn m120_debugger_hook(_reserved: i32) {}

unsafe extern "win64" fn m120_crt_lcmap_string_a(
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

unsafe extern "win64" fn m120_crt_lcmap_string_w(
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

unsafe extern "win64" fn m120_getmainargs(
    argc: *mut i32,
    argv: *mut *mut *mut u8,
    envp: *mut *mut *mut u8,
    _do_wildcard: i32,
    startup_info: *const i32,
) -> i32 {
    if !startup_info.is_null() {
        NEW_MODE.store(ptr::read_unaligned(startup_info), Ordering::Release);
    }
    let p_argc = crate::ucrt::runtime::__p___argc();
    let p_argv = crate::ucrt::runtime::__p___argv();
    let p_env = crate::ucrt::runtime::__p__environ();
    if !argc.is_null() && !p_argc.is_null() {
        ptr::write_unaligned(argc, ptr::read_unaligned(p_argc));
    }
    if !argv.is_null() && !p_argv.is_null() {
        ptr::write_unaligned(argv, ptr::read_unaligned(p_argv) as *mut *mut u8);
    }
    if !envp.is_null() && !p_env.is_null() {
        ptr::write_unaligned(envp, ptr::read_unaligned(p_env) as *mut *mut u8);
    }
    0
}

unsafe extern "win64" fn m120_wgetmainargs(
    argc: *mut i32,
    argv: *mut *mut *mut u16,
    envp: *mut *mut *mut u16,
    _do_wildcard: i32,
    startup_info: *const i32,
) -> i32 {
    if !startup_info.is_null() {
        NEW_MODE.store(ptr::read_unaligned(startup_info), Ordering::Release);
    }
    let p_argc = crate::ucrt::runtime::__p___argc();
    let p_argv = crate::ucrt::runtime::__p___wargv();
    let p_env = crate::ucrt::runtime::__p__wenviron();
    if !argc.is_null() && !p_argc.is_null() {
        ptr::write_unaligned(argc, ptr::read_unaligned(p_argc));
    }
    if !argv.is_null() && !p_argv.is_null() {
        ptr::write_unaligned(argv, ptr::read_unaligned(p_argv) as *mut *mut u16);
    }
    if !envp.is_null() && !p_env.is_null() {
        ptr::write_unaligned(envp, ptr::read_unaligned(p_env) as *mut *mut u16);
    }
    0
}

unsafe extern "win64" fn m120_set_app_type(ty: i32) {
    APP_TYPE.store(ty, Ordering::Release);
}

unsafe extern "win64" fn m120_p_pctype() -> *const *const u16 {
    &DATA_PCTYPE.0
}

unsafe extern "win64" fn m120_p_mb_cur_max() -> *const AtomicI32 {
    &DATA_MB_CUR_MAX
}

// ---------------------------------------------------------------------------
// `std::exception`, `bad_cast`, `bad_typeid`, `__non_rtti_object`, `type_info`
// ---------------------------------------------------------------------------

#[repr(C)]
struct MsvcException {
    vtable: *const *const (),
    what: *const u8,
    do_free: u8,
}

static UNKNOWN_EXC_STR: &[u8] = b"Unknown exception\0";
static BAD_CAST_STR: &[u8] = b"bad cast\0";
static BAD_TYPEID_STR: &[u8] = b"bad typeid\0";
static NON_RTTI_STR: &[u8] = b"non-RTTI object\0";

#[repr(C)]
struct ExcVtable([*const (); 2]);
unsafe impl Sync for ExcVtable {}

static EXCEPTION_VTABLE: ExcVtable = ExcVtable([m120_exc_vdtor as *const (), m120_exc_what as *const ()]);
static BAD_CAST_VTABLE: ExcVtable = ExcVtable([m120_exc_vdtor as *const (), m120_exc_what as *const ()]);
static BAD_TYPEID_VTABLE: ExcVtable = ExcVtable([m120_exc_vdtor as *const (), m120_exc_what as *const ()]);
static NON_RTTI_VTABLE: ExcVtable = ExcVtable([m120_exc_vdtor as *const (), m120_exc_what as *const ()]);

unsafe fn dup_cstr(s: *const u8) -> *const u8 {
    if s.is_null() {
        return ptr::null();
    }
    let len = crate::ucrt::string::strlen(s);
    let mem = crate::ucrt::heap::malloc(len + 1) as *mut u8;
    if mem.is_null() {
        return ptr::null();
    }
    ptr::copy_nonoverlapping(s, mem, len);
    ptr::write_unaligned(mem.add(len), 0);
    mem
}

fn ensure_exc_vtables_registered() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        crate::com::register_vtbl_struct(&EXCEPTION_VTABLE);
        crate::com::register_vtbl_struct(&BAD_CAST_VTABLE);
        crate::com::register_vtbl_struct(&BAD_TYPEID_VTABLE);
        crate::com::register_vtbl_struct(&NON_RTTI_VTABLE);
    });
}

unsafe fn init_exc(this: *mut MsvcException, vt: *const *const (), msg: *const u8, copy: bool) -> *mut MsvcException {
    ensure_exc_vtables_registered();
    if this.is_null() {
        return ptr::null_mut();
    }
    let (what, do_free) = if msg.is_null() {
        (ptr::null(), 0)
    } else if copy {
        (dup_cstr(msg), 1)
    } else {
        (msg, 0)
    };
    ptr::write_unaligned(this, MsvcException { vtable: vt, what, do_free });
    this
}

unsafe extern "win64" fn m120_exc_ctor_default(this: *mut MsvcException) -> *mut MsvcException {
    init_exc(this, EXCEPTION_VTABLE.0.as_ptr(), ptr::null(), false)
}

unsafe extern "win64" fn m120_exc_ctor_str(this: *mut MsvcException, p_msg: *const *const u8) -> *mut MsvcException {
    let msg = if p_msg.is_null() { ptr::null() } else { ptr::read_unaligned(p_msg) };
    init_exc(this, EXCEPTION_VTABLE.0.as_ptr(), msg, true)
}

unsafe extern "win64" fn m120_exc_ctor_str_nofree(
    this: *mut MsvcException,
    p_msg: *const *const u8,
    _unused: i32,
) -> *mut MsvcException {
    let msg = if p_msg.is_null() { ptr::null() } else { ptr::read_unaligned(p_msg) };
    init_exc(this, EXCEPTION_VTABLE.0.as_ptr(), msg, false)
}

unsafe extern "win64" fn m120_exc_ctor_copy(this: *mut MsvcException, other: *const MsvcException) -> *mut MsvcException {
    if other.is_null() {
        return m120_exc_ctor_default(this);
    }
    let o = ptr::read_unaligned(other);
    init_exc(this, EXCEPTION_VTABLE.0.as_ptr(), o.what, o.do_free != 0)
}

unsafe extern "win64" fn m120_exc_dtor(this: *mut MsvcException) {
    if this.is_null() {
        return;
    }
    let e = ptr::read_unaligned(this);
    if e.do_free != 0 && !e.what.is_null() {
        crate::ucrt::heap::free(e.what as *mut c_void);
    }
    ptr::write_unaligned(this, MsvcException { vtable: e.vtable, what: ptr::null(), do_free: 0 });
}

unsafe extern "win64" fn m120_exc_vdtor(this: *mut MsvcException, flags: u32) -> *mut MsvcException {
    m120_exc_dtor(this);
    if (flags & 1) != 0 && !this.is_null() {
        crate::ucrt::heap::free(this.cast());
    }
    this
}

unsafe extern "win64" fn m120_exc_assign(this: *mut MsvcException, other: *const MsvcException) -> *mut MsvcException {
    if this.is_null() || other.is_null() || this as *const _ == other {
        return this;
    }
    let vt = ptr::read_unaligned(this).vtable;
    m120_exc_dtor(this);
    let o = ptr::read_unaligned(other);
    init_exc(this, vt, o.what, o.do_free != 0)
}

unsafe extern "win64" fn m120_exc_what(this: *const MsvcException) -> *const u8 {
    if this.is_null() {
        return UNKNOWN_EXC_STR.as_ptr();
    }
    let w = ptr::read_unaligned(this).what;
    if w.is_null() { UNKNOWN_EXC_STR.as_ptr() } else { w }
}

unsafe extern "win64" fn m120_bad_cast_ctor_pstr(this: *mut MsvcException, p_msg: *const *const u8) -> *mut MsvcException {
    let msg = if p_msg.is_null() { BAD_CAST_STR.as_ptr() } else { ptr::read_unaligned(p_msg) };
    init_exc(this, BAD_CAST_VTABLE.0.as_ptr(), msg, true)
}

unsafe extern "win64" fn m120_bad_cast_ctor_cstr(this: *mut MsvcException, msg: *const u8) -> *mut MsvcException {
    init_exc(this, BAD_CAST_VTABLE.0.as_ptr(), if msg.is_null() { BAD_CAST_STR.as_ptr() } else { msg }, true)
}

unsafe extern "win64" fn m120_bad_cast_ctor_copy(this: *mut MsvcException, other: *const MsvcException) -> *mut MsvcException {
    let msg = if other.is_null() { BAD_CAST_STR.as_ptr() } else { ptr::read_unaligned(other).what };
    init_exc(this, BAD_CAST_VTABLE.0.as_ptr(), msg, true)
}

unsafe extern "win64" fn m120_bad_cast_ctor_default(this: *mut MsvcException) -> *mut MsvcException {
    init_exc(this, BAD_CAST_VTABLE.0.as_ptr(), BAD_CAST_STR.as_ptr(), false)
}

unsafe extern "win64" fn m120_bad_typeid_ctor_cstr(this: *mut MsvcException, msg: *const u8) -> *mut MsvcException {
    init_exc(this, BAD_TYPEID_VTABLE.0.as_ptr(), if msg.is_null() { BAD_TYPEID_STR.as_ptr() } else { msg }, true)
}

unsafe extern "win64" fn m120_bad_typeid_ctor_copy(this: *mut MsvcException, other: *const MsvcException) -> *mut MsvcException {
    let msg = if other.is_null() { BAD_TYPEID_STR.as_ptr() } else { ptr::read_unaligned(other).what };
    init_exc(this, BAD_TYPEID_VTABLE.0.as_ptr(), msg, true)
}

unsafe extern "win64" fn m120_bad_typeid_ctor_default(this: *mut MsvcException) -> *mut MsvcException {
    init_exc(this, BAD_TYPEID_VTABLE.0.as_ptr(), BAD_TYPEID_STR.as_ptr(), false)
}

unsafe extern "win64" fn m120_non_rtti_ctor_cstr(this: *mut MsvcException, msg: *const u8) -> *mut MsvcException {
    init_exc(this, NON_RTTI_VTABLE.0.as_ptr(), if msg.is_null() { NON_RTTI_STR.as_ptr() } else { msg }, true)
}

unsafe extern "win64" fn m120_non_rtti_ctor_copy(this: *mut MsvcException, other: *const MsvcException) -> *mut MsvcException {
    let msg = if other.is_null() { NON_RTTI_STR.as_ptr() } else { ptr::read_unaligned(other).what };
    init_exc(this, NON_RTTI_VTABLE.0.as_ptr(), msg, true)
}

#[repr(C)]
struct TypeInfo {
    vtable: *const c_void,
    undecorated: *mut u8,
    decorated: [u8; 1],
}

unsafe extern "win64" fn m120_type_info_dtor(this: *mut TypeInfo) {
    if this.is_null() {
        return;
    }
    let und = ptr::read_unaligned(ptr::addr_of!((*this).undecorated));
    if !und.is_null() {
        crate::ucrt::heap::free(und.cast());
        ptr::write_unaligned(ptr::addr_of_mut!((*this).undecorated), ptr::null_mut());
    }
}

unsafe extern "win64" fn m120_type_info_raw_name(this: *const TypeInfo) -> *const u8 {
    if this.is_null() {
        STR_EMPTY.as_ptr()
    } else {
        (this as *const u8).add(16)
    }
}

unsafe extern "win64" fn m120_type_info_name(this: *const TypeInfo, list: *mut c_void) -> *const u8 {
    if this.is_null() {
        return STR_EMPTY.as_ptr();
    }
    let data = (this as *const u8).add(8) as *mut c_void;
    let r = crate::misc::vcruntime140::__std_type_info_name(data.cast(), list.cast());
    if r.is_null() { m120_type_info_raw_name(this) } else { r.cast() }
}

unsafe extern "win64" fn m120_type_info_eq(a: *const TypeInfo, b: *const TypeInfo) -> u8 {
    if a == b {
        return 1;
    }
    if a.is_null() || b.is_null() {
        return 0;
    }
    u8::from(crate::ucrt::string::strcmp(m120_type_info_raw_name(a), m120_type_info_raw_name(b)) == 0)
}

unsafe extern "win64" fn m120_type_info_ne(a: *const TypeInfo, b: *const TypeInfo) -> u8 {
    u8::from(m120_type_info_eq(a, b) == 0)
}

unsafe extern "win64" fn m120_type_info_before(a: *const TypeInfo, b: *const TypeInfo) -> u8 {
    if a.is_null() || b.is_null() {
        return 0;
    }
    u8::from(crate::ucrt::string::strcmp(m120_type_info_raw_name(a), m120_type_info_raw_name(b)) < 0)
}

unsafe extern "win64" fn m120_op_new(size: usize) -> *mut c_void {
    crate::ucrt::heap::malloc(size.max(1))
}

unsafe extern "win64" fn m120_op_new_dbg(size: usize, _block: i32, _file: *const u8, _line: i32) -> *mut c_void {
    crate::ucrt::heap::malloc(size.max(1))
}

unsafe extern "win64" fn m120_op_delete(p: *mut c_void) {
    crate::ucrt::heap::free(p);
}

unsafe extern "win64" fn m120_set_new_handler(h: usize) -> usize {
    NEW_HANDLER.swap(h, Ordering::AcqRel)
}

unsafe extern "win64" fn m120_query_new_handler() -> usize {
    NEW_HANDLER.load(Ordering::Acquire)
}

unsafe extern "win64" fn m120_set_new_mode(m: i32) -> i32 {
    NEW_MODE.swap(m, Ordering::AcqRel)
}

unsafe extern "win64" fn m120_query_new_mode() -> i32 {
    NEW_MODE.load(Ordering::Acquire)
}

unsafe extern "win64" fn m120_set_std_new_handler(h: usize) -> usize {
    STD_NEW_HANDLER.swap(h, Ordering::AcqRel)
}

unsafe extern "win64" fn m120_set_terminate(h: usize) -> usize {
    TERMINATE_HANDLER.swap(h, Ordering::AcqRel)
}

unsafe extern "win64" fn m120_set_unexpected(h: usize) -> usize {
    UNEXPECTED_HANDLER.swap(h, Ordering::AcqRel)
}

unsafe extern "win64" fn m120_set_se_translator(h: usize) -> usize {
    SE_TRANSLATOR.swap(h, Ordering::AcqRel)
}

unsafe extern "win64" fn m120_invalid_parameter(
    _expr: *const u16,
    _func: *const u16,
    _file: *const u16,
    _line: u32,
    _reserved: usize,
) {}

// Frame info list (thread-local per MSVC ABI)
#[repr(C)]
struct FrameInfo {
    object: *const c_void,
    next: *mut FrameInfo,
}

thread_local! {
    static FRAME_HEAD: std::cell::Cell<*mut FrameInfo> = const { std::cell::Cell::new(ptr::null_mut()) };
}

unsafe extern "win64" fn m120_create_frame_info(fi: *mut FrameInfo, obj: *const c_void) -> *mut FrameInfo {
    if fi.is_null() {
        return ptr::null_mut();
    }
    let head = FRAME_HEAD.with(|c| c.get());
    ptr::write_unaligned(fi, FrameInfo { object: obj, next: head });
    FRAME_HEAD.with(|c| c.set(fi));
    fi
}

unsafe extern "win64" fn m120_find_and_unlink_frame(fi: *mut FrameInfo) {
    if fi.is_null() {
        return;
    }
    let head = FRAME_HEAD.with(|c| c.get());
    if head == fi {
        let next = ptr::read_unaligned(fi).next;
        FRAME_HEAD.with(|c| c.set(next));
        return;
    }
    let mut cur = head;
    while !cur.is_null() {
        let node = ptr::read_unaligned(cur);
        if node.next == fi {
            let fi_next = ptr::read_unaligned(fi).next;
            ptr::write_unaligned(cur, FrameInfo { object: node.object, next: fi_next });
            return;
        }
        cur = node.next;
    }
}

unsafe extern "win64" fn m120_is_exc_obj_to_be_destroyed(obj: *const c_void) -> i32 {
    let mut cur = FRAME_HEAD.with(|c| c.get());
    while !cur.is_null() {
        let node = ptr::read_unaligned(cur);
        if node.object == obj {
            return 0;
        }
        cur = node.next;
    }
    1
}

unsafe extern "win64" fn m120_rt_cast_to_void(ptr_in: *mut c_void) -> *mut c_void {
    ptr_in
}

unsafe extern "win64" fn m120_destruct_exception_object(_rec: *mut c_void, _throw: u8) {}

unsafe extern "win64" fn m120_is_exception_typeof(_ti: *const TypeInfo, _ptrs: *const c_void) -> i32 {
    0
}

// ExceptionPtr helpers forwarding to `msvcp140`
unsafe extern "win64" fn m120_eptr_create(p: u64) -> u64 {
    static SLOT: OnceLock<usize> = OnceLock::new();
    let fptr = *SLOT.get_or_init(|| resolve_msvcp140("?__ExceptionPtrCreate@@YAXPEAX@Z"));
    if fptr == 0 { return 0; }
    let f: unsafe extern "win64" fn(u64) -> u64 = unsafe { std::mem::transmute(fptr) };
    unsafe { f(p) }
}

unsafe extern "win64" fn m120_eptr_destroy(p: u64) -> u64 {
    static SLOT: OnceLock<usize> = OnceLock::new();
    let fptr = *SLOT.get_or_init(|| resolve_msvcp140("?__ExceptionPtrDestroy@@YAXPEAX@Z"));
    if fptr == 0 { return 0; }
    let f: unsafe extern "win64" fn(u64) -> u64 = unsafe { std::mem::transmute(fptr) };
    unsafe { f(p) }
}

unsafe extern "win64" fn m120_eptr_copy(dst: u64, src: u64) -> u64 {
    static SLOT: OnceLock<usize> = OnceLock::new();
    let fptr = *SLOT.get_or_init(|| resolve_msvcp140("?__ExceptionPtrCopy@@YAXPEAXPEBX@Z"));
    if fptr == 0 { return 0; }
    let f: unsafe extern "win64" fn(u64, u64) -> u64 = unsafe { std::mem::transmute(fptr) };
    unsafe { f(dst, src) }
}

unsafe extern "win64" fn m120_eptr_assign(dst: u64, src: u64) -> u64 {
    static SLOT: OnceLock<usize> = OnceLock::new();
    let fptr = *SLOT.get_or_init(|| resolve_msvcp140("?__ExceptionPtrAssign@@YAXPEAXPEBX@Z"));
    if fptr == 0 { return 0; }
    let f: unsafe extern "win64" fn(u64, u64) -> u64 = unsafe { std::mem::transmute(fptr) };
    unsafe { f(dst, src) }
}

unsafe extern "win64" fn m120_eptr_current(dst: u64) -> u64 {
    static SLOT: OnceLock<usize> = OnceLock::new();
    let fptr = *SLOT.get_or_init(|| resolve_msvcp140("?__ExceptionPtrCurrentException@@YAXPEAX@Z"));
    if fptr == 0 { return 0; }
    let f: unsafe extern "win64" fn(u64) -> u64 = unsafe { std::mem::transmute(fptr) };
    unsafe { f(dst) }
}

unsafe extern "win64" fn m120_eptr_rethrow(src: u64) -> u64 {
    static SLOT: OnceLock<usize> = OnceLock::new();
    let fptr = *SLOT.get_or_init(|| resolve_msvcp140("?__ExceptionPtrRethrow@@YAXPEBX@Z"));
    if fptr == 0 { return 0; }
    let f: unsafe extern "win64" fn(u64) -> u64 = unsafe { std::mem::transmute(fptr) };
    unsafe { f(src) }
}

unsafe extern "win64" fn m120_eptr_copy_exc(dst: u64, exc: u64, ti: u64) -> u64 {
    static SLOT: OnceLock<usize> = OnceLock::new();
    let fptr = *SLOT.get_or_init(|| resolve_msvcp140("?__ExceptionPtrCopyException@@YAXPEAXPEBX1@Z"));
    if fptr == 0 { return 0; }
    let f: unsafe extern "win64" fn(u64, u64, u64) -> u64 = unsafe { std::mem::transmute(fptr) };
    unsafe { f(dst, exc, ti) }
}

unsafe extern "win64" fn m120_eptr_to_bool(src: u64) -> u64 {
    static SLOT: OnceLock<usize> = OnceLock::new();
    let fptr = *SLOT.get_or_init(|| resolve_msvcp140("?__ExceptionPtrToBool@@YA_NPEBX@Z"));
    if fptr == 0 { return 0; }
    let f: unsafe extern "win64" fn(u64) -> u64 = unsafe { std::mem::transmute(fptr) };
    unsafe { f(src) }
}

unsafe extern "win64" fn m120_eptr_compare(a: *const [u64; 2], b: *const [u64; 2]) -> u8 {
    if a.is_null() || b.is_null() {
        return u8::from(a == b);
    }
    let va = ptr::read_unaligned(a);
    let vb = ptr::read_unaligned(b);
    u8::from(va == vb)
}

unsafe extern "win64" fn m120_eptr_swap(a: *mut [u64; 2], b: *mut [u64; 2]) {
    if a.is_null() || b.is_null() || a == b {
        return;
    }
    let va = ptr::read_unaligned(a);
    let vb = ptr::read_unaligned(b);
    ptr::write_unaligned(a, vb);
    ptr::write_unaligned(b, va);
}

// ---------------------------------------------------------------------------
// Concurrency `_Cancellation_beacon` & `_StructuredTaskCollection` helpers
// ---------------------------------------------------------------------------

unsafe extern "win64" fn m120_concrt_tid() -> i32 {
    GetCurrentThreadId() as i32
}

unsafe extern "win64" fn m120_cancel_beacon_ctor(this: *mut u64) -> *mut u64 {
    if !this.is_null() {
        ptr::write_unaligned(this, 0);
    }
    this
}

unsafe extern "win64" fn m120_cancel_beacon_dtor(_this: *mut u64) {}

unsafe extern "win64" fn m120_cancel_beacon_confirm(this: *mut u64) -> u8 {
    if this.is_null() { 0 } else { u8::from(ptr::read_unaligned(this) != 0) }
}

#[repr(C)]
struct StructuredTaskCollection {
    token: *mut c_void,
    canceled: u32,
}

unsafe extern "win64" fn m120_stc_ctor(
    this: *mut StructuredTaskCollection,
    token: *mut c_void,
) -> *mut StructuredTaskCollection {
    if !this.is_null() {
        ptr::write_unaligned(this, StructuredTaskCollection { token, canceled: 0 });
    }
    this
}

unsafe extern "win64" fn m120_stc_dtor(_this: *mut StructuredTaskCollection) {}

unsafe extern "win64" fn m120_stc_cancel(this: *mut StructuredTaskCollection) {
    if !this.is_null() {
        let mut s = ptr::read_unaligned(this);
        s.canceled = 1;
        ptr::write_unaligned(this, s);
    }
}

unsafe extern "win64" fn m120_stc_is_canceling(this: *const StructuredTaskCollection) -> u8 {
    if this.is_null() { 0 } else { u8::from(ptr::read_unaligned(this).canceled != 0) }
}

unsafe extern "win64" fn m120_stc_schedule(_this: *mut StructuredTaskCollection, chore: *mut usize) {
    if !chore.is_null() {
        // _UnrealizedChore::m_pFunction sits at offset 0x08 (after the vtable pointer at +0x00).
        let func = ptr::read_unaligned(chore.add(1));
        if func != 0 {
            crate::call_guest8(func, chore as u64, 0, 0, 0, 0, 0, 0, 0);
        }
    }
}

unsafe extern "win64" fn m120_stc_schedule_loc(
    this: *mut StructuredTaskCollection,
    chore: *mut usize,
    _loc: *mut c_void,
) {
    m120_stc_schedule(this, chore);
}

unsafe extern "win64" fn m120_stc_run_and_wait(
    this: *mut StructuredTaskCollection,
    chore: *mut usize,
) -> i32 {
    m120_stc_schedule(this, chore);
    if !this.is_null() && ptr::read_unaligned(this).canceled != 0 {
        2 // canceled
    } else {
        1 // completed
    }
}

unsafe extern "win64" fn m120_chore_check(_chore: *mut c_void) {}

// ---------------------------------------------------------------------------
// Secure stdio helpers (`sprintf_s`, `swprintf_s`, `vsprintf_s`, `gets_s`, ...)
// ---------------------------------------------------------------------------

// Legacy argument widths match non-secure MSVCRT. The secure scanf variants
// additionally consume each destination's capacity in units of that type.
const SECURE_FMT_OPTS: u64 = LEGACY_MSVCRT_COMPATIBILITY | LEGACY_THREE_DIGIT_EXPONENTS | LEGACY_WIDE_SPECIFIERS;

unsafe extern "win64" fn sprintf_s_impl(args: *const u64) -> i32 {
    let buf = ptr::read_unaligned(args) as usize as *mut u8;
    let count = ptr::read_unaligned(args.add(1)) as usize;
    let fmt = ptr::read_unaligned(args.add(2)) as usize as *const u8;
    let va = args.add(3) as *const u8;
    __stdio_common_vsprintf_s(SECURE_FMT_OPTS, buf, count, fmt, ptr::null_mut(), va)
}

unsafe extern "win64" fn swprintf_s_impl(args: *const u64) -> i32 {
    let buf = ptr::read_unaligned(args) as usize as *mut u16;
    let count = ptr::read_unaligned(args.add(1)) as usize;
    let fmt = ptr::read_unaligned(args.add(2)) as usize as *const u16;
    let va = args.add(3) as *const u8;
    __stdio_common_vswprintf_s(SECURE_FMT_OPTS, buf, count, fmt, ptr::null_mut(), va)
}

const SECURE_SCANF_OPT: u64 = 1; // _CRT_INTERNAL_SCANF_SECURECRT

unsafe extern "win64" fn scanf_s_impl(args: *const u64) -> i32 {
    let fmt = ptr::read_unaligned(args) as usize as *const u8;
    let va = args.add(1) as *const u8;
    let stdin = crate::ucrt::stdio::__acrt_iob_func(0);
    __stdio_common_vfscanf(SECURE_SCANF_OPT, stdin, fmt, ptr::null_mut(), va)
}

unsafe extern "win64" fn fscanf_s_impl(args: *const u64) -> i32 {
    let stream = ptr::read_unaligned(args) as usize as *mut c_void;
    let fmt = ptr::read_unaligned(args.add(1)) as usize as *const u8;
    let va = args.add(2) as *const u8;
    __stdio_common_vfscanf(SECURE_SCANF_OPT, stream.cast(), fmt, ptr::null_mut(), va)
}

unsafe extern "win64" fn sscanf_s_impl(args: *const u64) -> i32 {
    let buf = ptr::read_unaligned(args) as usize as *const u8;
    let fmt = ptr::read_unaligned(args.add(1)) as usize as *const u8;
    let va = args.add(2) as *const u8;
    __stdio_common_vsscanf(SECURE_SCANF_OPT, buf, usize::MAX, fmt, ptr::null_mut(), va)
}

unsafe extern "win64" fn swscanf_s_impl(args: *const u64) -> i32 {
    let buf = ptr::read_unaligned(args) as usize as *const u16;
    let fmt = ptr::read_unaligned(args.add(1)) as usize as *const u16;
    let va = args.add(2) as *const u8;
    __stdio_common_vswscanf(SECURE_SCANF_OPT | LEGACY_WIDE, buf, usize::MAX, fmt, ptr::null_mut(), va)
}

win64_varargs_thunk!(sprintf_s => sprintf_s_impl);
win64_varargs_thunk!(swprintf_s => swprintf_s_impl);
win64_varargs_thunk!(scanf_s => scanf_s_impl);
win64_varargs_thunk!(fscanf_s => fscanf_s_impl);
win64_varargs_thunk!(sscanf_s => sscanf_s_impl);
win64_varargs_thunk!(swscanf_s => swscanf_s_impl);

pub(crate) unsafe extern "win64" fn m120_vsprintf_s(
    buf: *mut u8,
    count: usize,
    fmt: *const u8,
    va: *const u8,
) -> i32 {
    __stdio_common_vsprintf_s(SECURE_FMT_OPTS, buf, count, fmt, ptr::null_mut(), va)
}

pub(crate) unsafe extern "win64" fn m120_vswprintf_s(
    buf: *mut u16,
    count: usize,
    fmt: *const u16,
    va: *const u8,
) -> i32 {
    __stdio_common_vswprintf_s(SECURE_FMT_OPTS, buf, count, fmt, ptr::null_mut(), va)
}

unsafe extern "win64" fn m120_gets_s(buf: *mut u8, size: usize) -> *mut u8 {
    if buf.is_null() || size == 0 {
        return ptr::null_mut();
    }
    let stdin = crate::ucrt::stdio::__acrt_iob_func(0);
    let r = crate::ucrt::stdio::fgets(buf, size.min(i32::MAX as usize) as i32, stdin);
    if r.is_null() {
        return ptr::null_mut();
    }
    let len = crate::ucrt::string::strlen(buf);
    if len > 0 && ptr::read_unaligned(buf.add(len - 1)) == b'\n' {
        ptr::write_unaligned(buf.add(len - 1), 0);
    }
    buf
}

unsafe extern "win64" fn m120_tmpnam_s(buf: *mut u8, size: usize) -> i32 {
    if buf.is_null() || size < 16 {
        return 22; // EINVAL
    }
    super::crtdll::crt_tmpnam(buf);
    0
}

unsafe extern "win64" fn m120_tmpfile_s(out: *mut *mut c_void) -> i32 {
    if out.is_null() {
        return 22;
    }
    let fp = crate::ucrt::stdio::tmpfile();
    ptr::write_unaligned(out, fp.cast());
    if fp.is_null() { 12 } else { 0 }
}

unsafe extern "win64" fn m120_freopen_s(
    out: *mut *mut c_void,
    path: *const u8,
    mode: *const u8,
    stream: *mut c_void,
) -> i32 {
    if out.is_null() {
        return 22;
    }
    let fp = crate::ucrt::stdio::freopen(path, mode, stream.cast());
    ptr::write_unaligned(out, fp.cast());
    if fp.is_null() { 2 } else { 0 }
}

// ---------------------------------------------------------------------------
// C99 complex, float math (`win64_bridge!`), `imaxdiv`, and `fenv`
// ---------------------------------------------------------------------------

#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct Dcomplex {
    val: [f64; 2],
}

unsafe extern "win64" fn m120_cbuild(out: *mut Dcomplex, r: f64, i: f64) -> *mut Dcomplex {
    if !out.is_null() {
        ptr::write_unaligned(out, Dcomplex { val: [r, i] });
    }
    out
}
crate::win64_bridge!(fn m120_cbuild(*mut Dcomplex, f64, f64) -> *mut Dcomplex);

unsafe extern "win64" fn m120_fcbuild(r: f32, i: f32) -> u64 {
    (r.to_bits() as u64) | ((i.to_bits() as u64) << 32)
}
crate::win64_bridge!(fn m120_fcbuild(f32, f32) -> u64);

unsafe extern "win64" fn m120_creal(z: *const Dcomplex) -> f64 {
    if z.is_null() { 0.0 } else { ptr::read_unaligned(z).val[0] }
}
crate::win64_bridge!(fn m120_creal(*const Dcomplex) -> f64);

unsafe extern "win64" fn m120_crealf(z: u64) -> f32 {
    f32::from_bits(z as u32)
}
crate::win64_bridge!(fn m120_crealf(u64) -> f32);

unsafe extern "win64" fn m120_cimag(z: *const Dcomplex) -> f64 {
    if z.is_null() { 0.0 } else { ptr::read_unaligned(z).val[1] }
}
crate::win64_bridge!(fn m120_cimag(*const Dcomplex) -> f64);

unsafe extern "win64" fn m120_cimagf(z: u64) -> f32 {
    f32::from_bits((z >> 32) as u32)
}
crate::win64_bridge!(fn m120_cimagf(u64) -> f32);

unsafe extern "win64" fn m120_carg(z: *const Dcomplex) -> f64 {
    if z.is_null() {
        return 0.0;
    }
    let c = ptr::read_unaligned(z);
    c.val[1].atan2(c.val[0])
}
crate::win64_bridge!(fn m120_carg(*const Dcomplex) -> f64);

unsafe extern "win64" fn m120_cargf(z: u64) -> f32 {
    let r = f32::from_bits(z as u32);
    let i = f32::from_bits((z >> 32) as u32);
    i.atan2(r)
}
crate::win64_bridge!(fn m120_cargf(u64) -> f32);

unsafe extern "win64" fn m120_cexp(out: *mut Dcomplex, z: *const Dcomplex) -> *mut Dcomplex {
    crate::ucrt::math::cexp(out.cast(), z.cast()).cast()
}
crate::win64_bridge!(fn m120_cexp(*mut Dcomplex, *const Dcomplex) -> *mut Dcomplex);

unsafe extern "win64" fn m120_chgsignf(x: f32) -> f32 {
    f32::from_bits(x.to_bits() ^ 0x8000_0000)
}
crate::win64_bridge!(fn m120_chgsignf(f32) -> f32);

unsafe extern "win64" fn m120_acoshf(x: f32) -> f32 { x.acosh() }
crate::win64_bridge!(fn m120_acoshf(f32) -> f32);

unsafe extern "win64" fn m120_asinhf(x: f32) -> f32 { x.asinh() }
crate::win64_bridge!(fn m120_asinhf(f32) -> f32);

unsafe extern "win64" fn m120_atanhf(x: f32) -> f32 { x.atanh() }
crate::win64_bridge!(fn m120_atanhf(f32) -> f32);

unsafe extern "win64" fn m120_erff(x: f32) -> f32 { crate::ucrt::math::erff(x) }
crate::win64_bridge!(fn m120_erff(f32) -> f32);

unsafe extern "win64" fn m120_erfcf(x: f32) -> f32 { crate::ucrt::math::erfcf(x) }
crate::win64_bridge!(fn m120_erfcf(f32) -> f32);

unsafe extern "win64" fn m120_lgammaf(x: f32) -> f32 { crate::ucrt::math::lgammaf(x) }
crate::win64_bridge!(fn m120_lgammaf(f32) -> f32);

unsafe extern "win64" fn m120_tgammaf(x: f32) -> f32 { crate::ucrt::math::tgammaf(x) }
crate::win64_bridge!(fn m120_tgammaf(f32) -> f32);

unsafe extern "win64" fn m120_fdimf(x: f32, y: f32) -> f32 {
    if x.is_nan() || y.is_nan() { f32::NAN } else if x > y { x - y } else { 0.0 }
}
crate::win64_bridge!(fn m120_fdimf(f32, f32) -> f32);

unsafe extern "win64" fn m120_logbf(x: f32) -> f32 { crate::ucrt::math::logbf(x) }
crate::win64_bridge!(fn m120_logbf(f32) -> f32);

unsafe extern "win64" fn m120_nexttowardf(x: f32, y: f64) -> f32 {
    crate::ucrt::math::nexttowardf(x, y)
}
crate::win64_bridge!(fn m120_nexttowardf(f32, f64) -> f32);

unsafe extern "win64" fn m120_remquo(x: f64, y: f64, quo: *mut i32) -> f64 {
    crate::ucrt::math::remquo_impl(x, y, quo)
}
crate::win64_bridge!(fn m120_remquo(f64, f64, *mut i32) -> f64);

unsafe extern "win64" fn m120_remquof(x: f32, y: f32, quo: *mut i32) -> f32 {
    crate::ucrt::math::remquof_impl(x, y, quo)
}
crate::win64_bridge!(fn m120_remquof(f32, f32, *mut i32) -> f32);

unsafe extern "win64" fn m120_scalbln(x: f64, exp: i32) -> f64 {
    host_libm::scalbln(x, exp as libc::c_long)
}
crate::win64_bridge!(fn m120_scalbln(f64, i32) -> f64);

unsafe extern "win64" fn m120_scalblnf(x: f32, exp: i32) -> f32 {
    host_libm::scalblnf(x, exp as libc::c_long)
}
crate::win64_bridge!(fn m120_scalblnf(f32, i32) -> f32);

#[repr(C)]
struct ImaxDivT {
    quot: i64,
    rem: i64,
}

unsafe extern "win64" fn m120_imaxdiv(out: *mut ImaxDivT, numer: i64, denom: i64) -> *mut ImaxDivT {
    if !out.is_null() && denom != 0 {
        ptr::write_unaligned(out, ImaxDivT { quot: numer / denom, rem: numer % denom });
    }
    out
}

thread_local! {
    static FENV_FLAGS: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

unsafe extern "win64" fn m120_fegetexceptflag(flagp: *mut u32, excepts: i32) -> i32 {
    if flagp.is_null() {
        return -1;
    }
    let cur = FENV_FLAGS.with(|c| c.get());
    ptr::write_unaligned(flagp, cur & (excepts as u32));
    0
}

unsafe extern "win64" fn m120_fesetexceptflag(flagp: *const u32, excepts: i32) -> i32 {
    if flagp.is_null() {
        return -1;
    }
    let mask = excepts as u32;
    let val = ptr::read_unaligned(flagp) & mask;
    FENV_FLAGS.with(|c| c.set((c.get() & !mask) | val));
    0
}

unsafe extern "win64" fn m120_feraiseexcept(excepts: i32) -> i32 {
    FENV_FLAGS.with(|c| c.set(c.get() | (excepts as u32)));
    0
}

unsafe extern "win64" fn m120_feupdateenv(envp: *const u32) -> i32 {
    if !envp.is_null() {
        let saved = FENV_FLAGS.with(|c| c.get());
        let env_flags = ptr::read_unaligned(envp);
        FENV_FLAGS.with(|c| c.set(env_flags | saved));
    }
    0
}

// ---------------------------------------------------------------------------
// Export table (all non-varargs exports; `sprintf_s`/`swprintf_s` from build.rs)
// ---------------------------------------------------------------------------

pub static EXTRA_EXPORTS: &[Export] = &[
    // MSVCR120-specific, C++, Concurrency, and C99 math exports
    Export { name: "__crtCreateSymbolicLinkW", ptr: Ptr(m120_crt_create_symlink_w as *const ()) },
    Export { name: "_crtCreateSymbolicLinkW", ptr: Ptr(m120_crt_create_symlink_w as *const ()) },
    Export { name: "_set_FMA3_enable", ptr: Ptr(m120_set_fma3_enable as *const ()) },
    Export { name: "_get_FMA3_enable", ptr: Ptr(m120_get_fma3_enable as *const ()) },
    Export { name: "_SetWinRTOutOfMemoryExceptionCallback", ptr: Ptr(m120_set_winrt_oom_cb as *const ()) },
    Export { name: "__crtCaptureCurrentContext", ptr: Ptr(crate::unwind::RtlCaptureContext as *const ()) },
    Export { name: "__crtCapturePreviousContext", ptr: Ptr(crate::unwind::RtlCaptureContext as *const ()) },
    Export { name: "__crtCompareStringA", ptr: Ptr(crate::kernel32::string::CompareStringA as *const ()) },
    Export { name: "__crtCompareStringW", ptr: Ptr(crate::kernel32::string::CompareStringW as *const ()) },
    Export { name: "__crtCompareStringEx", ptr: Ptr(crate::kernel32::string::CompareStringEx as *const ()) },
    Export { name: "__crtGetLocaleInfoEx", ptr: Ptr(crate::kernel32::string::GetLocaleInfoEx as *const ()) },
    Export { name: "__crtGetShowWindowMode", ptr: Ptr(m120_crt_get_show_window_mode as *const ()) },
    Export { name: "__crtInitializeCriticalSectionEx", ptr: Ptr(crate::sync::InitializeCriticalSectionEx as *const ()) },
    Export { name: "__crtLCMapStringA", ptr: Ptr(m120_crt_lcmap_string_a as *const ()) },
    Export { name: "__crtLCMapStringW", ptr: Ptr(m120_crt_lcmap_string_w as *const ()) },
    Export { name: "__crtLCMapStringEx", ptr: Ptr(crate::kernel32::string::LCMapStringEx as *const ()) },
    Export { name: "__crtSetUnhandledExceptionFilter", ptr: Ptr(crate::kernel32::process::SetUnhandledExceptionFilter as *const ()) },
    Export { name: "__crtTerminateProcess", ptr: Ptr(m120_crt_terminate_process as *const ()) },
    Export { name: "__crtSleep", ptr: Ptr(crate::kernel32::time::Sleep as *const ()) },
    Export { name: "__crtUnhandledException", ptr: Ptr(crate::kernel32::process::UnhandledExceptionFilter as *const ()) },
    Export { name: "__crt_debugger_hook", ptr: Ptr(m120_debugger_hook as *const ()) },
    Export { name: "__crtFlsAlloc", ptr: Ptr(crate::kernel32::threads::FlsAlloc as *const ()) },
    Export { name: "__crtFlsFree", ptr: Ptr(crate::kernel32::threads::FlsFree as *const ()) },
    Export { name: "__crtFlsGetValue", ptr: Ptr(crate::kernel32::threads::FlsGetValue as *const ()) },
    Export { name: "__crtFlsSetValue", ptr: Ptr(crate::kernel32::threads::FlsSetValue as *const ()) },
    Export { name: "__crtGetTickCount64", ptr: Ptr(crate::kernel32::time::GetTickCount64 as *const ()) },
    Export { name: "__crtCreateEventExW", ptr: Ptr(crate::kernel32::threads::CreateEventExW as *const ()) },
    Export { name: "__crtIsPackagedApp", ptr: Ptr(m120_crt_is_packaged_app as *const ()) },
    Export { name: "__crtIsValidLocaleName", ptr: Ptr(crate::kernel32::string::IsValidLocaleName as *const ()) },
    Export { name: "__crtGetUserDefaultLocaleName", ptr: Ptr(crate::kernel32::string::GetUserDefaultLocaleName as *const ()) },
    Export { name: "__crtSetThreadStackGuarantee", ptr: Ptr(crate::kernel32::threads::SetThreadStackGuarantee as *const ()) },
    Export { name: "__getmainargs", ptr: Ptr(m120_getmainargs as *const ()) },
    Export { name: "__wgetmainargs", ptr: Ptr(m120_wgetmainargs as *const ()) },
    Export { name: "__set_app_type", ptr: Ptr(m120_set_app_type as *const ()) },
    Export { name: "__p__daylight", ptr: Ptr(crate::ucrt::time::__daylight as *const ()) },
    Export { name: "__p__dstbias", ptr: Ptr(crate::ucrt::time::__dstbias as *const ()) },
    Export { name: "__p__timezone", ptr: Ptr(crate::ucrt::time::__timezone as *const ()) },
    Export { name: "__p__tzname", ptr: Ptr(crate::ucrt::time::__tzname as *const ()) },
    Export { name: "__p__iob", ptr: Ptr(crate::msvcrt::__iob_func as *const ()) },
    Export { name: "__p__pctype", ptr: Ptr(m120_p_pctype as *const ()) },
    Export { name: "__p__pwctype", ptr: Ptr(m120_p_pctype as *const ()) },
    Export { name: "__p__mbctype", ptr: Ptr(crate::ucrt::locale::__p__mbctype as *const ()) },
    Export { name: "__p___mb_cur_max", ptr: Ptr(m120_p_mb_cur_max as *const ()) },
    Export { name: "__p___initenv", ptr: Ptr(crate::ucrt::runtime::__p__environ as *const ()) },
    Export { name: "__p___winitenv", ptr: Ptr(crate::ucrt::runtime::__p__wenviron as *const ()) },
    Export { name: "_HUGE", ptr: Ptr(&HUGE_VAL as *const f64 as *const ()) },
    Export { name: "__argc", ptr: Ptr(&DATA_ARGC as *const AtomicI32 as *const ()) },
    Export { name: "__argv", ptr: Ptr(&DATA_ARGV as *const _ as *const ()) },
    Export { name: "__wargv", ptr: Ptr(&DATA_WARGV as *const _ as *const ()) },
    Export { name: "__initenv", ptr: Ptr(&DATA_ENVIRON as *const _ as *const ()) },
    Export { name: "__winitenv", ptr: Ptr(&DATA_WENVIRON as *const _ as *const ()) },
    Export { name: "_environ", ptr: Ptr(&DATA_ENVIRON as *const _ as *const ()) },
    Export { name: "_wenviron", ptr: Ptr(&DATA_WENVIRON as *const _ as *const ()) },
    Export { name: "_acmdln", ptr: Ptr(&DATA_ACMDLN as *const _ as *const ()) },
    Export { name: "_wcmdln", ptr: Ptr(&DATA_WCMDLN as *const _ as *const ()) },
    Export { name: "_pgmptr", ptr: Ptr(&DATA_PGMPTR as *const _ as *const ()) },
    Export { name: "_wpgmptr", ptr: Ptr(&DATA_WPGMPTR as *const _ as *const ()) },
    Export { name: "_fmode", ptr: Ptr(&DATA_FMODE as *const AtomicI32 as *const ()) },
    Export { name: "_commode", ptr: Ptr(&DATA_COMMODE as *const AtomicI32 as *const ()) },
    Export { name: "_daylight", ptr: Ptr(&DATA_DAYLIGHT as *const AtomicI32 as *const ()) },
    Export { name: "_dstbias", ptr: Ptr(&DATA_DSTBIAS as *const AtomicI32 as *const ()) },
    Export { name: "_timezone", ptr: Ptr(&DATA_TIMEZONE as *const AtomicI32 as *const ()) },
    Export { name: "_tzname", ptr: Ptr(&DATA_TZNAME as *const _ as *const ()) },
    Export { name: "__mb_cur_max", ptr: Ptr(&DATA_MB_CUR_MAX as *const AtomicI32 as *const ()) },
    Export { name: "_iob", ptr: Ptr(&DATA_IOB as *const _ as *const ()) },
    Export { name: "_pctype", ptr: Ptr(&DATA_PCTYPE as *const _ as *const ()) },
    Export { name: "_pwctype", ptr: Ptr(&DATA_PCTYPE as *const _ as *const ()) },
    Export { name: "_wctype", ptr: Ptr(DATA_WCTYPE.as_ptr() as *const ()) },
    Export { name: "_mbctype", ptr: Ptr(crate::ucrt::locale::LEGACY_MBCTYPE.as_ptr() as *const ()) },
    Export { name: "_sys_errlist", ptr: Ptr(&super::crtdll::SYS_ERRLIST_43 as *const _ as *const ()) },
    Export { name: "_sys_nerr", ptr: Ptr(&DATA_SYS_NERR as *const AtomicI32 as *const ()) },
    Export { name: "__badioinfo", ptr: Ptr(&DATA_BADIOINFO as *const _ as *const ()) },
    Export { name: "__pioinfo", ptr: Ptr(&DATA_PIOINFO as *const _ as *const ()) },
    Export { name: "__setlc_active", ptr: Ptr(&DATA_SETLC_ACTIVE as *const AtomicI32 as *const ()) },
    Export { name: "__unguarded_readlc_active", ptr: Ptr(&DATA_UNGUARDED_LC as *const AtomicI32 as *const ()) },
    Export { name: "__CxxFrameHandler", ptr: Ptr(crate::misc::vcruntime140::__CxxFrameHandler3 as *const ()) },
    Export { name: "__CxxFrameHandler2", ptr: Ptr(crate::misc::vcruntime140::__CxxFrameHandler3 as *const ()) },
    Export { name: "__RTCastToVoid", ptr: Ptr(m120_rt_cast_to_void as *const ()) },
    Export { name: "__DestructExceptionObject", ptr: Ptr(m120_destruct_exception_object as *const ()) },
    Export { name: "_CreateFrameInfo", ptr: Ptr(m120_create_frame_info as *const ()) },
    Export { name: "_FindAndUnlinkFrame", ptr: Ptr(m120_find_and_unlink_frame as *const ()) },
    Export { name: "_IsExceptionObjectToBeDestroyed", ptr: Ptr(m120_is_exc_obj_to_be_destroyed as *const ()) },
    Export { name: "?_is_exception_typeof@@YAHAEBVtype_info@@PEAU_EXCEPTION_POINTERS@@@Z", ptr: Ptr(m120_is_exception_typeof as *const ()) },
    Export { name: "??_7exception@std@@6B@", ptr: Ptr(&EXCEPTION_VTABLE as *const _ as *const ()) },
    Export { name: "??_7bad_cast@std@@6B@", ptr: Ptr(&BAD_CAST_VTABLE as *const _ as *const ()) },
    Export { name: "??_7bad_typeid@std@@6B@", ptr: Ptr(&BAD_TYPEID_VTABLE as *const _ as *const ()) },
    Export { name: "??_7__non_rtti_object@std@@6B@", ptr: Ptr(&NON_RTTI_VTABLE as *const _ as *const ()) },
    Export { name: "??0exception@std@@QEAA@XZ", ptr: Ptr(m120_exc_ctor_default as *const ()) },
    Export { name: "??0exception@std@@QEAA@AEBQEBD@Z", ptr: Ptr(m120_exc_ctor_str as *const ()) },
    Export { name: "??0exception@std@@QEAA@AEBQEBDH@Z", ptr: Ptr(m120_exc_ctor_str_nofree as *const ()) },
    Export { name: "??0exception@std@@QEAA@AEBV01@@Z", ptr: Ptr(m120_exc_ctor_copy as *const ()) },
    Export { name: "??1exception@std@@UEAA@XZ", ptr: Ptr(m120_exc_dtor as *const ()) },
    Export { name: "??4exception@std@@QEAAAEAV01@AEBV01@@Z", ptr: Ptr(m120_exc_assign as *const ()) },
    Export { name: "?what@exception@std@@UEBAPEBDXZ", ptr: Ptr(m120_exc_what as *const ()) },
    Export { name: "??0bad_cast@std@@AEAA@PEBQEBD@Z", ptr: Ptr(m120_bad_cast_ctor_pstr as *const ()) },
    Export { name: "??0bad_cast@std@@QEAA@PEBD@Z", ptr: Ptr(m120_bad_cast_ctor_cstr as *const ()) },
    Export { name: "??0bad_cast@std@@QEAA@AEBV01@@Z", ptr: Ptr(m120_bad_cast_ctor_copy as *const ()) },
    Export { name: "??_Fbad_cast@std@@QEAAXXZ", ptr: Ptr(m120_bad_cast_ctor_default as *const ()) },
    Export { name: "??1bad_cast@std@@UEAA@XZ", ptr: Ptr(m120_exc_dtor as *const ()) },
    Export { name: "??4bad_cast@std@@QEAAAEAV01@AEBV01@@Z", ptr: Ptr(m120_exc_assign as *const ()) },
    Export { name: "??0bad_typeid@std@@QEAA@PEBD@Z", ptr: Ptr(m120_bad_typeid_ctor_cstr as *const ()) },
    Export { name: "??0bad_typeid@std@@QEAA@AEBV01@@Z", ptr: Ptr(m120_bad_typeid_ctor_copy as *const ()) },
    Export { name: "??_Fbad_typeid@std@@QEAAXXZ", ptr: Ptr(m120_bad_typeid_ctor_default as *const ()) },
    Export { name: "??1bad_typeid@std@@UEAA@XZ", ptr: Ptr(m120_exc_dtor as *const ()) },
    Export { name: "??4bad_typeid@std@@QEAAAEAV01@AEBV01@@Z", ptr: Ptr(m120_exc_assign as *const ()) },
    Export { name: "??0__non_rtti_object@std@@QEAA@PEBD@Z", ptr: Ptr(m120_non_rtti_ctor_cstr as *const ()) },
    Export { name: "??0__non_rtti_object@std@@QEAA@AEBV01@@Z", ptr: Ptr(m120_non_rtti_ctor_copy as *const ()) },
    Export { name: "??1__non_rtti_object@std@@UEAA@XZ", ptr: Ptr(m120_exc_dtor as *const ()) },
    Export { name: "??4__non_rtti_object@std@@QEAAAEAV01@AEBV01@@Z", ptr: Ptr(m120_exc_assign as *const ()) },
    Export { name: "??1type_info@@UEAA@XZ", ptr: Ptr(m120_type_info_dtor as *const ()) },
    Export { name: "??8type_info@@QEBA_NAEBV0@@Z", ptr: Ptr(m120_type_info_eq as *const ()) },
    Export { name: "??9type_info@@QEBA_NAEBV0@@Z", ptr: Ptr(m120_type_info_ne as *const ()) },
    Export { name: "?before@type_info@@QEBA_NAEBV1@@Z", ptr: Ptr(m120_type_info_before as *const ()) },
    Export { name: "?name@type_info@@QEBAPEBDPEAU__type_info_node@@@Z", ptr: Ptr(m120_type_info_name as *const ()) },
    Export { name: "?_name_internal_method@type_info@@QEBAPEBDPEAU__type_info_node@@@Z", ptr: Ptr(m120_type_info_name as *const ()) },
    Export { name: "?raw_name@type_info@@QEBAPEBDXZ", ptr: Ptr(m120_type_info_raw_name as *const ()) },
    Export { name: "??2@YAPEAX_K@Z", ptr: Ptr(m120_op_new as *const ()) },
    Export { name: "??2@YAPEAX_KHPEBDH@Z", ptr: Ptr(m120_op_new_dbg as *const ()) },
    Export { name: "??3@YAXPEAX@Z", ptr: Ptr(m120_op_delete as *const ()) },
    Export { name: "??_U@YAPEAX_K@Z", ptr: Ptr(m120_op_new as *const ()) },
    Export { name: "??_U@YAPEAX_KHPEBDH@Z", ptr: Ptr(m120_op_new_dbg as *const ()) },
    Export { name: "??_V@YAXPEAX@Z", ptr: Ptr(m120_op_delete as *const ()) },
    Export { name: "?_set_new_handler@@YAP6AH_K@ZP6AH0@Z@Z", ptr: Ptr(m120_set_new_handler as *const ()) },
    Export { name: "?_query_new_handler@@YAP6AH_K@ZXZ", ptr: Ptr(m120_query_new_handler as *const ()) },
    Export { name: "?_set_new_mode@@YAHH@Z", ptr: Ptr(m120_set_new_mode as *const ()) },
    Export { name: "?_query_new_mode@@YAHXZ", ptr: Ptr(m120_query_new_mode as *const ()) },
    Export { name: "?set_new_handler@@YAP6AXXZP6AXXZ@Z", ptr: Ptr(m120_set_std_new_handler as *const ()) },
    Export { name: "?set_terminate@@YAP6AXXZP6AXXZ@Z", ptr: Ptr(m120_set_terminate as *const ()) },
    Export { name: "?set_unexpected@@YAP6AXXZP6AXXZ@Z", ptr: Ptr(m120_set_unexpected as *const ()) },
    Export { name: "?terminate@@YAXXZ", ptr: Ptr(crate::misc::vcruntime140::__std_terminate as *const ()) },
    Export { name: "?unexpected@@YAXXZ", ptr: Ptr(crate::misc::vcruntime140::__std_terminate as *const ()) },
    Export { name: "?_set_se_translator@@YAP6AXIPEAU_EXCEPTION_POINTERS@@@ZP6AXI0@Z@Z", ptr: Ptr(m120_set_se_translator as *const ()) },
    Export { name: "?_invalid_parameter@@YAXPEBG00I_K@Z", ptr: Ptr(m120_invalid_parameter as *const ()) },
    Export { name: "?_open@@YAHPEBDHH@Z", ptr: Ptr(crate::ucrt::stdio::_open as *const ()) },
    Export { name: "?_sopen@@YAHPEBDHHH@Z", ptr: Ptr(crate::ucrt::stdio::_sopen as *const ()) },
    Export { name: "?_wopen@@YAHPEB_WHH@Z", ptr: Ptr(crate::ucrt::stdio::_wopen as *const ()) },
    Export { name: "?_wsopen@@YAHPEB_WHHH@Z", ptr: Ptr(crate::ucrt::stdio::_wsopen as *const ()) },
    Export { name: "?__ExceptionPtrCreate@@YAXPEAX@Z", ptr: Ptr(m120_eptr_create as *const ()) },
    Export { name: "?__ExceptionPtrDestroy@@YAXPEAX@Z", ptr: Ptr(m120_eptr_destroy as *const ()) },
    Export { name: "?__ExceptionPtrCopy@@YAXPEAXPEBX@Z", ptr: Ptr(m120_eptr_copy as *const ()) },
    Export { name: "?__ExceptionPtrAssign@@YAXPEAXPEBX@Z", ptr: Ptr(m120_eptr_assign as *const ()) },
    Export { name: "?__ExceptionPtrCurrentException@@YAXPEAX@Z", ptr: Ptr(m120_eptr_current as *const ()) },
    Export { name: "?__ExceptionPtrRethrow@@YAXPEBX@Z", ptr: Ptr(m120_eptr_rethrow as *const ()) },
    Export { name: "?__ExceptionPtrCopyException@@YAXPEAXPEBX1@Z", ptr: Ptr(m120_eptr_copy_exc as *const ()) },
    Export { name: "?__ExceptionPtrToBool@@YA_NPEBX@Z", ptr: Ptr(m120_eptr_to_bool as *const ()) },
    Export { name: "?__ExceptionPtrCompare@@YA_NPEBX0@Z", ptr: Ptr(m120_eptr_compare as *const ()) },
    Export { name: "?__ExceptionPtrSwap@@YAXPEAX0@Z", ptr: Ptr(m120_eptr_swap as *const ()) },
    Export { name: "?GetCurrentThreadId@platform@details@Concurrency@@YAJXZ", ptr: Ptr(m120_concrt_tid as *const ()) },
    Export { name: "??0_Cancellation_beacon@details@Concurrency@@QEAA@XZ", ptr: Ptr(m120_cancel_beacon_ctor as *const ()) },
    Export { name: "??1_Cancellation_beacon@details@Concurrency@@QEAA@XZ", ptr: Ptr(m120_cancel_beacon_dtor as *const ()) },
    Export { name: "?_Confirm_cancel@_Cancellation_beacon@details@Concurrency@@QEAA_NXZ", ptr: Ptr(m120_cancel_beacon_confirm as *const ()) },
    Export { name: "??0_StructuredTaskCollection@details@Concurrency@@QEAA@PEAV_CancellationTokenState@12@@Z", ptr: Ptr(m120_stc_ctor as *const ()) },
    Export { name: "??1_StructuredTaskCollection@details@Concurrency@@QEAA@XZ", ptr: Ptr(m120_stc_dtor as *const ()) },
    Export { name: "?_Cancel@_StructuredTaskCollection@details@Concurrency@@QEAAXXZ", ptr: Ptr(m120_stc_cancel as *const ()) },
    Export { name: "?_IsCanceling@_StructuredTaskCollection@details@Concurrency@@QEAA_NXZ", ptr: Ptr(m120_stc_is_canceling as *const ()) },
    Export { name: "?_Schedule@_StructuredTaskCollection@details@Concurrency@@QEAAXPEAV_UnrealizedChore@23@@Z", ptr: Ptr(m120_stc_schedule as *const ()) },
    Export { name: "?_Schedule@_StructuredTaskCollection@details@Concurrency@@QEAAXPEAV_UnrealizedChore@23@PEAVlocation@3@@Z", ptr: Ptr(m120_stc_schedule_loc as *const ()) },
    Export { name: "?_RunAndWait@_StructuredTaskCollection@details@Concurrency@@QEAA?AW4_TaskCollectionStatus@23@PEAV_UnrealizedChore@23@@Z", ptr: Ptr(m120_stc_run_and_wait as *const ()) },
    Export { name: "?_CheckTaskCollection@_UnrealizedChore@details@Concurrency@@IEAAXXZ", ptr: Ptr(m120_chore_check as *const ()) },
    Export { name: "setjmp", ptr: Ptr(crate::misc::vcruntime140::__intrinsic_setjmp as *const ()) },
    Export { name: "_setjmp", ptr: Ptr(crate::misc::vcruntime140::__intrinsic_setjmp as *const ()) },
    Export { name: "vprintf", ptr: Ptr(super::crtdll::crt_vprintf as *const ()) },
    Export { name: "vsprintf", ptr: Ptr(super::crtdll::crt_vsprintf as *const ()) },
    Export { name: "vwprintf", ptr: Ptr(super::crtdll::crt_vwprintf as *const ()) },
    Export { name: "vfwprintf", ptr: Ptr(super::crtdll::crt_vfwprintf as *const ()) },
    Export { name: "vswprintf", ptr: Ptr(super::crtdll::crt_vswprintf as *const ()) },
    Export { name: "_vsnwprintf", ptr: Ptr(super::crtdll::crt_vsnwprintf as *const ()) },
    Export { name: "vsscanf", ptr: Ptr(super::crtdll::crt_vsscanf as *const ()) },
    Export { name: "vswscanf", ptr: Ptr(super::crtdll::crt_vswscanf as *const ()) },
    Export { name: "vprintf_s", ptr: Ptr(super::crtdll::crt_vprintf as *const ()) },
    Export { name: "vfprintf_s", ptr: Ptr(crate::msvcrt::vfprintf as *const ()) },
    Export { name: "vwprintf_s", ptr: Ptr(super::crtdll::crt_vwprintf as *const ()) },
    Export { name: "vfwprintf_s", ptr: Ptr(super::crtdll::crt_vfwprintf as *const ()) },
    Export { name: "vsprintf_s", ptr: Ptr(m120_vsprintf_s as *const ()) },
    Export { name: "vswprintf_s", ptr: Ptr(m120_vswprintf_s as *const ()) },
    Export { name: "printf_s", ptr: Ptr(super::crtdll::printf as *const ()) },
    Export { name: "fprintf_s", ptr: Ptr(super::crtdll::fprintf as *const ()) },
    Export { name: "wprintf_s", ptr: Ptr(super::crtdll::wprintf as *const ()) },
    Export { name: "fwprintf_s", ptr: Ptr(super::crtdll::fwprintf as *const ()) },
    Export { name: "gets", ptr: Ptr(super::crtdll::crt_gets as *const ()) },
    Export { name: "gets_s", ptr: Ptr(m120_gets_s as *const ()) },
    Export { name: "getwchar", ptr: Ptr(super::crtdll::crt_fgetwchar as *const ()) },
    Export { name: "putwchar", ptr: Ptr(super::crtdll::crt_fputwchar as *const ()) },
    Export { name: "tmpnam", ptr: Ptr(super::crtdll::crt_tmpnam as *const ()) },
    Export { name: "tmpnam_s", ptr: Ptr(m120_tmpnam_s as *const ()) },
    Export { name: "tmpfile_s", ptr: Ptr(m120_tmpfile_s as *const ()) },
    Export { name: "freopen_s", ptr: Ptr(m120_freopen_s as *const ()) },
    Export { name: "is_wctype", ptr: Ptr(super::crtdll::crt_is_wctype as *const ()) },
    Export { name: "isleadbyte", ptr: Ptr(super::crtdll::crt_isleadbyte as *const ()) },
    Export { name: "_cabs", ptr: Ptr(crtdll_bridge_ptr!(crt_cabs)) },
    Export { name: "_ecvt", ptr: Ptr(crtdll_bridge_ptr!(crt_ecvt)) },
    Export { name: "_fcvt", ptr: Ptr(crtdll_bridge_ptr!(crt_fcvt)) },
    Export { name: "_gcvt", ptr: Ptr(crtdll_bridge_ptr!(crt_gcvt)) },
    Export { name: "_j0", ptr: Ptr(crtdll_bridge_ptr!(crt_j0)) },
    Export { name: "_j1", ptr: Ptr(crtdll_bridge_ptr!(crt_j1)) },
    Export { name: "_jn", ptr: Ptr(crtdll_bridge_ptr!(crt_jn)) },
    Export { name: "_y0", ptr: Ptr(crtdll_bridge_ptr!(crt_y0)) },
    Export { name: "_y1", ptr: Ptr(crtdll_bridge_ptr!(crt_y1)) },
    Export { name: "_yn", ptr: Ptr(crtdll_bridge_ptr!(crt_yn)) },
    Export { name: "_nextafter", ptr: Ptr(crate::ucrt::math::nextafter as *const ()) },
    Export { name: "_wasctime", ptr: Ptr(crate::msvcrt::_wasctime as *const ()) },
    Export { name: "_wasctime_s", ptr: Ptr(crate::msvcrt::_wasctime_s as *const ()) },
    Export { name: "_ctime32", ptr: Ptr(crate::msvcrt::_ctime32 as *const ()) },
    Export { name: "_ctime32_s", ptr: Ptr(crate::msvcrt::_ctime32_s as *const ()) },
    Export { name: "_ctime64", ptr: Ptr(crate::msvcrt::_ctime64 as *const ()) },
    Export { name: "_ctime64_s", ptr: Ptr(crate::msvcrt::_ctime64_s as *const ()) },
    Export { name: "_wctime32", ptr: Ptr(crate::msvcrt::_wctime32 as *const ()) },
    Export { name: "_wctime32_s", ptr: Ptr(crate::msvcrt::_wctime32_s as *const ()) },
    Export { name: "_wctime64", ptr: Ptr(crate::msvcrt::_wctime64 as *const ()) },
    Export { name: "_wctime64_s", ptr: Ptr(crate::msvcrt::_wctime64_s as *const ()) },
    Export { name: "_ftime32", ptr: Ptr(crate::ucrt::time::_ftime32 as *const ()) },
    Export { name: "_ftime32_s", ptr: Ptr(crate::ucrt::time::_ftime32_s as *const ()) },
    Export { name: "_gmtime32_s", ptr: Ptr(crate::ucrt::time::_gmtime32_s as *const ()) },
    Export { name: "_localtime32_s", ptr: Ptr(crate::ucrt::time::_localtime32_s as *const ()) },
    Export { name: "_get_tzname", ptr: Ptr(crate::ucrt::time::_get_tzname as *const ()) },
    Export { name: "_strdate_s", ptr: Ptr(crate::ucrt::time::_strdate_s as *const ()) },
    Export { name: "_wstrdate", ptr: Ptr(crate::ucrt::time::_wstrdate as *const ()) },
    Export { name: "_wstrdate_s", ptr: Ptr(crate::ucrt::time::_wstrdate_s as *const ()) },
    Export { name: "_strtime_s", ptr: Ptr(crate::ucrt::time::_strtime_s as *const ()) },
    Export { name: "_wstrtime", ptr: Ptr(crate::ucrt::time::_wstrtime as *const ()) },
    Export { name: "_wstrtime_s", ptr: Ptr(crate::ucrt::time::_wstrtime_s as *const ()) },
    Export { name: "_strdate", ptr: Ptr(super::crtdll::crt_strdate as *const ()) },
    Export { name: "_strtime", ptr: Ptr(super::crtdll::crt_strtime as *const ()) },
    Export { name: "_strdec", ptr: Ptr(super::crtdll::crt_strdec as *const ()) },
    Export { name: "_strinc", ptr: Ptr(super::crtdll::crt_strinc as *const ()) },
    Export { name: "_strninc", ptr: Ptr(super::crtdll::crt_strninc as *const ()) },
    Export { name: "_strncnt", ptr: Ptr(super::crtdll::crt_strncnt as *const ()) },
    Export { name: "_strnextc", ptr: Ptr(super::crtdll::crt_strnextc as *const ()) },
    Export { name: "_strspnp", ptr: Ptr(super::crtdll::crt_strspnp as *const ()) },
    Export { name: "__wcserror", ptr: Ptr(crate::ucrt::errno::__wcserror as *const ()) },
    Export { name: "__wcserror_s", ptr: Ptr(crate::ucrt::errno::__wcserror_s as *const ()) },
    Export { name: "_strerror", ptr: Ptr(crate::ucrt::errno::_strerror as *const ()) },
    Export { name: "_swab", ptr: Ptr(super::crtdll::crt_swab as *const ()) },
    Export { name: "_lfind", ptr: Ptr(crate::ucrt::convert::_lfind as *const ()) },
    Export { name: "_lsearch", ptr: Ptr(crate::ucrt::convert::_lsearch as *const ()) },
    Export { name: "_beep", ptr: Ptr(super::crtdll::crt_beep as *const ()) },
    Export { name: "_sleep", ptr: Ptr(super::crtdll::crt_sleep as *const ()) },
    Export { name: "_getdrives", ptr: Ptr(crate::ucrt::env::_getdrives as *const ()) },
    Export { name: "_getdrive", ptr: Ptr(crate::ucrt::env::_getdrive as *const ()) },
    Export { name: "_chdrive", ptr: Ptr(crate::ucrt::env::_chdrive as *const ()) },
    Export { name: "_getdcwd", ptr: Ptr(crate::ucrt::env::_getdcwd as *const ()) },
    Export { name: "_getdiskfree", ptr: Ptr(crate::ucrt::env::_getdiskfree as *const ()) },
    Export { name: "_chmod", ptr: Ptr(crate::ucrt::env::_chmod as *const ()) },
    Export { name: "_creat", ptr: Ptr(crate::ucrt::stdio::_creat as *const ()) },
    Export { name: "_umask", ptr: Ptr(crate::ucrt::stdio::_umask as *const ()) },
    Export { name: "_locking", ptr: Ptr(crate::ucrt::stdio::_locking as *const ()) },
    Export { name: "_mktemp", ptr: Ptr(super::crtdll::crt_mktemp as *const ()) },
    Export { name: "_tempnam", ptr: Ptr(super::crtdll::crt_tempnam as *const ()) },
    Export { name: "_rmtmp", ptr: Ptr(super::crtdll::crt_rmtmp as *const ()) },
    Export { name: "_getw", ptr: Ptr(super::crtdll::crt_getw as *const ()) },
    Export { name: "_putw", ptr: Ptr(super::crtdll::crt_putw as *const ()) },
    Export { name: "_fgetchar", ptr: Ptr(super::crtdll::crt_fgetchar as *const ()) },
    Export { name: "_fputchar", ptr: Ptr(super::crtdll::crt_fputchar as *const ()) },
    Export { name: "_fgetwchar", ptr: Ptr(super::crtdll::crt_fgetwchar as *const ()) },
    Export { name: "_fputwchar", ptr: Ptr(super::crtdll::crt_fputwchar as *const ()) },
    Export { name: "_filbuf", ptr: Ptr(super::crtdll::crt_filbuf as *const ()) },
    Export { name: "_flsbuf", ptr: Ptr(super::crtdll::crt_flsbuf as *const ()) },
    Export { name: "_putch", ptr: Ptr(super::crtdll::crt_putch as *const ()) },
    Export { name: "_getche", ptr: Ptr(super::crtdll::crt_getche as *const ()) },
    Export { name: "_ungetch", ptr: Ptr(super::crtdll::crt_ungetch as *const ()) },
    Export { name: "_matherr", ptr: Ptr(super::crtdll::crt_matherr as *const ()) },
    Export { name: "_heapset", ptr: Ptr(super::crtdll::crt_heapset as *const ()) },
    Export { name: "_seterrormode", ptr: Ptr(super::crtdll::crt_seterrormode as *const ()) },
    Export { name: "_loaddll", ptr: Ptr(super::crtdll::crt_loaddll as *const ()) },
    Export { name: "_unloaddll", ptr: Ptr(super::crtdll::crt_unloaddll as *const ()) },
    Export { name: "_getdllprocaddr", ptr: Ptr(super::crtdll::crt_getdllprocaddr as *const ()) },
    Export { name: "_searchenv", ptr: Ptr(crate::ucrt::env::_searchenv as *const ()) },
    Export { name: "_findfirst32", ptr: Ptr(crate::ucrt::env::_findfirst32 as *const ()) },
    Export { name: "_findnext32", ptr: Ptr(crate::ucrt::env::_findnext32 as *const ()) },
    Export { name: "_wgetdcwd", ptr: Ptr(crate::ucrt::env::_wgetdcwd as *const ()) },
    Export { name: "_findfirst64i32", ptr: Ptr(crate::ucrt::env::_findfirst64i32 as *const ()) },
    Export { name: "_findfirst64", ptr: Ptr(crate::ucrt::env::_findfirst64 as *const ()) },
    Export { name: "_findnext64i32", ptr: Ptr(crate::ucrt::env::_findnext64i32 as *const ()) },
    Export { name: "_findnext64", ptr: Ptr(crate::ucrt::env::_findnext64 as *const ()) },
    Export { name: "_wfindfirst32", ptr: Ptr(crate::ucrt::env::_wfindfirst32 as *const ()) },
    Export { name: "_wfindfirst64i32", ptr: Ptr(crate::ucrt::env::_wfindfirst64i32 as *const ()) },
    Export { name: "_wfindfirst64", ptr: Ptr(crate::ucrt::env::_wfindfirst64 as *const ()) },
    Export { name: "_wfindnext32", ptr: Ptr(crate::ucrt::env::_wfindnext32 as *const ()) },
    Export { name: "_wfindnext64i32", ptr: Ptr(crate::ucrt::env::_wfindnext64i32 as *const ()) },
    Export { name: "_wfindnext64", ptr: Ptr(crate::ucrt::env::_wfindnext64 as *const ()) },
    Export { name: "_wdupenv_s", ptr: Ptr(crate::ucrt::env::_wdupenv_s as *const ()) },
    Export { name: "_wsplitpath", ptr: Ptr(crate::ucrt::env::_wsplitpath as *const ()) },
    Export { name: "_fclose_nolock", ptr: Ptr(crate::ucrt::stdio::_fclose_nolock as *const ()) },
    Export { name: "_ungetwc_nolock", ptr: Ptr(crate::ucrt::stdio::_ungetwc_nolock as *const ()) },
    Export { name: "_wchmod", ptr: Ptr(crate::ucrt::env::_wchmod as *const ()) },
    Export { name: "_wsearchenv", ptr: Ptr(crate::ucrt::env::_wsearchenv as *const ()) },
    Export { name: "_wsearchenv_s", ptr: Ptr(crate::ucrt::env::_wsearchenv_s as *const ()) },
    Export { name: "_searchenv_s", ptr: Ptr(crate::ucrt::env::_searchenv_s as *const ()) },
    Export { name: "_findclose", ptr: Ptr(crate::ucrt::env::_findclose as *const ()) },
    Export { name: "_utime32", ptr: Ptr(crate::ucrt::stdio::_utime32 as *const ()) },
    Export { name: "_utime64", ptr: Ptr(crate::ucrt::stdio::_utime64 as *const ()) },
    Export { name: "_futime32", ptr: Ptr(crate::ucrt::stdio::_futime32 as *const ()) },
    Export { name: "_futime64", ptr: Ptr(crate::ucrt::stdio::_futime64 as *const ()) },
    Export { name: "_wutime32", ptr: Ptr(crate::ucrt::stdio::_wutime32 as *const ()) },
    Export { name: "_wutime64", ptr: Ptr(crate::ucrt::stdio::_wutime64 as *const ()) },
    Export { name: "_cwait", ptr: Ptr(super::crtdll::crt_cwait as *const ()) },
    Export { name: "_spawnv", ptr: Ptr(super::crtdll::crt_spawn_nosup as *const ()) },
    Export { name: "_spawnve", ptr: Ptr(super::crtdll::crt_spawn_nosup as *const ()) },
    Export { name: "_spawnvp", ptr: Ptr(super::crtdll::crt_spawn_nosup as *const ()) },
    Export { name: "_spawnvpe", ptr: Ptr(super::crtdll::crt_spawn_nosup as *const ()) },
    Export { name: "_execv", ptr: Ptr(super::crtdll::crt_exec_nosup as *const ()) },
    Export { name: "_execve", ptr: Ptr(super::crtdll::crt_exec_nosup as *const ()) },
    Export { name: "_execvp", ptr: Ptr(super::crtdll::crt_exec_nosup as *const ()) },
    Export { name: "_execvpe", ptr: Ptr(super::crtdll::crt_exec_nosup as *const ()) },
    Export { name: "_Cbuild", ptr: Ptr(crate::bridge_entry!(m120_cbuild)) },
    Export { name: "_LCbuild", ptr: Ptr(crate::bridge_entry!(m120_cbuild)) },
    Export { name: "_FCbuild", ptr: Ptr(crate::bridge_entry!(m120_fcbuild)) },
    Export { name: "creal", ptr: Ptr(crate::bridge_entry!(m120_creal)) },
    Export { name: "crealf", ptr: Ptr(crate::bridge_entry!(m120_crealf)) },
    Export { name: "cimag", ptr: Ptr(crate::bridge_entry!(m120_cimag)) },
    Export { name: "cimagf", ptr: Ptr(crate::bridge_entry!(m120_cimagf)) },
    Export { name: "carg", ptr: Ptr(crate::bridge_entry!(m120_carg)) },
    Export { name: "cargf", ptr: Ptr(crate::bridge_entry!(m120_cargf)) },
    Export { name: "cexp", ptr: Ptr(crate::bridge_entry!(m120_cexp)) },
    Export { name: "_chgsignf", ptr: Ptr(crate::bridge_entry!(m120_chgsignf)) },
    Export { name: "acoshf", ptr: Ptr(crate::bridge_entry!(m120_acoshf)) },
    Export { name: "asinhf", ptr: Ptr(crate::bridge_entry!(m120_asinhf)) },
    Export { name: "atanhf", ptr: Ptr(crate::bridge_entry!(m120_atanhf)) },
    Export { name: "erff", ptr: Ptr(crate::bridge_entry!(m120_erff)) },
    Export { name: "erfcf", ptr: Ptr(crate::bridge_entry!(m120_erfcf)) },
    Export { name: "lgammaf", ptr: Ptr(crate::bridge_entry!(m120_lgammaf)) },
    Export { name: "tgammaf", ptr: Ptr(crate::bridge_entry!(m120_tgammaf)) },
    Export { name: "fdimf", ptr: Ptr(crate::bridge_entry!(m120_fdimf)) },
    Export { name: "logbf", ptr: Ptr(crate::bridge_entry!(m120_logbf)) },
    Export { name: "nexttoward", ptr: Ptr(crate::ucrt::math::nextafter as *const ()) },
    Export { name: "nexttowardf", ptr: Ptr(crate::bridge_entry!(m120_nexttowardf)) },
    Export { name: "nexttowardl", ptr: Ptr(crate::ucrt::math::nextafter as *const ()) },
    Export { name: "remquo", ptr: Ptr(crate::bridge_entry!(m120_remquo)) },
    Export { name: "remquof", ptr: Ptr(crate::bridge_entry!(m120_remquof)) },
    Export { name: "remquol", ptr: Ptr(crate::bridge_entry!(m120_remquo)) },
    Export { name: "scalbln", ptr: Ptr(crate::bridge_entry!(m120_scalbln)) },
    Export { name: "scalblnf", ptr: Ptr(crate::bridge_entry!(m120_scalblnf)) },
    Export { name: "scalblnl", ptr: Ptr(crate::bridge_entry!(m120_scalbln)) },
    Export { name: "acoshl", ptr: Ptr(crate::ucrt::math::acosh as *const ()) },
    Export { name: "asinhl", ptr: Ptr(crate::ucrt::math::asinh as *const ()) },
    Export { name: "atanhl", ptr: Ptr(crate::ucrt::math::atanh as *const ()) },
    Export { name: "cbrtl", ptr: Ptr(crate::ucrt::math::cbrt as *const ()) },
    Export { name: "copysignl", ptr: Ptr(crate::ucrt::math::copysign as *const ()) },
    Export { name: "erfl", ptr: Ptr(crate::ucrt::math::erf as *const ()) },
    Export { name: "erfcl", ptr: Ptr(crate::ucrt::math::erfc as *const ()) },
    Export { name: "exp2l", ptr: Ptr(crate::ucrt::math::exp2 as *const ()) },
    Export { name: "expm1l", ptr: Ptr(crate::ucrt::math::expm1 as *const ()) },
    Export { name: "fdiml", ptr: Ptr(crate::ucrt::math::fdim as *const ()) },
    Export { name: "fmal", ptr: Ptr(crate::ucrt::math::fma as *const ()) },
    Export { name: "fmaxl", ptr: Ptr(crate::ucrt::math::fmax as *const ()) },
    Export { name: "fminl", ptr: Ptr(crate::ucrt::math::fmin as *const ()) },
    Export { name: "ilogbl", ptr: Ptr(crate::ucrt::math::ilogb as *const ()) },
    Export { name: "lgammal", ptr: Ptr(crate::ucrt::math::lgamma as *const ()) },
    Export { name: "llrintl", ptr: Ptr(crate::ucrt::math::llrint as *const ()) },
    Export { name: "llroundl", ptr: Ptr(crate::ucrt::math::llround as *const ()) },
    Export { name: "log1pl", ptr: Ptr(crate::ucrt::math::log1p as *const ()) },
    Export { name: "log2l", ptr: Ptr(crate::ucrt::math::log2 as *const ()) },
    Export { name: "logbl", ptr: Ptr(crate::ucrt::math::logb as *const ()) },
    Export { name: "lrintl", ptr: Ptr(crate::ucrt::math::lrint as *const ()) },
    Export { name: "lroundl", ptr: Ptr(crate::ucrt::math::lround as *const ()) },
    Export { name: "nanl", ptr: Ptr(crate::ucrt::math::nan as *const ()) },
    Export { name: "nearbyintl", ptr: Ptr(crate::ucrt::math::nearbyint as *const ()) },
    Export { name: "nextafterl", ptr: Ptr(crate::ucrt::math::nextafter as *const ()) },
    Export { name: "remainderl", ptr: Ptr(crate::ucrt::math::remainder as *const ()) },
    Export { name: "rintl", ptr: Ptr(crate::ucrt::math::rint as *const ()) },
    Export { name: "roundl", ptr: Ptr(crate::ucrt::math::round as *const ()) },
    Export { name: "scalbnl", ptr: Ptr(crate::ucrt::math::scalbn as *const ()) },
    Export { name: "tgammal", ptr: Ptr(crate::ucrt::math::tgamma as *const ()) },
    Export { name: "truncl", ptr: Ptr(crate::ucrt::math::trunc as *const ()) },
    Export { name: "imaxdiv", ptr: Ptr(m120_imaxdiv as *const ()) },
    Export { name: "fegetexceptflag", ptr: Ptr(m120_fegetexceptflag as *const ()) },
    Export { name: "fesetexceptflag", ptr: Ptr(m120_fesetexceptflag as *const ()) },
    Export { name: "feraiseexcept", ptr: Ptr(m120_feraiseexcept as *const ()) },
    Export { name: "feupdateenv", ptr: Ptr(m120_feupdateenv as *const ()) },

    // Forwarded `concrt140` Concurrency exports (143 entries)
    Export { name: "??0?$_SpinWait@$00@details@Concurrency@@QEAA@P6AXXZ@Z", ptr: Ptr(cc_000 as *const ()) },
    Export { name: "??0?$_SpinWait@$0A@@details@Concurrency@@QEAA@P6AXXZ@Z", ptr: Ptr(cc_001 as *const ()) },
    Export { name: "??0SchedulerPolicy@Concurrency@@QEAA@_KZZ", ptr: Ptr(cc_002 as *const ()) },
    Export { name: "??0SchedulerPolicy@Concurrency@@QEAA@AEBV01@@Z", ptr: Ptr(cc_003 as *const ()) },
    Export { name: "??0SchedulerPolicy@Concurrency@@QEAA@XZ", ptr: Ptr(cc_004 as *const ()) },
    Export { name: "??0_Condition_variable@details@Concurrency@@QEAA@XZ", ptr: Ptr(cc_005 as *const ()) },
    Export { name: "??0_NonReentrantBlockingLock@details@Concurrency@@QEAA@XZ", ptr: Ptr(cc_006 as *const ()) },
    Export { name: "??0_NonReentrantPPLLock@details@Concurrency@@QEAA@XZ", ptr: Ptr(cc_007 as *const ()) },
    Export { name: "??0_ReaderWriterLock@details@Concurrency@@QEAA@XZ", ptr: Ptr(cc_008 as *const ()) },
    Export { name: "??0_ReentrantBlockingLock@details@Concurrency@@QEAA@XZ", ptr: Ptr(cc_009 as *const ()) },
    Export { name: "??0_ReentrantPPLLock@details@Concurrency@@QEAA@XZ", ptr: Ptr(cc_010 as *const ()) },
    Export { name: "??0_Scheduler@details@Concurrency@@QEAA@PEAVScheduler@2@@Z", ptr: Ptr(cc_011 as *const ()) },
    Export { name: "??0_Scoped_lock@_NonReentrantPPLLock@details@Concurrency@@QEAA@AEAV123@@Z", ptr: Ptr(cc_012 as *const ()) },
    Export { name: "??0_Scoped_lock@_ReentrantPPLLock@details@Concurrency@@QEAA@AEAV123@@Z", ptr: Ptr(cc_013 as *const ()) },
    Export { name: "??0_Timer@details@Concurrency@@IEAA@I_N@Z", ptr: Ptr(cc_014 as *const ()) },
    Export { name: "??0critical_section@Concurrency@@QEAA@XZ", ptr: Ptr(cc_015 as *const ()) },
    Export { name: "??0event@Concurrency@@QEAA@XZ", ptr: Ptr(cc_016 as *const ()) },
    Export { name: "??0improper_lock@Concurrency@@QEAA@PEBD@Z", ptr: Ptr(cc_017 as *const ()) },
    Export { name: "??0improper_lock@Concurrency@@QEAA@XZ", ptr: Ptr(cc_018 as *const ()) },
    Export { name: "??0improper_scheduler_attach@Concurrency@@QEAA@PEBD@Z", ptr: Ptr(cc_019 as *const ()) },
    Export { name: "??0improper_scheduler_attach@Concurrency@@QEAA@XZ", ptr: Ptr(cc_020 as *const ()) },
    Export { name: "??0improper_scheduler_detach@Concurrency@@QEAA@PEBD@Z", ptr: Ptr(cc_021 as *const ()) },
    Export { name: "??0improper_scheduler_detach@Concurrency@@QEAA@XZ", ptr: Ptr(cc_022 as *const ()) },
    Export { name: "??0invalid_multiple_scheduling@Concurrency@@QEAA@PEBD@Z", ptr: Ptr(cc_023 as *const ()) },
    Export { name: "??0invalid_multiple_scheduling@Concurrency@@QEAA@XZ", ptr: Ptr(cc_024 as *const ()) },
    Export { name: "??0invalid_scheduler_policy_key@Concurrency@@QEAA@PEBD@Z", ptr: Ptr(cc_025 as *const ()) },
    Export { name: "??0invalid_scheduler_policy_key@Concurrency@@QEAA@XZ", ptr: Ptr(cc_026 as *const ()) },
    Export { name: "??0invalid_scheduler_policy_thread_specification@Concurrency@@QEAA@PEBD@Z", ptr: Ptr(cc_027 as *const ()) },
    Export { name: "??0invalid_scheduler_policy_thread_specification@Concurrency@@QEAA@XZ", ptr: Ptr(cc_028 as *const ()) },
    Export { name: "??0invalid_scheduler_policy_value@Concurrency@@QEAA@PEBD@Z", ptr: Ptr(cc_029 as *const ()) },
    Export { name: "??0invalid_scheduler_policy_value@Concurrency@@QEAA@XZ", ptr: Ptr(cc_030 as *const ()) },
    Export { name: "??0missing_wait@Concurrency@@QEAA@PEBD@Z", ptr: Ptr(cc_031 as *const ()) },
    Export { name: "??0missing_wait@Concurrency@@QEAA@XZ", ptr: Ptr(cc_032 as *const ()) },
    Export { name: "??0reader_writer_lock@Concurrency@@QEAA@XZ", ptr: Ptr(cc_033 as *const ()) },
    Export { name: "??0scheduler_resource_allocation_error@Concurrency@@QEAA@J@Z", ptr: Ptr(cc_034 as *const ()) },
    Export { name: "??0scheduler_resource_allocation_error@Concurrency@@QEAA@PEBDJ@Z", ptr: Ptr(cc_035 as *const ()) },
    Export { name: "??0scoped_lock@critical_section@Concurrency@@QEAA@AEAV12@@Z", ptr: Ptr(cc_036 as *const ()) },
    Export { name: "??0scoped_lock@reader_writer_lock@Concurrency@@QEAA@AEAV12@@Z", ptr: Ptr(cc_037 as *const ()) },
    Export { name: "??0scoped_lock_read@reader_writer_lock@Concurrency@@QEAA@AEAV12@@Z", ptr: Ptr(cc_038 as *const ()) },
    Export { name: "??1SchedulerPolicy@Concurrency@@QEAA@XZ", ptr: Ptr(cc_039 as *const ()) },
    Export { name: "??1_Condition_variable@details@Concurrency@@QEAA@XZ", ptr: Ptr(cc_040 as *const ()) },
    Export { name: "??1_NonReentrantBlockingLock@details@Concurrency@@QEAA@XZ", ptr: Ptr(cc_041 as *const ()) },
    Export { name: "??1_ReentrantBlockingLock@details@Concurrency@@QEAA@XZ", ptr: Ptr(cc_042 as *const ()) },
    Export { name: "??1_Scoped_lock@_NonReentrantPPLLock@details@Concurrency@@QEAA@XZ", ptr: Ptr(cc_043 as *const ()) },
    Export { name: "??1_Scoped_lock@_ReentrantPPLLock@details@Concurrency@@QEAA@XZ", ptr: Ptr(cc_044 as *const ()) },
    Export { name: "??1_Timer@details@Concurrency@@MEAA@XZ", ptr: Ptr(cc_045 as *const ()) },
    Export { name: "??1critical_section@Concurrency@@QEAA@XZ", ptr: Ptr(cc_046 as *const ()) },
    Export { name: "??1event@Concurrency@@QEAA@XZ", ptr: Ptr(cc_047 as *const ()) },
    Export { name: "??1reader_writer_lock@Concurrency@@QEAA@XZ", ptr: Ptr(cc_048 as *const ()) },
    Export { name: "??1scoped_lock@critical_section@Concurrency@@QEAA@XZ", ptr: Ptr(cc_049 as *const ()) },
    Export { name: "??1scoped_lock@reader_writer_lock@Concurrency@@QEAA@XZ", ptr: Ptr(cc_050 as *const ()) },
    Export { name: "??1scoped_lock_read@reader_writer_lock@Concurrency@@QEAA@XZ", ptr: Ptr(cc_051 as *const ()) },
    Export { name: "??4SchedulerPolicy@Concurrency@@QEAAAEAV01@AEBV01@@Z", ptr: Ptr(cc_052 as *const ()) },
    Export { name: "??_F?$_SpinWait@$00@details@Concurrency@@QEAAXXZ", ptr: Ptr(cc_053 as *const ()) },
    Export { name: "??_F?$_SpinWait@$0A@@details@Concurrency@@QEAAXXZ", ptr: Ptr(cc_054 as *const ()) },
    Export { name: "??_F_Scheduler@details@Concurrency@@QEAAXXZ", ptr: Ptr(cc_055 as *const ()) },
    Export { name: "?Alloc@Concurrency@@YAPEAX_K@Z", ptr: Ptr(cc_056 as *const ()) },
    Export { name: "?Block@Context@Concurrency@@SAXXZ", ptr: Ptr(cc_057 as *const ()) },
    Export { name: "?Create@CurrentScheduler@Concurrency@@SAXAEBVSchedulerPolicy@2@@Z", ptr: Ptr(cc_058 as *const ()) },
    Export { name: "?Create@Scheduler@Concurrency@@SAPEAV12@AEBVSchedulerPolicy@2@@Z", ptr: Ptr(cc_059 as *const ()) },
    Export { name: "?CreateScheduleGroup@CurrentScheduler@Concurrency@@SAPEAVScheduleGroup@2@AEAVlocation@2@@Z", ptr: Ptr(cc_060 as *const ()) },
    Export { name: "?CreateScheduleGroup@CurrentScheduler@Concurrency@@SAPEAVScheduleGroup@2@XZ", ptr: Ptr(cc_061 as *const ()) },
    Export { name: "?CurrentContext@Context@Concurrency@@SAPEAV12@XZ", ptr: Ptr(cc_062 as *const ()) },
    Export { name: "?Detach@CurrentScheduler@Concurrency@@SAXXZ", ptr: Ptr(cc_063 as *const ()) },
    Export { name: "?Free@Concurrency@@YAXPEAX@Z", ptr: Ptr(cc_064 as *const ()) },
    Export { name: "?Get@CurrentScheduler@Concurrency@@SAPEAVScheduler@2@XZ", ptr: Ptr(cc_065 as *const ()) },
    Export { name: "?GetNumberOfVirtualProcessors@CurrentScheduler@Concurrency@@SAIXZ", ptr: Ptr(cc_066 as *const ()) },
    Export { name: "?GetPolicy@CurrentScheduler@Concurrency@@SA?AVSchedulerPolicy@2@XZ", ptr: Ptr(cc_067 as *const ()) },
    Export { name: "?GetPolicyValue@SchedulerPolicy@Concurrency@@QEBAIW4PolicyElementKey@2@@Z", ptr: Ptr(cc_068 as *const ()) },
    Export { name: "?Id@Context@Concurrency@@SAIXZ", ptr: Ptr(cc_069 as *const ()) },
    Export { name: "?Id@CurrentScheduler@Concurrency@@SAIXZ", ptr: Ptr(cc_070 as *const ()) },
    Export { name: "?IsAvailableLocation@CurrentScheduler@Concurrency@@SA_NAEBVlocation@2@@Z", ptr: Ptr(cc_071 as *const ()) },
    Export { name: "?IsCurrentTaskCollectionCanceling@Context@Concurrency@@SA_NXZ", ptr: Ptr(cc_072 as *const ()) },
    Export { name: "?Oversubscribe@Context@Concurrency@@SAX_N@Z", ptr: Ptr(cc_073 as *const ()) },
    Export { name: "?RegisterShutdownEvent@CurrentScheduler@Concurrency@@SAXPEAX@Z", ptr: Ptr(cc_074 as *const ()) },
    Export { name: "?ResetDefaultSchedulerPolicy@Scheduler@Concurrency@@SAXXZ", ptr: Ptr(cc_075 as *const ()) },
    Export { name: "?ScheduleGroupId@Context@Concurrency@@SAIXZ", ptr: Ptr(cc_076 as *const ()) },
    Export { name: "?ScheduleTask@CurrentScheduler@Concurrency@@SAXP6AXPEAX@Z0@Z", ptr: Ptr(cc_077 as *const ()) },
    Export { name: "?ScheduleTask@CurrentScheduler@Concurrency@@SAXP6AXPEAX@Z0AEAVlocation@2@@Z", ptr: Ptr(cc_078 as *const ()) },
    Export { name: "?SetConcurrencyLimits@SchedulerPolicy@Concurrency@@QEAAXII@Z", ptr: Ptr(cc_079 as *const ()) },
    Export { name: "?SetDefaultSchedulerPolicy@Scheduler@Concurrency@@SAXAEBVSchedulerPolicy@2@@Z", ptr: Ptr(cc_080 as *const ()) },
    Export { name: "?SetPolicyValue@SchedulerPolicy@Concurrency@@QEAAIW4PolicyElementKey@2@I@Z", ptr: Ptr(cc_081 as *const ()) },
    Export { name: "?VirtualProcessorId@Context@Concurrency@@SAIXZ", ptr: Ptr(cc_082 as *const ()) },
    Export { name: "?Yield@Context@Concurrency@@SAXXZ", ptr: Ptr(cc_083 as *const ()) },
    Export { name: "?_Acquire@_NonReentrantBlockingLock@details@Concurrency@@QEAAXXZ", ptr: Ptr(cc_084 as *const ()) },
    Export { name: "?_Acquire@_NonReentrantPPLLock@details@Concurrency@@QEAAXPEAX@Z", ptr: Ptr(cc_085 as *const ()) },
    Export { name: "?_Acquire@_ReentrantBlockingLock@details@Concurrency@@QEAAXXZ", ptr: Ptr(cc_086 as *const ()) },
    Export { name: "?_Acquire@_ReentrantPPLLock@details@Concurrency@@QEAAXPEAX@Z", ptr: Ptr(cc_087 as *const ()) },
    Export { name: "?_CurrentContext@_Context@details@Concurrency@@SA?AV123@XZ", ptr: Ptr(cc_088 as *const ()) },
    Export { name: "?_DoYield@?$_SpinWait@$00@details@Concurrency@@IEAAXXZ", ptr: Ptr(cc_089 as *const ()) },
    Export { name: "?_DoYield@?$_SpinWait@$0A@@details@Concurrency@@IEAAXXZ", ptr: Ptr(cc_090 as *const ()) },
    Export { name: "?_Get@_CurrentScheduler@details@Concurrency@@SA?AV_Scheduler@23@XZ", ptr: Ptr(cc_091 as *const ()) },
    Export { name: "?_GetConcurrency@details@Concurrency@@YAIXZ", ptr: Ptr(cc_092 as *const ()) },
    Export { name: "?_GetNumberOfVirtualProcessors@_CurrentScheduler@details@Concurrency@@SAIXZ", ptr: Ptr(cc_093 as *const ()) },
    Export { name: "?_GetScheduler@_Scheduler@details@Concurrency@@QEAAPEAVScheduler@3@XZ", ptr: Ptr(cc_094 as *const ()) },
    Export { name: "?_Id@_CurrentScheduler@details@Concurrency@@SAIXZ", ptr: Ptr(cc_095 as *const ()) },
    Export { name: "?_IsSynchronouslyBlocked@_Context@details@Concurrency@@QEBA_NXZ", ptr: Ptr(cc_096 as *const ()) },
    Export { name: "?_NumberOfSpins@?$_SpinWait@$00@details@Concurrency@@IEAAKXZ", ptr: Ptr(cc_097 as *const ()) },
    Export { name: "?_NumberOfSpins@?$_SpinWait@$0A@@details@Concurrency@@IEAAKXZ", ptr: Ptr(cc_098 as *const ()) },
    Export { name: "?_Reference@_Scheduler@details@Concurrency@@QEAAIXZ", ptr: Ptr(cc_099 as *const ()) },
    Export { name: "?_Release@_NonReentrantBlockingLock@details@Concurrency@@QEAAXXZ", ptr: Ptr(cc_100 as *const ()) },
    Export { name: "?_Release@_NonReentrantPPLLock@details@Concurrency@@QEAAXXZ", ptr: Ptr(cc_101 as *const ()) },
    Export { name: "?_Release@_ReentrantBlockingLock@details@Concurrency@@QEAAXXZ", ptr: Ptr(cc_102 as *const ()) },
    Export { name: "?_Release@_ReentrantPPLLock@details@Concurrency@@QEAAXXZ", ptr: Ptr(cc_103 as *const ()) },
    Export { name: "?_Release@_Scheduler@details@Concurrency@@QEAAIXZ", ptr: Ptr(cc_104 as *const ()) },
    Export { name: "?_Reset@?$_SpinWait@$00@details@Concurrency@@IEAAXXZ", ptr: Ptr(cc_105 as *const ()) },
    Export { name: "?_Reset@?$_SpinWait@$0A@@details@Concurrency@@IEAAXXZ", ptr: Ptr(cc_106 as *const ()) },
    Export { name: "?_ScheduleTask@_CurrentScheduler@details@Concurrency@@SAXP6AXPEAX@Z0@Z", ptr: Ptr(cc_107 as *const ()) },
    Export { name: "?_SetSpinCount@?$_SpinWait@$00@details@Concurrency@@QEAAXI@Z", ptr: Ptr(cc_108 as *const ()) },
    Export { name: "?_SetSpinCount@?$_SpinWait@$0A@@details@Concurrency@@QEAAXI@Z", ptr: Ptr(cc_109 as *const ()) },
    Export { name: "?_ShouldSpinAgain@?$_SpinWait@$00@details@Concurrency@@IEAA_NXZ", ptr: Ptr(cc_110 as *const ()) },
    Export { name: "?_ShouldSpinAgain@?$_SpinWait@$0A@@details@Concurrency@@IEAA_NXZ", ptr: Ptr(cc_111 as *const ()) },
    Export { name: "?_SpinOnce@?$_SpinWait@$00@details@Concurrency@@QEAA_NXZ", ptr: Ptr(cc_112 as *const ()) },
    Export { name: "?_SpinOnce@?$_SpinWait@$0A@@details@Concurrency@@QEAA_NXZ", ptr: Ptr(cc_113 as *const ()) },
    Export { name: "?_SpinYield@Context@Concurrency@@SAXXZ", ptr: Ptr(cc_114 as *const ()) },
    Export { name: "?_Start@_Timer@details@Concurrency@@IEAAXXZ", ptr: Ptr(cc_115 as *const ()) },
    Export { name: "?_Stop@_Timer@details@Concurrency@@IEAAXXZ", ptr: Ptr(cc_116 as *const ()) },
    Export { name: "?_Trace_agents@Concurrency@@YAXW4Agents_EventType@1@_JZZ", ptr: Ptr(cc_117 as *const ()) },
    Export { name: "?_Trace_ppl_function@Concurrency@@YAXAEBU_GUID@@EW4ConcRT_EventType@1@@Z", ptr: Ptr(cc_118 as *const ()) },
    Export { name: "?_TryAcquire@_NonReentrantBlockingLock@details@Concurrency@@QEAA_NXZ", ptr: Ptr(cc_119 as *const ()) },
    Export { name: "?_TryAcquire@_ReentrantBlockingLock@details@Concurrency@@QEAA_NXZ", ptr: Ptr(cc_120 as *const ()) },
    Export { name: "?_Value@_SpinCount@details@Concurrency@@SAIXZ", ptr: Ptr(cc_121 as *const ()) },
    Export { name: "?_Yield@_Context@details@Concurrency@@SAXXZ", ptr: Ptr(cc_122 as *const ()) },
    Export { name: "?get_error_code@scheduler_resource_allocation_error@Concurrency@@QEBAJXZ", ptr: Ptr(cc_123 as *const ()) },
    Export { name: "?lock@critical_section@Concurrency@@QEAAXXZ", ptr: Ptr(cc_124 as *const ()) },
    Export { name: "?lock@reader_writer_lock@Concurrency@@QEAAXXZ", ptr: Ptr(cc_125 as *const ()) },
    Export { name: "?lock_read@reader_writer_lock@Concurrency@@QEAAXXZ", ptr: Ptr(cc_126 as *const ()) },
    Export { name: "?native_handle@critical_section@Concurrency@@QEAAAEAV12@XZ", ptr: Ptr(cc_127 as *const ()) },
    Export { name: "?notify_all@_Condition_variable@details@Concurrency@@QEAAXXZ", ptr: Ptr(cc_128 as *const ()) },
    Export { name: "?notify_one@_Condition_variable@details@Concurrency@@QEAAXXZ", ptr: Ptr(cc_129 as *const ()) },
    Export { name: "?reset@event@Concurrency@@QEAAXXZ", ptr: Ptr(cc_130 as *const ()) },
    Export { name: "?set@event@Concurrency@@QEAAXXZ", ptr: Ptr(cc_131 as *const ()) },
    Export { name: "?try_lock@critical_section@Concurrency@@QEAA_NXZ", ptr: Ptr(cc_132 as *const ()) },
    Export { name: "?try_lock@reader_writer_lock@Concurrency@@QEAA_NXZ", ptr: Ptr(cc_133 as *const ()) },
    Export { name: "?try_lock_for@critical_section@Concurrency@@QEAA_NI@Z", ptr: Ptr(cc_134 as *const ()) },
    Export { name: "?try_lock_read@reader_writer_lock@Concurrency@@QEAA_NXZ", ptr: Ptr(cc_135 as *const ()) },
    Export { name: "?unlock@critical_section@Concurrency@@QEAAXXZ", ptr: Ptr(cc_136 as *const ()) },
    Export { name: "?unlock@reader_writer_lock@Concurrency@@QEAAXXZ", ptr: Ptr(cc_137 as *const ()) },
    Export { name: "?wait@Concurrency@@YAXI@Z", ptr: Ptr(cc_138 as *const ()) },
    Export { name: "?wait@_Condition_variable@details@Concurrency@@QEAAXAEAVcritical_section@3@@Z", ptr: Ptr(cc_139 as *const ()) },
    Export { name: "?wait@event@Concurrency@@QEAA_KI@Z", ptr: Ptr(cc_140 as *const ()) },
    Export { name: "?wait_for@_Condition_variable@details@Concurrency@@QEAA_NAEAVcritical_section@3@I@Z", ptr: Ptr(cc_141 as *const ()) },
    Export { name: "?wait_for_multiple@event@Concurrency@@SA_KPEAPEAV12@_K_NI@Z", ptr: Ptr(cc_142 as *const ()) },

    // Direct forwards to `ucrt`, `msvcrt`, `vcruntime140`, `crtdll`, `msvcm80` (668 entries)
    Export { name: "__uncaught_exception", ptr: Ptr(crate::misc::vcruntime140::__uncaught_exception as *const ()) },
    Export { name: "_CxxThrowException", ptr: Ptr(crate::ucrt::runtime::_CxxThrowException as *const ()) },
    Export { name: "_Getdays", ptr: Ptr(crate::ucrt::time::_Getdays as *const ()) },
    Export { name: "_Getmonths", ptr: Ptr(crate::ucrt::time::_Getmonths as *const ()) },
    Export { name: "_Gettnames", ptr: Ptr(crate::ucrt::time::_Gettnames as *const ()) },
    Export { name: "_Strftime", ptr: Ptr(crate::ucrt::time::_Strftime as *const ()) },
    Export { name: "_W_Getdays", ptr: Ptr(crate::ucrt::time::_W_Getdays as *const ()) },
    Export { name: "_W_Getmonths", ptr: Ptr(crate::ucrt::time::_W_Getmonths as *const ()) },
    Export { name: "_W_Gettnames", ptr: Ptr(crate::ucrt::time::_W_Gettnames as *const ()) },
    Export { name: "_Wcsftime", ptr: Ptr(crate::ucrt::time::_Wcsftime as *const ()) },
    Export { name: "_XcptFilter", ptr: Ptr(crate::ucrt::runtime::_XcptFilter as *const ()) },
    Export { name: "__AdjustPointer", ptr: Ptr(crate::misc::vcruntime140::__AdjustPointer as *const ()) },
    Export { name: "__C_specific_handler", ptr: Ptr(crate::ucrt::runtime::__C_specific_handler as *const ()) },
    Export { name: "__CxxFrameHandler3", ptr: Ptr(crate::ucrt::runtime::__CxxFrameHandler3 as *const ()) },
    Export { name: "__RTDynamicCast", ptr: Ptr(crate::misc::vcruntime140::__RTDynamicCast as *const ()) },
    Export { name: "__RTtypeid", ptr: Ptr(crate::misc::vcruntime140::__RTtypeid as *const ()) },
    Export { name: "___lc_codepage_func", ptr: Ptr(crate::ucrt::locale::___lc_codepage_func as *const ()) },
    Export { name: "___lc_collate_cp_func", ptr: Ptr(crate::ucrt::locale::___lc_collate_cp_func as *const ()) },
    Export { name: "___lc_locale_name_func", ptr: Ptr(crate::ucrt::locale::___lc_locale_name_func as *const ()) },
    Export { name: "___mb_cur_max_func", ptr: Ptr(crate::ucrt::locale::___mb_cur_max_func as *const ()) },
    Export { name: "___mb_cur_max_l_func", ptr: Ptr(crate::ucrt::locale::___mb_cur_max_l_func as *const ()) },
    Export { name: "__daylight", ptr: Ptr(crate::ucrt::time::__daylight as *const ()) },
    Export { name: "__dllonexit", ptr: Ptr(crate::msvcrt::__dllonexit as *const ()) },
    Export { name: "__doserrno", ptr: Ptr(crate::ucrt::errno::__doserrno as *const ()) },
    Export { name: "__dstbias", ptr: Ptr(crate::ucrt::time::__dstbias as *const ()) },
    Export { name: "__fpecode", ptr: Ptr(crate::ucrt::runtime::__fpecode as *const ()) },
    Export { name: "__iob_func", ptr: Ptr(crate::msvcrt::__iob_func as *const ()) },
    Export { name: "__isascii", ptr: Ptr(crate::ucrt::string::__isascii as *const ()) },
    Export { name: "__iscsym", ptr: Ptr(crate::ucrt::string::__iscsym as *const ()) },
    Export { name: "__iscsymf", ptr: Ptr(crate::ucrt::string::__iscsymf as *const ()) },
    Export { name: "__p___argc", ptr: Ptr(crate::ucrt::runtime::__p___argc as *const ()) },
    Export { name: "__p___argv", ptr: Ptr(crate::ucrt::runtime::__p___argv as *const ()) },
    Export { name: "__p___wargv", ptr: Ptr(crate::ucrt::runtime::__p___wargv as *const ()) },
    Export { name: "__p__acmdln", ptr: Ptr(crate::ucrt::runtime::__p__acmdln as *const ()) },
    Export { name: "__p__commode", ptr: Ptr(crate::ucrt::stdio::__p__commode as *const ()) },
    Export { name: "__p__environ", ptr: Ptr(crate::ucrt::runtime::__p__environ as *const ()) },
    Export { name: "__p__fmode", ptr: Ptr(crate::ucrt::stdio::__p__fmode as *const ()) },
    Export { name: "__p__pgmptr", ptr: Ptr(crate::ucrt::runtime::__p__pgmptr as *const ()) },
    Export { name: "__p__wcmdln", ptr: Ptr(crate::ucrt::runtime::__p__wcmdln as *const ()) },
    Export { name: "__p__wenviron", ptr: Ptr(crate::ucrt::runtime::__p__wenviron as *const ()) },
    Export { name: "__p__wpgmptr", ptr: Ptr(crate::ucrt::runtime::__p__wpgmptr as *const ()) },
    Export { name: "__pctype_func", ptr: Ptr(crate::ucrt::string::__pctype_func as *const ()) },
    Export { name: "__pwctype_func", ptr: Ptr(crate::ucrt::string::__pwctype_func as *const ()) },
    Export { name: "__pxcptinfoptrs", ptr: Ptr(crate::ucrt::runtime::__pxcptinfoptrs as *const ()) },
    Export { name: "__setusermatherr", ptr: Ptr(crate::ucrt::runtime::__setusermatherr as *const ()) },
    Export { name: "__strncnt", ptr: Ptr(crate::ucrt::string::__strncnt as *const ()) },
    Export { name: "__sys_errlist", ptr: Ptr(crate::ucrt::errno::__sys_errlist as *const ()) },
    Export { name: "__sys_nerr", ptr: Ptr(crate::ucrt::errno::__sys_nerr as *const ()) },
    Export { name: "__threadhandle", ptr: Ptr(crate::ucrt::runtime::__threadhandle as *const ()) },
    Export { name: "__threadid", ptr: Ptr(crate::ucrt::runtime::__threadid as *const ()) },
    Export { name: "__timezone", ptr: Ptr(crate::ucrt::time::__timezone as *const ()) },
    Export { name: "__toascii", ptr: Ptr(crate::ucrt::string::__toascii as *const ()) },
    Export { name: "__tzname", ptr: Ptr(crate::ucrt::time::__tzname as *const ()) },
    Export { name: "__unDName", ptr: Ptr(crate::ucrt::undname::__unDName as *const ()) },
    Export { name: "__unDNameEx", ptr: Ptr(crate::ucrt::undname::__unDNameEx as *const ()) },
    Export { name: "_abs64", ptr: Ptr(crate::ucrt::convert::_abs64 as *const ()) },
    Export { name: "_access", ptr: Ptr(crate::ucrt::env::_access as *const ()) },
    Export { name: "_access_s", ptr: Ptr(crate::ucrt::env::_access_s as *const ()) },
    Export { name: "_aligned_free", ptr: Ptr(crate::ucrt::heap::_aligned_free as *const ()) },
    Export { name: "_aligned_malloc", ptr: Ptr(crate::ucrt::heap::_aligned_malloc as *const ()) },
    Export { name: "_aligned_msize", ptr: Ptr(crate::ucrt::heap::_aligned_msize as *const ()) },
    Export { name: "_aligned_offset_malloc", ptr: Ptr(crate::ucrt::heap::_aligned_offset_malloc as *const ()) },
    Export { name: "_aligned_offset_realloc", ptr: Ptr(crate::ucrt::heap::_aligned_offset_realloc as *const ()) },
    Export { name: "_aligned_realloc", ptr: Ptr(crate::ucrt::heap::_aligned_realloc as *const ()) },
    Export { name: "_aligned_recalloc", ptr: Ptr(crate::ucrt::heap::_aligned_recalloc as *const ()) },
    Export { name: "_amsg_exit", ptr: Ptr(crate::msvcrt::_amsg_exit as *const ()) },
    Export { name: "_assert", ptr: Ptr(crate::ucrt::runtime::_assert as *const ()) },
    Export { name: "_atof_l", ptr: Ptr(crate::ucrt::convert::_atof_l as *const ()) },
    Export { name: "_atoi64", ptr: Ptr(crate::ucrt::convert::_atoi64 as *const ()) },
    Export { name: "_beginthread", ptr: Ptr(crate::ucrt::runtime::_beginthread as *const ()) },
    Export { name: "_beginthreadex", ptr: Ptr(crate::ucrt::runtime::_beginthreadex as *const ()) },
    Export { name: "_byteswap_uint64", ptr: Ptr(crate::ucrt::convert::_byteswap_uint64 as *const ()) },
    Export { name: "_byteswap_ulong", ptr: Ptr(crate::ucrt::convert::_byteswap_ulong as *const ()) },
    Export { name: "_byteswap_ushort", ptr: Ptr(crate::ucrt::convert::_byteswap_ushort as *const ()) },
    Export { name: "_c_exit", ptr: Ptr(crate::ucrt::runtime::_c_exit as *const ()) },
    Export { name: "_callnewh", ptr: Ptr(crate::ucrt::runtime::_callnewh as *const ()) },
    Export { name: "_cexit", ptr: Ptr(crate::ucrt::runtime::_cexit as *const ()) },
    Export { name: "_chdir", ptr: Ptr(crate::ucrt::env::_chdir as *const ()) },
    Export { name: "_chgsign", ptr: Ptr(crate::ucrt::math::_chgsign as *const ()) },
    Export { name: "_chsize", ptr: Ptr(crate::ucrt::stdio::_chsize as *const ()) },
    Export { name: "_chsize_s", ptr: Ptr(crate::ucrt::stdio::_chsize_s as *const ()) },
    Export { name: "_clearfp", ptr: Ptr(crate::ucrt::runtime::_clearfp as *const ()) },
    Export { name: "_close", ptr: Ptr(crate::ucrt::stdio::_close as *const ()) },
    Export { name: "_commit", ptr: Ptr(crate::ucrt::stdio::_commit as *const ()) },
    Export { name: "_configthreadlocale", ptr: Ptr(crate::ucrt::locale::_configthreadlocale as *const ()) },
    Export { name: "_control87", ptr: Ptr(crate::ucrt::runtime::_control87 as *const ()) },
    Export { name: "_controlfp", ptr: Ptr(crate::ucrt::runtime::_controlfp as *const ()) },
    Export { name: "_controlfp_s", ptr: Ptr(crate::ucrt::runtime::_controlfp_s as *const ()) },
    Export { name: "_copysign", ptr: Ptr(crate::ucrt::math::_copysign as *const ()) },
    Export { name: "_copysignf", ptr: Ptr(crate::ucrt::math::_copysignf as *const ()) },
    Export { name: "_cputs", ptr: Ptr(crate::ucrt::runtime::_cputs as *const ()) },
    Export { name: "_create_locale", ptr: Ptr(crate::ucrt::locale::_create_locale as *const ()) },
    Export { name: "_dclass", ptr: Ptr(crate::ucrt::math::_dclass as *const ()) },
    Export { name: "_difftime32", ptr: Ptr(crate::ucrt::time::_difftime32 as *const ()) },
    Export { name: "_difftime64", ptr: Ptr(crate::ucrt::time::_difftime64 as *const ()) },
    Export { name: "_dpcomp", ptr: Ptr(crate::ucrt::math::_dpcomp as *const ()) },
    Export { name: "_dsign", ptr: Ptr(crate::ucrt::math::_dsign as *const ()) },
    Export { name: "_dtest", ptr: Ptr(crate::ucrt::math::_dtest as *const ()) },
    Export { name: "_dup", ptr: Ptr(crate::ucrt::stdio::_dup as *const ()) },
    Export { name: "_dup2", ptr: Ptr(crate::ucrt::stdio::_dup2 as *const ()) },
    Export { name: "_dupenv_s", ptr: Ptr(crate::ucrt::env::_dupenv_s as *const ()) },
    Export { name: "_endthread", ptr: Ptr(crate::ucrt::runtime::_endthread as *const ()) },
    Export { name: "_endthreadex", ptr: Ptr(crate::ucrt::runtime::_endthreadex as *const ()) },
    Export { name: "_eof", ptr: Ptr(crate::ucrt::stdio::_eof as *const ()) },
    Export { name: "_errno", ptr: Ptr(crate::ucrt::errno::_errno as *const ()) },
    Export { name: "_exit", ptr: Ptr(crate::ucrt::runtime::_exit as *const ()) },
    Export { name: "_expand", ptr: Ptr(crate::ucrt::heap::_expand as *const ()) },
    Export { name: "_fcloseall", ptr: Ptr(crate::ucrt::stdio::_fcloseall as *const ()) },
    Export { name: "_fdclass", ptr: Ptr(crate::ucrt::math::_fdclass as *const ()) },
    Export { name: "_fdopen", ptr: Ptr(crate::ucrt::stdio::_fdopen as *const ()) },
    Export { name: "_fdpcomp", ptr: Ptr(crate::ucrt::math::_fdpcomp as *const ()) },
    Export { name: "_fdsign", ptr: Ptr(crate::ucrt::math::_fdsign as *const ()) },
    Export { name: "_fdtest", ptr: Ptr(crate::ucrt::math::_fdtest as *const ()) },
    Export { name: "_fflush_nolock", ptr: Ptr(crate::ucrt::stdio::_fflush_nolock as *const ()) },
    Export { name: "_fgetc_nolock", ptr: Ptr(crate::ucrt::stdio::_fgetc_nolock as *const ()) },
    Export { name: "_fgetwc_nolock", ptr: Ptr(crate::ucrt::stdio::_fgetwc_nolock as *const ()) },
    Export { name: "_filelength", ptr: Ptr(crate::ucrt::stdio::_filelength as *const ()) },
    Export { name: "_filelengthi64", ptr: Ptr(crate::ucrt::stdio::_filelengthi64 as *const ()) },
    Export { name: "_fileno", ptr: Ptr(crate::ucrt::stdio::_fileno as *const ()) },
    Export { name: "_finite", ptr: Ptr(crate::ucrt::math::_finite as *const ()) },
    Export { name: "_flushall", ptr: Ptr(crate::ucrt::stdio::_flushall as *const ()) },
    Export { name: "_fpclass", ptr: Ptr(crate::ucrt::math::_fpclass as *const ()) },
    Export { name: "_fpreset", ptr: Ptr(crate::ucrt::runtime::_fpreset as *const ()) },
    Export { name: "_fputc_nolock", ptr: Ptr(crate::ucrt::stdio::_fputc_nolock as *const ()) },
    Export { name: "_fputwc_nolock", ptr: Ptr(crate::ucrt::stdio::_fputwc_nolock as *const ()) },
    Export { name: "_fread_nolock", ptr: Ptr(crate::ucrt::stdio::_fread_nolock as *const ()) },
    Export { name: "_free_locale", ptr: Ptr(crate::ucrt::locale::_free_locale as *const ()) },
    Export { name: "_fseek_nolock", ptr: Ptr(crate::ucrt::stdio::_fseek_nolock as *const ()) },
    Export { name: "_fseeki64", ptr: Ptr(crate::ucrt::stdio::_fseeki64 as *const ()) },
    Export { name: "_fseeki64_nolock", ptr: Ptr(crate::ucrt::stdio::_fseeki64_nolock as *const ()) },
    Export { name: "_fsopen", ptr: Ptr(crate::ucrt::stdio::_fsopen as *const ()) },
    Export { name: "_fstat32", ptr: Ptr(crate::ucrt::env::_fstat32 as *const ()) },
    Export { name: "_fstat32i64", ptr: Ptr(crate::ucrt::env::_fstat32i64 as *const ()) },
    Export { name: "_fstat64", ptr: Ptr(crate::ucrt::env::_fstat64 as *const ()) },
    Export { name: "_fstat64i32", ptr: Ptr(crate::ucrt::env::_fstat64i32 as *const ()) },
    Export { name: "_ftell_nolock", ptr: Ptr(crate::ucrt::stdio::_ftell_nolock as *const ()) },
    Export { name: "_ftelli64", ptr: Ptr(crate::ucrt::stdio::_ftelli64 as *const ()) },
    Export { name: "_ftelli64_nolock", ptr: Ptr(crate::ucrt::stdio::_ftelli64_nolock as *const ()) },
    Export { name: "_ftime64", ptr: Ptr(crate::ucrt::time::_ftime64 as *const ()) },
    Export { name: "_ftime64_s", ptr: Ptr(crate::ucrt::time::_ftime64_s as *const ()) },
    Export { name: "_fullpath", ptr: Ptr(crate::ucrt::env::_fullpath as *const ()) },
    Export { name: "_fwrite_nolock", ptr: Ptr(crate::ucrt::stdio::_fwrite_nolock as *const ()) },
    Export { name: "_get_current_locale", ptr: Ptr(crate::ucrt::locale::_get_current_locale as *const ()) },
    Export { name: "_get_daylight", ptr: Ptr(crate::ucrt::time::_get_daylight as *const ()) },
    Export { name: "_get_doserrno", ptr: Ptr(crate::ucrt::errno::_get_doserrno as *const ()) },
    Export { name: "_get_dstbias", ptr: Ptr(crate::ucrt::time::_get_dstbias as *const ()) },
    Export { name: "_get_errno", ptr: Ptr(crate::ucrt::errno::_get_errno as *const ()) },
    Export { name: "_get_fmode", ptr: Ptr(crate::ucrt::stdio::_get_fmode as *const ()) },
    Export { name: "_get_heap_handle", ptr: Ptr(crate::ucrt::heap::_get_heap_handle as *const ()) },
    Export { name: "_get_invalid_parameter_handler", ptr: Ptr(crate::ucrt::runtime::_get_invalid_parameter_handler as *const ()) },
    Export { name: "_get_osfhandle", ptr: Ptr(crate::ucrt::stdio::_get_osfhandle as *const ()) },
    Export { name: "_get_pgmptr", ptr: Ptr(crate::ucrt::runtime::_get_pgmptr as *const ()) },
    Export { name: "_get_terminate", ptr: Ptr(crate::ucrt::runtime::_get_terminate as *const ()) },
    Export { name: "_get_timezone", ptr: Ptr(crate::ucrt::time::_get_timezone as *const ()) },
    Export { name: "_get_wpgmptr", ptr: Ptr(crate::ucrt::runtime::_get_wpgmptr as *const ()) },
    Export { name: "_getc_nolock", ptr: Ptr(crate::ucrt::stdio::_getc_nolock as *const ()) },
    Export { name: "_getch", ptr: Ptr(crate::ucrt::runtime::_getch as *const ()) },
    Export { name: "_getcwd", ptr: Ptr(crate::ucrt::env::_getcwd as *const ()) },
    Export { name: "_getmaxstdio", ptr: Ptr(crate::ucrt::stdio::_getmaxstdio as *const ()) },
    Export { name: "_getmbcp", ptr: Ptr(crate::ucrt::locale::_getmbcp as *const ()) },
    Export { name: "_getpid", ptr: Ptr(crate::ucrt::runtime::_getpid as *const ()) },
    Export { name: "_gmtime32", ptr: Ptr(crate::ucrt::time::_gmtime32 as *const ()) },
    Export { name: "_gmtime64", ptr: Ptr(crate::ucrt::time::_gmtime64 as *const ()) },
    Export { name: "_gmtime64_s", ptr: Ptr(crate::ucrt::time::_gmtime64_s as *const ()) },
    Export { name: "_heapchk", ptr: Ptr(crate::ucrt::heap::_heapchk as *const ()) },
    Export { name: "_heapmin", ptr: Ptr(crate::ucrt::heap::_heapmin as *const ()) },
    Export { name: "_heapwalk", ptr: Ptr(crate::ucrt::heap::_heapwalk as *const ()) },
    Export { name: "_hypot", ptr: Ptr(crate::ucrt::math::_hypot as *const ()) },
    Export { name: "_hypotf", ptr: Ptr(crate::ucrt::math::_hypotf as *const ()) },
    Export { name: "_i64toa", ptr: Ptr(crate::ucrt::convert::_i64toa as *const ()) },
    Export { name: "_i64toa_s", ptr: Ptr(crate::ucrt::convert::_i64toa_s as *const ()) },
    Export { name: "_i64tow", ptr: Ptr(crate::ucrt::convert::_i64tow as *const ()) },
    Export { name: "_i64tow_s", ptr: Ptr(crate::ucrt::convert::_i64tow_s as *const ()) },
    Export { name: "_initterm", ptr: Ptr(crate::ucrt::runtime::_initterm as *const ()) },
    Export { name: "_initterm_e", ptr: Ptr(crate::ucrt::runtime::_initterm_e as *const ()) },
    Export { name: "_invalid_parameter", ptr: Ptr(crate::ucrt::runtime::_invalid_parameter as *const ()) },
    Export { name: "_invalid_parameter_noinfo", ptr: Ptr(crate::ucrt::runtime::_invalid_parameter_noinfo as *const ()) },
    Export { name: "_invalid_parameter_noinfo_noreturn", ptr: Ptr(crate::ucrt::runtime::_invalid_parameter_noinfo_noreturn as *const ()) },
    Export { name: "_isalnum_l", ptr: Ptr(crate::ucrt::string::_isalnum_l as *const ()) },
    Export { name: "_isalpha_l", ptr: Ptr(crate::ucrt::string::_isalpha_l as *const ()) },
    Export { name: "_isatty", ptr: Ptr(crate::ucrt::stdio::_isatty as *const ()) },
    Export { name: "_iscntrl_l", ptr: Ptr(crate::ucrt::string::_iscntrl_l as *const ()) },
    Export { name: "_isctype", ptr: Ptr(crate::ucrt::string::_isctype as *const ()) },
    Export { name: "_isctype_l", ptr: Ptr(crate::ucrt::string::_isctype_l as *const ()) },
    Export { name: "_isdigit_l", ptr: Ptr(crate::ucrt::string::_isdigit_l as *const ()) },
    Export { name: "_isgraph_l", ptr: Ptr(crate::ucrt::string::_isgraph_l as *const ()) },
    Export { name: "_islower_l", ptr: Ptr(crate::ucrt::string::_islower_l as *const ()) },
    Export { name: "_isnan", ptr: Ptr(crate::ucrt::math::_isnan as *const ()) },
    Export { name: "_isnanf", ptr: Ptr(crate::ucrt::math::_isnanf as *const ()) },
    Export { name: "_isprint_l", ptr: Ptr(crate::ucrt::string::_isprint_l as *const ()) },
    Export { name: "_ispunct_l", ptr: Ptr(crate::ucrt::string::_ispunct_l as *const ()) },
    Export { name: "_isspace_l", ptr: Ptr(crate::ucrt::string::_isspace_l as *const ()) },
    Export { name: "_isupper_l", ptr: Ptr(crate::ucrt::string::_isupper_l as *const ()) },
    Export { name: "_iswctype_l", ptr: Ptr(crate::ucrt::string::_iswctype_l as *const ()) },
    Export { name: "_isxdigit_l", ptr: Ptr(crate::ucrt::string::_isxdigit_l as *const ()) },
    Export { name: "_itoa", ptr: Ptr(crate::ucrt::convert::_itoa as *const ()) },
    Export { name: "_itoa_s", ptr: Ptr(crate::ucrt::convert::_itoa_s as *const ()) },
    Export { name: "_itow", ptr: Ptr(crate::ucrt::convert::_itow as *const ()) },
    Export { name: "_itow_s", ptr: Ptr(crate::ucrt::convert::_itow_s as *const ()) },
    Export { name: "_kbhit", ptr: Ptr(crate::ucrt::runtime::_kbhit as *const ()) },
    Export { name: "_ldclass", ptr: Ptr(crate::ucrt::math::_ldclass as *const ()) },
    Export { name: "_ldpcomp", ptr: Ptr(crate::ucrt::math::_ldpcomp as *const ()) },
    Export { name: "_ldsign", ptr: Ptr(crate::ucrt::math::_ldsign as *const ()) },
    Export { name: "_ldtest", ptr: Ptr(crate::ucrt::math::_ldtest as *const ()) },
    Export { name: "_localtime32", ptr: Ptr(crate::ucrt::time::_localtime32 as *const ()) },
    Export { name: "_localtime64", ptr: Ptr(crate::ucrt::time::_localtime64 as *const ()) },
    Export { name: "_localtime64_s", ptr: Ptr(crate::ucrt::time::_localtime64_s as *const ()) },
    Export { name: "_lock", ptr: Ptr(crate::msvcrt::_lock as *const ()) },
    Export { name: "_lock_file", ptr: Ptr(crate::ucrt::stdio::_lock_file as *const ()) },
    Export { name: "_logb", ptr: Ptr(crate::ucrt::math::_logb as *const ()) },
    Export { name: "_lrotl", ptr: Ptr(crate::ucrt::convert::_lrotl as *const ()) },
    Export { name: "_lrotr", ptr: Ptr(crate::ucrt::convert::_lrotr as *const ()) },
    Export { name: "_lseek", ptr: Ptr(crate::ucrt::stdio::_lseek as *const ()) },
    Export { name: "_lseeki64", ptr: Ptr(crate::ucrt::stdio::_lseeki64 as *const ()) },
    Export { name: "_ltoa", ptr: Ptr(crate::ucrt::convert::_ltoa as *const ()) },
    Export { name: "_ltoa_s", ptr: Ptr(crate::ucrt::convert::_ltoa_s as *const ()) },
    Export { name: "_ltow", ptr: Ptr(crate::ucrt::convert::_ltow as *const ()) },
    Export { name: "_makepath", ptr: Ptr(crate::ucrt::env::_makepath as *const ()) },
    Export { name: "_makepath_s", ptr: Ptr(crate::ucrt::env::_makepath_s as *const ()) },
    // Win64 declarations shared by Wine 12.0-rc2 dlls/msvcr120/msvcr120.spec
    // and dlls/ucrtbase/ucrtbase.spec. Reuse the concrete CRT entry points
    // so locale snapshots, guest callbacks and mixed XMM slots stay intact.
    Export { name: "__iswcsym", ptr: Ptr(crate::ucrt::locale::__iswcsym as *const ()) },
    Export { name: "__iswcsymf", ptr: Ptr(crate::ucrt::locale::__iswcsymf as *const ()) },
    Export { name: "_isblank_l", ptr: Ptr(crate::ucrt::locale::_isblank_l as *const ()) },
    Export { name: "_isleadbyte_l", ptr: Ptr(crate::ucrt::locale::_isleadbyte_l as *const ()) },
    Export { name: "_ismbbkana", ptr: Ptr(crate::ucrt::locale::_ismbbkana as *const ()) },
    Export { name: "_ismbbkana_l", ptr: Ptr(crate::ucrt::locale::_ismbbkana_l as *const ()) },
    Export { name: "_ismbblead", ptr: Ptr(crate::ucrt::locale::_ismbblead as *const ()) },
    Export { name: "_ismbblead_l", ptr: Ptr(crate::ucrt::locale::_ismbblead_l as *const ()) },
    Export { name: "_ismbbtrail", ptr: Ptr(crate::ucrt::locale::_ismbbtrail as *const ()) },
    Export { name: "_ismbbtrail_l", ptr: Ptr(crate::ucrt::locale::_ismbbtrail_l as *const ()) },
    Export { name: "_ismbcalnum", ptr: Ptr(crate::ucrt::locale::_ismbcalnum as *const ()) },
    Export { name: "_ismbcalnum_l", ptr: Ptr(crate::ucrt::locale::_ismbcalnum_l as *const ()) },
    Export { name: "_ismbcalpha", ptr: Ptr(crate::ucrt::locale::_ismbcalpha as *const ()) },
    Export { name: "_ismbcalpha_l", ptr: Ptr(crate::ucrt::locale::_ismbcalpha_l as *const ()) },
    Export { name: "_ismbcdigit", ptr: Ptr(crate::ucrt::locale::_ismbcdigit as *const ()) },
    Export { name: "_ismbcdigit_l", ptr: Ptr(crate::ucrt::locale::_ismbcdigit_l as *const ()) },
    Export { name: "_ismbcgraph", ptr: Ptr(crate::ucrt::locale::_ismbcgraph as *const ()) },
    Export { name: "_ismbcgraph_l", ptr: Ptr(crate::ucrt::locale::_ismbcgraph_l as *const ()) },
    Export { name: "_ismbchira", ptr: Ptr(crate::ucrt::locale::_ismbchira as *const ()) },
    Export { name: "_ismbchira_l", ptr: Ptr(crate::ucrt::locale::_ismbchira_l as *const ()) },
    Export { name: "_ismbckata", ptr: Ptr(crate::ucrt::locale::_ismbckata as *const ()) },
    Export { name: "_ismbckata_l", ptr: Ptr(crate::ucrt::locale::_ismbckata_l as *const ()) },
    Export { name: "_ismbcl0", ptr: Ptr(crate::ucrt::locale::_ismbcl0 as *const ()) },
    Export { name: "_ismbcl0_l", ptr: Ptr(crate::ucrt::locale::_ismbcl0_l as *const ()) },
    Export { name: "_ismbcl1", ptr: Ptr(crate::ucrt::locale::_ismbcl1 as *const ()) },
    Export { name: "_ismbcl1_l", ptr: Ptr(crate::ucrt::locale::_ismbcl1_l as *const ()) },
    Export { name: "_ismbcl2", ptr: Ptr(crate::ucrt::locale::_ismbcl2 as *const ()) },
    Export { name: "_ismbcl2_l", ptr: Ptr(crate::ucrt::locale::_ismbcl2_l as *const ()) },
    Export { name: "_ismbclegal", ptr: Ptr(crate::ucrt::locale::_ismbclegal as *const ()) },
    Export { name: "_ismbclegal_l", ptr: Ptr(crate::ucrt::locale::_ismbclegal_l as *const ()) },
    Export { name: "_ismbclower", ptr: Ptr(crate::ucrt::locale::_ismbclower as *const ()) },
    Export { name: "_ismbclower_l", ptr: Ptr(crate::ucrt::locale::_ismbclower_l as *const ()) },
    Export { name: "_ismbcprint", ptr: Ptr(crate::ucrt::locale::_ismbcprint as *const ()) },
    Export { name: "_ismbcprint_l", ptr: Ptr(crate::ucrt::locale::_ismbcprint_l as *const ()) },
    Export { name: "_ismbcpunct", ptr: Ptr(crate::ucrt::locale::_ismbcpunct as *const ()) },
    Export { name: "_ismbcpunct_l", ptr: Ptr(crate::ucrt::locale::_ismbcpunct_l as *const ()) },
    Export { name: "_ismbcspace", ptr: Ptr(crate::ucrt::locale::_ismbcspace as *const ()) },
    Export { name: "_ismbcspace_l", ptr: Ptr(crate::ucrt::locale::_ismbcspace_l as *const ()) },
    Export { name: "_ismbcsymbol", ptr: Ptr(crate::ucrt::locale::_ismbcsymbol as *const ()) },
    Export { name: "_ismbcsymbol_l", ptr: Ptr(crate::ucrt::locale::_ismbcsymbol_l as *const ()) },
    Export { name: "_ismbcupper", ptr: Ptr(crate::ucrt::locale::_ismbcupper as *const ()) },
    Export { name: "_ismbcupper_l", ptr: Ptr(crate::ucrt::locale::_ismbcupper_l as *const ()) },
    Export { name: "_ismbslead", ptr: Ptr(crate::ucrt::locale::_ismbslead as *const ()) },
    Export { name: "_ismbslead_l", ptr: Ptr(crate::ucrt::locale::_ismbslead_l as *const ()) },
    Export { name: "_ismbstrail", ptr: Ptr(crate::ucrt::locale::_ismbstrail as *const ()) },
    Export { name: "_ismbstrail_l", ptr: Ptr(crate::ucrt::locale::_ismbstrail_l as *const ()) },
    Export { name: "_iswalnum_l", ptr: Ptr(crate::ucrt::locale::_iswalnum_l as *const ()) },
    Export { name: "_iswalpha_l", ptr: Ptr(crate::ucrt::locale::_iswalpha_l as *const ()) },
    Export { name: "_iswblank_l", ptr: Ptr(crate::ucrt::locale::_iswblank_l as *const ()) },
    Export { name: "_iswcntrl_l", ptr: Ptr(crate::ucrt::locale::_iswcntrl_l as *const ()) },
    Export { name: "_iswdigit_l", ptr: Ptr(crate::ucrt::locale::_iswdigit_l as *const ()) },
    Export { name: "_iswgraph_l", ptr: Ptr(crate::ucrt::locale::_iswgraph_l as *const ()) },
    Export { name: "_iswlower_l", ptr: Ptr(crate::ucrt::locale::_iswlower_l as *const ()) },
    Export { name: "_iswprint_l", ptr: Ptr(crate::ucrt::locale::_iswprint_l as *const ()) },
    Export { name: "_iswpunct_l", ptr: Ptr(crate::ucrt::locale::_iswpunct_l as *const ()) },
    Export { name: "_iswspace_l", ptr: Ptr(crate::ucrt::locale::_iswspace_l as *const ()) },
    Export { name: "_iswupper_l", ptr: Ptr(crate::ucrt::locale::_iswupper_l as *const ()) },
    Export { name: "_iswxdigit_l", ptr: Ptr(crate::ucrt::locale::_iswxdigit_l as *const ()) },
    Export { name: "_mbbtombc", ptr: Ptr(crate::ucrt::locale::_mbbtombc as *const ()) },
    Export { name: "_mbbtombc_l", ptr: Ptr(crate::ucrt::locale::_mbbtombc_l as *const ()) },
    Export { name: "_mbbtype", ptr: Ptr(crate::ucrt::locale::_mbbtype as *const ()) },
    Export { name: "_mbbtype_l", ptr: Ptr(crate::ucrt::locale::_mbbtype_l as *const ()) },
    Export { name: "_mbcjistojms", ptr: Ptr(crate::ucrt::locale::_mbcjistojms as *const ()) },
    Export { name: "_mbcjistojms_l", ptr: Ptr(crate::ucrt::locale::_mbcjistojms_l as *const ()) },
    Export { name: "_mbcjmstojis", ptr: Ptr(crate::ucrt::locale::_mbcjmstojis as *const ()) },
    Export { name: "_mbcjmstojis_l", ptr: Ptr(crate::ucrt::locale::_mbcjmstojis_l as *const ()) },
    Export { name: "_mbctohira", ptr: Ptr(crate::ucrt::locale::_mbctohira as *const ()) },
    Export { name: "_mbctohira_l", ptr: Ptr(crate::ucrt::locale::_mbctohira_l as *const ()) },
    Export { name: "_mbctokata", ptr: Ptr(crate::ucrt::locale::_mbctokata as *const ()) },
    Export { name: "_mbctokata_l", ptr: Ptr(crate::ucrt::locale::_mbctokata_l as *const ()) },
    Export { name: "_mbctombb", ptr: Ptr(crate::ucrt::locale::_mbctombb as *const ()) },
    Export { name: "_mbctombb_l", ptr: Ptr(crate::ucrt::locale::_mbctombb_l as *const ()) },
    Export { name: "_mbsbtype", ptr: Ptr(crate::ucrt::locale::_mbsbtype as *const ()) },
    Export { name: "_mbsbtype_l", ptr: Ptr(crate::ucrt::locale::_mbsbtype_l as *const ()) },
    Export { name: "_mbscoll", ptr: Ptr(crate::ucrt::locale::_mbscoll as *const ()) },
    Export { name: "_mbscoll_l", ptr: Ptr(crate::ucrt::locale::_mbscoll_l as *const ()) },
    Export { name: "_mbsicoll", ptr: Ptr(crate::ucrt::locale::_mbsicoll as *const ()) },
    Export { name: "_mbsicoll_l", ptr: Ptr(crate::ucrt::locale::_mbsicoll_l as *const ()) },
    Export { name: "_mbsnbcoll", ptr: Ptr(crate::ucrt::locale::_mbsnbcoll as *const ()) },
    Export { name: "_mbsnbcoll_l", ptr: Ptr(crate::ucrt::locale::_mbsnbcoll_l as *const ()) },
    Export { name: "_mbsnbicoll", ptr: Ptr(crate::ucrt::locale::_mbsnbicoll as *const ()) },
    Export { name: "_mbsnbicoll_l", ptr: Ptr(crate::ucrt::locale::_mbsnbicoll_l as *const ()) },
    Export { name: "_strcoll_l", ptr: Ptr(crate::ucrt::locale::_strcoll_l as *const ()) },
    Export { name: "_stricoll_l", ptr: Ptr(crate::ucrt::locale::_stricoll_l as *const ()) },
    Export { name: "_strncoll_l", ptr: Ptr(crate::ucrt::locale::_strncoll_l as *const ()) },
    Export { name: "_strnicoll_l", ptr: Ptr(crate::ucrt::locale::_strnicoll_l as *const ()) },
    Export { name: "_strxfrm_l", ptr: Ptr(crate::ucrt::locale::_strxfrm_l as *const ()) },
    Export { name: "_wcscoll_l", ptr: Ptr(crate::ucrt::locale::_wcscoll_l as *const ()) },
    Export { name: "_wcsicoll_l", ptr: Ptr(crate::ucrt::locale::_wcsicoll_l as *const ()) },
    Export { name: "_wcsncoll_l", ptr: Ptr(crate::ucrt::locale::_wcsncoll_l as *const ()) },
    Export { name: "_wcsnicoll_l", ptr: Ptr(crate::ucrt::locale::_wcsnicoll_l as *const ()) },
    Export { name: "_wcsxfrm_l", ptr: Ptr(crate::ucrt::locale::_wcsxfrm_l as *const ()) },
    Export { name: "_mbccpy", ptr: Ptr(crate::ucrt::string::_mbccpy as *const ()) },
    Export { name: "_mbccpy_l", ptr: Ptr(crate::ucrt::string::_mbccpy_l as *const ()) },
    Export { name: "_mbccpy_s", ptr: Ptr(crate::ucrt::string::_mbccpy_s as *const ()) },
    Export { name: "_mbccpy_s_l", ptr: Ptr(crate::ucrt::string::_mbccpy_s_l as *const ()) },
    Export { name: "_mbclen", ptr: Ptr(crate::ucrt::string::_mbclen as *const ()) },
    Export { name: "_mbclen_l", ptr: Ptr(crate::ucrt::string::_mbclen_l as *const ()) },
    Export { name: "_mbctolower", ptr: Ptr(crate::ucrt::string::_mbctolower as *const ()) },
    Export { name: "_mbctolower_l", ptr: Ptr(crate::ucrt::string::_mbctolower_l as *const ()) },
    Export { name: "_mbctoupper", ptr: Ptr(crate::ucrt::string::_mbctoupper as *const ()) },
    Export { name: "_mbctoupper_l", ptr: Ptr(crate::ucrt::string::_mbctoupper_l as *const ()) },
    Export { name: "_mbscat_s", ptr: Ptr(crate::ucrt::string::_mbscat_s as *const ()) },
    Export { name: "_mbscat_s_l", ptr: Ptr(crate::ucrt::string::_mbscat_s_l as *const ()) },
    Export { name: "_mbschr", ptr: Ptr(crate::ucrt::string::_mbschr as *const ()) },
    Export { name: "_mbschr_l", ptr: Ptr(crate::ucrt::string::_mbschr_l as *const ()) },
    Export { name: "_mbscpy_s", ptr: Ptr(crate::ucrt::string::_mbscpy_s as *const ()) },
    Export { name: "_mbscpy_s_l", ptr: Ptr(crate::ucrt::string::_mbscpy_s_l as *const ()) },
    Export { name: "_mbscspn", ptr: Ptr(crate::ucrt::string::_mbscspn as *const ()) },
    Export { name: "_mbscspn_l", ptr: Ptr(crate::ucrt::string::_mbscspn_l as *const ()) },
    Export { name: "_mbsdec", ptr: Ptr(crate::ucrt::string::_mbsdec as *const ()) },
    Export { name: "_mbsdec_l", ptr: Ptr(crate::ucrt::string::_mbsdec_l as *const ()) },
    Export { name: "_mbsicmp", ptr: Ptr(crate::ucrt::string::_mbsicmp as *const ()) },
    Export { name: "_mbsicmp_l", ptr: Ptr(crate::ucrt::string::_mbsicmp_l as *const ()) },
    Export { name: "_mbsinc", ptr: Ptr(crate::ucrt::string::_mbsinc as *const ()) },
    Export { name: "_mbsinc_l", ptr: Ptr(crate::ucrt::string::_mbsinc_l as *const ()) },
    Export { name: "_mbslen", ptr: Ptr(crate::ucrt::string::_mbslen as *const ()) },
    Export { name: "_mbslen_l", ptr: Ptr(crate::ucrt::string::_mbslen_l as *const ()) },
    Export { name: "_mbslwr", ptr: Ptr(crate::ucrt::string::_mbslwr as *const ()) },
    Export { name: "_mbslwr_l", ptr: Ptr(crate::ucrt::string::_mbslwr_l as *const ()) },
    Export { name: "_mbslwr_s", ptr: Ptr(crate::ucrt::string::_mbslwr_s as *const ()) },
    Export { name: "_mbslwr_s_l", ptr: Ptr(crate::ucrt::string::_mbslwr_s_l as *const ()) },
    Export { name: "_mbsnbcat", ptr: Ptr(crate::ucrt::string::_mbsnbcat as *const ()) },
    Export { name: "_mbsnbcat_l", ptr: Ptr(crate::ucrt::string::_mbsnbcat_l as *const ()) },
    Export { name: "_mbsnbcat_s", ptr: Ptr(crate::ucrt::string::_mbsnbcat_s as *const ()) },
    Export { name: "_mbsnbcat_s_l", ptr: Ptr(crate::ucrt::string::_mbsnbcat_s_l as *const ()) },
    Export { name: "_mbsnbcmp", ptr: Ptr(crate::ucrt::string::_mbsnbcmp as *const ()) },
    Export { name: "_mbsnbcmp_l", ptr: Ptr(crate::ucrt::string::_mbsnbcmp_l as *const ()) },
    Export { name: "_mbsnbcnt", ptr: Ptr(crate::ucrt::string::_mbsnbcnt as *const ()) },
    Export { name: "_mbsnbcnt_l", ptr: Ptr(crate::ucrt::string::_mbsnbcnt_l as *const ()) },
    Export { name: "_mbsnbcpy", ptr: Ptr(crate::ucrt::string::_mbsnbcpy as *const ()) },
    Export { name: "_mbsnbcpy_l", ptr: Ptr(crate::ucrt::string::_mbsnbcpy_l as *const ()) },
    Export { name: "_mbsnbcpy_s", ptr: Ptr(crate::ucrt::string::_mbsnbcpy_s as *const ()) },
    Export { name: "_mbsnbcpy_s_l", ptr: Ptr(crate::ucrt::string::_mbsnbcpy_s_l as *const ()) },
    Export { name: "_mbsnbicmp", ptr: Ptr(crate::ucrt::string::_mbsnbicmp as *const ()) },
    Export { name: "_mbsnbicmp_l", ptr: Ptr(crate::ucrt::string::_mbsnbicmp_l as *const ()) },
    Export { name: "_mbsnbset", ptr: Ptr(crate::ucrt::string::_mbsnbset as *const ()) },
    Export { name: "_mbsnbset_l", ptr: Ptr(crate::ucrt::string::_mbsnbset_l as *const ()) },
    Export { name: "_mbsncat", ptr: Ptr(crate::ucrt::string::_mbsncat as *const ()) },
    Export { name: "_mbsncat_l", ptr: Ptr(crate::ucrt::string::_mbsncat_l as *const ()) },
    Export { name: "_mbsnccnt", ptr: Ptr(crate::ucrt::string::_mbsnccnt as *const ()) },
    Export { name: "_mbsnccnt_l", ptr: Ptr(crate::ucrt::string::_mbsnccnt_l as *const ()) },
    Export { name: "_mbsncmp", ptr: Ptr(crate::ucrt::string::_mbsncmp as *const ()) },
    Export { name: "_mbsncmp_l", ptr: Ptr(crate::ucrt::string::_mbsncmp_l as *const ()) },
    Export { name: "_mbsncpy", ptr: Ptr(crate::ucrt::string::_mbsncpy as *const ()) },
    Export { name: "_mbsncpy_l", ptr: Ptr(crate::ucrt::string::_mbsncpy_l as *const ()) },
    Export { name: "_mbsncpy_s", ptr: Ptr(crate::ucrt::string::_mbsncpy_s as *const ()) },
    Export { name: "_mbsncpy_s_l", ptr: Ptr(crate::ucrt::string::_mbsncpy_s_l as *const ()) },
    Export { name: "_mbsnextc", ptr: Ptr(crate::ucrt::string::_mbsnextc as *const ()) },
    Export { name: "_mbsnextc_l", ptr: Ptr(crate::ucrt::string::_mbsnextc_l as *const ()) },
    Export { name: "_mbsnicmp", ptr: Ptr(crate::ucrt::string::_mbsnicmp as *const ()) },
    Export { name: "_mbsnicmp_l", ptr: Ptr(crate::ucrt::string::_mbsnicmp_l as *const ()) },
    Export { name: "_mbsninc", ptr: Ptr(crate::ucrt::string::_mbsninc as *const ()) },
    Export { name: "_mbsnlen", ptr: Ptr(crate::ucrt::string::_mbsnlen as *const ()) },
    Export { name: "_mbsnlen_l", ptr: Ptr(crate::ucrt::string::_mbsnlen_l as *const ()) },
    Export { name: "_mbsnset", ptr: Ptr(crate::ucrt::string::_mbsnset as *const ()) },
    Export { name: "_mbsnset_l", ptr: Ptr(crate::ucrt::string::_mbsnset_l as *const ()) },
    Export { name: "_mbspbrk", ptr: Ptr(crate::ucrt::string::_mbspbrk as *const ()) },
    Export { name: "_mbspbrk_l", ptr: Ptr(crate::ucrt::string::_mbspbrk_l as *const ()) },
    Export { name: "_mbsrchr", ptr: Ptr(crate::ucrt::string::_mbsrchr as *const ()) },
    Export { name: "_mbsrchr_l", ptr: Ptr(crate::ucrt::string::_mbsrchr_l as *const ()) },
    Export { name: "_mbsrev", ptr: Ptr(crate::ucrt::string::_mbsrev as *const ()) },
    Export { name: "_mbsrev_l", ptr: Ptr(crate::ucrt::string::_mbsrev_l as *const ()) },
    Export { name: "_mbsset", ptr: Ptr(crate::ucrt::string::_mbsset as *const ()) },
    Export { name: "_mbsset_l", ptr: Ptr(crate::ucrt::string::_mbsset_l as *const ()) },
    Export { name: "_mbsspn", ptr: Ptr(crate::ucrt::string::_mbsspn as *const ()) },
    Export { name: "_mbsspn_l", ptr: Ptr(crate::ucrt::string::_mbsspn_l as *const ()) },
    Export { name: "_mbsspnp", ptr: Ptr(crate::ucrt::string::_mbsspnp as *const ()) },
    Export { name: "_mbsspnp_l", ptr: Ptr(crate::ucrt::string::_mbsspnp_l as *const ()) },
    Export { name: "_mbsstr", ptr: Ptr(crate::ucrt::string::_mbsstr as *const ()) },
    Export { name: "_mbstok", ptr: Ptr(crate::ucrt::string::_mbstok as *const ()) },
    Export { name: "_mbstok_l", ptr: Ptr(crate::ucrt::string::_mbstok_l as *const ()) },
    Export { name: "_mbstok_s", ptr: Ptr(crate::ucrt::string::_mbstok_s as *const ()) },
    Export { name: "_mbstok_s_l", ptr: Ptr(crate::ucrt::string::_mbstok_s_l as *const ()) },
    Export { name: "_mbsupr", ptr: Ptr(crate::ucrt::string::_mbsupr as *const ()) },
    Export { name: "_mbsupr_l", ptr: Ptr(crate::ucrt::string::_mbsupr_l as *const ()) },
    Export { name: "_mbsupr_s", ptr: Ptr(crate::ucrt::string::_mbsupr_s as *const ()) },
    Export { name: "_mbsupr_s_l", ptr: Ptr(crate::ucrt::string::_mbsupr_s_l as *const ()) },
    Export { name: "_memicmp_l", ptr: Ptr(crate::ucrt::string::_memicmp_l as *const ()) },
    Export { name: "_strlwr_l", ptr: Ptr(crate::ucrt::string::_strlwr_l as *const ()) },
    Export { name: "_strlwr_s_l", ptr: Ptr(crate::ucrt::string::_strlwr_s_l as *const ()) },
    Export { name: "_strnset_s", ptr: Ptr(crate::ucrt::string::_strnset_s as *const ()) },
    Export { name: "_strupr_l", ptr: Ptr(crate::ucrt::string::_strupr_l as *const ()) },
    Export { name: "_strupr_s_l", ptr: Ptr(crate::ucrt::string::_strupr_s_l as *const ()) },
    Export { name: "_wcslwr_l", ptr: Ptr(crate::ucrt::string::_wcslwr_l as *const ()) },
    Export { name: "_wcslwr_s_l", ptr: Ptr(crate::ucrt::string::_wcslwr_s_l as *const ()) },
    Export { name: "_wcsnset_s", ptr: Ptr(crate::ucrt::string::_wcsnset_s as *const ()) },
    Export { name: "_wcsset_s", ptr: Ptr(crate::ucrt::string::_wcsset_s as *const ()) },
    Export { name: "_wcsupr_l", ptr: Ptr(crate::ucrt::string::_wcsupr_l as *const ()) },
    Export { name: "_wcsupr_s_l", ptr: Ptr(crate::ucrt::string::_wcsupr_s_l as *const ()) },
    Export { name: "_atodbl", ptr: Ptr(crate::ucrt::convert::_atodbl as *const ()) },
    Export { name: "_atodbl_l", ptr: Ptr(crate::ucrt::convert::_atodbl_l as *const ()) },
    Export { name: "_atoflt", ptr: Ptr(crate::ucrt::convert::_atoflt as *const ()) },
    Export { name: "_atoflt_l", ptr: Ptr(crate::ucrt::convert::_atoflt_l as *const ()) },
    Export { name: "_atoi64_l", ptr: Ptr(crate::ucrt::convert::_atoi64_l as *const ()) },
    Export { name: "_atoi_l", ptr: Ptr(crate::ucrt::convert::_atoi_l as *const ()) },
    Export { name: "_atol_l", ptr: Ptr(crate::ucrt::convert::_atol_l as *const ()) },
    Export { name: "_atoll_l", ptr: Ptr(crate::ucrt::convert::_atoll_l as *const ()) },
    Export { name: "_lfind_s", ptr: Ptr(crate::ucrt::convert::_lfind_s as *const ()) },
    Export { name: "_ltow_s", ptr: Ptr(crate::ucrt::convert::_ltow_s as *const ()) },
    Export { name: "_mblen_l", ptr: Ptr(crate::ucrt::convert::_mblen_l as *const ()) },
    Export { name: "_mbstowcs_l", ptr: Ptr(crate::ucrt::convert::_mbstowcs_l as *const ()) },
    Export { name: "_mbstowcs_s_l", ptr: Ptr(crate::ucrt::convert::_mbstowcs_s_l as *const ()) },
    Export { name: "_mbtowc_l", ptr: Ptr(crate::ucrt::convert::_mbtowc_l as *const ()) },
    Export { name: "_strtoimax_l", ptr: Ptr(crate::ucrt::convert::_strtoimax_l as *const ()) },
    Export { name: "_strtold_l", ptr: Ptr(crate::ucrt::convert::_strtold_l as *const ()) },
    Export { name: "_strtoll_l", ptr: Ptr(crate::ucrt::convert::_strtoll_l as *const ()) },
    Export { name: "_strtoull_l", ptr: Ptr(crate::ucrt::convert::_strtoull_l as *const ()) },
    Export { name: "_strtoumax_l", ptr: Ptr(crate::ucrt::convert::_strtoumax_l as *const ()) },
    Export { name: "_ultow_s", ptr: Ptr(crate::ucrt::convert::_ultow_s as *const ()) },
    Export { name: "_wcstod_l", ptr: Ptr(crate::ucrt::convert::_wcstod_l as *const ()) },
    Export { name: "_wcstof_l", ptr: Ptr(crate::ucrt::convert::_wcstof_l as *const ()) },
    Export { name: "_wcstoi64_l", ptr: Ptr(crate::ucrt::convert::_wcstoi64_l as *const ()) },
    Export { name: "_wcstoimax_l", ptr: Ptr(crate::ucrt::convert::_wcstoimax_l as *const ()) },
    Export { name: "_wcstol_l", ptr: Ptr(crate::ucrt::convert::_wcstol_l as *const ()) },
    Export { name: "_wcstold_l", ptr: Ptr(crate::ucrt::convert::_wcstold_l as *const ()) },
    Export { name: "_wcstoll_l", ptr: Ptr(crate::ucrt::convert::_wcstoll_l as *const ()) },
    Export { name: "_wcstombs_l", ptr: Ptr(crate::ucrt::convert::_wcstombs_l as *const ()) },
    Export { name: "_wcstombs_s_l", ptr: Ptr(crate::ucrt::convert::_wcstombs_s_l as *const ()) },
    Export { name: "_wcstoui64_l", ptr: Ptr(crate::ucrt::convert::_wcstoui64_l as *const ()) },
    Export { name: "_wcstoul_l", ptr: Ptr(crate::ucrt::convert::_wcstoul_l as *const ()) },
    Export { name: "_wcstoull_l", ptr: Ptr(crate::ucrt::convert::_wcstoull_l as *const ()) },
    Export { name: "_wcstoumax_l", ptr: Ptr(crate::ucrt::convert::_wcstoumax_l as *const ()) },
    Export { name: "_wctomb_l", ptr: Ptr(crate::ucrt::convert::_wctomb_l as *const ()) },
    Export { name: "_wctomb_s_l", ptr: Ptr(crate::ucrt::convert::_wctomb_s_l as *const ()) },
    Export { name: "_wtof_l", ptr: Ptr(crate::ucrt::convert::_wtof_l as *const ()) },
    Export { name: "_wtoi64_l", ptr: Ptr(crate::ucrt::convert::_wtoi64_l as *const ()) },
    Export { name: "_wtoi_l", ptr: Ptr(crate::ucrt::convert::_wtoi_l as *const ()) },
    Export { name: "_wtol_l", ptr: Ptr(crate::ucrt::convert::_wtol_l as *const ()) },
    Export { name: "_wtoll_l", ptr: Ptr(crate::ucrt::convert::_wtoll_l as *const ()) },
    Export { name: "mbsrtowcs_s", ptr: Ptr(crate::ucrt::convert::mbsrtowcs_s as *const ()) },
    Export { name: "wcsrtombs_s", ptr: Ptr(crate::ucrt::convert::wcsrtombs_s as *const ()) },
    Export { name: "_aligned_offset_recalloc", ptr: Ptr(crate::ucrt::heap::_aligned_offset_recalloc as *const ()) },
    Export { name: "_fread_nolock_s", ptr: Ptr(crate::ucrt::stdio::_fread_nolock_s as *const ()) },
    Export { name: "_getwc_nolock", ptr: Ptr(crate::ucrt::stdio::_getwc_nolock as *const ()) },
    Export { name: "_putwc_nolock", ptr: Ptr(crate::ucrt::stdio::_putwc_nolock as *const ()) },
    Export { name: "_wcreat", ptr: Ptr(crate::ucrt::stdio::_wcreat as *const ()) },
    Export { name: "_wfreopen_s", ptr: Ptr(crate::ucrt::stdio::_wfreopen_s as *const ()) },
    Export { name: "_wpopen", ptr: Ptr(crate::ucrt::stdio::_wpopen as *const ()) },
    Export { name: "_finitef", ptr: Ptr(crate::ucrt::math::_finitef as *const ()) },
    Export { name: "_fpclassf", ptr: Ptr(crate::ucrt::math::_fpclassf as *const ()) },
    Export { name: "_logbf", ptr: Ptr(crate::ucrt::math::_logbf as *const ()) },
    Export { name: "_nextafterf", ptr: Ptr(crate::ucrt::math::_nextafterf as *const ()) },
    Export { name: "_scalbf", ptr: Ptr(crate::ucrt::math::_scalbf as *const ()) },
    Export { name: "acosf", ptr: Ptr(crate::ucrt::math::acosf as *const ()) },
    Export { name: "asinf", ptr: Ptr(crate::ucrt::math::asinf as *const ()) },
    Export { name: "atan2f", ptr: Ptr(crate::ucrt::math::atan2f as *const ()) },
    Export { name: "atanf", ptr: Ptr(crate::ucrt::math::atanf as *const ()) },
    Export { name: "ceilf", ptr: Ptr(crate::ucrt::math::ceilf as *const ()) },
    Export { name: "cosf", ptr: Ptr(crate::ucrt::math::cosf as *const ()) },
    Export { name: "coshf", ptr: Ptr(crate::ucrt::math::coshf as *const ()) },
    Export { name: "expf", ptr: Ptr(crate::ucrt::math::expf as *const ()) },
    Export { name: "floorf", ptr: Ptr(crate::ucrt::math::floorf as *const ()) },
    Export { name: "fmodf", ptr: Ptr(crate::ucrt::math::fmodf as *const ()) },
    Export { name: "log10f", ptr: Ptr(crate::ucrt::math::log10f as *const ()) },
    Export { name: "logf", ptr: Ptr(crate::ucrt::math::logf as *const ()) },
    Export { name: "modff", ptr: Ptr(crate::ucrt::math::modff as *const ()) },
    Export { name: "powf", ptr: Ptr(crate::ucrt::math::powf as *const ()) },
    Export { name: "sinf", ptr: Ptr(crate::ucrt::math::sinf as *const ()) },
    Export { name: "sinhf", ptr: Ptr(crate::ucrt::math::sinhf as *const ()) },
    Export { name: "sqrtf", ptr: Ptr(crate::ucrt::math::sqrtf as *const ()) },
    Export { name: "tanf", ptr: Ptr(crate::ucrt::math::tanf as *const ()) },
    Export { name: "tanhf", ptr: Ptr(crate::ucrt::math::tanhf as *const ()) },
    Export { name: "_mbscmp", ptr: Ptr(crate::ucrt::string::_mbscmp as *const ()) },
    Export { name: "_mbscmp_l", ptr: Ptr(crate::ucrt::string::_mbscmp_l as *const ()) },
    Export { name: "_mbstrlen", ptr: Ptr(crate::ucrt::string::_mbstrlen as *const ()) },
    Export { name: "_mbstrlen_l", ptr: Ptr(crate::ucrt::string::_mbstrlen_l as *const ()) },
    Export { name: "_memccpy", ptr: Ptr(crate::ucrt::string::_memccpy as *const ()) },
    Export { name: "_memicmp", ptr: Ptr(crate::ucrt::string::_memicmp as *const ()) },
    Export { name: "_mkdir", ptr: Ptr(crate::ucrt::env::_mkdir as *const ()) },
    Export { name: "_mkgmtime32", ptr: Ptr(crate::ucrt::time::_mkgmtime32 as *const ()) },
    Export { name: "_mkgmtime64", ptr: Ptr(crate::ucrt::time::_mkgmtime64 as *const ()) },
    Export { name: "_mktime32", ptr: Ptr(crate::ucrt::time::_mktime32 as *const ()) },
    Export { name: "_mktime64", ptr: Ptr(crate::ucrt::time::_mktime64 as *const ()) },
    Export { name: "_msize", ptr: Ptr(crate::ucrt::heap::_msize as *const ()) },
    Export { name: "_onexit", ptr: Ptr(crate::msvcrt::_onexit as *const ()) },
    Export { name: "_open", ptr: Ptr(crate::ucrt::stdio::_open as *const ()) },
    Export { name: "_open_osfhandle", ptr: Ptr(crate::ucrt::stdio::_open_osfhandle as *const ()) },
    Export { name: "_pclose", ptr: Ptr(crate::ucrt::stdio::_pclose as *const ()) },
    Export { name: "_pipe", ptr: Ptr(crate::ucrt::stdio::_pipe as *const ()) },
    Export { name: "_popen", ptr: Ptr(crate::ucrt::stdio::_popen as *const ()) },
    Export { name: "_purecall", ptr: Ptr(crate::misc::vcruntime140::_purecall as *const ()) },
    Export { name: "_putc_nolock", ptr: Ptr(crate::ucrt::stdio::_putc_nolock as *const ()) },
    Export { name: "_putenv", ptr: Ptr(crate::ucrt::env::_putenv as *const ()) },
    Export { name: "_putenv_s", ptr: Ptr(crate::ucrt::env::_putenv_s as *const ()) },
    Export { name: "_read", ptr: Ptr(crate::ucrt::stdio::_read as *const ()) },
    Export { name: "_recalloc", ptr: Ptr(crate::ucrt::heap::_recalloc as *const ()) },
    Export { name: "_rmdir", ptr: Ptr(crate::ucrt::env::_rmdir as *const ()) },
    Export { name: "_rotl", ptr: Ptr(crate::ucrt::convert::_rotl as *const ()) },
    Export { name: "_rotl64", ptr: Ptr(crate::ucrt::convert::_rotl64 as *const ()) },
    Export { name: "_rotr", ptr: Ptr(crate::ucrt::convert::_rotr as *const ()) },
    Export { name: "_rotr64", ptr: Ptr(crate::ucrt::convert::_rotr64 as *const ()) },
    Export { name: "_scalb", ptr: Ptr(crate::ucrt::math::_scalb as *const ()) },
    Export { name: "_set_abort_behavior", ptr: Ptr(crate::ucrt::runtime::_set_abort_behavior as *const ()) },
    Export { name: "_set_doserrno", ptr: Ptr(crate::ucrt::errno::_set_doserrno as *const ()) },
    Export { name: "_set_errno", ptr: Ptr(crate::ucrt::errno::_set_errno as *const ()) },
    Export { name: "_set_error_mode", ptr: Ptr(crate::ucrt::runtime::_set_error_mode as *const ()) },
    Export { name: "_set_fmode", ptr: Ptr(crate::ucrt::stdio::_set_fmode as *const ()) },
    Export { name: "_set_invalid_parameter_handler", ptr: Ptr(crate::ucrt::runtime::_set_invalid_parameter_handler as *const ()) },
    Export { name: "_set_purecall_handler", ptr: Ptr(crate::misc::vcruntime140::_set_purecall_handler as *const ()) },
    Export { name: "_setmaxstdio", ptr: Ptr(crate::ucrt::stdio::_setmaxstdio as *const ()) },
    Export { name: "_setmbcp", ptr: Ptr(crate::ucrt::locale::_setmbcp as *const ()) },
    Export { name: "_setmode", ptr: Ptr(crate::ucrt::stdio::_setmode as *const ()) },
    Export { name: "_snprintf", ptr: Ptr(crate::misc::crtdll::_snprintf as *const ()) },
    Export { name: "_snwprintf", ptr: Ptr(crate::misc::crtdll::_snwprintf as *const ()) },
    Export { name: "_sopen", ptr: Ptr(crate::ucrt::stdio::_sopen as *const ()) },
    Export { name: "_sopen_s", ptr: Ptr(crate::ucrt::stdio::_sopen_s as *const ()) },
    Export { name: "_splitpath", ptr: Ptr(crate::ucrt::env::_splitpath as *const ()) },
    Export { name: "_splitpath_s", ptr: Ptr(crate::ucrt::env::_splitpath_s as *const ()) },
    Export { name: "_stat32", ptr: Ptr(crate::ucrt::env::_stat32 as *const ()) },
    Export { name: "_stat32i64", ptr: Ptr(crate::ucrt::env::_stat32i64 as *const ()) },
    Export { name: "_stat64", ptr: Ptr(crate::ucrt::env::_stat64 as *const ()) },
    Export { name: "_stat64i32", ptr: Ptr(crate::ucrt::env::_stat64i32 as *const ()) },
    Export { name: "_statusfp", ptr: Ptr(crate::ucrt::runtime::_statusfp as *const ()) },
    Export { name: "_strdup", ptr: Ptr(crate::ucrt::string::_strdup as *const ()) },
    Export { name: "_strftime_l", ptr: Ptr(crate::ucrt::time::_strftime_l as *const ()) },
    Export { name: "_stricmp", ptr: Ptr(crate::ucrt::string::_stricmp as *const ()) },
    Export { name: "_stricmp_l", ptr: Ptr(crate::ucrt::string::_stricmp_l as *const ()) },
    Export { name: "_stricoll", ptr: Ptr(crate::ucrt::string::_stricoll as *const ()) },
    Export { name: "_strlwr", ptr: Ptr(crate::ucrt::string::_strlwr as *const ()) },
    Export { name: "_strlwr_s", ptr: Ptr(crate::ucrt::string::_strlwr_s as *const ()) },
    Export { name: "_strncoll", ptr: Ptr(crate::ucrt::string::_strncoll as *const ()) },
    Export { name: "_strnicmp", ptr: Ptr(crate::ucrt::string::_strnicmp as *const ()) },
    Export { name: "_strnicmp_l", ptr: Ptr(crate::ucrt::string::_strnicmp_l as *const ()) },
    Export { name: "_strnicoll", ptr: Ptr(crate::ucrt::string::_strnicoll as *const ()) },
    Export { name: "_strnset", ptr: Ptr(crate::ucrt::string::_strnset as *const ()) },
    Export { name: "_strrev", ptr: Ptr(crate::ucrt::string::_strrev as *const ()) },
    Export { name: "_strset", ptr: Ptr(crate::ucrt::string::_strset as *const ()) },
    Export { name: "_strtod_l", ptr: Ptr(crate::ucrt::convert::_strtod_l as *const ()) },
    Export { name: "_strtof_l", ptr: Ptr(crate::ucrt::convert::_strtof_l as *const ()) },
    Export { name: "_strtoi64", ptr: Ptr(crate::ucrt::convert::_strtoi64 as *const ()) },
    Export { name: "_strtoi64_l", ptr: Ptr(crate::ucrt::convert::_strtoi64_l as *const ()) },
    Export { name: "_strtol_l", ptr: Ptr(crate::ucrt::convert::_strtol_l as *const ()) },
    Export { name: "_strtoui64", ptr: Ptr(crate::ucrt::convert::_strtoui64 as *const ()) },
    Export { name: "_strtoui64_l", ptr: Ptr(crate::ucrt::convert::_strtoui64_l as *const ()) },
    Export { name: "_strtoul_l", ptr: Ptr(crate::ucrt::convert::_strtoul_l as *const ()) },
    Export { name: "_strupr", ptr: Ptr(crate::ucrt::string::_strupr as *const ()) },
    Export { name: "_strupr_s", ptr: Ptr(crate::ucrt::string::_strupr_s as *const ()) },
    Export { name: "_tell", ptr: Ptr(crate::ucrt::stdio::_tell as *const ()) },
    Export { name: "_telli64", ptr: Ptr(crate::ucrt::stdio::_telli64 as *const ()) },
    Export { name: "_time32", ptr: Ptr(crate::ucrt::time::_time32 as *const ()) },
    Export { name: "_time64", ptr: Ptr(crate::ucrt::time::_time64 as *const ()) },
    Export { name: "_tolower", ptr: Ptr(crate::ucrt::string::_tolower as *const ()) },
    Export { name: "_tolower_l", ptr: Ptr(crate::ucrt::string::_tolower_l as *const ()) },
    Export { name: "_toupper", ptr: Ptr(crate::ucrt::string::_toupper as *const ()) },
    Export { name: "_toupper_l", ptr: Ptr(crate::ucrt::string::_toupper_l as *const ()) },
    Export { name: "_towlower_l", ptr: Ptr(crate::ucrt::string::_towlower_l as *const ()) },
    Export { name: "_towupper_l", ptr: Ptr(crate::ucrt::string::_towupper_l as *const ()) },
    Export { name: "_tzset", ptr: Ptr(crate::ucrt::time::_tzset as *const ()) },
    Export { name: "_ui64toa", ptr: Ptr(crate::ucrt::convert::_ui64toa as *const ()) },
    Export { name: "_ui64toa_s", ptr: Ptr(crate::ucrt::convert::_ui64toa_s as *const ()) },
    Export { name: "_ui64tow", ptr: Ptr(crate::ucrt::convert::_ui64tow as *const ()) },
    Export { name: "_ui64tow_s", ptr: Ptr(crate::ucrt::convert::_ui64tow_s as *const ()) },
    Export { name: "_ultoa", ptr: Ptr(crate::ucrt::convert::_ultoa as *const ()) },
    Export { name: "_ultoa_s", ptr: Ptr(crate::ucrt::convert::_ultoa_s as *const ()) },
    Export { name: "_ultow", ptr: Ptr(crate::ucrt::convert::_ultow as *const ()) },
    Export { name: "_ungetc_nolock", ptr: Ptr(crate::ucrt::stdio::_ungetc_nolock as *const ()) },
    Export { name: "_unlink", ptr: Ptr(crate::ucrt::env::_unlink as *const ()) },
    Export { name: "_unlock", ptr: Ptr(crate::msvcrt::_unlock as *const ()) },
    Export { name: "_unlock_file", ptr: Ptr(crate::ucrt::stdio::_unlock_file as *const ()) },
    Export { name: "_vsnprintf", ptr: Ptr(crate::msvcrt::_vsnprintf as *const ()) },
    Export { name: "_waccess", ptr: Ptr(crate::ucrt::env::_waccess as *const ()) },
    Export { name: "_waccess_s", ptr: Ptr(crate::ucrt::env::_waccess_s as *const ()) },
    Export { name: "_wassert", ptr: Ptr(crate::ucrt::runtime::_wassert as *const ()) },
    Export { name: "_wchdir", ptr: Ptr(crate::ucrt::env::_wchdir as *const ()) },
    Export { name: "_wcreate_locale", ptr: Ptr(crate::ucrt::locale::_wcreate_locale as *const ()) },
    Export { name: "_wcsdup", ptr: Ptr(crate::ucrt::string::_wcsdup as *const ()) },
    Export { name: "_wcserror", ptr: Ptr(crate::ucrt::errno::_wcserror as *const ()) },
    Export { name: "_wcserror_s", ptr: Ptr(crate::ucrt::errno::_wcserror_s as *const ()) },
    Export { name: "_wcsftime_l", ptr: Ptr(crate::ucrt::time::_wcsftime_l as *const ()) },
    Export { name: "_wcsicmp", ptr: Ptr(crate::ucrt::string::_wcsicmp as *const ()) },
    Export { name: "_wcsicmp_l", ptr: Ptr(crate::ucrt::string::_wcsicmp_l as *const ()) },
    Export { name: "_wcsicoll", ptr: Ptr(crate::ucrt::string::_wcsicoll as *const ()) },
    Export { name: "_wcslwr", ptr: Ptr(crate::ucrt::string::_wcslwr as *const ()) },
    Export { name: "_wcslwr_s", ptr: Ptr(crate::ucrt::string::_wcslwr_s as *const ()) },
    Export { name: "_wcsncoll", ptr: Ptr(crate::ucrt::string::_wcsncoll as *const ()) },
    Export { name: "_wcsnicmp", ptr: Ptr(crate::ucrt::string::_wcsnicmp as *const ()) },
    Export { name: "_wcsnicmp_l", ptr: Ptr(crate::ucrt::string::_wcsnicmp_l as *const ()) },
    Export { name: "_wcsnicoll", ptr: Ptr(crate::ucrt::string::_wcsnicoll as *const ()) },
    Export { name: "_wcsnset", ptr: Ptr(crate::ucrt::string::_wcsnset as *const ()) },
    Export { name: "_wcsrev", ptr: Ptr(crate::ucrt::string::_wcsrev as *const ()) },
    Export { name: "_wcsset", ptr: Ptr(crate::ucrt::string::_wcsset as *const ()) },
    Export { name: "_wcstoi64", ptr: Ptr(crate::ucrt::convert::_wcstoi64 as *const ()) },
    Export { name: "_wcstoui64", ptr: Ptr(crate::ucrt::convert::_wcstoui64 as *const ()) },
    Export { name: "_wcsupr", ptr: Ptr(crate::ucrt::string::_wcsupr as *const ()) },
    Export { name: "_wcsupr_s", ptr: Ptr(crate::ucrt::string::_wcsupr_s as *const ()) },
    Export { name: "_wfdopen", ptr: Ptr(crate::ucrt::stdio::_wfdopen as *const ()) },
    Export { name: "_wfopen", ptr: Ptr(crate::ucrt::stdio::_wfopen as *const ()) },
    Export { name: "_wfopen_s", ptr: Ptr(crate::ucrt::stdio::_wfopen_s as *const ()) },
    Export { name: "_wfreopen", ptr: Ptr(crate::ucrt::stdio::_wfreopen as *const ()) },
    Export { name: "_wfsopen", ptr: Ptr(crate::ucrt::stdio::_wfsopen as *const ()) },
    Export { name: "_wfullpath", ptr: Ptr(crate::ucrt::env::_wfullpath as *const ()) },
    Export { name: "_wgetcwd", ptr: Ptr(crate::ucrt::env::_wgetcwd as *const ()) },
    Export { name: "_wgetenv", ptr: Ptr(crate::ucrt::env::_wgetenv as *const ()) },
    Export { name: "_wgetenv_s", ptr: Ptr(crate::ucrt::env::_wgetenv_s as *const ()) },
    Export { name: "_wmakepath", ptr: Ptr(crate::ucrt::env::_wmakepath as *const ()) },
    Export { name: "_wmakepath_s", ptr: Ptr(crate::ucrt::env::_wmakepath_s as *const ()) },
    Export { name: "_wmkdir", ptr: Ptr(crate::ucrt::env::_wmkdir as *const ()) },
    Export { name: "_wopen", ptr: Ptr(crate::ucrt::stdio::_wopen as *const ()) },
    Export { name: "_wputenv", ptr: Ptr(crate::ucrt::env::_wputenv as *const ()) },
    Export { name: "_wputenv_s", ptr: Ptr(crate::ucrt::env::_wputenv_s as *const ()) },
    Export { name: "_wremove", ptr: Ptr(crate::ucrt::env::_wremove as *const ()) },
    Export { name: "_wrename", ptr: Ptr(crate::ucrt::env::_wrename as *const ()) },
    Export { name: "_write", ptr: Ptr(crate::ucrt::stdio::_write as *const ()) },
    Export { name: "_wrmdir", ptr: Ptr(crate::ucrt::env::_wrmdir as *const ()) },
    Export { name: "_wsetlocale", ptr: Ptr(crate::ucrt::locale::_wsetlocale as *const ()) },
    Export { name: "_wsopen", ptr: Ptr(crate::ucrt::stdio::_wsopen as *const ()) },
    Export { name: "_wsopen_s", ptr: Ptr(crate::ucrt::stdio::_wsopen_s as *const ()) },
    Export { name: "_wsplitpath_s", ptr: Ptr(crate::ucrt::env::_wsplitpath_s as *const ()) },
    Export { name: "_wstat32", ptr: Ptr(crate::ucrt::env::_wstat32 as *const ()) },
    Export { name: "_wstat32i64", ptr: Ptr(crate::ucrt::env::_wstat32i64 as *const ()) },
    Export { name: "_wstat64", ptr: Ptr(crate::ucrt::env::_wstat64 as *const ()) },
    Export { name: "_wstat64i32", ptr: Ptr(crate::ucrt::env::_wstat64i32 as *const ()) },
    Export { name: "_wtof", ptr: Ptr(crate::ucrt::convert::_wtof as *const ()) },
    Export { name: "_wtoi", ptr: Ptr(crate::ucrt::convert::_wtoi as *const ()) },
    Export { name: "_wtoi64", ptr: Ptr(crate::ucrt::convert::_wtoi64 as *const ()) },
    Export { name: "_wtol", ptr: Ptr(crate::ucrt::convert::_wtol as *const ()) },
    Export { name: "_wtoll", ptr: Ptr(crate::ucrt::convert::_wtoll as *const ()) },
    Export { name: "_wunlink", ptr: Ptr(crate::ucrt::env::_wunlink as *const ()) },
    Export { name: "abort", ptr: Ptr(crate::ucrt::runtime::abort as *const ()) },
    Export { name: "abs", ptr: Ptr(crate::ucrt::convert::abs as *const ()) },
    Export { name: "acos", ptr: Ptr(crate::ucrt::math::acos as *const ()) },
    Export { name: "acosh", ptr: Ptr(crate::ucrt::math::acosh as *const ()) },
    Export { name: "asctime", ptr: Ptr(crate::msvcrt::asctime as *const ()) },
    Export { name: "asctime_s", ptr: Ptr(crate::msvcrt::asctime_s as *const ()) },
    Export { name: "asin", ptr: Ptr(crate::ucrt::math::asin as *const ()) },
    Export { name: "asinh", ptr: Ptr(crate::ucrt::math::asinh as *const ()) },
    Export { name: "atan", ptr: Ptr(crate::ucrt::math::atan as *const ()) },
    Export { name: "atan2", ptr: Ptr(crate::ucrt::math::atan2 as *const ()) },
    Export { name: "atanh", ptr: Ptr(crate::ucrt::math::atanh as *const ()) },
    Export { name: "atexit", ptr: Ptr(crate::ucrt::runtime::atexit as *const ()) },
    Export { name: "atof", ptr: Ptr(crate::ucrt::convert::atof as *const ()) },
    Export { name: "atoi", ptr: Ptr(crate::ucrt::convert::atoi as *const ()) },
    Export { name: "atol", ptr: Ptr(crate::ucrt::convert::atol as *const ()) },
    Export { name: "atoll", ptr: Ptr(crate::ucrt::convert::atoll as *const ()) },
    Export { name: "bsearch", ptr: Ptr(crate::ucrt::convert::bsearch as *const ()) },
    Export { name: "bsearch_s", ptr: Ptr(crate::ucrt::convert::bsearch_s as *const ()) },
    Export { name: "btowc", ptr: Ptr(crate::ucrt::convert::btowc as *const ()) },
    Export { name: "calloc", ptr: Ptr(crate::ucrt::heap::calloc as *const ()) },
    Export { name: "cbrt", ptr: Ptr(crate::ucrt::math::cbrt as *const ()) },
    Export { name: "cbrtf", ptr: Ptr(crate::ucrt::math::cbrtf as *const ()) },
    Export { name: "ceil", ptr: Ptr(crate::ucrt::math::ceil as *const ()) },
    Export { name: "clearerr", ptr: Ptr(crate::ucrt::stdio::clearerr as *const ()) },
    Export { name: "clearerr_s", ptr: Ptr(crate::ucrt::stdio::clearerr_s as *const ()) },
    Export { name: "clock", ptr: Ptr(crate::ucrt::time::clock as *const ()) },
    Export { name: "copysign", ptr: Ptr(crate::ucrt::math::copysign as *const ()) },
    Export { name: "copysignf", ptr: Ptr(crate::ucrt::math::copysignf as *const ()) },
    Export { name: "cos", ptr: Ptr(crate::ucrt::math::cos as *const ()) },
    Export { name: "cosh", ptr: Ptr(crate::ucrt::math::cosh as *const ()) },
    Export { name: "div", ptr: Ptr(crate::ucrt::convert::div as *const ()) },
    Export { name: "erf", ptr: Ptr(crate::ucrt::math::erf as *const ()) },
    Export { name: "erfc", ptr: Ptr(crate::ucrt::math::erfc as *const ()) },
    Export { name: "exit", ptr: Ptr(crate::ucrt::runtime::exit as *const ()) },
    Export { name: "exp", ptr: Ptr(crate::ucrt::math::exp as *const ()) },
    Export { name: "exp2", ptr: Ptr(crate::ucrt::math::exp2 as *const ()) },
    Export { name: "exp2f", ptr: Ptr(crate::ucrt::math::exp2f as *const ()) },
    Export { name: "expm1", ptr: Ptr(crate::ucrt::math::expm1 as *const ()) },
    Export { name: "expm1f", ptr: Ptr(crate::ucrt::math::expm1f as *const ()) },
    Export { name: "fabs", ptr: Ptr(crate::ucrt::math::fabs as *const ()) },
    Export { name: "fabsf", ptr: Ptr(crate::ucrt::math::fabsf as *const ()) },
    Export { name: "fclose", ptr: Ptr(crate::ucrt::stdio::fclose as *const ()) },
    Export { name: "fdim", ptr: Ptr(crate::ucrt::math::fdim as *const ()) },
    Export { name: "feclearexcept", ptr: Ptr(crate::ucrt::runtime::feclearexcept as *const ()) },
    Export { name: "fegetenv", ptr: Ptr(crate::ucrt::runtime::fegetenv as *const ()) },
    Export { name: "fegetround", ptr: Ptr(crate::ucrt::runtime::fegetround as *const ()) },
    Export { name: "feholdexcept", ptr: Ptr(crate::ucrt::runtime::feholdexcept as *const ()) },
    Export { name: "feof", ptr: Ptr(crate::ucrt::stdio::feof as *const ()) },
    Export { name: "ferror", ptr: Ptr(crate::ucrt::stdio::ferror as *const ()) },
    Export { name: "fesetenv", ptr: Ptr(crate::ucrt::runtime::fesetenv as *const ()) },
    Export { name: "fesetround", ptr: Ptr(crate::ucrt::runtime::fesetround as *const ()) },
    Export { name: "fetestexcept", ptr: Ptr(crate::ucrt::runtime::fetestexcept as *const ()) },
    Export { name: "fflush", ptr: Ptr(crate::ucrt::stdio::fflush as *const ()) },
    Export { name: "fgetc", ptr: Ptr(crate::ucrt::stdio::fgetc as *const ()) },
    Export { name: "fgetpos", ptr: Ptr(crate::ucrt::stdio::fgetpos as *const ()) },
    Export { name: "fgets", ptr: Ptr(crate::ucrt::stdio::fgets as *const ()) },
    Export { name: "fgetwc", ptr: Ptr(crate::ucrt::stdio::fgetwc as *const ()) },
    Export { name: "fgetws", ptr: Ptr(crate::ucrt::stdio::fgetws as *const ()) },
    Export { name: "floor", ptr: Ptr(crate::ucrt::math::floor as *const ()) },
    Export { name: "fma", ptr: Ptr(crate::ucrt::math::fma as *const ()) },
    Export { name: "fmaf", ptr: Ptr(crate::ucrt::math::fmaf as *const ()) },
    Export { name: "fmax", ptr: Ptr(crate::ucrt::math::fmax as *const ()) },
    Export { name: "fmaxf", ptr: Ptr(crate::ucrt::math::fmaxf as *const ()) },
    Export { name: "fmin", ptr: Ptr(crate::ucrt::math::fmin as *const ()) },
    Export { name: "fminf", ptr: Ptr(crate::ucrt::math::fminf as *const ()) },
    Export { name: "fmod", ptr: Ptr(crate::ucrt::math::fmod as *const ()) },
    Export { name: "fopen", ptr: Ptr(crate::ucrt::stdio::fopen as *const ()) },
    Export { name: "fopen_s", ptr: Ptr(crate::ucrt::stdio::fopen_s as *const ()) },
    Export { name: "fprintf", ptr: Ptr(crate::misc::crtdll::fprintf as *const ()) },
    Export { name: "fputc", ptr: Ptr(crate::ucrt::stdio::fputc as *const ()) },
    Export { name: "fputs", ptr: Ptr(crate::ucrt::stdio::fputs as *const ()) },
    Export { name: "fputwc", ptr: Ptr(crate::ucrt::stdio::fputwc as *const ()) },
    Export { name: "fputws", ptr: Ptr(crate::ucrt::stdio::fputws as *const ()) },
    Export { name: "fread", ptr: Ptr(crate::ucrt::stdio::fread as *const ()) },
    Export { name: "fread_s", ptr: Ptr(crate::ucrt::stdio::fread_s as *const ()) },
    Export { name: "free", ptr: Ptr(crate::ucrt::heap::free as *const ()) },
    Export { name: "freopen", ptr: Ptr(crate::ucrt::stdio::freopen as *const ()) },
    Export { name: "frexp", ptr: Ptr(crate::ucrt::math::frexp as *const ()) },
    Export { name: "fscanf", ptr: Ptr(crate::misc::crtdll::fscanf as *const ()) },
    Export { name: "fseek", ptr: Ptr(crate::ucrt::stdio::fseek as *const ()) },
    Export { name: "fsetpos", ptr: Ptr(crate::ucrt::stdio::fsetpos as *const ()) },
    Export { name: "ftell", ptr: Ptr(crate::ucrt::stdio::ftell as *const ()) },
    Export { name: "fwprintf", ptr: Ptr(crate::misc::crtdll::fwprintf as *const ()) },
    Export { name: "fwrite", ptr: Ptr(crate::ucrt::stdio::fwrite as *const ()) },
    Export { name: "getc", ptr: Ptr(crate::ucrt::stdio::getc as *const ()) },
    Export { name: "getchar", ptr: Ptr(crate::ucrt::stdio::getchar as *const ()) },
    Export { name: "getenv", ptr: Ptr(crate::ucrt::env::getenv as *const ()) },
    Export { name: "getenv_s", ptr: Ptr(crate::ucrt::env::getenv_s as *const ()) },
    Export { name: "getwc", ptr: Ptr(crate::ucrt::stdio::getwc as *const ()) },
    Export { name: "ilogb", ptr: Ptr(crate::ucrt::math::ilogb as *const ()) },
    Export { name: "ilogbf", ptr: Ptr(crate::ucrt::math::ilogbf as *const ()) },
    Export { name: "imaxabs", ptr: Ptr(crate::ucrt::convert::imaxabs as *const ()) },
    Export { name: "isalnum", ptr: Ptr(crate::ucrt::string::isalnum as *const ()) },
    Export { name: "isalpha", ptr: Ptr(crate::ucrt::string::isalpha as *const ()) },
    Export { name: "isblank", ptr: Ptr(crate::ucrt::string::isblank as *const ()) },
    Export { name: "iscntrl", ptr: Ptr(crate::ucrt::string::iscntrl as *const ()) },
    Export { name: "isdigit", ptr: Ptr(crate::ucrt::string::isdigit as *const ()) },
    Export { name: "isgraph", ptr: Ptr(crate::ucrt::string::isgraph as *const ()) },
    Export { name: "islower", ptr: Ptr(crate::ucrt::string::islower as *const ()) },
    Export { name: "isprint", ptr: Ptr(crate::ucrt::string::isprint as *const ()) },
    Export { name: "ispunct", ptr: Ptr(crate::ucrt::string::ispunct as *const ()) },
    Export { name: "isspace", ptr: Ptr(crate::ucrt::string::isspace as *const ()) },
    Export { name: "isupper", ptr: Ptr(crate::ucrt::string::isupper as *const ()) },
    Export { name: "iswalnum", ptr: Ptr(crate::ucrt::string::iswalnum as *const ()) },
    Export { name: "iswalpha", ptr: Ptr(crate::ucrt::string::iswalpha as *const ()) },
    Export { name: "iswascii", ptr: Ptr(crate::ucrt::string::iswascii as *const ()) },
    Export { name: "iswblank", ptr: Ptr(crate::ucrt::string::iswblank as *const ()) },
    Export { name: "iswcntrl", ptr: Ptr(crate::ucrt::string::iswcntrl as *const ()) },
    Export { name: "iswctype", ptr: Ptr(crate::ucrt::string::iswctype as *const ()) },
    Export { name: "iswdigit", ptr: Ptr(crate::ucrt::string::iswdigit as *const ()) },
    Export { name: "iswgraph", ptr: Ptr(crate::ucrt::string::iswgraph as *const ()) },
    Export { name: "iswlower", ptr: Ptr(crate::ucrt::string::iswlower as *const ()) },
    Export { name: "iswprint", ptr: Ptr(crate::ucrt::string::iswprint as *const ()) },
    Export { name: "iswpunct", ptr: Ptr(crate::ucrt::string::iswpunct as *const ()) },
    Export { name: "iswspace", ptr: Ptr(crate::ucrt::string::iswspace as *const ()) },
    Export { name: "iswupper", ptr: Ptr(crate::ucrt::string::iswupper as *const ()) },
    Export { name: "iswxdigit", ptr: Ptr(crate::ucrt::string::iswxdigit as *const ()) },
    Export { name: "isxdigit", ptr: Ptr(crate::ucrt::string::isxdigit as *const ()) },
    Export { name: "labs", ptr: Ptr(crate::ucrt::convert::labs as *const ()) },
    Export { name: "ldexp", ptr: Ptr(crate::ucrt::math::ldexp as *const ()) },
    Export { name: "ldiv", ptr: Ptr(crate::ucrt::convert::ldiv as *const ()) },
    Export { name: "lgamma", ptr: Ptr(crate::ucrt::math::lgamma as *const ()) },
    Export { name: "llabs", ptr: Ptr(crate::ucrt::convert::llabs as *const ()) },
    Export { name: "lldiv", ptr: Ptr(crate::ucrt::convert::lldiv as *const ()) },
    Export { name: "llrint", ptr: Ptr(crate::ucrt::math::llrint as *const ()) },
    Export { name: "llrintf", ptr: Ptr(crate::ucrt::math::llrintf as *const ()) },
    Export { name: "llround", ptr: Ptr(crate::ucrt::math::llround as *const ()) },
    Export { name: "llroundf", ptr: Ptr(crate::ucrt::math::llroundf as *const ()) },
    Export { name: "localeconv", ptr: Ptr(crate::ucrt::locale::localeconv as *const ()) },
    Export { name: "log", ptr: Ptr(crate::ucrt::math::log as *const ()) },
    Export { name: "log10", ptr: Ptr(crate::ucrt::math::log10 as *const ()) },
    Export { name: "log1p", ptr: Ptr(crate::ucrt::math::log1p as *const ()) },
    Export { name: "log1pf", ptr: Ptr(crate::ucrt::math::log1pf as *const ()) },
    Export { name: "log2", ptr: Ptr(crate::ucrt::math::log2 as *const ()) },
    Export { name: "log2f", ptr: Ptr(crate::ucrt::math::log2f as *const ()) },
    Export { name: "logb", ptr: Ptr(crate::ucrt::math::logb as *const ()) },
    Export { name: "longjmp", ptr: Ptr(crate::misc::vcruntime140::longjmp as *const ()) },
    Export { name: "lrint", ptr: Ptr(crate::ucrt::math::lrint as *const ()) },
    Export { name: "lrintf", ptr: Ptr(crate::ucrt::math::lrintf as *const ()) },
    Export { name: "lround", ptr: Ptr(crate::ucrt::math::lround as *const ()) },
    Export { name: "lroundf", ptr: Ptr(crate::ucrt::math::lroundf as *const ()) },
    Export { name: "malloc", ptr: Ptr(crate::ucrt::heap::malloc as *const ()) },
    Export { name: "mblen", ptr: Ptr(crate::ucrt::convert::mblen as *const ()) },
    Export { name: "mbrlen", ptr: Ptr(crate::ucrt::convert::mbrlen as *const ()) },
    Export { name: "mbrtowc", ptr: Ptr(crate::ucrt::convert::mbrtowc as *const ()) },
    Export { name: "mbsrtowcs", ptr: Ptr(crate::ucrt::convert::mbsrtowcs as *const ()) },
    Export { name: "mbstowcs", ptr: Ptr(crate::ucrt::convert::mbstowcs as *const ()) },
    Export { name: "mbstowcs_s", ptr: Ptr(crate::ucrt::convert::mbstowcs_s as *const ()) },
    Export { name: "mbtowc", ptr: Ptr(crate::ucrt::convert::mbtowc as *const ()) },
    Export { name: "memchr", ptr: Ptr(crate::ucrt::string::memchr as *const ()) },
    Export { name: "memcmp", ptr: Ptr(crate::ucrt::string::memcmp as *const ()) },
    Export { name: "memcpy", ptr: Ptr(crate::ucrt::string::memcpy as *const ()) },
    Export { name: "memcpy_s", ptr: Ptr(crate::ucrt::string::memcpy_s as *const ()) },
    Export { name: "memmove", ptr: Ptr(crate::ucrt::string::memmove as *const ()) },
    Export { name: "memmove_s", ptr: Ptr(crate::ucrt::string::memmove_s as *const ()) },
    Export { name: "memset", ptr: Ptr(crate::ucrt::string::memset as *const ()) },
    Export { name: "modf", ptr: Ptr(crate::ucrt::math::modf as *const ()) },
    Export { name: "nan", ptr: Ptr(crate::ucrt::math::nan as *const ()) },
    Export { name: "nanf", ptr: Ptr(crate::ucrt::math::nanf as *const ()) },
    Export { name: "nearbyint", ptr: Ptr(crate::ucrt::math::nearbyint as *const ()) },
    Export { name: "nearbyintf", ptr: Ptr(crate::ucrt::math::nearbyintf as *const ()) },
    Export { name: "nextafter", ptr: Ptr(crate::ucrt::math::nextafter as *const ()) },
    Export { name: "nextafterf", ptr: Ptr(crate::ucrt::math::nextafterf as *const ()) },
    Export { name: "perror", ptr: Ptr(crate::ucrt::stdio::perror as *const ()) },
    Export { name: "pow", ptr: Ptr(crate::ucrt::math::pow as *const ()) },
    Export { name: "printf", ptr: Ptr(crate::misc::crtdll::printf as *const ()) },
    Export { name: "putc", ptr: Ptr(crate::ucrt::stdio::putc as *const ()) },
    Export { name: "putchar", ptr: Ptr(crate::ucrt::stdio::putchar as *const ()) },
    Export { name: "puts", ptr: Ptr(crate::ucrt::stdio::puts as *const ()) },
    Export { name: "putwc", ptr: Ptr(crate::ucrt::stdio::putwc as *const ()) },
    Export { name: "qsort", ptr: Ptr(crate::ucrt::convert::qsort as *const ()) },
    Export { name: "qsort_s", ptr: Ptr(crate::ucrt::convert::qsort_s as *const ()) },
    Export { name: "raise", ptr: Ptr(crate::ucrt::runtime::raise as *const ()) },
    Export { name: "rand", ptr: Ptr(crate::ucrt::convert::rand as *const ()) },
    Export { name: "rand_s", ptr: Ptr(crate::ucrt::convert::rand_s as *const ()) },
    Export { name: "realloc", ptr: Ptr(crate::ucrt::heap::realloc as *const ()) },
    Export { name: "remainder", ptr: Ptr(crate::ucrt::math::remainder as *const ()) },
    Export { name: "remainderf", ptr: Ptr(crate::ucrt::math::remainderf as *const ()) },
    Export { name: "remove", ptr: Ptr(crate::ucrt::env::remove as *const ()) },
    Export { name: "rename", ptr: Ptr(crate::ucrt::env::rename as *const ()) },
    Export { name: "rewind", ptr: Ptr(crate::ucrt::stdio::rewind as *const ()) },
    Export { name: "rint", ptr: Ptr(crate::ucrt::math::rint as *const ()) },
    Export { name: "rintf", ptr: Ptr(crate::ucrt::math::rintf as *const ()) },
    Export { name: "round", ptr: Ptr(crate::ucrt::math::round as *const ()) },
    Export { name: "roundf", ptr: Ptr(crate::ucrt::math::roundf as *const ()) },
    Export { name: "scalbn", ptr: Ptr(crate::ucrt::math::scalbn as *const ()) },
    Export { name: "scalbnf", ptr: Ptr(crate::ucrt::math::scalbnf as *const ()) },
    Export { name: "scanf", ptr: Ptr(crate::misc::crtdll::scanf as *const ()) },
    Export { name: "setbuf", ptr: Ptr(crate::ucrt::stdio::setbuf as *const ()) },
    Export { name: "setlocale", ptr: Ptr(crate::ucrt::locale::setlocale as *const ()) },
    Export { name: "setvbuf", ptr: Ptr(crate::ucrt::stdio::setvbuf as *const ()) },
    Export { name: "signal", ptr: Ptr(crate::ucrt::runtime::signal as *const ()) },
    Export { name: "sin", ptr: Ptr(crate::ucrt::math::sin as *const ()) },
    Export { name: "sinh", ptr: Ptr(crate::ucrt::math::sinh as *const ()) },
    Export { name: "sprintf", ptr: Ptr(crate::misc::crtdll::sprintf as *const ()) },
    Export { name: "sqrt", ptr: Ptr(crate::ucrt::math::sqrt as *const ()) },
    Export { name: "srand", ptr: Ptr(crate::ucrt::convert::srand as *const ()) },
    Export { name: "sscanf", ptr: Ptr(crate::misc::crtdll::sscanf as *const ()) },
    Export { name: "strcat", ptr: Ptr(crate::ucrt::string::strcat as *const ()) },
    Export { name: "strcat_s", ptr: Ptr(crate::ucrt::string::strcat_s as *const ()) },
    Export { name: "strchr", ptr: Ptr(crate::ucrt::string::strchr as *const ()) },
    Export { name: "strcmp", ptr: Ptr(crate::ucrt::string::strcmp as *const ()) },
    Export { name: "strcoll", ptr: Ptr(crate::ucrt::string::strcoll as *const ()) },
    Export { name: "strcpy", ptr: Ptr(crate::ucrt::string::strcpy as *const ()) },
    Export { name: "strcpy_s", ptr: Ptr(crate::ucrt::string::strcpy_s as *const ()) },
    Export { name: "strcspn", ptr: Ptr(crate::ucrt::string::strcspn as *const ()) },
    Export { name: "strerror", ptr: Ptr(crate::ucrt::errno::strerror as *const ()) },
    Export { name: "strerror_s", ptr: Ptr(crate::ucrt::errno::strerror_s as *const ()) },
    Export { name: "strftime", ptr: Ptr(crate::ucrt::time::strftime as *const ()) },
    Export { name: "strlen", ptr: Ptr(crate::ucrt::string::strlen as *const ()) },
    Export { name: "strncat", ptr: Ptr(crate::ucrt::string::strncat as *const ()) },
    Export { name: "strncat_s", ptr: Ptr(crate::ucrt::string::strncat_s as *const ()) },
    Export { name: "strncmp", ptr: Ptr(crate::ucrt::string::strncmp as *const ()) },
    Export { name: "strncpy", ptr: Ptr(crate::ucrt::string::strncpy as *const ()) },
    Export { name: "strncpy_s", ptr: Ptr(crate::ucrt::string::strncpy_s as *const ()) },
    Export { name: "strnlen", ptr: Ptr(crate::ucrt::string::strnlen as *const ()) },
    Export { name: "strpbrk", ptr: Ptr(crate::ucrt::string::strpbrk as *const ()) },
    Export { name: "strrchr", ptr: Ptr(crate::ucrt::string::strrchr as *const ()) },
    Export { name: "strspn", ptr: Ptr(crate::ucrt::string::strspn as *const ()) },
    Export { name: "strstr", ptr: Ptr(crate::ucrt::string::strstr as *const ()) },
    Export { name: "strtod", ptr: Ptr(crate::ucrt::convert::strtod as *const ()) },
    Export { name: "strtof", ptr: Ptr(crate::ucrt::convert::strtof as *const ()) },
    Export { name: "strtoimax", ptr: Ptr(crate::ucrt::convert::strtoimax as *const ()) },
    Export { name: "strtok", ptr: Ptr(crate::ucrt::string::strtok as *const ()) },
    Export { name: "strtok_s", ptr: Ptr(crate::ucrt::string::strtok_s as *const ()) },
    Export { name: "strtol", ptr: Ptr(crate::ucrt::convert::strtol as *const ()) },
    Export { name: "strtold", ptr: Ptr(crate::ucrt::convert::strtold as *const ()) },
    Export { name: "strtoll", ptr: Ptr(crate::ucrt::convert::strtoll as *const ()) },
    Export { name: "strtoul", ptr: Ptr(crate::ucrt::convert::strtoul as *const ()) },
    Export { name: "strtoull", ptr: Ptr(crate::ucrt::convert::strtoull as *const ()) },
    Export { name: "strtoumax", ptr: Ptr(crate::ucrt::convert::strtoumax as *const ()) },
    Export { name: "strxfrm", ptr: Ptr(crate::ucrt::string::strxfrm as *const ()) },
    Export { name: "swscanf", ptr: Ptr(crate::misc::crtdll::swscanf as *const ()) },
    Export { name: "system", ptr: Ptr(crate::ucrt::runtime::system as *const ()) },
    Export { name: "tan", ptr: Ptr(crate::ucrt::math::tan as *const ()) },
    Export { name: "tanh", ptr: Ptr(crate::ucrt::math::tanh as *const ()) },
    Export { name: "tgamma", ptr: Ptr(crate::ucrt::math::tgamma as *const ()) },
    Export { name: "tmpfile", ptr: Ptr(crate::ucrt::stdio::tmpfile as *const ()) },
    Export { name: "tolower", ptr: Ptr(crate::ucrt::string::tolower as *const ()) },
    Export { name: "toupper", ptr: Ptr(crate::ucrt::string::toupper as *const ()) },
    Export { name: "towctrans", ptr: Ptr(crate::misc::msvcm80::towctrans as *const ()) },
    Export { name: "towlower", ptr: Ptr(crate::ucrt::string::towlower as *const ()) },
    Export { name: "towupper", ptr: Ptr(crate::ucrt::string::towupper as *const ()) },
    Export { name: "trunc", ptr: Ptr(crate::ucrt::math::trunc as *const ()) },
    Export { name: "truncf", ptr: Ptr(crate::ucrt::math::truncf as *const ()) },
    Export { name: "ungetc", ptr: Ptr(crate::ucrt::stdio::ungetc as *const ()) },
    Export { name: "ungetwc", ptr: Ptr(crate::ucrt::stdio::ungetwc as *const ()) },
    Export { name: "vfprintf", ptr: Ptr(crate::msvcrt::vfprintf as *const ()) },
    Export { name: "wcrtomb", ptr: Ptr(crate::ucrt::convert::wcrtomb as *const ()) },
    Export { name: "wcrtomb_s", ptr: Ptr(crate::ucrt::convert::wcrtomb_s as *const ()) },
    Export { name: "wcscat", ptr: Ptr(crate::ucrt::string::wcscat as *const ()) },
    Export { name: "wcscat_s", ptr: Ptr(crate::ucrt::string::wcscat_s as *const ()) },
    Export { name: "wcschr", ptr: Ptr(crate::ucrt::string::wcschr as *const ()) },
    Export { name: "wcscmp", ptr: Ptr(crate::ucrt::string::wcscmp as *const ()) },
    Export { name: "wcscoll", ptr: Ptr(crate::ucrt::string::wcscoll as *const ()) },
    Export { name: "wcscpy", ptr: Ptr(crate::ucrt::string::wcscpy as *const ()) },
    Export { name: "wcscpy_s", ptr: Ptr(crate::ucrt::string::wcscpy_s as *const ()) },
    Export { name: "wcscspn", ptr: Ptr(crate::ucrt::string::wcscspn as *const ()) },
    Export { name: "wcsftime", ptr: Ptr(crate::ucrt::time::wcsftime as *const ()) },
    Export { name: "wcslen", ptr: Ptr(crate::ucrt::string::wcslen as *const ()) },
    Export { name: "wcsncat", ptr: Ptr(crate::ucrt::string::wcsncat as *const ()) },
    Export { name: "wcsncat_s", ptr: Ptr(crate::ucrt::string::wcsncat_s as *const ()) },
    Export { name: "wcsncmp", ptr: Ptr(crate::ucrt::string::wcsncmp as *const ()) },
    Export { name: "wcsncpy", ptr: Ptr(crate::ucrt::string::wcsncpy as *const ()) },
    Export { name: "wcsncpy_s", ptr: Ptr(crate::ucrt::string::wcsncpy_s as *const ()) },
    Export { name: "wcsnlen", ptr: Ptr(crate::ucrt::string::wcsnlen as *const ()) },
    Export { name: "wcspbrk", ptr: Ptr(crate::ucrt::string::wcspbrk as *const ()) },
    Export { name: "wcsrchr", ptr: Ptr(crate::ucrt::string::wcsrchr as *const ()) },
    Export { name: "wcsrtombs", ptr: Ptr(crate::ucrt::convert::wcsrtombs as *const ()) },
    Export { name: "wcsspn", ptr: Ptr(crate::ucrt::string::wcsspn as *const ()) },
    Export { name: "wcsstr", ptr: Ptr(crate::ucrt::string::wcsstr as *const ()) },
    Export { name: "wcstod", ptr: Ptr(crate::ucrt::convert::wcstod as *const ()) },
    Export { name: "wcstof", ptr: Ptr(crate::ucrt::convert::wcstof as *const ()) },
    Export { name: "wcstoimax", ptr: Ptr(crate::ucrt::convert::wcstoimax as *const ()) },
    Export { name: "wcstok", ptr: Ptr(crate::ucrt::string::_wcstok as *const ()) },
    Export { name: "wcstok_s", ptr: Ptr(crate::ucrt::string::wcstok_s as *const ()) },
    Export { name: "wcstol", ptr: Ptr(crate::ucrt::convert::wcstol as *const ()) },
    Export { name: "wcstold", ptr: Ptr(crate::ucrt::convert::wcstold as *const ()) },
    Export { name: "wcstoll", ptr: Ptr(crate::ucrt::convert::wcstoll as *const ()) },
    Export { name: "wcstombs", ptr: Ptr(crate::ucrt::convert::wcstombs as *const ()) },
    Export { name: "wcstombs_s", ptr: Ptr(crate::ucrt::convert::wcstombs_s as *const ()) },
    Export { name: "wcstoul", ptr: Ptr(crate::ucrt::convert::wcstoul as *const ()) },
    Export { name: "wcstoull", ptr: Ptr(crate::ucrt::convert::wcstoull as *const ()) },
    Export { name: "wcstoumax", ptr: Ptr(crate::ucrt::convert::wcstoumax as *const ()) },
    Export { name: "wcsxfrm", ptr: Ptr(crate::ucrt::string::wcsxfrm as *const ()) },
    Export { name: "wctob", ptr: Ptr(crate::ucrt::convert::wctob as *const ()) },
    Export { name: "wctomb", ptr: Ptr(crate::ucrt::convert::wctomb as *const ()) },
    Export { name: "wctomb_s", ptr: Ptr(crate::ucrt::convert::wctomb_s as *const ()) },
    Export { name: "wctrans", ptr: Ptr(crate::misc::msvcm80::wctrans as *const ()) },
    Export { name: "wctype", ptr: Ptr(crate::misc::msvcm80::wctype as *const ()) },
    Export { name: "wmemcpy_s", ptr: Ptr(crate::ucrt::string::wmemcpy_s as *const ()) },
    Export { name: "wmemmove_s", ptr: Ptr(crate::ucrt::string::wmemmove_s as *const ()) },
    Export { name: "wprintf", ptr: Ptr(crate::misc::crtdll::wprintf as *const ()) },
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shared_win64_crt_exports_use_real_entry_points_and_live_mbctype() {
        for name in [
            "_mbslen_l", "_mbsnbcnt", "_mbsncpy_s_l", "_mbcjmstojis", "_mbsicoll_l",
            "_strnset_s", "_iswupper_l", "_strtoimax_l", "_wcstombs_s_l", "_lfind_s",
            "_aligned_offset_recalloc", "_wcreat", "_fread_nolock_s", "_gmtime32_s",
            "_fpclassf", "_nextafterf", "_scalbf", "modff",
        ] {
            let actual = crate::lookup("msvcr120.dll", name).unwrap_or_else(|| panic!("missing {name}"));
            assert_eq!(actual, crate::lookup("ucrtbase.dll", name).unwrap(), "{name}");
        }
        for name in ["_mbslen", "_mbsinc", "_mbsnbcmp", "_mbctoupper", "_ismbslead", "_ismbchira"] {
            assert_eq!(
                crate::lookup("crtdll.dll", name).unwrap_or_else(|| panic!("missing {name}")),
                crate::lookup("ucrtbase.dll", name).unwrap(), "{name}"
            );
        }
        unsafe {
            let old = crate::ucrt::locale::_getmbcp();
            let table = crate::lookup("msvcr120.dll", "_mbctype").unwrap().cast::<u8>();
            assert_eq!(crate::ucrt::locale::_setmbcp(932), 0);
            assert_eq!(table, crate::ucrt::locale::__p__mbctype().cast_const());
            assert_ne!(*table.add(0x82 + 1) & 4, 0);
            assert_eq!(crate::ucrt::locale::_setmbcp(0), 0);
            assert_eq!(*table.add(0x82 + 1) & 4, 0);
            assert_eq!(crate::ucrt::locale::_setmbcp(old), 0);
        }
    }

    #[test]
    fn secure_wide_format_and_scan_use_legacy_units() {
        let fmt: Vec<u16> = "%S %s\0".encode_utf16().collect();
        let wide: Vec<u16> = "xy\0".encode_utf16().collect();
        let narrow = *b"ab\0\0";
        let mut output = [0xaaaa_u16; 8];
        let print = [
            output.as_mut_ptr() as u64, 6, fmt.as_ptr() as u64,
            narrow.as_ptr() as u64, wide.as_ptr() as u64,
        ];
        assert_eq!(unsafe { swprintf_s_impl(print.as_ptr()) }, 5);
        assert_eq!(output, [97, 98, 32, 120, 121, 0, 0xaaaa, 0xaaaa]);
        let mut out_bytes = [0xcc_u8; 8];
        let mut out_wide = [0xaaaa_u16; 4];
        let scan = [
            output.as_ptr() as u64, fmt.as_ptr() as u64,
            out_bytes.as_mut_ptr() as u64, 3, out_wide.as_mut_ptr() as u64, 3,
        ];
        assert_eq!(unsafe { swscanf_s_impl(scan.as_ptr()) }, 2);
        assert_eq!(out_bytes, [97, 98, 0, 0xcc, 0xcc, 0xcc, 0xcc, 0xcc]);
        assert_eq!(out_wide, [120, 121, 0, 0xaaaa]);
    }

    #[test]
    fn extra_exports_unique_and_non_null() {
        let mut seen = std::collections::HashSet::new();
        for e in EXTRA_EXPORTS {
            assert!(seen.insert(e.name), "duplicate export: {}", e.name);
            assert!(!e.ptr.0.is_null(), "null export: {}", e.name);
        }
        assert!(EXTRA_EXPORTS.len() >= 950);
    }

    #[test]
    fn fma3_symlink_and_concrt_forwarding() {
        unsafe {
            assert_eq!(m120_get_fma3_enable(), 0);
            assert_eq!(m120_set_fma3_enable(1), 1);
            assert_eq!(m120_get_fma3_enable(), 1);
            assert_eq!(m120_set_fma3_enable(0), 0);

            // NULL link/target fails cleanly
            assert_eq!(m120_crt_create_symlink_w(ptr::null(), ptr::null(), 0), 0);

            // Concurrency forwarding resolves real concrt140 symbols
            assert_ne!(resolve_concrt140("?_GetConcurrency@details@Concurrency@@YAIXZ"), 0);
            let conc = cc_092();
            assert!(conc >= 1);
        }
    }

    #[test]
    fn std_exception_and_frame_info_lifecycle() {
        unsafe {
            let mut exc = MsvcException { vtable: ptr::null(), what: ptr::null(), do_free: 0 };
            let msg = b"boom\0".as_ptr();
            m120_exc_ctor_str(&mut exc, &msg);
            let w = m120_exc_what(&exc);
            assert_eq!(std::ffi::CStr::from_ptr(w.cast()).to_str().unwrap(), "boom");
            // Virtual destructor (slot 0) must be registered for ARM64 VA_DISPATCH
            assert_eq!(
                crate::com::com_call_slot_raw((&mut exc as *mut MsvcException).cast(), 0, &[0]),
                Some((&mut exc as *mut MsvcException) as u64)
            );
            assert!(exc.what.is_null());

            let obj = 0x1234usize as *const c_void;
            assert_eq!(m120_is_exc_obj_to_be_destroyed(obj), 1);
            let mut fi = FrameInfo { object: ptr::null(), next: ptr::null_mut() };
            m120_create_frame_info(&mut fi, obj);
            assert_eq!(m120_is_exc_obj_to_be_destroyed(obj), 0);
            m120_find_and_unlink_frame(&mut fi);
            assert_eq!(m120_is_exc_obj_to_be_destroyed(obj), 1);
        }
    }

    #[test]
    fn c99_complex_math_and_imaxdiv() {
        unsafe {
            let mut z = Dcomplex { val: [0.0, 0.0] };
            m120_cbuild(&mut z, 3.0, 4.0);
            assert!((m120_creal(&z) - 3.0).abs() < 1e-12);
            assert!((m120_cimag(&z) - 4.0).abs() < 1e-12);

            let fz = m120_fcbuild(1.5, -2.5);
            assert!((m120_crealf(fz) - 1.5).abs() < 1e-6);
            assert!((m120_cimagf(fz) + 2.5).abs() < 1e-6);

            let mut quo = 0i32;
            let rem = m120_remquo(10.0, 3.0, &mut quo);
            assert!((rem - 1.0).abs() < 1e-12);
            assert_eq!(quo, 3);

            let mut d = ImaxDivT { quot: 0, rem: 0 };
            m120_imaxdiv(&mut d, 17, 5);
            assert_eq!(d.quot, 3);
            assert_eq!(d.rem, 2);

            // scalbln / scalblnf edge cases: no NaN for 0 * 2^1024, no overflow for 1e-300 * 2^1024
            assert_eq!(m120_scalbln(0.0, 1024), 0.0);
            let tiny_scaled = m120_scalbln(1e-300, 1024);
            assert!(tiny_scaled.is_finite() && tiny_scaled > 0.0);
            assert_eq!(m120_scalblnf(0.0, 200), 0.0);
            let tiny_f = m120_scalblnf(1e-35, 130);
            assert!(tiny_f.is_finite() && tiny_f > 0.0);

            // pure-Rust nexttowardf handles f64 distinction cleanly
            let up = m120_nexttowardf(1.0f32, 1.0 + 1e-12);
            assert_eq!(up, 1.0f32.next_up());
            let dn = m120_nexttowardf(1.0f32, 1.0 - 1e-12);
            assert_eq!(dn, 1.0f32.next_down());
            assert_eq!(m120_nexttowardf(-0.0f32, 0.0f64).to_bits(), 0.0f32.to_bits());
        }
    }

    #[test]
    fn secure_scanf_ctype_table_and_sys_errlist() {
        unsafe {
            // sscanf_s with %s consumes (dst, buf_size) pair cleanly before %d
            let mut word = [0u8; 16];
            let mut num: i32 = 0;
            let input = b"hello 42\0";
            let fmt = b"%s %d\0";
            let args: [u64; 5] = [
                input.as_ptr() as u64,
                fmt.as_ptr() as u64,
                word.as_mut_ptr() as u64,
                word.len() as u64,
                (&mut num as *mut i32) as u64,
            ];
            assert_eq!(sscanf_s_impl(args.as_ptr()), 2);
            assert_eq!(&word[..5], b"hello");
            assert_eq!(num, 42);

            // _pctype ASCII table must be populated (non-zero for 'A', '5', ' ')
            let pctype = *m120_p_pctype();
            assert_ne!(*pctype.add(b'A' as usize) & 0x0001, 0);
            assert_ne!(*pctype.add(b'5' as usize) & 0x0004, 0);
            assert_ne!(*pctype.add(b' ' as usize) & 0x0008, 0);

            // _sys_errlist has all 43 valid strings matching _sys_nerr
            assert_eq!(DATA_SYS_NERR.load(Ordering::Acquire) as usize, crate::misc::crtdll::SYS_ERRLIST_43.0.len());
            assert_eq!(
                std::ffi::CStr::from_ptr(crate::misc::crtdll::SYS_ERRLIST_43.0[22].cast()).to_str().unwrap(),
                "Invalid argument"
            );
        }
    }
}
