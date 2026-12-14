//! Retail Windows x64 `rstrtmgr.dll` guest-local heap reservation export
//! replacing the remaining Wine 12 stub row in `db/wine12_exports.tsv`.
//!
//! # Static factual ABI evidence
//! Verified via read-only `xcrun llvm-objdump -p` and `-d --no-show-raw-insn --print-imm-hex`
//! against Microsoft x64 `rstrtmgr.dll`
//! (SHA-256 `da880247e506884940255195557fd3900a07b2af674c864697b6068b8f2b3b3e`, 12 exports):
//!
//! - `RmReserveHeap` (retail ordinal `#9`, RVA `0x187f0`):
//!   `DWORD WINAPI RmReserveHeap(DWORD Size)`.
//!   - Reads 32-bit `Size` from `%ecx` (`0x1800187ff: movl %ecx, %edi`) and acquires
//!     the module critical section (`0x180037b08`) via `EnterCriticalSection` (`0x18001880a`).
//!   - Validates `Size` FIRST (`0x180018816..0x180018825`: `leal -1(%rdi), %eax; cmpl $0x4fffff, %eax; ja`),
//!     returning `ERROR_BAD_ARGUMENTS` (`0xA0` = `160`) for `Size == 0` or `Size > 0x500000` (5 MiB),
//!     even after the heap has already been reserved or locked out by prior session activity.
//!   - Checks one-shot / prior-use gate `g_CanReserveHeap` (`0x1800378d0`, initialized to `1` in
//!     `DllMain(DLL_PROCESS_ATTACH)` at `0x18001956d`, cleared to `0` by successful `RmReserveHeap`
//!     at `0x1800188d9` or on first Restart Manager session allocation such as `RmStartSession`
//!     `0x180010071 -> 0x180004ce0` / `RmJoinSession` `0x18001b3ca` which lazily bind `g_RmHeap`
//!     to `GetProcessHeap()`). When `0`, returns `ERROR_ACCESS_DENIED` (`0x5` = `5`).
//!   - Calls `HeapCreate(0, (SIZE_T)Size, 0)` (`0x180018869..0x180018871`, growable private Win32
//!     heap). On `NULL`, stores `NULL` in `g_RmHeap` (`0x180037898`) and returns
//!     `ERROR_CANNOT_MAKE` (`0x52` = `82`) without clearing `g_CanReserveHeap`. On success, clears
//!     `g_CanReserveHeap = 0`, sets `g_HeapReserved = 1` (`0x1800378d4`), releases the critical
//!     section, and returns `ERROR_SUCCESS` (`0`).
//!   - Does not call `SetLastError` on validation, lockout, or success paths.
//!   - On `DLL_PROCESS_DETACH` (`0x180019729..0x180019749`), destroys `g_RmHeap` via
//!     `HeapDestroy` only when `g_HeapReserved != 0`.
//!
//! # Scope and limitations
//! - Purely guest-local: creates a real growable private Win32 heap through
//!   `crate::kernel32::memory::HeapCreate`, observable via `GetProcessHeaps`,
//!   `RtlEnumProcessHeaps`, `HeapValidate`, `HeapSummary`, and `HeapAlloc`/`HeapFree`.
//! - The first session allocation binds the guest heap under the same lock
//!   as reservation. Session keys use that heap. Handle ownership stays private.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use std::sync::{Mutex, OnceLock};

use crate::kernel32::memory::{HeapCreate, HeapDestroy};
use crate::types::err::{ERROR_ACCESS_DENIED, ERROR_BAD_ARGUMENTS, ERROR_SUCCESS};
use crate::types::{DWORD, HANDLE};

/// Inclusive maximum initial heap size accepted by retail `RmReserveHeap` (5 MiB).
const RM_RESERVE_HEAP_MAX_BYTES: DWORD = 0x0050_0000;
/// Win32 `ERROR_CANNOT_MAKE` (`0x52`), returned when `HeapCreate` fails (`0x1800188d2`).
const ERROR_CANNOT_MAKE: DWORD = 82;

