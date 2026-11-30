// Ported from Wine 11.23 dlls/hal/ (LGPL-2.1-or-later)
//! `hal.dll`: Windows Hardware Abstraction Layer (HAL) runtime exports.
//!
//! Implements `KeQueryPerformanceCounter`, `KeStallExecutionProcessor`,
//! thread-local IRQL tracking (`KeGetCurrentIrql`, `KeRaiseIrql`, `KeLowerIrql`,
//! `KfRaiseIrql`, `KfLowerIrql`, `KeRaiseIrqlToDpcLevel`, `KeRaiseIrqlToSynchLevel`),
//! spinlocks and queued spinlocks (`KeAcquireSpinLock`, `KeReleaseSpinLock`,
//! `KfAcquireSpinLock`, `KfReleaseSpinLock`, `KeAcquireInStackQueuedSpinLock`,
//! `KeReleaseInStackQueuedSpinLock`, `KeAcquireQueuedSpinLock`, ...),
//! fast mutexes (`ExAcquireFastMutex`, `ExReleaseFastMutex`, `ExTryToAcquireFastMutex`),
//! `KeFlushWriteBuffer`, `HalQueryRealTimeClock`, `HalProcessorIdle`,
//! bus/DMA queries (`HalGetBusData`, `HalGetBusDataByOffset`, `HalTranslateBusAddress`),
//! and the remaining `hal.spec` surface with honest user-mode return values.

use std::cell::Cell;
use std::collections::HashSet;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

use crate::types::*;

pub static EXTRA_EXPORTS: &[crate::Export] = &[crate::Export {
    name: "KdComPortInUse",
    ptr: crate::Ptr(&KD_COM_PORT_IN_USE as *const AtomicUsize as *const ()),
}];
pub static ORDINALS: &[(u16, &str)] = &[];

// ---------------------------------------------------------------------------
// Constants & ABI structures (ddk/wdm.h / ddk/ntddk.h, Win64)
// ---------------------------------------------------------------------------

pub const PASSIVE_LEVEL: u8 = 0;
pub const APC_LEVEL: u8 = 1;
pub const DISPATCH_LEVEL: u8 = 2;
pub const SYNCH_LEVEL: u8 = 12;

const STATUS_NOT_IMPLEMENTED: NTSTATUS = 0xC000_0002u32 as NTSTATUS;
const STATUS_NOT_SUPPORTED: NTSTATUS = 0xC000_00BBu32 as NTSTATUS;

static KD_COM_PORT_IN_USE: AtomicUsize = AtomicUsize::new(0);

/// Windows `FAST_MUTEX` (56 bytes on Win64).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct FAST_MUTEX {
    pub Count: LONG,
    pub _pad0: u32,
    pub Owner: usize,
    pub Contention: ULONG,
    pub _pad1: u32,
    pub Event: [u8; 24],
    pub OldIrql: ULONG,
    pub _pad2: u32,
}
const _: () = assert!(std::mem::size_of::<FAST_MUTEX>() == 56);

impl FAST_MUTEX {
    pub const fn initialized() -> Self {
        Self {
            Count: 1,
            _pad0: 0,
            Owner: 0,
            Contention: 0,
            _pad1: 0,
            Event: [0u8; 24],
            OldIrql: 0,
            _pad2: 0,
        }
    }
}

/// Windows `KSPIN_LOCK_QUEUE` (16 bytes on Win64).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct KSPIN_LOCK_QUEUE {
    pub Next: usize,
    pub Lock: usize,
}
const _: () = assert!(std::mem::size_of::<KSPIN_LOCK_QUEUE>() == 16);

/// Windows `KLOCK_QUEUE_HANDLE` (24 bytes on Win64).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct KLOCK_QUEUE_HANDLE {
    pub LockQueue: KSPIN_LOCK_QUEUE,
    pub OldIrql: u8,
    pub _pad: [u8; 7],
}
const _: () = assert!(std::mem::size_of::<KLOCK_QUEUE_HANDLE>() == 24);

/// Windows `TIME_FIELDS` (16 bytes).
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct TIME_FIELDS {
    pub Year: i16,
    pub Month: i16,
    pub Day: i16,
    pub Hour: i16,
    pub Minute: i16,
    pub Second: i16,
    pub Milliseconds: i16,
    pub Weekday: i16,
}
const _: () = assert!(std::mem::size_of::<TIME_FIELDS>() == 16);

