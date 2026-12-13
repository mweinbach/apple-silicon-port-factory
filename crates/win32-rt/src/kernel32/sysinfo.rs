//! System information: CPU features, memory, version, topology.

use crate::strings::*;
use crate::teb::{OS_BUILD, OS_MAJOR, OS_MINOR};
use crate::types::*;
use std::sync::atomic::{AtomicUsize, Ordering};

mod identity;
// @exports SetComputerNameA SetComputerNameW SetComputerNameExA SetComputerNameExW
// @exports GetFirmwareEnvironmentVariableA GetFirmwareEnvironmentVariableW
// @exports SetFirmwareEnvironmentVariableA SetFirmwareEnvironmentVariableW
pub use identity::{
    SetComputerNameA, SetComputerNameW, SetComputerNameExA, SetComputerNameExW,
    GetFirmwareEnvironmentVariableA, GetFirmwareEnvironmentVariableW,
    SetFirmwareEnvironmentVariableA, SetFirmwareEnvironmentVariableW,
};

mod pressure;
pub(crate) use pressure::memory_notification_name;

/// Synthetic x86_64 CPUID leaves (AVX2 + FMA + BMI1/2 + SSE4.2 + F16C + MOVBE + POPCNT + LZCNT + CX16)
/// used when running natively on `aarch64` without Rosetta. Topology fields mirror the shared
/// `process::cpu_topology()` source.
pub fn synthetic_cpuid(leaf: u32, sub: u32) -> (u32, u32, u32, u32) {
    let topo = crate::process::cpu_topology();
    let cores = topo.guest_logical.clamp(1, 64);
    match (leaf, sub) {
        (0, _) => (0x1f, 0x756e_6547, 0x6c65_746e, 0x4965_6e69),
        (1, _) => (
            0x0009_06ea,
            (cores << 16) | 0x0800,
            (1 << 0)
                | (1 << 9)
                | (1 << 12)
                | (1 << 13)
                | (1 << 19)
                | (1 << 20)
                | (1 << 22)
                | (1 << 23)
                | (1 << 26)
                | (1 << 27)
                | (1 << 28)
                | (1 << 29)
                | (1 << 30),
            (1 << 0)
                | (1 << 4)
                | (1 << 8)
                | (1 << 15)
                | (1 << 19)
                | (1 << 23)
                | (1 << 24)
                | (1 << 25)
                | (1 << 26)
                | (u32::from(cores > 1) << 28),
        ),
        (4, 0..=3) => {
            let line = topo.cache_line_bytes.max(64);
            let ways = 8u32;
            let (kind, level, size, sharing) = match sub {
                0 => (1, 1, topo.l1d_bytes, 1),
                1 => (2, 1, topo.l1i_bytes, 1),
                2 => (3, 2, topo.l2_bytes, cores),
                _ => (3, 3, topo.l3_bytes, cores),
            };
            let sets = (size / (ways * line)).max(1);
            let eax = kind | (level << 5) | (1 << 8) | ((sharing - 1) << 14) | ((cores - 1) << 26);
            (eax, ((ways - 1) << 22) | (line - 1), sets - 1, 0)
        }
        (7, 0) => (
            1,
            (1 << 3) | (1 << 5) | (1 << 8) | (1 << 9) | (1 << 13) | (1 << 18) | (1 << 19),
            1 << 8,
            1 << 14,
        ),
        (7, 1) => (1 << 4, 0, 0, 0),
        (0xb | 0x1f, 0) => (0, 1, 1 << 8, 0),
        (0xb | 0x1f, 1) => (cores.next_power_of_two().ilog2(), cores, (2 << 8) | 1, 0),
        (0xb | 0x1f, _) => (0, 0, sub & 0xff, 0),
        (0x8000_0000, _) => (0x8000_0008, 0, 0, 0),
        (0x8000_0001, _) => (0, 0, 1 << 5, (1 << 27) | (1 << 29)),
        (0x8000_0008, _) => {
            let apic_bits = cores.next_power_of_two().ilog2().min(15);
            let ecx = (apic_bits << 12) | ((cores - 1) & 0xff);
            (48 << 8 | 48, 0, ecx, 0)
        }
        _ => (0, 0, 0, 0),
    }
}

#[cfg(target_arch = "x86_64")]
fn cpuid(leaf: u32, sub: u32) -> (u32, u32, u32, u32) {
    let r = std::arch::x86_64::__cpuid_count(leaf, sub);
    (r.eax, r.ebx, r.ecx, r.edx)
}

#[cfg(not(target_arch = "x86_64"))]
fn cpuid(leaf: u32, sub: u32) -> (u32, u32, u32, u32) {
    synthetic_cpuid(leaf, sub)
}

/// `IsProcessorFeaturePresent` from the CPUID that Rosetta (or synthetic CPUID on aarch64) reports.
pub fn processor_feature(f: u32) -> bool {
    let (_, _, c1, d1) = cpuid(1, 0);
    let (_, b7, _, _) = cpuid(7, 0);
    let (_, _, _, de1) = cpuid(0x8000_0001, 0);
    let osxsave = c1 >> 27 & 1 == 1;
    let xcr0 = if osxsave {
        #[cfg(target_arch = "x86_64")]
        {
            let lo: u32;
            let hi: u32;
            unsafe { std::arch::asm!("xgetbv", in("ecx") 0, out("eax") lo, out("edx") hi) };
            (hi as u64) << 32 | lo as u64
        }
        #[cfg(not(target_arch = "x86_64"))]
        {
            0x7u64
        }
    } else {
        0
    };
    let avx_os = xcr0 & 6 == 6;
    match f {
        0 => false,              // PF_FLOATING_POINT_PRECISION_ERRATA
        1 => false,              // PF_FLOATING_POINT_EMULATED
        2 => d1 >> 8 & 1 == 1,   // PF_COMPARE_EXCHANGE_DOUBLE (cx8)
        3 => d1 >> 23 & 1 == 1,  // PF_MMX_INSTRUCTIONS_AVAILABLE
        6 => d1 >> 25 & 1 == 1,  // PF_XMMI_INSTRUCTIONS_AVAILABLE (SSE)
        7 => false,              // PF_3DNOW
        8 => d1 >> 4 & 1 == 1,   // PF_RDTSC_INSTRUCTION_AVAILABLE
        9 => true,               // PF_PAE_ENABLED
        10 => d1 >> 26 & 1 == 1, // PF_XMMI64 (SSE2)
        11 => d1 >> 24 & 1 == 1, // PF_SSE_DAZ_MODE_AVAILABLE (FXSR)
        12 => true,              // PF_NX_ENABLED
        13 => c1 & 1 == 1,       // PF_SSE3
        14 => c1 >> 13 & 1 == 1, // PF_COMPARE_EXCHANGE128
        15 => true,              // PF_COMPARE64_EXCHANGE128
        16 => false,             // PF_CHANNELS_ENABLED
        17 => osxsave,           // PF_XSAVE_ENABLED
        20 => false,             // PF_SECOND_LEVEL_ADDRESS_TRANSLATION
        21 => false,             // PF_VIRT_FIRMWARE_ENABLED
        22 => false,             // PF_RDWRFSGSBASE_AVAILABLE
        23 => true,              // PF_FASTFAIL_AVAILABLE (int 0x29; the loader decodes it)
        24 => false,             // PF_ARM_DIVIDE
        28 => c1 >> 30 & 1 == 1, // PF_RDRAND
        32 => de1 >> 27 & 1 == 1, // PF_RDTSCP
        36 => c1 >> 9 & 1 == 1,  // PF_SSSE3
        37 => c1 >> 19 & 1 == 1, // PF_SSE4_1
        38 => c1 >> 20 & 1 == 1, // PF_SSE4_2
        39 => c1 >> 28 & 1 == 1 && avx_os, // PF_AVX
        40 => b7 >> 5 & 1 == 1 && avx_os,  // PF_AVX2
        41 => b7 >> 16 & 1 == 1 && xcr0 & 0xe0 == 0xe0, // PF_AVX512F
        42 => b7 >> 9 & 1 == 1, // PF_ERMS_AVAILABLE
        _ => false,
    }
}

pub unsafe extern "win64" fn IsProcessorFeaturePresent(f: u32) -> BOOL {
    processor_feature(f) as BOOL
}

#[repr(C)]
pub struct SYSTEM_INFO {
    pub wProcessorArchitecture: u16,
    pub wReserved: u16,
    pub dwPageSize: u32,
    pub lpMinimumApplicationAddress: usize,
    pub lpMaximumApplicationAddress: usize,
    pub dwActiveProcessorMask: usize,
    pub dwNumberOfProcessors: u32,
    pub dwProcessorType: u32,
    pub dwAllocationGranularity: u32,
    pub wProcessorLevel: u16,
    pub wProcessorRevision: u16,
}

pub fn fill_system_info(si: &mut SYSTEM_INFO) {
    let n = crate::process::num_cpus();
    let (a1, _, _, _) = cpuid(1, 0);
    si.wProcessorArchitecture = 9; // AMD64
    si.wReserved = 0;
    si.dwPageSize = 0x1000;
    si.lpMinimumApplicationAddress = 0x10000;
    si.lpMaximumApplicationAddress = 0x7FFF_FFFE_FFFF;
    si.dwActiveProcessorMask = crate::process::active_processor_mask();
    si.dwNumberOfProcessors = n;
    si.dwProcessorType = 8664;
    si.dwAllocationGranularity = 0x10000;
    si.wProcessorLevel = ((a1 >> 8) & 0xf) as u16;
    si.wProcessorRevision = (a1 & 0xffff) as u16;
}

pub unsafe extern "win64" fn GetSystemInfo(si: *mut SYSTEM_INFO) {
    let mut info = std::mem::zeroed();
    fill_system_info(&mut info);
    si.write_unaligned(info);
}

pub unsafe extern "win64" fn GetNativeSystemInfo(si: *mut SYSTEM_INFO) {
    GetSystemInfo(si);
}

// Wine 12.0-rc2 dlls/kernelbase/process.c, GetMachineTypeAttributes.
// Copyright 1996, 1998 Alexandre Julliard. LGPL-2.1-or-later.
// Match GetNativeSystemInfo, IsWow64Process2 and the PE loader. There is
// no WOW64 container for 32-bit images. A SysWOW64 path by itself does
// not make those images executable.
pub unsafe extern "win64" fn GetMachineTypeAttributes(machine: u16, attributes: *mut u32) -> HRESULT {
    if attributes.is_null() {
        return E_POINTER;
    }
    const USER_ENABLED: u32 = 1;
    const KERNEL_ENABLED: u32 = 2;
    const WOW64_CONTAINER: u32 = 4;
    const SYSTEM_SUPPORTED_PROCESSOR_ARCHITECTURES_2: u32 = 230;

    let process: HANDLE = std::ptr::null_mut();
    let mut machines = [0u32; 8];
    let status = crate::ntdll::NtQuerySystemInformationEx(
        SYSTEM_SUPPORTED_PROCESSOR_ARCHITECTURES_2,
        std::ptr::addr_of!(process).cast(),
        std::mem::size_of_val(&process) as u32,
        machines.as_mut_ptr().cast(),
        std::mem::size_of_val(&machines) as u32,
        std::ptr::null_mut(),
    );
    if status != 0 {
        return status | 0x1000_0000; // HRESULT_FROM_NT
    }
    let mut result = 0;
    for record in machines.into_iter().take_while(|&m| m as u16 != 0) {
        if record as u16 != machine {
            continue;
        }
        // SYSTEM_SUPPORTED_PROCESSOR_ARCHITECTURES_INFORMATION stores
        // Machine in the low WORD, followed by its mode bit fields.
        if record & (1 << 16) != 0 { result |= KERNEL_ENABLED; }
        if record & (1 << 17) != 0 { result |= USER_ENABLED; }
        if record & (1 << 20) != 0 { result |= WOW64_CONTAINER; }
    }
    attributes.write_unaligned(result);
    S_OK
}