enum RmHeapBinding {
    /// Initial state after DLL load (`g_CanReserveHeap = 1`, `g_HeapReserved = 0`).
    Unbound,
    /// Bound to the default process heap after Restart Manager session activity occurred
    /// prior to `RmReserveHeap` (`g_CanReserveHeap = 0`, `g_HeapReserved = 0`).
    ProcessDefault,
    /// Dedicated private Win32 heap created by `RmReserveHeap`
    /// (`g_CanReserveHeap = 0`, `g_HeapReserved = 1`).
    Reserved { handle: usize },
}

struct RmHeapState {
    binding: RmHeapBinding,
}

impl RmHeapState {
    const fn new() -> Self {
        Self {
            binding: RmHeapBinding::Unbound,
        }
    }
}

impl Drop for RmHeapState {
    fn drop(&mut self) {
        if let RmHeapBinding::Reserved { handle } = self.binding {
            if handle != 0 {
                unsafe {
                    let _ = HeapDestroy(handle as HANDLE);
                }
            }
        }
    }
}

fn rm_heap_state() -> &'static Mutex<RmHeapState> {
    static STATE: OnceLock<Mutex<RmHeapState>> = OnceLock::new();
    STATE.get_or_init(|| Mutex::new(RmHeapState::new()))
}

// Do not place Rust types or bookkeeping pointers in guest-writable storage.
pub(super) struct SessionKey {
    heap: usize,
    ptr: usize,
}

impl SessionKey {
    pub(super) unsafe fn new(key: &str) -> Option<Self> {
        use crate::kernel32::memory::{GetProcessHeap, HeapAlloc};
        let heap = {
            let mut state = rm_heap_state().lock().unwrap_or_else(|e| e.into_inner());
            match state.binding {
                RmHeapBinding::Reserved { handle } => handle as HANDLE,
                _ => {
                    state.binding = RmHeapBinding::ProcessDefault;
                    GetProcessHeap()
                }
            }
        };
        let units = crate::strings::to_wide_z(key);
        let ptr = HeapAlloc(heap, 0, units.len() * 2);
        if ptr.is_null() {
            return None;
        }
        std::ptr::copy_nonoverlapping(units.as_ptr().cast::<u8>(), ptr.cast(), units.len() * 2);
        Some(Self {
            heap: heap as usize,
            ptr: ptr as usize,
        })
    }

    pub(super) unsafe fn publish(&self, out: *mut u16) {
        std::ptr::copy(
            self.ptr as *const u8,
            out.cast(),
            (super::CCH_RM_SESSION_KEY + 1) * 2,
        );
    }
}

impl Drop for SessionKey {
    fn drop(&mut self) {
        unsafe {
            crate::kernel32::memory::HeapFree(self.heap as HANDLE, 0, self.ptr as HANDLE);
        }
    }
}

unsafe fn reserve_heap_with<F>(size: DWORD, create_heap: F) -> DWORD
where
    F: FnOnce(usize) -> HANDLE,
{
    let mut st = rm_heap_state().lock().unwrap_or_else(|e| e.into_inner());

    // Retail 0x180018816..0x180018825: size check precedes the one-shot / prior-use gate.
    if size == 0 || size > RM_RESERVE_HEAP_MAX_BYTES {
        return ERROR_BAD_ARGUMENTS;
    }

    if !matches!(st.binding, RmHeapBinding::Unbound) {
        return ERROR_ACCESS_DENIED;
    }

    // Retail 0x180018869..0x1800188e9: `HeapCreate(0, (SIZE_T)Size, 0)`.
    // Leaving `binding` unbound on NULL preserves retail behavior where a failed
    // `HeapCreate` does not clear `g_CanReserveHeap`.
    let handle = create_heap(size as usize);
    if handle.is_null() {
        return ERROR_CANNOT_MAKE;
    }

    st.binding = RmHeapBinding::Reserved {
        handle: handle as usize,
    };
    ERROR_SUCCESS
}