// ---------------------------------------------------------------------------
// Thread-local IRQL & lock tables (unaligned-pointer safe)
// ---------------------------------------------------------------------------

thread_local! {
    static CURRENT_IRQL: Cell<u8> = const { Cell::new(PASSIVE_LEVEL) };
}

struct LockTable {
    held: Mutex<HashSet<usize>>,
    cv: Condvar,
}

impl LockTable {
    fn new() -> Self {
        Self {
            held: Mutex::new(HashSet::new()),
            cv: Condvar::new(),
        }
    }

    fn acquire(&self, key: usize) {
        let mut guard = self.held.lock().unwrap_or_else(|e| e.into_inner());
        while !guard.insert(key) {
            guard = self.cv.wait(guard).unwrap_or_else(|e| e.into_inner());
        }
    }

    fn try_acquire(&self, key: usize) -> bool {
        let mut guard = self.held.lock().unwrap_or_else(|e| e.into_inner());
        guard.insert(key)
    }

    fn release(&self, key: usize) {
        let mut guard = self.held.lock().unwrap_or_else(|e| e.into_inner());
        guard.remove(&key);
        self.cv.notify_all();
    }
}

fn spinlock_table() -> &'static LockTable {
    static TABLE: OnceLock<LockTable> = OnceLock::new();
    TABLE.get_or_init(LockTable::new)
}

fn queued_spinlock_table() -> &'static LockTable {
    static TABLE: OnceLock<LockTable> = OnceLock::new();
    TABLE.get_or_init(LockTable::new)
}

fn fast_mutex_table() -> &'static LockTable {
    static TABLE: OnceLock<LockTable> = OnceLock::new();
    TABLE.get_or_init(LockTable::new)
}

fn get_irql() -> u8 {
    CURRENT_IRQL.with(Cell::get)
}

fn set_irql(new_irql: u8) -> u8 {
    CURRENT_IRQL.with(|c| {
        let old = c.get();
        c.set(new_irql);
        old
    })
}

// ---------------------------------------------------------------------------
// Performance Counter, Stall & Memory Barrier
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn KeQueryPerformanceCounter(
    PerformanceFrequency: *mut i64,
) -> ULONGLONG {
    let mut counter: i64 = 0;
    let mut freq: i64 = 0;
    let freq_ptr = if PerformanceFrequency.is_null() {
        std::ptr::null_mut()
    } else {
        &mut freq as *mut i64
    };
    crate::ntdll::NtQueryPerformanceCounter(&mut counter, freq_ptr);
    if !PerformanceFrequency.is_null() {
        std::ptr::write_unaligned(PerformanceFrequency, freq);
    }
    counter as ULONGLONG
}

pub unsafe extern "win64" fn KeStallExecutionProcessor(MicroSeconds: ULONG) {
    if MicroSeconds == 0 {
        return;
    }
    let dur = Duration::from_micros(MicroSeconds as u64);
    if MicroSeconds <= 50 {
        let start = Instant::now();
        while start.elapsed() < dur {
            std::hint::spin_loop();
        }
    } else {
        std::thread::sleep(dur);
    }
}

pub unsafe extern "win64" fn KeFlushWriteBuffer() {
    std::sync::atomic::fence(Ordering::SeqCst);
}

// ---------------------------------------------------------------------------
// IRQL Management
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn KeGetCurrentIrql() -> u8 {
    get_irql()
}

pub unsafe extern "win64" fn KeRaiseIrql(NewIrql: u8, OldIrql: *mut u8) {
    let old = set_irql(NewIrql);
    if !OldIrql.is_null() {
        std::ptr::write_unaligned(OldIrql, old);
    }
}

pub unsafe extern "win64" fn KeLowerIrql(NewIrql: u8) {
    let _ = set_irql(NewIrql);
}

pub unsafe extern "win64" fn KfRaiseIrql(NewIrql: u8) -> u8 {
    set_irql(NewIrql)
}

pub unsafe extern "win64" fn KfLowerIrql(NewIrql: u8) {
    let _ = set_irql(NewIrql);
}

pub unsafe extern "win64" fn KeRaiseIrqlToDpcLevel() -> u8 {
    set_irql(DISPATCH_LEVEL)
}