#[repr(C)]
pub struct OSVERSIONINFOEXW {
    pub dwOSVersionInfoSize: u32,
    pub dwMajorVersion: u32,
    pub dwMinorVersion: u32,
    pub dwBuildNumber: u32,
    pub dwPlatformId: u32,
    pub szCSDVersion: [u16; 128],
    pub wServicePackMajor: u16,
    pub wServicePackMinor: u16,
    pub wSuiteMask: u16,
    pub wProductType: u8,
    pub wReserved: u8,
}

// Version checks adapted from Wine 12.0-rc2 dlls/kernel32/version.c and
// dlls/ntdll/version.c (LGPL-2.1-or-later). Copyright 1997 Marcus Meissner,
// 1998 Patrik Stridvall, 1998, 2003 Andreas Mohr, 1997, 2003 Alexandre Julliard.
// Keep the version and SKU consistent with this runtime's PEB, KUSER and RtlGetVersion.
const VERSION_SUITE: u16 = 0x100; // VER_SUITE_SINGLEUSERTS
const VERSION_PRODUCT: u8 = 1; // VER_NT_WORKSTATION
const ERROR_OLD_WIN_VERSION: u32 = 1150;

unsafe fn write_version_info(v: *mut u8, base: usize) -> BOOL {
    if v.is_null() {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let size = v.cast::<u32>().read_unaligned() as usize;
    if size != base && size != base + 8 {
        crate::teb::set_last_error(err::ERROR_INSUFFICIENT_BUFFER);
        return FALSE;
    }
    for (i, value) in [OS_MAJOR, OS_MINOR, OS_BUILD, 2].into_iter().enumerate() {
        v.add(4 * (i + 1)).cast::<u32>().write_unaligned(value);
    }
    // The legacy structure ends just after the service-pack string. Never
    // dereference an EX struct when the caller allocated only OSVERSIONINFO.
    std::ptr::write_bytes(v.add(20), 0, size - 20);
    if size > base {
        v.add(base + 4).cast::<u16>().write_unaligned(VERSION_SUITE);
        v.add(base + 6).write(VERSION_PRODUCT);
    }
    TRUE
}

pub unsafe extern "win64" fn GetVersionExW(v: *mut OSVERSIONINFOEXW) -> BOOL {
    write_version_info(v.cast(), 276)
}

pub unsafe extern "win64" fn GetVersionExA(v: *mut u8) -> BOOL {
    write_version_info(v, 148)
}

pub unsafe extern "win64" fn GetVersion() -> u32 {
    (OS_BUILD << 16) | (OS_MINOR << 8) | OS_MAJOR
}

pub unsafe extern "win64" fn VerSetConditionMask(mask: u64, type_bits: u32, cond: u8) -> u64 {
    let fields = type_bits & 0xff;
    if fields == 0 {
        return mask;
    }
    // VerSetConditionMask only uses the highest known bit if given several.
    mask | (u64::from(cond & 7) << (fields.ilog2() * 3))
}

fn ver_cmp(cond: u8, left: u32, right: u32) -> bool {
    match cond {
        1 => left == right,
        2 => left > right,
        3 => left >= right,
        4 => left < right,
        5 => left <= right,
        _ => false,
    }
}

// A missing operator makes later fields inherit the previous direction.
// An explicit compatible operator on an equal field can refine a comparison.
fn version_condition(previous: &mut u8, condition: u8) -> u8 {
    match (*previous, condition) {
        (0, _) | (1, 1..=5) => *previous = condition,
        (2 | 3, 1..=3) | (4 | 5, 1 | 4 | 5) => return condition,
        _ => {}
    }
    if condition == 0 {
        *previous |= 0x10;
    }
    *previous & 0xf
}

unsafe fn verify_version(v: *const u8, base: usize, fields: u32, conditions: u64) -> BOOL {
    if v.is_null() || fields == 0 || conditions == 0 {
        crate::teb::set_last_error(err::ERROR_BAD_ARGUMENTS);
        return FALSE;
    }
    let op = |slot: u32| ((conditions >> (3 * slot)) & 7) as u8;
    let mismatch = || {
        crate::teb::set_last_error(ERROR_OLD_WIN_VERSION);
        FALSE
    };
    if fields & 0x80 != 0 && !ver_cmp(op(7), VERSION_PRODUCT.into(), v.add(base + 6).read().into()) {
        return mismatch();
    }
    if fields & 0x40 != 0 {
        let requested = v.add(base + 4).cast::<u16>().read_unaligned();
        match op(6) {
            6 if requested & VERSION_SUITE == requested => {} // VER_AND
            7 if requested == 0 || requested & VERSION_SUITE != 0 => {} // VER_OR
            6 | 7 => return mismatch(),
            _ => {
                crate::teb::set_last_error(err::ERROR_BAD_ARGUMENTS);
                return FALSE;
            }
        }
    }
    for (slot, offset, current) in [(3, 16, 2), (2, 12, OS_BUILD)] {
        if fields & (1 << slot) != 0 && !ver_cmp(op(slot), current, v.add(offset).cast::<u32>().read_unaligned()) {
            return mismatch();
        }
    }
    // Compare major, minor, SP major, SP minor in order. Continue through
    // equal components even when their strict operator would fail alone.
    let mut previous = 0;
    let mut matches = true;
    for (slot, offset, current) in [(1, 4, OS_MAJOR), (0, 8, OS_MINOR), (5, base, 0), (4, base + 2, 0)] {
        if fields & (1 << slot) == 0 {
            continue;
        }
        let requested = if offset < base {
            v.add(offset).cast::<u32>().read_unaligned()
        } else {
            u32::from(v.add(offset).cast::<u16>().read_unaligned())
        };
        let condition = version_condition(&mut previous, op(slot));
        matches = ver_cmp(condition, current, requested);
        if current != requested || !(1..=5).contains(&condition) {
            break;
        }
    }
    if matches { TRUE } else { mismatch() }
}

pub unsafe extern "win64" fn VerifyVersionInfoW(v: *const OSVERSIONINFOEXW, type_mask: u32, cond_mask: u64) -> BOOL {
    verify_version(v.cast(), 276, type_mask, cond_mask)
}

pub unsafe extern "win64" fn VerifyVersionInfoA(v: *const u8, type_mask: u32, cond_mask: u64) -> BOOL {
    verify_version(v, 148, type_mask, cond_mask)
}

#[repr(C)]
pub struct MEMORYSTATUSEX {
    pub dwLength: u32,
    pub dwMemoryLoad: u32,
    pub ullTotalPhys: u64,
    pub ullAvailPhys: u64,
    pub ullTotalPageFile: u64,
    pub ullAvailPageFile: u64,
    pub ullTotalVirtual: u64,
    pub ullAvailVirtual: u64,
    pub ullAvailExtendedVirtual: u64,
}

/// Conservative headroom for callers without a failure channel.
pub fn available_physical_memory() -> u64 {
    try_available_physical_memory().unwrap_or(0)
}

/// Free + inactive + purgeable pages from Mach VM statistics. Win32 and
/// NT callers can distinguish a failed query from zero available memory.
pub(crate) fn try_available_physical_memory() -> Option<u64> {
    extern "C" {
        static mach_task_self_: libc::mach_port_t;
        fn mach_host_self() -> libc::mach_port_t;
        fn mach_port_deallocate(task: libc::mach_port_t, name: libc::mach_port_t) -> i32;
    }
    unsafe {
        let mut stats: libc::vm_statistics64 = std::mem::zeroed();
        let word = std::mem::size_of::<libc::integer_t>();
        let mut count = (std::mem::size_of::<libc::vm_statistics64>() / word) as u32;
        let host = mach_host_self();
        let rc = libc::host_statistics64(
            host, libc::HOST_VM_INFO64, (&mut stats as *mut libc::vm_statistics64).cast(), &mut count,
        );
        mach_port_deallocate(mach_task_self_, host);
        let required = std::mem::offset_of!(libc::vm_statistics64, purgeable_count) + word;
        if rc != libc::KERN_SUCCESS || count as usize * word < required {
            return None;
        }
        let page = libc::sysconf(libc::_SC_PAGESIZE);
        let pages = u64::from(stats.free_count) + u64::from(stats.inactive_count) + u64::from(stats.purgeable_count);
        pages.checked_mul(u64::try_from(page).ok().filter(|&size| size != 0)?)
    }
}

/// Total physical memory reported to Windows guests via `GlobalMemoryStatusEx` /
/// `GetPhysicallyInstalledSystemMemory`.
///
/// Desktop PC games frequently hard-gate startup on `>= 16 GiB` physical RAM even when
/// running with mobile-trimmed assets on unified-memory iOS devices (e.g. 8–12 GB iPhone).
/// `PORT_MIN_PHYS_MEM_GB` overrides the minimum floor (defaults to `16` on iOS, `0` elsewhere).
pub(super) fn reported_physical_memory() -> (u64, bool) {
    let real = crate::process::physical_memory();
    let default_min_gb: u64 = if cfg!(target_os = "ios") { 16 } else { 0 };
    let min_gb = std::env::var("PORT_MIN_PHYS_MEM_GB")
        .ok()
        .and_then(|s| s.trim().parse::<u64>().ok())
        .unwrap_or(default_min_gb);
    let floor = min_gb.saturating_mul(1024 * 1024 * 1024);
    if floor > real {
        static LOGGED: std::sync::Once = std::sync::Once::new();
        LOGGED.call_once(|| {
            log::info!(
                "sysinfo: host physical RAM {:.2} GiB < PORT_MIN_PHYS_MEM_GB={} GiB; reporting {} GiB to satisfy desktop minimum-RAM gate",
                real as f64 / (1024.0 * 1024.0 * 1024.0),
                min_gb,
                min_gb
            );
        });
        (floor, true)
    } else {
        (real, false)
    }
}

/// Compute honest `(avail_phys, memory_load_pct)` on iOS where the process faces a
/// per-app Jetsam ceiling (`phys_footprint + proc_avail`) much tighter than the
/// `reported_total` returned to pass desktop `>= 16 GiB` startup gates.
fn compute_ios_memory_status(reported_total: u64, phys_footprint: u64, proc_avail: u64) -> (u64, u32) {
    let avail = proc_avail.min(reported_total);
    let ceiling = phys_footprint.saturating_add(proc_avail);
    let load = if ceiling > 0 {
        ((phys_footprint.saturating_mul(100)) / ceiling).min(100) as u32
    } else if reported_total > 0 {
        (100u64.saturating_sub(avail.saturating_mul(100) / reported_total)).min(100) as u32
    } else {
        0
    };
    (avail, load)
}

// The notification sampler also needs the actual available byte count, before
// any compatibility floor, without setting LastError on a host worker thread.
struct AvailableMemory {
    bytes: u64,
    process_limited: bool,
}

fn measure_available_memory() -> Option<AvailableMemory> {
    if let Some(bytes) = crate::d3d12::mtl::available_headroom_bytes() {
        Some(AvailableMemory { bytes, process_limited: true })
    } else {
        try_available_physical_memory().map(|bytes| AvailableMemory { bytes, process_limited: false })
    }
}

pub unsafe extern "win64" fn CreateMemoryResourceNotification(kind: u32) -> HANDLE {
    match pressure::create(kind) {
        Ok(handle) => handle,
        Err(error) => {
            crate::teb::set_last_error(error);
            NULL
        }
    }
}

pub unsafe extern "win64" fn GlobalMemoryStatusEx(m: *mut MEMORYSTATUSEX) -> BOOL {
    let size = std::mem::size_of::<MEMORYSTATUSEX>();
    if m.is_null() || m.cast::<u32>().read_unaligned() as usize != size {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let mut status: MEMORYSTATUSEX = std::mem::zeroed();
    status.dwLength = size as u32;
    let (total, floored) = reported_physical_memory();
    if total == 0 {
        crate::teb::set_last_error(err::ERROR_GEN_FAILURE);
        return FALSE;
    }
    let Some(measured) = measure_available_memory() else {
        crate::teb::set_last_error(err::ERROR_GEN_FAILURE);
        return FALSE;
    };
    if measured.process_limited {
        let fp = crate::d3d12::mtl::process_phys_footprint();
        let (avail, load) = compute_ios_memory_status(total, fp, measured.bytes);
        status.dwMemoryLoad = load;
        status.ullTotalPhys = total;
        status.ullAvailPhys = avail;
        // iOS has no user-process swap file; report honest Jetsam headroom instead of
        // fabricating 24+ GiB of free pagefile that suppresses engine OOM eviction.
        status.ullTotalPageFile = total;
        status.ullAvailPageFile = avail;
    } else {
        let avail = if floored { measured.bytes.max(total / 2) } else { measured.bytes }.min(total);
        status.dwMemoryLoad = 100 - (u128::from(avail) * 100 / u128::from(total)) as u32;
        status.ullTotalPhys = total;
        status.ullAvailPhys = avail;
        status.ullTotalPageFile = total.saturating_mul(2);
        status.ullAvailPageFile = avail.saturating_add(total);
    }
    status.ullTotalVirtual = 0x7FFF_FFFE_0000;
    status.ullAvailVirtual = 0x7FF0_0000_0000;
    status.ullAvailExtendedVirtual = 0;
    m.write_unaligned(status);
    TRUE
}

#[repr(C)]
pub struct MEMORYSTATUS {
    pub dwLength: u32,
    pub dwMemoryLoad: u32,
    pub dwTotalPhys: usize,
    pub dwAvailPhys: usize,
    pub dwTotalPageFile: usize,
    pub dwAvailPageFile: usize,
    pub dwTotalVirtual: usize,
    pub dwAvailVirtual: usize,
}
const _: () = assert!(std::mem::size_of::<MEMORYSTATUS>() == 56);

pub unsafe extern "win64" fn GlobalMemoryStatus(m: *mut MEMORYSTATUS) {
    if m.is_null() {
        return;
    }
    let mut ex: MEMORYSTATUSEX = std::mem::zeroed();
    ex.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
    if GlobalMemoryStatusEx(&mut ex) == FALSE {
        return;
    }
    let status = MEMORYSTATUS {
        dwLength: std::mem::size_of::<MEMORYSTATUS>() as u32,
        dwMemoryLoad: ex.dwMemoryLoad,
        dwTotalPhys: ex.ullTotalPhys as usize,
        dwAvailPhys: ex.ullAvailPhys as usize,
        dwTotalPageFile: ex.ullTotalPageFile as usize,
        dwAvailPageFile: ex.ullAvailPageFile as usize,
        dwTotalVirtual: ex.ullTotalVirtual as usize,
        dwAvailVirtual: ex.ullAvailVirtual as usize,
    };
    m.write_unaligned(status);
}

// Wine 12.0-rc2 dlls/kernelbase/memory.c and dlls/kernel32/tests/heap.c.
// Copyright 1997 Alexandre Julliard. LGPL-2.1-or-later.
pub unsafe extern "win64" fn GetPhysicallyInstalledSystemMemory(kb: *mut u64) -> BOOL {
    if kb.is_null() {
        return invalid_parameter();
    }
    let (total, _) = reported_physical_memory();
    if total == 0 {
        crate::teb::set_last_error(err::ERROR_GEN_FAILURE);
        return FALSE;
    }
    kb.write_unaligned(total / 1024);
    TRUE
}

fn host_sysctl_string(name: &std::ffi::CStr) -> Option<String> {
    let mut len: usize = 0;
    let rc = unsafe {
        libc::sysctlbyname(
            name.as_ptr(),
            std::ptr::null_mut(),
            &mut len,
            std::ptr::null_mut(),
            0,
        )
    };
    if rc != 0 || len == 0 || len > 512 {
        return None;
    }
    let mut buf = vec![0u8; len];
    let rc = unsafe {
        libc::sysctlbyname(
            name.as_ptr(),
            buf.as_mut_ptr() as *mut std::ffi::c_void,
            &mut len,
            std::ptr::null_mut(),
            0,
        )
    };
    if rc != 0 {
        return None;
    }
    while buf.last() == Some(&0) {
        buf.pop();
    }
    String::from_utf8(buf).ok().filter(|s| !s.is_empty())
}

fn push_smbios_struct(out: &mut Vec<u8>, ty: u8, handle: u16, formatted_extra: &[u8], strings: &[&str]) {
    let len = (4 + formatted_extra.len()) as u8;
    out.push(ty);
    out.push(len);
    out.extend_from_slice(&handle.to_le_bytes());
    out.extend_from_slice(formatted_extra);
    if strings.is_empty() {
        out.extend_from_slice(&[0, 0]);
    } else {
        for s in strings {
            let clean: Vec<u8> = s.bytes().filter(|&b| b != 0).collect();
            if clean.is_empty() {
                out.push(b' ');
            } else {
                out.extend_from_slice(&clean);
            }
            out.push(0);
        }
        out.push(0);
    }
}

/// Build an honest RawSMBIOSData table populated from Apple Silicon host `sysctl` hardware properties.
fn build_raw_smbios_table() -> Vec<u8> {
    let model = host_sysctl_string(c"hw.model").unwrap_or_else(|| "Apple Silicon".to_string());
    let family = if cfg!(target_os = "ios") { "iOS" } else { "Mac" };
    let mut table = Vec::with_capacity(256);

    // Type 0: BIOS Information (24 bytes formatted)
    let mut t0 = [0u8; 20];
    t0[0] = 1; // Vendor
    t0[1] = 2; // BIOS Version
    t0[4] = 3; // BIOS Release Date
    push_smbios_struct(&mut table, 0, 0x0000, &t0, &["Apple Inc.", "Apple Silicon", "01/01/2024"]);

    // Type 1: System Information (27 bytes formatted)
    let mut t1 = [0u8; 23];
    t1[0] = 1; // Manufacturer
    t1[1] = 2; // Product Name
    t1[2] = 3; // Version
    t1[3] = 4; // Serial Number
    t1[20] = 6; // Wake-up Type: Power Switch
    t1[21] = 0; // SKU Number
    t1[22] = 5; // Family
    push_smbios_struct(&mut table, 1, 0x0001, &t1, &["Apple Inc.", &model, "1.0", "0", family]);

    // Type 2: Baseboard Information (15 bytes formatted)
    let mut t2 = [0u8; 11];
    t2[0] = 1; // Manufacturer
    t2[1] = 2; // Product
    t2[2] = 3; // Version
    t2[3] = 4; // Serial Number
    t2[5] = 0x09; // Hosting board + replaceable
    push_smbios_struct(&mut table, 2, 0x0002, &t2, &["Apple Inc.", &model, "1.0", "0"]);

    // Type 127: End-of-Table
    push_smbios_struct(&mut table, 127, 0x007F, &[], &[]);

    let mut raw = Vec::with_capacity(8 + table.len());
    raw.push(0); // Used20CallingMethod
    raw.push(3); // SMBIOSMajorVersion
    raw.push(0); // SMBIOSMinorVersion
    raw.push(0); // DmiRevision
    raw.extend_from_slice(&(table.len() as u32).to_le_bytes());
    raw.extend_from_slice(&table);
    raw
}

/// `GetSystemFirmwareTable`: serves honest SMBIOS (`'RSMB'`, table 0) derived from host
/// `sysctl` hardware identification, and returns documented Win32 errors (`ERROR_NOT_FOUND` /
/// `ERROR_INVALID_FUNCTION`) for ACPI/FIRM or unknown providers.
pub unsafe extern "win64" fn GetSystemFirmwareTable(
    provider: u32,
    table_id: u32,
    buf: *mut u8,
    buf_size: u32,
) -> u32 {
    const PROVIDER_RSMB: u32 = u32::from_be_bytes(*b"RSMB");
    const PROVIDER_ACPI: u32 = u32::from_be_bytes(*b"ACPI");
    const PROVIDER_FIRM: u32 = u32::from_be_bytes(*b"FIRM");

    match provider {
        PROVIDER_RSMB => {
            if table_id != 0 {
                crate::teb::set_last_error(err::ERROR_NOT_FOUND);
                return 0;
            }
            let data = build_raw_smbios_table();
            let need = data.len() as u32;
            if buf.is_null() || buf_size < need {
                crate::teb::set_last_error(err::ERROR_INSUFFICIENT_BUFFER);
                return need;
            }
            std::ptr::copy_nonoverlapping(data.as_ptr(), buf, data.len());
            need
        }
        PROVIDER_ACPI | PROVIDER_FIRM => {
            crate::teb::set_last_error(err::ERROR_NOT_FOUND);
            0
        }
        _ => {
            crate::teb::set_last_error(err::ERROR_INVALID_FUNCTION);
            0
        }
    }
}

/// (performance core count, efficiency core count) from the shared guest topology.
pub fn core_classes() -> (u32, u32) {
    let topo = crate::process::cpu_topology();
    (topo.guest_p_cores, topo.guest_e_cores)
}

fn write_group_affinity(p: *mut u8, mask: usize) {
    unsafe {
        p.cast::<usize>().write_unaligned(mask);
        p.add(8).cast::<u16>().write_unaligned(0);
    }
}

/// Builds the GetLogicalProcessorInformationEx buffer for `relation`.
pub(crate) fn build_lpi_ex(relation: u32) -> Vec<u8> {
    let topo = crate::process::cpu_topology();
    let n = topo.guest_logical as usize;
    let pcores = topo.guest_p_cores as usize;
    let all_mask = crate::process::active_processor_mask();
    let mut out = Vec::new();
    let want = |r: u32| relation == 0xFFFF || relation == r;
    // RelationProcessorCore (0): one per logical CPU (no SMT on Apple Silicon).
    if want(0) {
        for i in 0..n {
            let mut e = vec![0u8; 48];
            e[0..4].copy_from_slice(&0u32.to_le_bytes());
            e[4..8].copy_from_slice(&48u32.to_le_bytes());
            e[8] = 0; // Flags (LTP_PC_SMT = 1)
            e[9] = if i < pcores { 1 } else { 0 }; // EfficiencyClass
            e[30..32].copy_from_slice(&1u16.to_le_bytes()); // GroupCount
            write_group_affinity(e[32..].as_mut_ptr(), 1usize << i);
            out.extend(e);
        }
    }
    // RelationNumaNode (1)
    if want(1) {
        let mut e = vec![0u8; 48];
        e[0..4].copy_from_slice(&1u32.to_le_bytes());
        e[4..8].copy_from_slice(&48u32.to_le_bytes());
        e[30..32].copy_from_slice(&1u16.to_le_bytes());
        write_group_affinity(e[32..].as_mut_ptr(), all_mask);
        out.extend(e);
    }
    // RelationCache (2): L1d/L1i per core, L2 shared, (no L3 on Apple Silicon; report SLC as L3)
    if want(2) {
        let line_size = topo.cache_line_bytes as u16;
        let mut push_cache = |level: u8, size: u32, ty: u32, mask: usize| {
            let mut e = vec![0u8; 56];
            e[0..4].copy_from_slice(&2u32.to_le_bytes());
            e[4..8].copy_from_slice(&56u32.to_le_bytes());
            e[8] = level;
            e[9] = 8; // associativity
            e[10..12].copy_from_slice(&line_size.to_le_bytes()); // line size
            e[12..16].copy_from_slice(&size.to_le_bytes());
            e[16..20].copy_from_slice(&ty.to_le_bytes());
            e[38..40].copy_from_slice(&1u16.to_le_bytes());
            write_group_affinity(e[40..].as_mut_ptr(), mask);
            out.extend(e);
        };
        for i in 0..n {
            push_cache(1, topo.l1d_bytes, 2, 1 << i); // CacheData
            push_cache(1, topo.l1i_bytes, 1, 1 << i); // CacheInstruction
        }
        push_cache(2, topo.l2_bytes, 0, all_mask); // CacheUnified
        push_cache(3, topo.l3_bytes, 0, all_mask);
    }
    // RelationProcessorPackage (3)
    if want(3) {
        let mut e = vec![0u8; 48];
        e[0..4].copy_from_slice(&3u32.to_le_bytes());
        e[4..8].copy_from_slice(&48u32.to_le_bytes());
        e[30..32].copy_from_slice(&1u16.to_le_bytes());
        write_group_affinity(e[32..].as_mut_ptr(), all_mask);
        out.extend(e);
    }
    // RelationGroup (4)
    if want(4) {
        let mut e = vec![0u8; 80];
        e[0..4].copy_from_slice(&4u32.to_le_bytes());
        e[4..8].copy_from_slice(&80u32.to_le_bytes());
        e[8..10].copy_from_slice(&1u16.to_le_bytes());
        e[10..12].copy_from_slice(&1u16.to_le_bytes());
        e[32] = n as u8;
        e[33] = n as u8;
        e[72..80].copy_from_slice(&(all_mask as u64).to_le_bytes());
        out.extend(e);
    }
    out
}

// Wine 12.0-rc2 dlls/kernelbase/memory.c. Copyright 1997 Alexandre
// Julliard. LGPL-2.1-or-later. The NT path also handles partial records.
pub unsafe extern "win64" fn GetLogicalProcessorInformationEx(relation: u32, buf: *mut u8, len: *mut u32) -> BOOL {
    if len.is_null() {
        return invalid_parameter();
    }
    const SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX: u32 = 107;
    let status = crate::ntdll::NtQuerySystemInformationEx(
        SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX,
        std::ptr::addr_of!(relation).cast(),
        std::mem::size_of_val(&relation) as u32,
        buf,
        len.read_unaligned(),
        len,
    );
    if status < 0 {
        let status = if status == crate::ntdll::STATUS_INFO_LENGTH_MISMATCH {
            crate::ntdll::STATUS_BUFFER_TOO_SMALL
        } else {
            status
        };
        crate::teb::set_last_error(crate::ntdll::RtlNtStatusToDosError(status));
        return FALSE;
    }
    TRUE
}

/// Legacy SYSTEM_LOGICAL_PROCESSOR_INFORMATION (32 bytes each).
pub unsafe extern "win64" fn GetLogicalProcessorInformation(buf: *mut u8, len: *mut u32) -> BOOL {
    if len.is_null() {
        crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let topo = crate::process::cpu_topology();
    let n = topo.guest_logical as usize;
    let all = crate::process::active_processor_mask();
    let mut out: Vec<u8> = Vec::new();
    let mut push = |mask: usize, rel: u32, payload: [u8; 16]| {
        out.extend(mask.to_le_bytes());
        out.extend(rel.to_le_bytes());
        out.extend([0u8; 4]);
        out.extend(payload);
    };
    for i in 0..n {
        push(1 << i, 0, [0; 16]);
    }
    push(all, 3, [0; 16]);
    push(all, 1, [0; 16]);
    let mut cache = [0u8; 16];
    cache[0] = 2;
    cache[1] = 8;
    cache[2..4].copy_from_slice(&(topo.cache_line_bytes as u16).to_le_bytes());
    cache[4..8].copy_from_slice(&topo.l2_bytes.to_le_bytes());
    push(all, 2, cache);
    if buf.is_null() || (len.read_unaligned() as usize) < out.len() {
        len.write_unaligned(out.len() as u32);
        crate::teb::set_last_error(err::ERROR_INSUFFICIENT_BUFFER);
        return FALSE;
    }
    std::ptr::copy_nonoverlapping(out.as_ptr(), buf, out.len());
    len.write_unaligned(out.len() as u32);
    TRUE
}

// Processor group and NUMA checks adapted from Wine 12.0-rc2
// dlls/kernel32/process.c and dlls/kernelbase/memory.c, LGPL-2.1-or-later.
// Copyright 1996, 1997, 1998 Alexandre Julliard. The guest topology has
// one group, one NUMA node, and no offline processors.
pub unsafe extern "win64" fn GetActiveProcessorCount(group: u16) -> u32 {
    if group == 0 || group == u16::MAX { // ALL_PROCESSOR_GROUPS
        crate::process::num_cpus()
    } else {
        0
    }
}

pub unsafe extern "win64" fn GetMaximumProcessorCount(group: u16) -> u32 {
    GetActiveProcessorCount(group)
}

pub unsafe extern "win64" fn GetActiveProcessorGroupCount() -> u16 {
    1
}

pub unsafe extern "win64" fn GetMaximumProcessorGroupCount() -> u16 {
    GetActiveProcessorGroupCount()
}

fn invalid_parameter() -> BOOL {
    crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
    FALSE
}

// All guest processors fit in group 0, including after a job or process
// affinity restriction. GroupCount is measured in USHORT entries.
pub unsafe extern "win64" fn GetProcessGroupAffinity(
    process: HANDLE,
    count: *mut u16,
    groups: *mut u16,
) -> BOOL {
    if !super::process::local_process_query(process) {
        return FALSE;
    }
    if count.is_null() {
        return invalid_parameter();
    }
    if count.read_unaligned() == 0 {
        count.write_unaligned(1);
        crate::teb::set_last_error(err::ERROR_INSUFFICIENT_BUFFER);
        return FALSE;
    }
    if groups.is_null() {
        return invalid_parameter();
    }
    groups.write_unaligned(0);
    count.write_unaligned(1);
    TRUE
}

pub unsafe extern "win64" fn GetNumaHighestNodeNumber(n: *mut u32) -> BOOL {
    if n.is_null() {
        return invalid_parameter();
    }
    n.write_unaligned(0);
    TRUE
}

pub unsafe extern "win64" fn GetNumaNodeProcessorMask(node: u8, mask: *mut u64) -> BOOL {
    if node != 0 || mask.is_null() {
        return invalid_parameter();
    }
    mask.write_unaligned(crate::process::active_processor_mask() as u64);
    TRUE
}

pub unsafe extern "win64" fn GetNumaNodeProcessorMaskEx(node: u16, aff: *mut u8) -> BOOL {
    if node != 0 || aff.is_null() {
        return invalid_parameter();
    }
    write_group_affinity(aff, crate::process::active_processor_mask());
    std::ptr::write_bytes(aff.add(10), 0, 6); // GROUP_AFFINITY.Reserved
    TRUE
}

pub unsafe extern "win64" fn GetNumaProcessorNode(cpu: u8, node: *mut u8) -> BOOL {
    if node.is_null() {
        return invalid_parameter();
    }
    let mut result = u16::MAX;
    let ok = GetNumaProcessorNodeEx([0, 0, cpu, 0].as_ptr(), &mut result);
    node.write(result as u8);
    ok
}

pub unsafe extern "win64" fn GetNumaProcessorNodeEx(proc_num: *const u8, node_num: *mut u16) -> BOOL {
    if proc_num.is_null() || node_num.is_null() {
        return invalid_parameter();
    }
    let group = proc_num.cast::<u16>().read_unaligned();
    let processor = proc_num.add(2).read();
    let reserved = proc_num.add(3).read();
    if group != 0 || processor as u32 >= crate::process::num_cpus() || reserved != 0 {
        node_num.write_unaligned(u16::MAX);
        return invalid_parameter();
    }
    node_num.write_unaligned(0);
    TRUE
}

// The guest has one unified memory domain (proximity ID 0), corresponding
// to the sole node in GetLogicalProcessorInformationEx. A proximity ID is
// a full ULONG even on the original, byte-sized node API.
pub unsafe extern "win64" fn GetNumaProximityNodeEx(proximity: u32, node: *mut u16) -> BOOL {
    if node.is_null() {
        return invalid_parameter();
    }
    if proximity != 0 {
        node.write_unaligned(u16::MAX);
        return invalid_parameter();
    }
    node.write_unaligned(0);
    TRUE
}

pub unsafe extern "win64" fn GetNumaProximityNode(proximity: u32, node: *mut u8) -> BOOL {
    if node.is_null() {
        return invalid_parameter();
    }
    let mut result = u16::MAX;
    let ok = GetNumaProximityNodeEx(proximity, &mut result);
    node.write(result as u8);
    ok
}

pub unsafe extern "win64" fn GetNumaAvailableMemoryNode(node: u8, bytes: *mut u64) -> BOOL {
    GetNumaAvailableMemoryNodeEx(node.into(), bytes)
}

pub unsafe extern "win64" fn GetNumaAvailableMemoryNodeEx(node: u16, bytes: *mut u64) -> BOOL {
    if node != 0 || bytes.is_null() {
        return invalid_parameter();
    }
    // The same unified node backs every guest CPU. Honor the iOS memory
    // ceiling, just as a GlobalMemoryStatusEx caller on this node would.
    let mut status: MEMORYSTATUSEX = std::mem::zeroed();
    status.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
    if GlobalMemoryStatusEx(&mut status) == FALSE {
        return FALSE;
    }
    bytes.write_unaligned(status.ullAvailPhys);
    TRUE
}

pub unsafe extern "win64" fn GetSystemCpuSetInformation(
    info: *mut u8,
    buf_len: u32,
    ret_len: *mut u32,
    process: HANDLE,
    flags: u32,
) -> BOOL {
    if ret_len.is_null() {
        return invalid_parameter();
    }
    // Wine 12.0-rc2 dlls/kernelbase/memory.c initializes the return length
    // before the NT query. A bad process or invalid buffer leaves it zero.
    ret_len.write_unaligned(0);
    if flags != 0 {
        return invalid_parameter();
    }
    if !process.is_null() && !super::process::local_process_query(process) {
        return FALSE;
    }
    let n = crate::process::num_cpus();
    let (pcores, _) = core_classes();
    let need = n * 32;
    if buf_len < need {
        ret_len.write_unaligned(need);
        crate::teb::set_last_error(err::ERROR_INSUFFICIENT_BUFFER);
        return FALSE;
    }
    if info.is_null() {
        crate::teb::set_last_error(err::ERROR_NOACCESS);
        return FALSE;
    }
    ret_len.write_unaligned(need);
    std::ptr::write_bytes(info, 0, need as usize);
    for i in 0..n {
        let p = info.add((i * 32) as usize);
        (p as *mut u32).write_unaligned(32); // Size
        (p.add(4) as *mut u32).write_unaligned(0); // Type = CpuSetInformation
        (p.add(8) as *mut u32).write_unaligned(CPU_SET_BASE + i); // Id
        (p.add(12) as *mut u16).write_unaligned(0); // Group
        *p.add(14) = i as u8; // LogicalProcessorIndex
        *p.add(15) = i as u8; // CoreIndex
        *p.add(16) = 0; // LastLevelCacheIndex
        *p.add(17) = 0; // NumaNodeIndex
        *p.add(18) = if i < pcores { 1 } else { 0 }; // EfficiencyClass
    }
    TRUE
}

// Wine 12.0-rc2 dlls/kernelbase/memory.c establishes the CPU-set ABI.
// The guest exposes one processor group. Use a bit per logical processor so
// both the ID and GROUP_AFFINITY interfaces observe the same selection.
// An empty thread selection inherits defaults but still queries as empty.
const CPU_SET_BASE: u32 = 0x100;
static PROCESS_CPU_SETS: AtomicUsize = AtomicUsize::new(0);

pub(crate) fn default_cpu_sets() -> usize {
    PROCESS_CPU_SETS.load(Ordering::Acquire)
}

// CPU sets are soft placement preferences. Restrict any Darwin locality
// hint to the effective hard affinity mask, which always takes precedence.
#[cfg(any(target_os = "macos", test))]
pub(crate) fn scheduling_mask(thread: &crate::thread::ThreadObj, mask: usize, process: usize) -> usize {
    let allowed = if mask == 0 { process } else { mask & process };
    let selected = thread.selected_cpu_sets.load(Ordering::Acquire);
    let preferred = if selected == 0 { default_cpu_sets() } else { selected };
    let subset = preferred & allowed;
    let candidates = if subset == 0 { allowed } else { subset };
    let ideal = 1usize.checked_shl(u32::from(thread.ideal_processor.load(Ordering::Acquire))).unwrap_or(0);
    if candidates & ideal != 0 { ideal } else { candidates }
}

unsafe fn read_cpu_ids(ids: *const u32, count: u32) -> Option<usize> {
    if count != 0 && (ids.is_null() || count > crate::process::num_cpus()) {
        return None;
    }
    let mut mask = 0usize;
    for i in 0..count as usize {
        let index = ids.add(i).read_unaligned().checked_sub(CPU_SET_BASE)?;
        if index >= crate::process::num_cpus() {
            return None;
        }
        mask |= 1usize.checked_shl(index)?;
    }
    Some(mask)
}

unsafe fn read_cpu_masks(masks: *const u8, count: u16) -> Option<usize> {
    if count == 0 {
        return Some(0);
    }
    if count != 1 || masks.is_null() || masks.add(8).cast::<u64>().read_unaligned() != 0 {
        return None; // Group and all three reserved WORDs must be zero.
    }
    let mask = masks.cast::<usize>().read_unaligned();
    (mask != 0 && mask & !crate::process::active_processor_mask() == 0).then_some(mask)
}

unsafe fn write_cpu_ids(mask: usize, ids: *mut u32, count: u32, required: *mut u32) -> BOOL {
    if required.is_null() {
        return invalid_parameter();
    }
    let need = mask.count_ones();
    required.write_unaligned(need);
    if need > count || (need != 0 && ids.is_null()) {
        crate::teb::set_last_error(err::ERROR_INSUFFICIENT_BUFFER);
        return FALSE;
    }
    let mut bits = mask;
    let mut i = 0;
    while bits != 0 {
        ids.add(i).write_unaligned(CPU_SET_BASE + bits.trailing_zeros());
        bits &= bits - 1;
        i += 1;
    }
    TRUE
}

unsafe fn write_cpu_masks(mask: usize, masks: *mut u8, count: u16, required: *mut u16) -> BOOL {
    if required.is_null() {
        return invalid_parameter();
    }
    required.write_unaligned(u16::from(mask != 0));
    if mask != 0 {
        if count == 0 || masks.is_null() {
            crate::teb::set_last_error(err::ERROR_INSUFFICIENT_BUFFER);
            return FALSE;
        }
        write_group_affinity(masks, mask);
        std::ptr::write_bytes(masks.add(10), 0, 6);
    }
    TRUE
}

fn selected_cpu_sets(thread: HANDLE) -> Option<usize> {
    let obj = super::threads::thread_obj(thread)?;
    Some(obj.selected_cpu_sets.load(Ordering::Acquire))
}

fn invalid_thread() -> BOOL {
    crate::teb::set_last_error(err::ERROR_INVALID_HANDLE);
    FALSE
}

fn select_thread_cpus(thread: HANDLE, mask: Option<usize>) -> BOOL {
    let Some(mask) = mask else { return invalid_parameter() };
    let Some(obj) = super::threads::thread_obj(thread) else { return invalid_thread() };
    super::process::with_affinity_lock(|| {
        obj.selected_cpu_sets.store(mask, Ordering::Release);
        let process = super::process::current_process_affinity_mask();
        crate::thread::sched::apply_affinity_mask(&obj, obj.affinity_mask.load(Ordering::Acquire), process);
    });
    TRUE
}

fn select_default_cpus(process: HANDLE, mask: Option<usize>) -> BOOL {
    let Some(mask) = mask else { return invalid_parameter() };
    if !super::process::local_process_query(process) {
        return FALSE;
    }
    super::process::with_affinity_lock(|| {
        PROCESS_CPU_SETS.store(mask, Ordering::Release);
        let allowed = super::process::current_process_affinity_mask();
        for thread in crate::thread::all_threads() {
            if thread.selected_cpu_sets.load(Ordering::Acquire) == 0 {
                crate::thread::sched::apply_affinity_mask(&thread, thread.affinity_mask.load(Ordering::Acquire), allowed);
            }
        }
    });
    TRUE
}

pub unsafe extern "win64" fn GetThreadSelectedCpuSets(
    thread: HANDLE, ids: *mut u32, count: u32, required: *mut u32,
) -> BOOL {
    let Some(mask) = selected_cpu_sets(thread) else { return invalid_thread() };
    write_cpu_ids(mask, ids, count, required)
}

pub unsafe extern "win64" fn SetThreadSelectedCpuSets(thread: HANDLE, ids: *const u32, count: u32) -> BOOL {
    select_thread_cpus(thread, read_cpu_ids(ids, count))
}

pub unsafe extern "win64" fn SetProcessDefaultCpuSets(process: HANDLE, ids: *const u32, count: u32) -> BOOL {
    select_default_cpus(process, read_cpu_ids(ids, count))
}

pub unsafe extern "win64" fn GetProcessDefaultCpuSets(
    process: HANDLE, ids: *mut u32, count: u32, required: *mut u32,
) -> BOOL {
    if !super::process::local_process_query(process) {
        return FALSE;
    }
    write_cpu_ids(default_cpu_sets(), ids, count, required)
}

pub unsafe extern "win64" fn SetThreadSelectedCpuSetMasks(thread: HANDLE, masks: *const u8, count: u16) -> BOOL {
    select_thread_cpus(thread, read_cpu_masks(masks, count))
}

pub unsafe extern "win64" fn GetThreadSelectedCpuSetMasks(
    thread: HANDLE, masks: *mut u8, count: u16, required: *mut u16,
) -> BOOL {
    let Some(mask) = selected_cpu_sets(thread) else { return invalid_thread() };
    write_cpu_masks(mask, masks, count, required)
}

pub unsafe extern "win64" fn SetProcessDefaultCpuSetMasks(process: HANDLE, masks: *const u8, count: u16) -> BOOL {
    select_default_cpus(process, read_cpu_masks(masks, count))
}

pub unsafe extern "win64" fn GetProcessDefaultCpuSetMasks(
    process: HANDLE, masks: *mut u8, count: u16, required: *mut u16,
) -> BOOL {
    if !super::process::local_process_query(process) {
        return FALSE;
    }
    write_cpu_masks(default_cpu_sets(), masks, count, required)
}

pub unsafe extern "win64" fn GetProductInfo(
    os_major: u32,
    _os_minor: u32,
    _sp_major: u32,
    _sp_minor: u32,
    out_product_type: *mut u32,
) -> BOOL {
    if out_product_type.is_null() {
        return FALSE;
    }
    if os_major < 6 {
        out_product_type.write_unaligned(0); // PRODUCT_UNDEFINED
        return FALSE;
    }
    out_product_type.write_unaligned(0x0000_0030); // PRODUCT_PROFESSIONAL
    TRUE
}

pub unsafe extern "win64" fn GetSystemDEPPolicy() -> u32 {
    2 // DEPPolicyOptIn, matching NXSupportPolicy in teb::init_kuser_shared_data.
}

// Wine 12.0-rc2 dlls/kernel32/process.c, GetProcessDEPPolicy.
// Copyright 1996, 1998 Alexandre Julliard. LGPL-2.1-or-later.
// The Microsoft WinBase documentation limits this call to 32-bit
// processes. Wine's kernel32 wrapper reads ProcessExecuteFlags even on
// AMD64, where dlls/ntdll/unix/process.c returns the permanent NX policy.
// Match that Wine behavior only for a verified current-process handle.
pub unsafe extern "win64" fn GetProcessDEPPolicy(
    process: HANDLE,
    flags: *mut u32,
    permanent: *mut BOOL,
) -> BOOL {
    if !super::process::local_process_query(process) {
        return FALSE;
    }
    const MEM_EXECUTE_OPTION_DISABLE: u32 = 0x01;
    const MEM_EXECUTE_OPTION_DISABLE_THUNK_EMULATION: u32 = 0x04;
    const MEM_EXECUTE_OPTION_PERMANENT: u32 = 0x08;
    const PROCESS_DEP_ENABLE: u32 = 1;
    const PROCESS_DEP_DISABLE_ATL_THUNK_EMULATION: u32 = 2;
    let mut execute = 0u32;
    let status = crate::ntdll::NtQueryInformationProcess(
        process, 34, (&mut execute as *mut u32).cast(), 4, std::ptr::null_mut(),
    );
    if status < 0 {
        crate::teb::set_last_error(crate::ntdll::RtlNtStatusToDosError(status));
        return FALSE;
    }
    if !flags.is_null() {
        let mut policy = 0;
        if execute & MEM_EXECUTE_OPTION_DISABLE != 0 {
            policy |= PROCESS_DEP_ENABLE;
        }
        if execute & MEM_EXECUTE_OPTION_DISABLE_THUNK_EMULATION != 0 {
            policy |= PROCESS_DEP_DISABLE_ATL_THUNK_EMULATION;
        }
        flags.write_unaligned(policy);
    }
    if !permanent.is_null() {
        permanent.write_unaligned((execute & MEM_EXECUTE_OPTION_PERMANENT != 0) as BOOL);
    }
    TRUE
}

pub unsafe extern "win64" fn GetFirmwareType(firmware_type: *mut u32) -> BOOL {
    if firmware_type.is_null() {
        return invalid_parameter();
    }
    // As in Wine's kernel32/process.c, this user-mode environment has no
    // Windows boot firmware to classify as BIOS or UEFI.
    firmware_type.write_unaligned(0); // FirmwareTypeUnknown
    TRUE
}

pub unsafe extern "win64" fn EnumSystemFirmwareTables(provider: u32, buffer: *mut u8, size: u32) -> u32 {
    // GetSystemFirmwareTable exposes exactly one SMBIOS table, with ID 0.
    // Match its error policy for unavailable providers and size probes.
    if provider != u32::from_be_bytes(*b"RSMB") {
        return GetSystemFirmwareTable(provider, 0, std::ptr::null_mut(), 0);
    }
    if buffer.is_null() || size < 4 {
        crate::teb::set_last_error(err::ERROR_INSUFFICIENT_BUFFER);
    } else {
        buffer.cast::<u32>().write_unaligned(0);
    }
    4
}

pub unsafe extern "win64" fn GetEnabledXStateFeatures() -> u64 {
    super::memory::context::ENABLED_FEATURES
}

pub unsafe extern "win64" fn GetXStateFeaturesMask(context: *const u8, feature_mask: *mut u64) -> BOOL {
    super::memory::get_xstate_features_mask(context, feature_mask)
}

pub unsafe extern "win64" fn GetLargePageMinimum() -> usize {
    0
}

// Computer name handling adapted from Wine 12.0-rc2 dlls/kernel32/computername.c
// and dlls/kernelbase/registry.c (LGPL-2.1-or-later).
// Copyright 1995 Martin von Loewis and Cameron Heide, 1996 Marcus Meissner,
// 1998 Matthew Becker, 1999 Peter Ganten, Sylvain St-Germain and Alexandre
// Julliard, 2002 Martin Wilck, 2017 Dmitry Timoshkov, 2019 Nikolay Sivov for CodeWeavers.
const ERROR_BUFFER_OVERFLOW: u32 = 111;

// Copy bytes, not typed WCHARs, so a misaligned guest destination is valid.
unsafe fn output_wide(s: &str, buf: *mut u16, cap: usize) -> (bool, usize) {
    let units = to_wide_z(s);
    if buf.is_null() || cap < units.len() {
        return (false, units.len());
    }
    std::ptr::copy_nonoverlapping(units.as_ptr().cast::<u8>(), buf.cast(), units.len() * 2);
    (true, units.len() - 1)
}

unsafe fn computer_name(fmt: u32, buf: *mut u8, size: *mut u32, wide: bool, too_small: u32) -> BOOL {
    if fmt >= 8 || size.is_null() {
        return invalid_parameter();
    }
    // The runtime has a single configured identity, no cluster aliases and
    // no DNS domain join. Never leak the Mac's hostname or search domain.
    let name = crate::config::app_config().computer_name;
    let value = match fmt {
        2 | 6 => "", // ComputerName[Physical]DnsDomain
        _ => name.as_str(),
    };
    let cap = size.read_unaligned() as usize;
    let (ok, n) = if wide {
        output_wide(value, buf.cast(), cap)
    } else {
        write_ansi_buf(value, buf, cap)
    };
    size.write_unaligned(n as u32);
    if !ok {
        crate::teb::set_last_error(too_small);
        return FALSE;
    }
    TRUE
}

pub unsafe extern "win64" fn GetComputerNameW(buf: *mut u16, size: *mut u32) -> BOOL {
    computer_name(0, buf.cast(), size, true, ERROR_BUFFER_OVERFLOW)
}

pub unsafe extern "win64" fn GetComputerNameA(buf: *mut u8, size: *mut u32) -> BOOL {
    computer_name(0, buf, size, false, ERROR_BUFFER_OVERFLOW)
}

pub unsafe extern "win64" fn GetComputerNameExW(fmt: u32, buf: *mut u16, size: *mut u32) -> BOOL {
    computer_name(fmt, buf.cast(), size, true, err::ERROR_MORE_DATA)
}

pub unsafe extern "win64" fn GetComputerNameExA(fmt: u32, buf: *mut u8, size: *mut u32) -> BOOL {
    computer_name(fmt, buf, size, false, err::ERROR_MORE_DATA)
}

const MAX_COMPUTERNAME_LENGTH: usize = 15;

fn netbios_char(unit: u16) -> u8 {
    match u8::try_from(unit) {
        Ok(c) if c.is_ascii_alphanumeric() || b"!@#$%^&')(-_{}".contains(&c) => c.to_ascii_uppercase(),
        _ => b'_',
    }
}

pub unsafe extern "win64" fn DnsHostnameToComputerNameExW(host: *const u16, name: *mut u16, size: *mut u32) -> BOOL {
    if host.is_null() || size.is_null() {
        return invalid_parameter();
    }
    let labels = read_wide_units_z(host, MAX_COMPUTERNAME_LENGTH);
    let cap = size.read_unaligned() as usize;
    // Wine's wide conversion reports characters excluding the NUL even
    // when the destination is too small.
    size.write_unaligned(labels.len() as u32);
    if cap <= labels.len() || name.is_null() {
        crate::teb::set_last_error(err::ERROR_MORE_DATA);
        return FALSE;
    }
    for (i, &unit) in labels.iter().enumerate() {
        name.add(i).write_unaligned(netbios_char(unit).into());
    }
    name.add(labels.len()).write_unaligned(0);
    TRUE
}

pub unsafe extern "win64" fn DnsHostnameToComputerNameW(host: *const u16, name: *mut u16, size: *mut u32) -> BOOL {
    DnsHostnameToComputerNameExW(host, name, size)
}

pub unsafe extern "win64" fn DnsHostnameToComputerNameA(host: *const u8, name: *mut u8, size: *mut u32) -> BOOL {
    if host.is_null() || size.is_null() {
        return invalid_parameter();
    }
    let mut output = [0u8; MAX_COMPUTERNAME_LENGTH + 1];
    let mut len = 0;
    for unit in from_ansi(host).encode_utf16().take(MAX_COMPUTERNAME_LENGTH) {
        output[len] = netbios_char(unit);
        len += 1;
    }
    if name.is_null() || size.read_unaligned() as usize <= len {
        size.write_unaligned((len + 1) as u32);
        crate::teb::set_last_error(err::ERROR_MORE_DATA);
        return FALSE;
    }
    std::ptr::copy_nonoverlapping(output.as_ptr(), name, len + 1);
    size.write_unaligned(len as u32);
    TRUE
}

fn sysdir_result_w(s: &str, buf: *mut u16, size: u32) -> u32 {
    unsafe { output_wide(s, buf, size as usize).1 as u32 }
}

fn sysdir_result_a(s: &str, buf: *mut u8, size: u32) -> u32 {
    let (_, n) = unsafe { write_ansi_buf(s, buf, size as usize) };
    n as u32
}

pub(crate) const SYSTEM_DIR: &str = "C:\\Windows\\system32";
#[allow(dead_code)]
pub(crate) const SYSTEM16_DIR: &str = "C:\\Windows\\System";
pub(crate) const WINDOWS_DIR: &str = "C:\\Windows";

pub unsafe extern "win64" fn GetSystemDirectoryW(buf: *mut u16, size: u32) -> u32 {
    sysdir_result_w(SYSTEM_DIR, buf, size)
}
pub unsafe extern "win64" fn GetSystemDirectoryA(buf: *mut u8, size: u32) -> u32 {
    sysdir_result_a(SYSTEM_DIR, buf, size)
}
pub unsafe extern "win64" fn GetWindowsDirectoryW(buf: *mut u16, size: u32) -> u32 {
    sysdir_result_w(WINDOWS_DIR, buf, size)
}
pub unsafe extern "win64" fn GetWindowsDirectoryA(buf: *mut u8, size: u32) -> u32 {
    sysdir_result_a(WINDOWS_DIR, buf, size)
}
pub unsafe extern "win64" fn GetSystemWindowsDirectoryW(buf: *mut u16, size: u32) -> u32 {
    sysdir_result_w(WINDOWS_DIR, buf, size)
}
pub unsafe extern "win64" fn GetSystemWindowsDirectoryA(buf: *mut u8, size: u32) -> u32 {
    sysdir_result_a(WINDOWS_DIR, buf, size)
}
pub unsafe extern "win64" fn GetSystemWow64DirectoryW(buf: *mut u16, size: u32) -> u32 {
    sysdir_result_w("C:\\Windows\\SysWOW64", buf, size)
}
pub unsafe extern "win64" fn GetSystemWow64DirectoryA(buf: *mut u8, size: u32) -> u32 {
    sysdir_result_a("C:\\Windows\\SysWOW64", buf, size)
}

// Wine 12.0-rc2 dlls/kernelbase/file.c, get_machine_wow64_dir.
// Copyright 1993 John Burton, 1996, 2004 Alexandre Julliard, 2008 Jeff Zaroyko.
// LGPL-2.1-or-later. These are guest paths, independent of the host CPU.
fn wow64_directory(machine: u16) -> Option<&'static str> {
    match machine {
        0x0001 => Some(SYSTEM_DIR), // IMAGE_FILE_MACHINE_TARGET_HOST
        0x014c => Some("C:\\Windows\\SysWOW64"), // IMAGE_FILE_MACHINE_I386
        0x01c4 => Some("C:\\Windows\\SysArm32"), // IMAGE_FILE_MACHINE_ARMNT
        _ => None,
    }
}

pub unsafe extern "win64" fn GetSystemWow64Directory2W(buf: *mut u16, size: u32, machine: u16) -> u32 {
    wow64_directory(machine).map_or(0, |dir| sysdir_result_w(dir, buf, size))
}

pub unsafe extern "win64" fn GetSystemWow64Directory2A(buf: *mut u8, size: u32, machine: u16) -> u32 {
    wow64_directory(machine).map_or(0, |dir| sysdir_result_a(dir, buf, size))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_queries_respect_legacy_sizes_and_lexicographic_conditions() {
        unsafe {
            for wide in [false, true] {
                let base = if wide { 276 } else { 148 };
                let mut raw = [0x5au8; 288];
                let p = raw.as_mut_ptr().add(1);
                let get = || if wide { GetVersionExW(p.cast()) } else { GetVersionExA(p) };
                let verify = |fields, condition| {
                    if wide { VerifyVersionInfoW(p.cast(), fields, condition) }
                    else { VerifyVersionInfoA(p, fields, condition) }
                };
                p.cast::<u32>().write_unaligned(base as u32);
                assert_eq!(get(), TRUE);
                assert_eq!(p.add(4).cast::<u32>().read_unaligned(), OS_MAJOR);
                assert_eq!(p.add(12).cast::<u32>().read_unaligned(), OS_BUILD);
                assert_eq!(p.add(base).read(), 0x5a);
                p.cast::<u32>().write_unaligned((base + 4) as u32);
                assert_eq!(get(), FALSE);
                assert_eq!(crate::teb::last_error(), err::ERROR_INSUFFICIENT_BUFFER);
                p.cast::<u32>().write_unaligned((base + 8) as u32);
                assert_eq!(get(), TRUE);
                assert_eq!(p.add(base + 6).read(), VERSION_PRODUCT);
                assert_eq!(p.add(base + 8).read(), 0x5a);
                let ge = VerSetConditionMask(VerSetConditionMask(0, 2, 3), 1, 3);
                assert_eq!(verify(3, ge), TRUE);
                p.add(8).cast::<u32>().write_unaligned(OS_MINOR + 1);
                assert_eq!(verify(3, ge), FALSE);
                assert_eq!(crate::teb::last_error(), ERROR_OLD_WIN_VERSION);
                p.add(4).cast::<u32>().write_unaligned(OS_MAJOR - 1);
                assert_eq!(verify(3, ge), TRUE);
                assert_eq!(verify(0x40, VerSetConditionMask(0, 0x40, 6)), TRUE);
                assert_eq!(verify(0x40, VerSetConditionMask(0, 0x40, 1)), FALSE);
                assert_eq!(crate::teb::last_error(), err::ERROR_BAD_ARGUMENTS);
            }
        }
    }

    #[test]
    fn logical_processor_short_buffer_contains_only_complete_records() {
        unsafe {
            let expected = build_lpi_ex(0xffff);
            let mut bytes = [0xabu8; 58];
            let out = bytes.as_mut_ptr().add(1);
            let size = bytes.as_mut_ptr().add(53).cast::<u32>();
            size.write_unaligned(50);
            assert_eq!(GetLogicalProcessorInformationEx(0xffff, out, size), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INSUFFICIENT_BUFFER);
            assert_eq!(size.read_unaligned() as usize, expected.len());
            assert_eq!(&bytes[1..49], &expected[..48]);
            assert_eq!(&bytes[49..53], &[0xab; 4]);
            assert_eq!((bytes[0], bytes[57]), (0xab, 0xab));
            assert_eq!(GetLogicalProcessorInformationEx(0xffff, std::ptr::null_mut(), size), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_NOACCESS);
        }
    }

    #[test]
    fn cpu_set_lengths_distinguish_probes_from_bad_handles_and_missing_storage() {
        unsafe {
            let mut raw = [0xabu8; 6];
            let size = raw.as_mut_ptr().add(1).cast::<u32>();
            let process = crate::handles::CURRENT_PROCESS;
            let null = std::ptr::null_mut();
            assert_eq!(GetSystemCpuSetInformation(null, u32::MAX, size, process, 0), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_NOACCESS);
            assert_eq!(size.read_unaligned(), 0);
            size.write_unaligned(u32::MAX);
            assert_eq!(GetSystemCpuSetInformation(null, 0, size, crate::handles::CURRENT_THREAD, 0), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_HANDLE);
            assert_eq!(size.read_unaligned(), 0);
            assert_eq!(GetSystemCpuSetInformation(null, 0, size, process, 0), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INSUFFICIENT_BUFFER);
            assert_eq!(size.read_unaligned(), crate::process::num_cpus() * 32);
            assert_eq!((raw[0], raw[5]), (0xab, 0xab));
        }
    }

    #[test]
    fn cpu_set_ids_and_masks_round_trip_and_clear_independently() {
        unsafe {
            let p = crate::handles::CURRENT_PROCESS;
            let t = crate::handles::CURRENT_THREAD;
            let thread = crate::kernel32::threads::thread_obj(t).unwrap();
            let old_default = default_cpu_sets();
            let old_thread = selected_cpu_sets(t).unwrap();
            let mut bytes = [0xa5u8; 44];
            let mask = bytes.as_mut_ptr().add(1);
            let count = bytes.as_mut_ptr().add(21).cast::<u32>();
            let ids = bytes.as_mut_ptr().add(29).cast::<u32>();
            let mut needed = 0;
            assert_eq!(GetSystemCpuSetInformation(std::ptr::null_mut(), 0, &mut needed, p, 0), FALSE);
            let mut info = vec![0u8; needed as usize + 1];
            let ptr = info.as_mut_ptr().add(1);
            assert_eq!(GetSystemCpuSetInformation(ptr, needed, &mut needed, p, 0), TRUE);
            let first = ptr.add(8).cast::<u32>().read_unaligned();
            assert_eq!(first, CPU_SET_BASE);
            ids.write_unaligned(first);
            assert_eq!(SetProcessDefaultCpuSets(p, ids, 1), TRUE);
            assert_eq!(GetProcessDefaultCpuSetMasks(p, mask, 1, count.cast()), TRUE);
            assert_eq!(count.cast::<u16>().read_unaligned(), 1);
            assert_eq!(mask.cast::<usize>().read_unaligned(), 1);
            assert_eq!(mask.add(8).cast::<u64>().read_unaligned(), 0);
            assert_eq!(SetThreadSelectedCpuSetMasks(t, mask, 1), TRUE);
            assert_eq!(GetThreadSelectedCpuSets(t, std::ptr::null_mut(), 0, count), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INSUFFICIENT_BUFFER);
            assert_eq!(count.read_unaligned(), 1);
            ids.write_unaligned(0);
            assert_eq!(GetThreadSelectedCpuSets(t, ids, 1, count), TRUE);
            assert_eq!(ids.read_unaligned(), first);
            ids.write_unaligned(0xff);
            assert_eq!(SetThreadSelectedCpuSets(t, ids, 1), FALSE);
            mask.add(8).write(1);
            assert_eq!(SetProcessDefaultCpuSetMasks(p, mask, 1), FALSE);
            assert_eq!(GetThreadSelectedCpuSetMasks(t, mask, 1, count.cast()), TRUE);
            assert_eq!(mask.cast::<usize>().read_unaligned(), 1);
            assert_eq!(GetProcessDefaultCpuSets(p, ids, 1, count), TRUE);
            assert_eq!(ids.read_unaligned(), first);
            assert_eq!(SetThreadSelectedCpuSets(t, std::ptr::null(), 0), TRUE);
            assert_eq!(GetThreadSelectedCpuSets(t, std::ptr::null_mut(), 0, count), TRUE);
            assert_eq!(count.read_unaligned(), 0);
            assert_eq!(scheduling_mask(&thread, 0, 3), 1); // inherited
            assert_eq!(scheduling_mask(&thread, 2, 3), 2); // hard affinity wins
            assert_eq!(SetProcessDefaultCpuSetMasks(p, std::ptr::null(), 0), TRUE);
            assert_eq!(GetThreadSelectedCpuSets(std::ptr::null_mut(), ids, 1, count), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_HANDLE);
            assert_eq!(select_default_cpus(p, Some(old_default)), TRUE);
            assert_eq!(select_thread_cpus(t, Some(old_thread)), TRUE);
            assert_eq!((bytes[0], bytes[17], bytes[25], bytes[33]), (0xa5, 0xa5, 0xa5, 0xa5));
        }
    }

    #[test]
    fn machine_attributes_and_dep_query_the_x64_guest() {
        use pe_image::consts::{IMAGE_FILE_MACHINE_AMD64, IMAGE_FILE_MACHINE_ARM64, IMAGE_FILE_MACHINE_I386};
        unsafe {
            let process = crate::handles::CURRENT_PROCESS;
            let mut raw = [0xa5u8; 12];
            let flags = raw.as_mut_ptr().add(1).cast::<u32>();
            let permanent = raw.as_mut_ptr().add(7).cast::<BOOL>();
            crate::teb::set_last_error(0x1234);
            for (machine, expected) in [
                (IMAGE_FILE_MACHINE_AMD64, 3), (IMAGE_FILE_MACHINE_I386, 0),
                (IMAGE_FILE_MACHINE_ARM64, 0), (0, 0), (u16::MAX, 0),
            ] {
                assert_eq!(GetMachineTypeAttributes(machine, flags), S_OK);
                assert_eq!(flags.read_unaligned(), expected);
            }
            assert_eq!(GetMachineTypeAttributes(0, std::ptr::null_mut()), E_POINTER);
            assert_eq!(GetProcessDEPPolicy(process, flags, permanent), TRUE);
            assert_eq!((flags.read_unaligned(), permanent.read_unaligned()), (3, TRUE));
            assert_eq!(GetProcessDEPPolicy(process, std::ptr::null_mut(), permanent), TRUE);
            assert_eq!(GetProcessDEPPolicy(process, flags, std::ptr::null_mut()), TRUE);
            assert_eq!(crate::teb::last_error(), 0x1234);
            assert_eq!((raw[0], raw[5], raw[6], raw[11]), (0xa5, 0xa5, 0xa5, 0xa5));
            flags.write_unaligned(0x1234);
            permanent.write_unaligned(0x5678);
            for invalid in [std::ptr::null_mut(), crate::handles::CURRENT_THREAD, 0xdead_beefusize as HANDLE] {
                assert_eq!(GetProcessDEPPolicy(invalid, flags, permanent), FALSE);
                assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_HANDLE);
                assert_eq!((flags.read_unaligned(), permanent.read_unaligned()), (0x1234, 0x5678));
            }
        }
    }

    #[test]
    fn group_affinity_and_proximity_respect_output_widths() {
        unsafe {
            let process = crate::handles::CURRENT_PROCESS;
            let mut raw = [0xabu8; 8];
            let count = raw.as_mut_ptr().add(1).cast::<u16>();
            let group = raw.as_mut_ptr().add(5).cast::<u16>();
            count.write_unaligned(0);
            assert_eq!(GetProcessGroupAffinity(process, count, std::ptr::null_mut()), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INSUFFICIENT_BUFFER);
            assert_eq!(count.read_unaligned(), 1);
            count.write_unaligned(2);
            assert_eq!(GetProcessGroupAffinity(crate::handles::CURRENT_THREAD, count, group), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_HANDLE);
            assert_eq!(GetProcessGroupAffinity(process, std::ptr::null_mut(), group), FALSE);
            assert_eq!(GetProcessGroupAffinity(process, count, std::ptr::null_mut()), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!((count.read_unaligned(), group.read_unaligned()), (2, 0xabab));
            crate::teb::set_last_error(0x1234);
            assert_eq!(GetProcessGroupAffinity(process, count, group), TRUE);
            assert_eq!((count.read_unaligned(), group.read_unaligned()), (1, 0));
            assert_eq!(GetNumaProximityNode(0, count.cast()), TRUE);
            assert_eq!(GetNumaProximityNodeEx(0, group), TRUE);
            assert_eq!(crate::teb::last_error(), 0x1234);
            assert_eq!((count.read_unaligned(), group.read_unaligned()), (0, 0));
            assert_eq!(GetNumaProximityNode(0x10000, count.cast()), FALSE);
            assert_eq!(GetNumaProximityNodeEx(0x10000, group), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!((count.read_unaligned(), group.read_unaligned()), (0xff, 0xffff));
            assert_eq!(GetNumaProximityNodeEx(0, std::ptr::null_mut()), FALSE);
            assert_eq!(GetNumaProximityNode(0, std::ptr::null_mut()), FALSE);
            assert_eq!((raw[0], raw[3], raw[4], raw[7]), (0xab, 0xab, 0xab, 0xab));
        }
    }

    #[test]
    fn system_information_exports_resolve_to_the_right_entry_points() {
        let notification: unsafe extern "win64" fn(u32) -> HANDLE = CreateMemoryResourceNotification;
        let machine: unsafe extern "win64" fn(u16, *mut u32) -> HRESULT = GetMachineTypeAttributes;
        let affinity: unsafe extern "win64" fn(HANDLE, *mut u16, *mut u16) -> BOOL = GetProcessGroupAffinity;
        let node: unsafe extern "win64" fn(u32, *mut u8) -> BOOL = GetNumaProximityNode;
        let node_ex: unsafe extern "win64" fn(u32, *mut u16) -> BOOL = GetNumaProximityNodeEx;
        let dep: unsafe extern "win64" fn(HANDLE, *mut u32, *mut BOOL) -> BOOL = GetProcessDEPPolicy;
        for (name, address) in [
            ("CreateMemoryResourceNotification", notification as *const ()),
            ("GetMachineTypeAttributes", machine as *const ()),
            ("GetProcessGroupAffinity", affinity as *const ()),
            ("GetNumaProximityNode", node as *const ()),
            ("GetNumaProximityNodeEx", node_ex as *const ()),
            ("GetProcessDEPPolicy", dep as *const ()),
        ] {
            assert_eq!(crate::lookup("kernel32.dll", name), Some(address), "{name}");
            if matches!(name, "CreateMemoryResourceNotification" | "GetMachineTypeAttributes"
                | "GetProcessGroupAffinity" | "GetNumaProximityNodeEx") {
                assert_eq!(crate::lookup("kernelbase.dll", name), Some(address), "{name}");
            }
        }
    }

    #[test]
    fn numa_and_firmware_queries_obey_guest_topology() {
        unsafe {
            let mut bytes = [0x55u8; 24];
            let p = bytes.as_mut_ptr().add(1);
            assert_eq!(GetMaximumProcessorGroupCount(), 1);
            assert_eq!(GetActiveProcessorCount(0), GetMaximumProcessorCount(u16::MAX));
            assert_eq!(GetActiveProcessorCount(1), 0);
            assert_eq!(GetNumaNodeProcessorMaskEx(0, p), TRUE);
            assert_eq!(p.cast::<usize>().read_unaligned(), crate::process::active_processor_mask());
            assert_eq!(p.add(8).cast::<u64>().read_unaligned(), 0);
            assert_eq!(bytes[17], 0x55);
            let proc = p.add(16);
            proc.cast::<u32>().write_unaligned(0);
            assert_eq!(GetNumaProcessorNodeEx(proc, p.cast()), TRUE);
            assert_eq!(p.cast::<u16>().read_unaligned(), 0);
            proc.add(2).write(0xff);
            assert_eq!(GetNumaProcessorNodeEx(proc, p.cast()), FALSE);
            assert_eq!(p.cast::<u16>().read_unaligned(), u16::MAX);
            assert_eq!(GetNumaAvailableMemoryNodeEx(1, p.cast()), FALSE);
            assert_eq!(GetNumaAvailableMemoryNode(0, p.cast()), TRUE);
            assert!(p.cast::<u64>().read_unaligned() <= crate::process::physical_memory());
            let provider = u32::from_be_bytes(*b"RSMB");
            p.cast::<u32>().write_unaligned(0x1234);
            assert_eq!(EnumSystemFirmwareTables(provider, p, 3), 4);
            assert_eq!(p.cast::<u32>().read_unaligned(), 0x1234);
            assert_eq!(EnumSystemFirmwareTables(provider, p, 4), 4);
            assert_eq!(p.cast::<u32>().read_unaligned(), 0);
            assert_eq!(GetFirmwareType(std::ptr::null_mut()), FALSE);
            assert_eq!(GetFirmwareType(p.cast()), TRUE);
            assert_eq!(p.cast::<u32>().read_unaligned(), 0); // FirmwareTypeUnknown
        }
    }

    #[test]
    fn computer_and_dns_names_report_wchar_counts() {
        unsafe {
            let mut raw = [0x55u8; 160];
            let p = raw.as_mut_ptr().add(1).cast::<u16>();
            let n = raw.as_mut_ptr().add(151).cast::<u32>();
            n.write_unaligned(0);
            assert_eq!(GetComputerNameExW(2, std::ptr::null_mut(), n), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_MORE_DATA);
            assert_eq!(n.read_unaligned(), 1);
            assert_eq!(GetComputerNameExW(2, p, n), TRUE);
            assert_eq!(n.read_unaligned(), 0);
            assert_eq!(p.read_unaligned(), 0);
            assert_eq!(GetComputerNameExA(9, std::ptr::null_mut(), n), FALSE);
            let host = to_wide_z("small.test");
            n.write_unaligned(10);
            assert_eq!(DnsHostnameToComputerNameW(host.as_ptr(), p, n), FALSE);
            assert_eq!(n.read_unaligned(), 10);
            n.write_unaligned(11);
            assert_eq!(DnsHostnameToComputerNameExW(host.as_ptr(), p, n), TRUE);
            assert_eq!(from_wide(p), "SMALL_TEST");
            let long = b"abcdefghijklmnopqrst\0";
            n.write_unaligned(0);
            assert_eq!(DnsHostnameToComputerNameA(long.as_ptr(), p.cast(), n), FALSE);
            assert_eq!(n.read_unaligned(), 16);
            assert_eq!(DnsHostnameToComputerNameA(long.as_ptr(), p.cast(), n), TRUE);
            assert_eq!(from_ansi(p.cast()), "ABCDEFGHIJKLMNO");
            assert_eq!(n.read_unaligned(), 15);
            let required = GetSystemWow64Directory2W(std::ptr::null_mut(), 0, 0x14c);
            assert_eq!(GetSystemWow64Directory2W(p, required, 0x14c), required - 1);
            assert_eq!(from_wide(p), r"C:\Windows\SysWOW64");
            assert_eq!(GetSystemWow64Directory2A(p.cast(), 64, 0xffff), 0);
        }
    }

    #[test]
    fn ios_memory_status_reports_honest_jetsam_headroom_and_load() {
        let total = 16u64 << 30;
        // 3 GiB used, 3 GiB remaining before 6 GiB Jetsam -> 50% load, 3 GiB avail
        let (avail, load) = compute_ios_memory_status(total, 3 << 30, 3 << 30);
        assert_eq!(avail, 3 << 30);
        assert_eq!(load, 50);

        // 5 GiB used, 1 GiB remaining before 6 GiB Jetsam -> 83% load, 1 GiB avail (not fake 8 GiB!)
        let (avail, load) = compute_ios_memory_status(total, 5 << 30, 1 << 30);
        assert_eq!(avail, 1 << 30);
        assert_eq!(load, 83);
    }

    #[test]
    fn unified_topology_matches_sysinfo_lpi_and_synthetic_cpuid() {
        let topo = crate::process::cpu_topology();
        let n = topo.guest_logical;
        assert!((1..=64).contains(&n));
        assert_eq!(topo.guest_p_cores + topo.guest_e_cores, n);
        assert_eq!(core_classes(), (topo.guest_p_cores, topo.guest_e_cores));

        let mut si: SYSTEM_INFO = unsafe { std::mem::zeroed() };
        fill_system_info(&mut si);
        assert_eq!(si.dwNumberOfProcessors, n);
        assert_eq!(si.dwActiveProcessorMask, crate::process::active_processor_mask());

        // Synthetic CPUID topology leaves must match the unified topology source.
        let (_, b1, _, d1) = synthetic_cpuid(1, 0);
        assert_eq!((b1 >> 16) & 0xff, n);
        assert_eq!((d1 >> 28) & 1, u32::from(n > 1));

        let (a4, b4, c4, _) = synthetic_cpuid(4, 0);
        assert_eq!(((a4 >> 26) & 0x3f) + 1, n);
        let ways = ((b4 >> 22) & 0x3ff) + 1;
        let line = (b4 & 0xfff) + 1;
        let sets = c4 + 1;
        assert_eq!(ways * line * sets, topo.l1d_bytes);

        let (_, b11, _, _) = synthetic_cpuid(0xb, 1);
        assert_eq!(b11, n);
        let (_, b1f, _, _) = synthetic_cpuid(0x1f, 1);
        assert_eq!(b1f, n);
        let (_, _, c88, _) = synthetic_cpuid(0x8000_0008, 0);
        assert_eq!((c88 & 0xff) + 1, n);

        // GetLogicalProcessorInformationEx(RelationProcessorCore) matches core count & P/E split.
        let mut len = 0u32;
        unsafe {
            assert_eq!(GetLogicalProcessorInformationEx(0, std::ptr::null_mut(), &mut len), FALSE);
            let mut buf = vec![0u8; len as usize];
            assert_eq!(GetLogicalProcessorInformationEx(0, buf.as_mut_ptr(), &mut len), TRUE);
            let mut pos = 0usize;
            let mut count = 0u32;
            let mut p_seen = 0u32;
            let mut mask = 0usize;
            while pos < len as usize {
                let rel = u32::from_le_bytes(buf[pos..pos + 4].try_into().unwrap());
                let sz = u32::from_le_bytes(buf[pos + 4..pos + 8].try_into().unwrap()) as usize;
                assert_eq!(rel, 0);
                if buf[pos + 9] == 1 {
                    p_seen += 1;
                }
                mask |= usize::from_le_bytes(buf[pos + 32..pos + 40].try_into().unwrap());
                count += 1;
                pos += sz;
            }
            assert_eq!(count, n);
            assert_eq!(p_seen, topo.guest_p_cores);
            assert_eq!(mask, si.dwActiveProcessorMask);
        }
    }

    #[test]
    fn installed_memory_is_reported_in_kilobytes_and_checks_the_output() {
        unsafe {
            let mut raw = [0xabu8; 10];
            let installed = raw.as_mut_ptr().add(1).cast::<u64>();
            assert_eq!(GetPhysicallyInstalledSystemMemory(std::ptr::null_mut()), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            let mut status: MEMORYSTATUSEX = std::mem::zeroed();
            status.dwLength = std::mem::size_of_val(&status) as u32;
            assert_eq!(GlobalMemoryStatusEx(&mut status), TRUE);
            assert_eq!(GetPhysicallyInstalledSystemMemory(installed), TRUE);
            assert_eq!(installed.read_unaligned(), status.ullTotalPhys / 1024);
            assert_eq!((raw[0], raw[9]), (0xab, 0xab));
        }
    }

    #[test]
    fn global_memory_status_and_firmware_table_behavior() {
        unsafe {
            // Unaligned MEMORYSTATUS (56 bytes) matches GlobalMemoryStatusEx.
            let mut raw = [0u8; 64];
            let p = raw.as_mut_ptr().add(1) as *mut MEMORYSTATUS;
            GlobalMemoryStatus(p);
            let ms = p.read_unaligned();
            assert_eq!(ms.dwLength, 56);
            assert!(ms.dwTotalPhys > 0);
            assert!(ms.dwAvailPhys <= ms.dwTotalPhys);
            assert!(ms.dwMemoryLoad <= 100);
            // Null pointer is a safe no-op.
            GlobalMemoryStatus(std::ptr::null_mut());

            // GetSystemFirmwareTable('RSMB', 0) returns valid RawSMBIOSData.
            let rsmb = u32::from_be_bytes(*b"RSMB");
            let need = GetSystemFirmwareTable(rsmb, 0, std::ptr::null_mut(), 0);
            assert!(need > 8);
            assert_eq!(crate::teb::last_error(), err::ERROR_INSUFFICIENT_BUFFER);

            let mut small = [0u8; 4];
            assert_eq!(GetSystemFirmwareTable(rsmb, 0, small.as_mut_ptr(), 4), need);
            assert_eq!(crate::teb::last_error(), err::ERROR_INSUFFICIENT_BUFFER);

            let mut buf = vec![0u8; need as usize + 1];
            let got = GetSystemFirmwareTable(rsmb, 0, buf.as_mut_ptr().add(1), need);
            assert_eq!(got, need);
            let table = &buf[1..1 + got as usize];
            assert_eq!(table[1], 3); // SMBIOSMajorVersion == 3
            let body_len = u32::from_le_bytes(table[4..8].try_into().unwrap()) as usize;
            assert_eq!(8 + body_len, table.len());
            assert_eq!(table[8], 0); // Type 0 BIOS entry first
            assert!(table[8..].windows(b"Apple Inc.".len()).any(|w| w == b"Apple Inc."));

            // Non-zero RSMB table ID, ACPI, FIRM, and unknown providers fail honestly.
            assert_eq!(GetSystemFirmwareTable(rsmb, 1, buf.as_mut_ptr(), need), 0);
            assert_eq!(crate::teb::last_error(), err::ERROR_NOT_FOUND);
            assert_eq!(GetSystemFirmwareTable(u32::from_be_bytes(*b"ACPI"), 0, buf.as_mut_ptr(), need), 0);
            assert_eq!(crate::teb::last_error(), err::ERROR_NOT_FOUND);
            assert_eq!(GetSystemFirmwareTable(u32::from_be_bytes(*b"NOPE"), 0, buf.as_mut_ptr(), need), 0);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_FUNCTION);
        }
    }

    #[test]
    fn processor_features_and_cpuid_leaf7_parity() {
        let (a7, b7, c7, d7) = synthetic_cpuid(7, 0);
        assert_eq!(a7, 1);
        assert_ne!(b7 & (1 << 9), 0, "CPUID(7,0).EBX must advertise ERMS");
        assert_ne!(b7 & (1 << 18), 0, "CPUID(7,0).EBX must advertise RDSEED");
        assert_ne!(b7 & (1 << 19), 0, "CPUID(7,0).EBX must advertise ADX");
        assert_ne!(c7 & (1 << 8), 0, "CPUID(7,0).ECX must advertise GFNI");
        assert_ne!(d7 & (1 << 14), 0, "CPUID(7,0).EDX must advertise SERIALIZE");
        let (a71, _, _, _) = synthetic_cpuid(7, 1);
        assert_ne!(a71 & (1 << 4), 0, "CPUID(7,1).EAX must advertise AVX-VNNI");

        assert!(processor_feature(11), "PF_SSE_DAZ_MODE_AVAILABLE");
        assert!(processor_feature(42), "PF_ERMS_AVAILABLE");
    }
}