/// Retail `rstrtmgr.dll` ordinal `#9` (`RmReserveHeap`, RVA `0x187f0`).
///
/// Reserves a dedicated growable private Win32 heap (`HeapCreate(0, size, 0)`)
/// for Restart Manager when `1 <= size <= 0x500000` (5 MiB) and no prior
/// reservation or Restart Manager session allocation has occurred.
pub unsafe extern "win64" fn RmReserveHeap(size: DWORD) -> DWORD {
    reserve_heap_with(size, |initial_size| HeapCreate(0, initial_size, 0))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kernel32::memory::{
        GetProcessHeap, GetProcessHeaps, HeapAlloc, HeapFree, HeapSummary, HeapValidate,
    };
    use crate::teb::{last_error, set_last_error};
    use crate::types::err::{ERROR_INVALID_DATA, ERROR_INVALID_HANDLE, ERROR_INVALID_PARAMETER};
    use crate::types::{LPVOID, TRUE};
    use std::ptr;

    const HEAP_ZERO_MEMORY: u32 = 0x0000_0008;

    fn reset_heap_state_for_test() {
        let mut st = rm_heap_state().lock().unwrap_or_else(|e| e.into_inner());
        *st = RmHeapState::new();
    }

    struct HeapStateGuard;

    impl HeapStateGuard {
        fn new() -> Self {
            reset_heap_state_for_test();
            Self
        }
    }

    impl Drop for HeapStateGuard {
        fn drop(&mut self) {
            reset_heap_state_for_test();
        }
    }

    unsafe fn collect_process_heaps() -> Vec<HANDLE> {
        let count = GetProcessHeaps(0, ptr::null_mut());
        assert!(count >= 1);
        let mut out = vec![ptr::null_mut(); count as usize];
        let written = GetProcessHeaps(count, out.as_mut_ptr());
        assert_eq!(written, count);
        out
    }

    #[test]
    fn export_table_registers_rm_reserve_heap() {
        let ptr = crate::lookup("rstrtmgr.dll", "RmReserveHeap")
            .expect("missing rstrtmgr.dll!RmReserveHeap");
        assert_eq!(ptr, RmReserveHeap as *const ());
        assert!(
            !crate::is_wine_stub(ptr),
            "RmReserveHeap must not be a wine stub"
        );

        for sym in [
            "RmAddFilter",
            "RmCancelCurrentTask",
            "RmEndSession",
            "RmGetFilterList",
            "RmGetList",
            "RmJoinSession",
            "RmRegisterResources",
            "RmRemoveFilter",
            "RmRestart",
            "RmShutdown",
            "RmStartSession",
        ] {
            let p = crate::lookup("rstrtmgr.dll", sym).expect(sym);
            assert!(!crate::is_wine_stub(p), "{sym} must not be a wine stub");
        }
    }

    #[test]
    fn rejects_invalid_sizes_without_consuming_reservation_or_clobbering_last_error() {
        let _guard = HeapStateGuard::new();
        unsafe {
            let before = collect_process_heaps();
            set_last_error(ERROR_INVALID_DATA);

            for bad in [0u32, RM_RESERVE_HEAP_MAX_BYTES + 1, 0x8000_0000, u32::MAX] {
                assert_eq!(RmReserveHeap(bad), ERROR_BAD_ARGUMENTS);
                assert_eq!(last_error(), ERROR_INVALID_DATA);
            }
            assert_eq!(collect_process_heaps().len(), before.len());

            // Minimum valid size (1 byte) still succeeds after rejected calls.
            assert_eq!(RmReserveHeap(1), ERROR_SUCCESS);
            assert_eq!(last_error(), ERROR_INVALID_DATA);

            let after = collect_process_heaps();
            assert_eq!(after.len(), before.len() + 1);
            let created = after
                .into_iter()
                .find(|h| !before.contains(h))
                .expect("expected new private heap from RmReserveHeap(1)");
            assert_ne!(created, GetProcessHeap());
            assert_eq!(HeapValidate(created, 0, ptr::null()), TRUE);
        }
    }

    #[test]
    fn reserves_max_size_private_heap_and_enforces_one_shot_and_check_order() {
        let _guard = HeapStateGuard::new();
        unsafe {
            let before = collect_process_heaps();
            set_last_error(ERROR_INVALID_DATA);

            assert_eq!(RmReserveHeap(RM_RESERVE_HEAP_MAX_BYTES), ERROR_SUCCESS);
            assert_eq!(last_error(), ERROR_INVALID_DATA);

            let after = collect_process_heaps();
            assert_eq!(after.len(), before.len() + 1);
            let created = after
                .iter()
                .copied()
                .find(|h| !before.contains(h))
                .expect("expected new private heap from RmReserveHeap(5 MiB)");
            assert_ne!(created, GetProcessHeap());
            assert_eq!(HeapValidate(created, 0, ptr::null()), TRUE);

            // Real private heap supports HeapAlloc / HeapSummary (unaligned buffer) / HeapFree.
            let blk = HeapAlloc(created, HEAP_ZERO_MEMORY, 128);
            assert!(!blk.is_null());
            let mut raw_summary = [0xAAu8; 42];
            let odd_summary = raw_summary.as_mut_ptr().add(1);
            let cb_bytes = 40u32.to_le_bytes();
            ptr::copy_nonoverlapping(cb_bytes.as_ptr(), odd_summary, cb_bytes.len());
            assert_eq!(HeapSummary(created, 0, odd_summary as LPVOID), TRUE);
            assert_eq!(raw_summary[0], 0xAA);
            assert_eq!(raw_summary[41], 0xAA);
            let allocated = usize::from_le_bytes(
                raw_summary[1 + 8..1 + 8 + std::mem::size_of::<usize>()]
                    .try_into()
                    .unwrap(),
            );
            assert_eq!(allocated, 128);
            assert_eq!(HeapFree(created, 0, blk), TRUE);

            // Second valid call is rejected with ERROR_ACCESS_DENIED and creates no extra heap.
            set_last_error(ERROR_INVALID_DATA);
            assert_eq!(RmReserveHeap(0x1000), ERROR_ACCESS_DENIED);
            assert_eq!(last_error(), ERROR_INVALID_DATA);
            assert_eq!(collect_process_heaps().len(), after.len());

            // Out-of-range sizes still return ERROR_BAD_ARGUMENTS after reservation.
            assert_eq!(RmReserveHeap(0), ERROR_BAD_ARGUMENTS);
            assert_eq!(
                RmReserveHeap(RM_RESERVE_HEAP_MAX_BYTES + 1),
                ERROR_BAD_ARGUMENTS
            );
            assert_eq!(last_error(), ERROR_INVALID_DATA);
        }
    }

    #[test]
    fn prior_session_activity_locks_out_reservation_while_invalid_calls_do_not() {
        let _guard = HeapStateGuard::new();
        unsafe {
            // Invalid RM calls do not allocate a session and do not lock out RmReserveHeap.
            assert_eq!(
                super::super::RmStartSession(ptr::null_mut(), 0, ptr::null_mut()),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                super::super::RmEndSession(0xDEAD_BEEF),
                ERROR_INVALID_HANDLE
            );

            // Creating and ending a real RM session binds the default heap and locks out RmReserveHeap.
            let mut handle = 0u32;
            let mut key = [0u16; super::super::CCH_RM_SESSION_KEY + 1];
            assert_eq!(
                super::super::RmStartSession(&mut handle, 0, key.as_mut_ptr()),
                ERROR_SUCCESS
            );
            assert_eq!(super::super::RmEndSession(handle), ERROR_SUCCESS);

            let before = collect_process_heaps();
            set_last_error(ERROR_INVALID_DATA);
            assert_eq!(RmReserveHeap(0x10000), ERROR_ACCESS_DENIED);
            assert_eq!(last_error(), ERROR_INVALID_DATA);
            assert_eq!(collect_process_heaps().len(), before.len());

            // Size validation still precedes the prior-use gate.
            assert_eq!(RmReserveHeap(0), ERROR_BAD_ARGUMENTS);
            assert_eq!(
                RmReserveHeap(RM_RESERVE_HEAP_MAX_BYTES + 1),
                ERROR_BAD_ARGUMENTS
            );
            assert_eq!(last_error(), ERROR_INVALID_DATA);
        }
    }

    #[test]
    fn heap_create_failure_returns_error_cannot_make_and_keeps_reservation_open() {
        let _guard = HeapStateGuard::new();
        unsafe {
            assert_eq!(
                reserve_heap_with(0x10000, |_| ptr::null_mut()),
                ERROR_CANNOT_MAKE
            );

            // Retail 0x18001887d..0x1800188d7 leaves g_CanReserveHeap == 1 when HeapCreate returns NULL.
            let before = collect_process_heaps();
            assert_eq!(RmReserveHeap(0x10000), ERROR_SUCCESS);
            assert_eq!(collect_process_heaps().len(), before.len() + 1);
        }
    }
}