pub unsafe extern "win64" fn KeRaiseIrqlToSynchLevel() -> u8 {
    set_irql(SYNCH_LEVEL)
}

// ---------------------------------------------------------------------------
// SpinLocks & In-Stack / Numbered Queued SpinLocks
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn KeAcquireSpinLock(SpinLock: *mut usize, OldIrql: *mut u8) {
    let old = set_irql(DISPATCH_LEVEL);
    if !OldIrql.is_null() {
        std::ptr::write_unaligned(OldIrql, old);
    }
    if !SpinLock.is_null() {
        spinlock_table().acquire(SpinLock as usize);
        std::ptr::write_unaligned(SpinLock, 1);
    }
}

pub unsafe extern "win64" fn KeReleaseSpinLock(SpinLock: *mut usize, NewIrql: u8) {
    if !SpinLock.is_null() {
        std::ptr::write_unaligned(SpinLock, 0);
        spinlock_table().release(SpinLock as usize);
    }
    let _ = set_irql(NewIrql);
}

pub unsafe extern "win64" fn KfAcquireSpinLock(SpinLock: *mut usize) -> u8 {
    let mut old = PASSIVE_LEVEL;
    KeAcquireSpinLock(SpinLock, &mut old);
    old
}

pub unsafe extern "win64" fn KfReleaseSpinLock(SpinLock: *mut usize, NewIrql: u8) {
    KeReleaseSpinLock(SpinLock, NewIrql);
}

pub unsafe extern "win64" fn KeAcquireSpinLockRaiseToSynch(SpinLock: *mut usize) -> u8 {
    let old = set_irql(SYNCH_LEVEL);
    if !SpinLock.is_null() {
        spinlock_table().acquire(SpinLock as usize);
        std::ptr::write_unaligned(SpinLock, 1);
    }
    old
}

pub unsafe extern "win64" fn KeAcquireInStackQueuedSpinLock(
    SpinLock: *mut usize,
    LockHandle: *mut KLOCK_QUEUE_HANDLE,
) {
    let old = KfAcquireSpinLock(SpinLock);
    if !LockHandle.is_null() {
        let handle = KLOCK_QUEUE_HANDLE {
            LockQueue: KSPIN_LOCK_QUEUE {
                Next: 0,
                Lock: SpinLock as usize,
            },
            OldIrql: old,
            _pad: [0; 7],
        };
        std::ptr::write_unaligned(LockHandle, handle);
    }
}

pub unsafe extern "win64" fn KeAcquireInStackQueuedSpinLockRaiseToSynch(
    SpinLock: *mut usize,
    LockHandle: *mut KLOCK_QUEUE_HANDLE,
) {
    let old = KeAcquireSpinLockRaiseToSynch(SpinLock);
    if !LockHandle.is_null() {
        let handle = KLOCK_QUEUE_HANDLE {
            LockQueue: KSPIN_LOCK_QUEUE {
                Next: 0,
                Lock: SpinLock as usize,
            },
            OldIrql: old,
            _pad: [0; 7],
        };
        std::ptr::write_unaligned(LockHandle, handle);
    }
}

pub unsafe extern "win64" fn KeReleaseInStackQueuedSpinLock(
    LockHandle: *mut KLOCK_QUEUE_HANDLE,
) {
    if LockHandle.is_null() {
        return;
    }
    let handle = std::ptr::read_unaligned(LockHandle);
    let lock_ptr = handle.LockQueue.Lock as *mut usize;
    KeReleaseSpinLock(lock_ptr, handle.OldIrql);
}

pub unsafe extern "win64" fn KeAcquireQueuedSpinLock(Number: usize) -> u8 {
    let old = set_irql(DISPATCH_LEVEL);
    queued_spinlock_table().acquire(Number);
    old
}

pub unsafe extern "win64" fn KeAcquireQueuedSpinLockRaiseToSynch(Number: usize) -> u8 {
    let old = set_irql(SYNCH_LEVEL);
    queued_spinlock_table().acquire(Number);
    old
}

pub unsafe extern "win64" fn KeReleaseQueuedSpinLock(Number: usize, OldIrql: u8) {
    queued_spinlock_table().release(Number);
    let _ = set_irql(OldIrql);
}

pub unsafe extern "win64" fn KeTryToAcquireQueuedSpinLock(
    Number: usize,
    OldIrql: *mut u8,
) -> BOOLEAN {
    if queued_spinlock_table().try_acquire(Number) {
        let old = set_irql(DISPATCH_LEVEL);
        if !OldIrql.is_null() {
            std::ptr::write_unaligned(OldIrql, old);
        }
        1
    } else {
        0
    }
}

pub unsafe extern "win64" fn KeTryToAcquireQueuedSpinLockRaiseToSynch(
    Number: usize,
    OldIrql: *mut u8,
) -> BOOLEAN {
    if queued_spinlock_table().try_acquire(Number) {
        let old = set_irql(SYNCH_LEVEL);
        if !OldIrql.is_null() {
            std::ptr::write_unaligned(OldIrql, old);
        }
        1
    } else {
        0
    }
}

// ---------------------------------------------------------------------------
// Fast Mutexes
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn ExAcquireFastMutex(FastMutex: *mut FAST_MUTEX) {
    if FastMutex.is_null() {
        return;
    }
    fast_mutex_table().acquire(FastMutex as usize);
    let old_irql = set_irql(APC_LEVEL);
    let mut fm = std::ptr::read_unaligned(FastMutex);
    fm.Count = 0;
    fm.Owner = crate::teb::thread_id() as usize;
    fm.OldIrql = old_irql as ULONG;
    std::ptr::write_unaligned(FastMutex, fm);
}

pub unsafe extern "win64" fn ExReleaseFastMutex(FastMutex: *mut FAST_MUTEX) {
    if FastMutex.is_null() {
        return;
    }
    let mut fm = std::ptr::read_unaligned(FastMutex);
    let old_irql = fm.OldIrql as u8;
    fm.Count = 1;
    fm.Owner = 0;
    std::ptr::write_unaligned(FastMutex, fm);
    fast_mutex_table().release(FastMutex as usize);
    let _ = set_irql(old_irql);
}

pub unsafe extern "win64" fn ExTryToAcquireFastMutex(FastMutex: *mut FAST_MUTEX) -> BOOLEAN {
    if FastMutex.is_null() {
        return 0;
    }
    let table = fast_mutex_table();
    let mut guard = table.held.lock().unwrap_or_else(|e| e.into_inner());
    let key = FastMutex as usize;
    if guard.contains(&key) {
        return 0;
    }
    let mut fm = std::ptr::read_unaligned(FastMutex);
    if fm.Count != 1 {
        return 0;
    }
    guard.insert(key);
    let old_irql = set_irql(APC_LEVEL);
    fm.Count = 0;
    fm.Owner = crate::teb::thread_id() as usize;
    fm.OldIrql = old_irql as ULONG;
    std::ptr::write_unaligned(FastMutex, fm);
    1
}

// ---------------------------------------------------------------------------
// Bus, Clock, Processor & Hardware I/O Queries
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn HalGetBusData(
    _BusDataType: ULONG,
    _BusNumber: ULONG,
    _SlotNumber: ULONG,
    _Buffer: LPVOID,
    _Length: ULONG,
) -> ULONG {
    // No PCI/ISA bus exposed in user mode (matches Wine dlls/hal/hal.c).
    0
}

pub unsafe extern "win64" fn HalGetBusDataByOffset(
    _BusDataType: ULONG,
    _BusNumber: ULONG,
    _SlotNumber: ULONG,
    _Buffer: LPVOID,
    _Offset: ULONG,
    _Length: ULONG,
) -> ULONG {
    0
}

pub unsafe extern "win64" fn HalSetBusData(
    _BusDataType: ULONG,
    _BusNumber: ULONG,
    _SlotNumber: LPVOID,
    _Length: ULONG,
) -> ULONG {
    0
}

pub unsafe extern "win64" fn HalSetBusDataByOffset(
    _BusDataType: ULONG,
    _BusNumber: ULONG,
    _SlotNumber: ULONG,
    _Buffer: LPVOID,
    _Offset: ULONG,
    _Length: ULONG,
) -> ULONG {
    0
}

pub unsafe extern "win64" fn HalTranslateBusAddress(
    _InterfaceType: ULONG,
    _BusNumber: ULONG,
    _BusAddress: LONGLONG,
    _AddressSpace: *mut ULONG,
    _TranslatedAddress: *mut LONGLONG,
) -> BOOLEAN {
    0
}

pub unsafe extern "win64" fn HalQueryRealTimeClock(TimeFields: *mut TIME_FIELDS) -> BOOLEAN {
    if TimeFields.is_null() {
        return 0;
    }
    let mut st = SYSTEMTIME::default();
    crate::kernel32::time::GetSystemTime(&mut st);
    let tf = TIME_FIELDS {
        Year: st.wYear as i16,
        Month: st.wMonth as i16,
        Day: st.wDay as i16,
        Hour: st.wHour as i16,
        Minute: st.wMinute as i16,
        Second: st.wSecond as i16,
        Milliseconds: st.wMilliseconds as i16,
        Weekday: st.wDayOfWeek as i16,
    };
    std::ptr::write_unaligned(TimeFields, tf);
    1
}

pub unsafe extern "win64" fn HalProcessorIdle() {
    std::thread::yield_now();
}

pub unsafe extern "win64" fn READ_PORT_UCHAR(_Port: *const u8) -> u8 {
    0
}

pub unsafe extern "win64" fn READ_PORT_USHORT(_Port: *const u16) -> u16 {
    0
}

pub unsafe extern "win64" fn READ_PORT_ULONG(_Port: *const u32) -> u32 {
    0
}

pub unsafe extern "win64" fn READ_PORT_BUFFER_UCHAR(
    _Port: *const u8,
    Buffer: *mut u8,
    Count: ULONG,
) {
    if !Buffer.is_null() && Count > 0 {
        std::ptr::write_bytes(Buffer, 0, Count as usize);
    }
}

pub unsafe extern "win64" fn READ_PORT_BUFFER_USHORT(
    _Port: *const u16,
    Buffer: *mut u16,
    Count: ULONG,
) {
    if !Buffer.is_null() && Count > 0 {
        std::ptr::write_bytes(Buffer as *mut u8, 0, (Count as usize).saturating_mul(2));
    }
}

pub unsafe extern "win64" fn READ_PORT_BUFFER_ULONG(
    _Port: *const u32,
    Buffer: *mut u32,
    Count: ULONG,
) {
    if !Buffer.is_null() && Count > 0 {
        std::ptr::write_bytes(Buffer as *mut u8, 0, (Count as usize).saturating_mul(4));
    }
}

pub unsafe extern "win64" fn WRITE_PORT_UCHAR(_Port: *mut u8, _Value: u8) {}
pub unsafe extern "win64" fn WRITE_PORT_USHORT(_Port: *mut u16, _Value: u16) {}
pub unsafe extern "win64" fn WRITE_PORT_ULONG(_Port: *mut u32, _Value: u32) {}
pub unsafe extern "win64" fn WRITE_PORT_BUFFER_UCHAR(
    _Port: *mut u8,
    _Buffer: *const u8,
    _Count: ULONG,
) {
}
pub unsafe extern "win64" fn WRITE_PORT_BUFFER_USHORT(
    _Port: *mut u16,
    _Buffer: *const u16,
    _Count: ULONG,
) {
}
pub unsafe extern "win64" fn WRITE_PORT_BUFFER_ULONG(
    _Port: *mut u32,
    _Buffer: *const u32,
    _Count: ULONG,
) {
}

// ---------------------------------------------------------------------------
// Remaining hal.spec kernel-only exports (honest user-mode results)
// ---------------------------------------------------------------------------

macro_rules! hal_ntstatus_exports {
    ($($name:ident => $status:expr),* $(,)?) => {
        $(
            pub unsafe extern "win64" fn $name() -> NTSTATUS {
                $status
            }
        )*
    };
}

macro_rules! hal_bool_false_exports {
    ($($name:ident),* $(,)?) => {
        $(
            pub unsafe extern "win64" fn $name() -> BOOLEAN {
                0
            }
        )*
    };
}

macro_rules! hal_null_ptr_exports {
    ($($name:ident),* $(,)?) => {
        $(
            pub unsafe extern "win64" fn $name() -> LPVOID {
                std::ptr::null_mut()
            }
        )*
    };
}

macro_rules! hal_zero_u32_exports {
    ($($name:ident),* $(,)?) => {
        $(
            pub unsafe extern "win64" fn $name() -> ULONG {
                0
            }
        )*
    };
}

macro_rules! hal_void_exports {
    ($($name:ident),* $(,)?) => {
        $(
            pub unsafe extern "win64" fn $name() {}
        )*
    };
}

// @exports HalAdjustResourceList HalAllocateAdapterChannel HalAssignSlotResources HalGetEnvironmentVariable HalSetEnvironmentVariable IoReadPartitionTable IoSetPartitionInformation IoWritePartitionTable
hal_ntstatus_exports!(
    HalAdjustResourceList => STATUS_NOT_SUPPORTED,
    HalAllocateAdapterChannel => STATUS_NOT_SUPPORTED,
    HalAssignSlotResources => STATUS_NOT_SUPPORTED,
    HalGetEnvironmentVariable => STATUS_NOT_IMPLEMENTED,
    HalSetEnvironmentVariable => STATUS_NOT_IMPLEMENTED,
    IoReadPartitionTable => STATUS_NOT_SUPPORTED,
    IoSetPartitionInformation => STATUS_NOT_SUPPORTED,
    IoWritePartitionTable => STATUS_NOT_SUPPORTED,
);

// @exports HalAllProcessorsStarted HalBeginSystemInterrupt HalEnableSystemInterrupt HalInitSystem HalMakeBeep HalSetRealTimeClock HalStartNextProcessor HalSystemVectorDispatchEntry IoFlushAdapterBuffers
hal_bool_false_exports!(
    HalAllProcessorsStarted,
    HalBeginSystemInterrupt,
    HalEnableSystemInterrupt,
    HalInitSystem,
    HalMakeBeep,
    HalSetRealTimeClock,
    HalStartNextProcessor,
    HalSystemVectorDispatchEntry,
    IoFlushAdapterBuffers,
);

// @exports HalAllocateCommonBuffer HalGetAdapter IoMapTransfer
hal_null_ptr_exports!(HalAllocateCommonBuffer, HalGetAdapter, IoMapTransfer);

// @exports HalAllocateCrashDumpRegisters HalGetInterruptVector HalReadDmaCounter HalSetTimeIncrement
hal_zero_u32_exports!(
    HalAllocateCrashDumpRegisters,
    HalGetInterruptVector,
    HalReadDmaCounter,
    HalSetTimeIncrement,
);

// @exports HalAcquireDisplayOwnership HalCalibratePerformanceCounter HalClearSoftwareInterrupt HalDisableSystemInterrupt HalDisplayString HalEndSystemInterrupt HalFlushCommonBuffer HalFreeCommonBuffer HalHandleNMI HalInitializeProcessor HalQueryDisplayParameters HalReportResourceUsage HalRequestIpi HalRequestSoftwareInterrupt HalReturnToFirmware HalSetDisplayParameters HalSetProfileInterval HalStartProfileInterrupt HalStopProfileInterrupt IoAssignDriveLetters IoFreeAdapterChannel IoFreeMapRegisters
hal_void_exports!(
    HalAcquireDisplayOwnership,
    HalCalibratePerformanceCounter,
    HalClearSoftwareInterrupt,
    HalDisableSystemInterrupt,
    HalDisplayString,
    HalEndSystemInterrupt,
    HalFlushCommonBuffer,
    HalFreeCommonBuffer,
    HalHandleNMI,
    HalInitializeProcessor,
    HalQueryDisplayParameters,
    HalReportResourceUsage,
    HalRequestIpi,
    HalRequestSoftwareInterrupt,
    HalReturnToFirmware,
    HalSetDisplayParameters,
    HalSetProfileInterval,
    HalStartProfileInterrupt,
    HalStopProfileInterrupt,
    IoAssignDriveLetters,
    IoFreeAdapterChannel,
    IoFreeMapRegisters,
);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn perf_counter_and_stall() {
        unsafe {
            let mut freq = 0i64;
            let t0 = KeQueryPerformanceCounter(&mut freq);
            assert!(freq > 0);
            KeStallExecutionProcessor(10);
            let t1 = KeQueryPerformanceCounter(std::ptr::null_mut());
            assert!(t1 >= t0);
            KeFlushWriteBuffer();
        }
    }

    #[test]
    fn irql_spinlock_and_fast_mutex() {
        unsafe {
            KeLowerIrql(PASSIVE_LEVEL);
            assert_eq!(KeGetCurrentIrql(), PASSIVE_LEVEL);

            let mut old = 0xFFu8;
            KeRaiseIrql(APC_LEVEL, &mut old);
            assert_eq!(old, PASSIVE_LEVEL);
            assert_eq!(KeGetCurrentIrql(), APC_LEVEL);

            let prev = KfRaiseIrql(DISPATCH_LEVEL);
            assert_eq!(prev, APC_LEVEL);
            assert_eq!(KeGetCurrentIrql(), DISPATCH_LEVEL);
            KfLowerIrql(PASSIVE_LEVEL);
            assert_eq!(KeGetCurrentIrql(), PASSIVE_LEVEL);

            // Spinlock + unaligned IRQL out
            let mut lock: usize = 0;
            let mut old_irql = 0u8;
            KeAcquireSpinLock(&mut lock, &mut old_irql);
            assert_eq!(lock, 1);
            assert_eq!(old_irql, PASSIVE_LEVEL);
            assert_eq!(KeGetCurrentIrql(), DISPATCH_LEVEL);
            KeReleaseSpinLock(&mut lock, old_irql);
            assert_eq!(lock, 0);
            assert_eq!(KeGetCurrentIrql(), PASSIVE_LEVEL);

            // In-stack queued spinlock
            let mut qh: KLOCK_QUEUE_HANDLE = std::mem::zeroed();
            KeAcquireInStackQueuedSpinLock(&mut lock, &mut qh);
            assert_eq!(lock, 1);
            assert_eq!(qh.OldIrql, PASSIVE_LEVEL);
            assert_eq!(KeGetCurrentIrql(), DISPATCH_LEVEL);
            KeReleaseInStackQueuedSpinLock(&mut qh);
            assert_eq!(lock, 0);
            assert_eq!(KeGetCurrentIrql(), PASSIVE_LEVEL);

            // Fast mutex acquire / try / release
            let mut fm = FAST_MUTEX::initialized();
            assert_eq!(ExTryToAcquireFastMutex(&mut fm), 1);
            assert_eq!(fm.Count, 0);
            assert_eq!(KeGetCurrentIrql(), APC_LEVEL);
            assert_eq!(ExTryToAcquireFastMutex(&mut fm), 0);
            ExReleaseFastMutex(&mut fm);
            assert_eq!(fm.Count, 1);
            assert_eq!(KeGetCurrentIrql(), PASSIVE_LEVEL);

            ExAcquireFastMutex(&mut fm);
            assert_eq!(fm.Count, 0);
            ExReleaseFastMutex(&mut fm);
            assert_eq!(fm.Count, 1);
        }
    }

    #[test]
    fn bus_clock_and_export_lookup() {
        unsafe {
            assert_eq!(HalGetBusData(4, 0, 0, std::ptr::null_mut(), 0), 0);
            assert_eq!(HalGetBusDataByOffset(4, 0, 0, std::ptr::null_mut(), 0, 0), 0);
            assert_eq!(
                HalTranslateBusAddress(1, 0, 0, std::ptr::null_mut(), std::ptr::null_mut()),
                0
            );

            let mut tf = TIME_FIELDS::default();
            assert_eq!(HalQueryRealTimeClock(&mut tf), 1);
            assert!(tf.Year >= 2020);
            assert_eq!(HalQueryRealTimeClock(std::ptr::null_mut()), 0);

            let mut buf = [0xAAu8; 4];
            READ_PORT_BUFFER_UCHAR(std::ptr::null(), buf.as_mut_ptr(), 4);
            assert_eq!(buf, [0u8; 4]);
        }

        for sym in [
            "KeQueryPerformanceCounter",
            "KeStallExecutionProcessor",
            "KeAcquireSpinLock",
            "KeReleaseSpinLock",
            "KeGetCurrentIrql",
            "KeRaiseIrql",
            "KeLowerIrql",
            "HalGetBusData",
            "HalGetBusDataByOffset",
            "HalTranslateBusAddress",
            "ExAcquireFastMutex",
            "ExReleaseFastMutex",
            "KdComPortInUse",
        ] {
            assert!(
                crate::lookup("hal.dll", sym).is_some(),
                "missing export hal.dll!{sym}"
            );
        }
    }
}
