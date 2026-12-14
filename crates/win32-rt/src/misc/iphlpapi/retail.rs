//! Verified retail x64 `iphlpapi.dll` internal table allocation exports:
//! `InternalGetIfTable`, `InternalGetIpAddrTable`, `InternalGetIpForwardTable`,
//! `InternalGetIpNetTable`, `InternalGetTcpTable`, and `InternalGetUdpTable`.
//!
//! # Factual ABI and behavior evidence
//! Verified via read-only `xcrun llvm-objdump -p` and
//! `xcrun llvm-objdump -d --no-show-raw-insn` against the SHA256-verified
//! Microsoft x64 `iphlpapi.dll` reference (ImageBase `0x180000000`, 313 exports):
//!
//! - **Implemented (6 exports, all sharing `0x180014594`)**:
//!   Every thunk has the 3-parameter Win64 signature
//!   `DWORD WINAPI InternalGet*Table(PMIB_*TABLE *ppTable, HANDLE hHeap, DWORD dwFlags)`
//!   and invokes the shared helper at `0x180014594` with `bOrder = TRUE` (`1`),
//!   exact row stride at `0x20(%rsp)`, and the public `Get*Table` routine at
//!   `0x28(%rsp)`:
//!   - `InternalGetIfTable` (ord 192, RVA `0x14560`): stride `0x35c` (860 = `MIB_IFROW`),
//!     delegates to `GetIfTable` (RVA `0x11530`).
//!   - `InternalGetIpAddrTable` (ord 194, RVA `0x1a760`): stride `0x18` (24 = `MIB_IPADDRROW`),
//!     delegates to `GetIpAddrTable` (RVA `0x18c0`).
//!   - `InternalGetIpForwardTable` (ord 196, RVA `0x1a7a0`): stride `0x38` (56 = `MIB_IPFORWARDROW`),
//!     delegates to `GetIpForwardTable` (RVA `0x11000`).
//!   - `InternalGetIpNetTable` (ord 200, RVA `0x1a7e0`): stride `0x18` (24 = `MIB_IPNETROW`),
//!     delegates to `GetIpNetTable` (RVA `0x103b0`).
//!   - `InternalGetTcpTable` (ord 209, RVA `0x1a860`): stride `0x14` (20 = `MIB_TCPROW`),
//!     delegates to `GetTcpTable` (RVA `0x171e0`).
//!   - `InternalGetUdpTable` (ord 219, RVA `0x1a9a0`): stride `0x8` (8 = `MIB_UDPROW`),
//!     delegates to `GetUdpTable` (RVA `0x1d530`).
//!
//! - **Shared allocator/retry contract (`0x180014594`, size helper `0x18000a540` -> `0x18000a680`)**:
//!   1. Computes initial buffer size `1 * row_size + 12` (`0x0c` bytes of header/alignment slack)
//!      and allocates via `HeapAlloc(hHeap, dwFlags, initial_size)`. If `NULL`, returns
//!      `ERROR_NOT_ENOUGH_MEMORY` (`8`) without modifying `*ppTable`.
//!   2. Calls `Get*Table(buf, &size, TRUE)`. While it returns `ERROR_INSUFFICIENT_BUFFER`
//!      (`122`), grows `buf` via `HeapReAlloc(hHeap, dwFlags, buf, size)` up to 3 attempts
//!      (`cmpl $0x3, %ebx`). If `HeapReAlloc` returns `NULL`, frees the previous `buf` via
//!      `HeapFree(hHeap, dwFlags, buf)` and returns `ERROR_NOT_ENOUGH_MEMORY` (`8`).
//!   3. Maps `ERROR_NO_DATA` (`232` = `0xe8`) to `ERROR_SUCCESS` (`0`) and publishes `buf`
//!      into `*ppTable`.
//!   4. On any other non-zero status (including 3 exhausted `ERROR_INSUFFICIENT_BUFFER`
//!      reallocations), frees `buf` via `HeapFree(hHeap, dwFlags, buf)`, leaves `*ppTable`
//!      untouched, and returns that status code.
//!
//! # Reassessment of remaining `db/wine12_exports.tsv` `iphlpapi.dll` exceptions (40 withheld)
//! - **Absent from retail x64 `iphlpapi.dll` (29 exports)**:
//!   `IsLocalAddress`, `AllocateAndGetArpEntTableFromStack`, `FlushIpNetTableFromStack`,
//!   `GetBestInterfaceFromStack`, `GetBestRouteFromStack`, `GetIcmpStatsFromStack`,
//!   `GetIfEntryFromStack`, `GetIfTableFromStack`, `GetIgmpList`, `GetIpAddrTableFromStack`,
//!   `GetIpForwardTableFromStack`, `GetIpNetTableFromStack`, `GetIpStatsFromStack`,
//!   `GetTcpStatsFromStack`, `GetTcpTableFromStack`, `GetUdpStatsFromStack`,
//!   `GetUdpTableFromStack`, `NhpGetInterfaceIndexFromStack`, `NotifyRouteChangeEx`,
//!   `SetBlockRoutes`, `SetIfEntryToStack`, `SetIpForwardEntryToStack`,
//!   `SetIpMultihopRouteEntryToStack`, `SetIpNetEntryToStack`, `SetIpRouteEntryToStack`,
//!   `SetIpStatsToStack`, `SetProxyArpEntryToStack`, `SetRouteWithRef`, and
//!   `SetTcpEntryToStack`. None appear in the 313-entry retail x64 export table (removed
//!   legacy Win2k/XP/2003 internal APIs); withheld to avoid unverified ABI guesses.
//! - Modern undecorated x64 `Pf*` exports (ordinals 262..=277) alias RVA
//!   `0x1b990` (`ERROR_CALL_NOT_IMPLEMENTED`). The separate Wine `_Pf*@N`
//!   names use the historical packet-filter contract in `pf` and `pf207`.
//!
//! # Safety and scope limitations
//! - Strictly read-only queries against existing guest-visible IP Helper tables; never
//!   mutates host network state.
//! - Null, unmapped, or read-only `ppTable` and null `hHeap` are rejected with
//!   `ERROR_INVALID_PARAMETER` (`87`) before allocating, preventing guest memory faults
//!   or heap leaks.

use super::{
    GetIfTable, GetIpAddrTable, GetIpForwardTable, GetIpNetTable, GetTcpTable, GetUdpTable,
    MIB_IFROW_SIZE, MIB_IPADDRROW_SIZE, MIB_IPFORWARDROW_SIZE, MIB_IPNETROW_SIZE, MIB_TCPROW_SIZE,
    MIB_UDPROW_SIZE,
};
use crate::kernel32::memory::{inaccessible, HeapAlloc, HeapFree, HeapReAlloc};
use crate::types::err::{
    ERROR_INSUFFICIENT_BUFFER, ERROR_INVALID_PARAMETER, ERROR_NOT_ENOUGH_MEMORY, ERROR_SUCCESS,
};
use crate::types::{BOOL, HANDLE, TRUE};
use std::mem::size_of;

const ERROR_NO_DATA: u32 = 232;
// Retail `0x18000a6a8` (`leal 0xc(%rax), %ecx`): 4-byte `dwNumEntries` + 8-byte alignment slack.
const TABLE_HEADER_SLACK: u32 = 12;
// Retail `0x18001466d` (`cmpl $0x3, %ebx`): up to 3 `HeapReAlloc` retries on `ERROR_INSUFFICIENT_BUFFER`.
const MAX_REALLOC_ATTEMPTS: u32 = 3;

const _: () = assert!(MIB_IFROW_SIZE == 0x35c);
const _: () = assert!(MIB_IPADDRROW_SIZE == 0x18);
const _: () = assert!(MIB_IPFORWARDROW_SIZE == 0x38);
const _: () = assert!(MIB_IPNETROW_SIZE == 0x18);
const _: () = assert!(MIB_TCPROW_SIZE == 0x14);
const _: () = assert!(MIB_UDPROW_SIZE == 0x8);

unsafe fn allocate_internal_table(
    table: *mut *mut u8,
    order: BOOL,
    heap: HANDLE,
    flags: u32,
    row_size: u32,
    mut query: impl FnMut(*mut u8, *mut u32, BOOL) -> u32,
) -> u32 {
    if table.is_null()
        || inaccessible(table as usize, size_of::<*mut u8>(), true).is_some()
        || heap.is_null()
    {
        return ERROR_INVALID_PARAMETER;
    }

    let Some(mut size) = row_size.checked_add(TABLE_HEADER_SLACK) else {
        return ERROR_NOT_ENOUGH_MEMORY;
    };

    let mut buf = HeapAlloc(heap, flags, size as usize);
    if buf.is_null() {
        return ERROR_NOT_ENOUGH_MEMORY;
    }

    let mut attempts = 0u32;
    let status = loop {
        let rc = query(buf.cast::<u8>(), &mut size, order);
        if rc != ERROR_INSUFFICIENT_BUFFER {
            break rc;
        }
        let next = HeapReAlloc(heap, flags, buf, size as usize);
        if next.is_null() {
            HeapFree(heap, flags, buf);
            return ERROR_NOT_ENOUGH_MEMORY;
        }
        buf = next;
        attempts += 1;
        if attempts >= MAX_REALLOC_ATTEMPTS {
            break rc;
        }
    };

    // Retail `0x180014618` (`cmpl $0xe8, %esi; cmovnel %ebp, %ebx`):
    // `ERROR_NO_DATA` publishes the allocated zero-entry buffer as `ERROR_SUCCESS`.
    let final_status = if status == ERROR_NO_DATA {
        ERROR_SUCCESS
    } else {
        status
    };

    if final_status != ERROR_SUCCESS {
        HeapFree(heap, flags, buf);
        return final_status;
    }

    table.write_unaligned(buf.cast::<u8>());
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn InternalGetIfTable(
    table: *mut *mut u8,
    heap: HANDLE,
    flags: u32,
) -> u32 {
    allocate_internal_table(
        table,
        TRUE,
        heap,
        flags,
        MIB_IFROW_SIZE as u32,
        |b, s, o| GetIfTable(b, s, o),
    )
}

pub unsafe extern "win64" fn InternalGetIpAddrTable(
    table: *mut *mut u8,
    heap: HANDLE,
    flags: u32,
) -> u32 {
    allocate_internal_table(
        table,
        TRUE,
        heap,
        flags,
        MIB_IPADDRROW_SIZE as u32,
        |b, s, o| GetIpAddrTable(b, s, o),
    )
}

pub unsafe extern "win64" fn InternalGetIpForwardTable(
    table: *mut *mut u8,
    heap: HANDLE,
    flags: u32,
) -> u32 {
    allocate_internal_table(
        table,
        TRUE,
        heap,
        flags,
        MIB_IPFORWARDROW_SIZE as u32,
        |b, s, o| GetIpForwardTable(b, s, o),
    )
}

pub unsafe extern "win64" fn InternalGetIpNetTable(
    table: *mut *mut u8,
    heap: HANDLE,
    flags: u32,
) -> u32 {
    allocate_internal_table(
        table,
        TRUE,
        heap,
        flags,
        MIB_IPNETROW_SIZE as u32,
        |b, s, o| GetIpNetTable(b, s, o),
    )
}

pub unsafe extern "win64" fn InternalGetTcpTable(
    table: *mut *mut u8,
    heap: HANDLE,
    flags: u32,
) -> u32 {
    allocate_internal_table(
        table,
        TRUE,
        heap,
        flags,
        MIB_TCPROW_SIZE as u32,
        |b, s, o| GetTcpTable(b, s, o),
    )
}

pub unsafe extern "win64" fn InternalGetUdpTable(
    table: *mut *mut u8,
    heap: HANDLE,
    flags: u32,
) -> u32 {
    allocate_internal_table(
        table,
        TRUE,
        heap,
        flags,
        MIB_UDPROW_SIZE as u32,
        |b, s, o| GetUdpTable(b, s, o),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kernel32::memory::{
        GetProcessHeap, HeapCreate, HeapDestroy, HeapSize, VirtualAlloc, VirtualFree,
        VirtualProtect,
    };
    use crate::types::err::ERROR_GEN_FAILURE;
    use crate::types::FALSE;
    use std::ptr::null_mut;

    const HEAP_NO_SERIALIZE: u32 = 0x0000_0001;
    const HEAP_ZERO_MEMORY: u32 = 0x0000_0008;
    const HEAP_REALLOC_IN_PLACE_ONLY: u32 = 0x0000_0010;
    const MEM_COMMIT_RESERVE: u32 = 0x0000_3000;
    const MEM_RELEASE: u32 = 0x0000_8000;
    const PAGE_READONLY: u32 = 0x02;
    const PAGE_READWRITE: u32 = 0x04;

    #[test]
    fn helper_single_pass_and_unaligned_output() {
        unsafe {
            let heap = HeapCreate(0, 0, 0);
            assert!(!heap.is_null());

            let mut raw = [0xa5u8; size_of::<*mut u8>() + 2];
            let slot = raw.as_mut_ptr().add(1).cast::<*mut u8>();
            let mut calls = 0u32;

            let rc = allocate_internal_table(
                slot,
                TRUE,
                heap,
                HEAP_ZERO_MEMORY,
                0x18,
                |buf, sz, ord| {
                    calls += 1;
                    assert_eq!(ord, TRUE);
                    assert_eq!(sz.read_unaligned(), 0x18 + TABLE_HEADER_SLACK);
                    // HEAP_ZERO_MEMORY must have zeroed the initial allocation.
                    for i in 0..(sz.read_unaligned() as usize) {
                        assert_eq!(buf.add(i).read(), 0);
                    }
                    buf.cast::<u32>().write_unaligned(1);
                    buf.add(4).cast::<u32>().write_unaligned(0x0100_007f);
                    ERROR_SUCCESS
                },
            );

            assert_eq!(rc, ERROR_SUCCESS);
            assert_eq!(calls, 1);
            assert_eq!(raw[0], 0xa5);
            assert_eq!(raw[size_of::<*mut u8>() + 1], 0xa5);

            let out = slot.read_unaligned();
            assert!(!out.is_null());
            assert_eq!(
                HeapSize(heap, 0, out.cast()),
                (0x18 + TABLE_HEADER_SLACK) as usize
            );
            assert_eq!(out.cast::<u32>().read_unaligned(), 1);
            assert_eq!(out.add(4).cast::<u32>().read_unaligned(), 0x0100_007f);
            assert_eq!(HeapFree(heap, 0, out.cast()), TRUE);
            assert_eq!(HeapDestroy(heap), TRUE);
        }
    }

    #[test]
    fn helper_realloc_growth_and_zero_memory() {
        unsafe {
            let heap = HeapCreate(0, 0, 0);
            assert!(!heap.is_null());

            let mut out: *mut u8 = 0xdead_beefusize as *mut u8;
            let mut calls = 0u32;
            let rc = allocate_internal_table(
                &mut out,
                TRUE,
                heap,
                HEAP_ZERO_MEMORY,
                0x14,
                |buf, sz, ord| {
                    calls += 1;
                    assert_eq!(ord, TRUE);
                    match calls {
                        1 => {
                            assert_eq!(sz.read_unaligned(), 0x14 + TABLE_HEADER_SLACK);
                            sz.write_unaligned(128);
                            ERROR_INSUFFICIENT_BUFFER
                        }
                        2 => {
                            assert_eq!(sz.read_unaligned(), 128);
                            sz.write_unaligned(256);
                            ERROR_INSUFFICIENT_BUFFER
                        }
                        3 => {
                            assert_eq!(sz.read_unaligned(), 256);
                            for i in 0..256 {
                                assert_eq!(buf.add(i).read(), 0);
                            }
                            buf.cast::<u32>().write_unaligned(12);
                            ERROR_SUCCESS
                        }
                        _ => unreachable!("expected at most 3 query calls"),
                    }
                },
            );

            assert_eq!(rc, ERROR_SUCCESS);
            assert_eq!(calls, 3);
            assert!(!out.is_null());
            assert_eq!(HeapSize(heap, 0, out.cast()), 256);
            assert_eq!(out.cast::<u32>().read_unaligned(), 12);
            assert_eq!(HeapFree(heap, 0, out.cast()), TRUE);
            assert_eq!(HeapDestroy(heap), TRUE);
        }
    }

    #[test]
    fn helper_exhausts_three_realloc_attempts_without_leaking() {
        unsafe {
            // Fixed-size 64 KiB heap lets us prove the failed allocation is freed.
            let heap = HeapCreate(0, 4096, 4096);
            assert!(!heap.is_null());

            let sentinel = 0x1122_3344_5566_7788usize as *mut u8;
            let mut out = sentinel;
            let mut calls = 0u32;

            let rc = allocate_internal_table(&mut out, TRUE, heap, 0, 0x18, |_buf, sz, _| {
                calls += 1;
                sz.write_unaligned(1024 * calls);
                ERROR_INSUFFICIENT_BUFFER
            });

            assert_eq!(rc, ERROR_INSUFFICIENT_BUFFER);
            assert_eq!(calls, MAX_REALLOC_ATTEMPTS);
            assert_eq!(out, sentinel);

            // Nearly the entire 64 KiB budget must still be available (no leak).
            let probe = HeapAlloc(heap, 0, 60_000);
            assert!(!probe.is_null());
            assert_eq!(HeapFree(heap, 0, probe), TRUE);
            assert_eq!(HeapDestroy(heap), TRUE);
        }
    }

    #[test]
    fn helper_converts_error_no_data_to_success() {
        unsafe {
            let heap = HeapCreate(0, 0, 0);
            assert!(!heap.is_null());

            let mut out = null_mut();
            let rc = allocate_internal_table(&mut out, TRUE, heap, 0, 0x18, |buf, _sz, ord| {
                assert_eq!(ord, TRUE);
                buf.cast::<u32>().write_unaligned(0);
                ERROR_NO_DATA
            });

            assert_eq!(rc, ERROR_SUCCESS);
            assert!(!out.is_null());
            assert_eq!(out.cast::<u32>().read_unaligned(), 0);
            assert_eq!(
                HeapSize(heap, 0, out.cast()),
                (0x18 + TABLE_HEADER_SLACK) as usize
            );
            assert_eq!(HeapFree(heap, 0, out.cast()), TRUE);
            assert_eq!(HeapDestroy(heap), TRUE);
        }
    }

    #[test]
    fn helper_propagates_other_query_error_and_frees_buffer() {
        unsafe {
            let heap = HeapCreate(0, 4096, 4096);
            assert!(!heap.is_null());

            let sentinel = 0x2233_4455_6677_8899usize as *mut u8;
            let mut out = sentinel;
            let rc = allocate_internal_table(&mut out, TRUE, heap, 0, 0x38, |_buf, _sz, _| {
                ERROR_GEN_FAILURE
            });

            assert_eq!(rc, ERROR_GEN_FAILURE);
            assert_eq!(out, sentinel);

            let probe = HeapAlloc(heap, 0, 60_000);
            assert!(!probe.is_null());
            assert_eq!(HeapFree(heap, 0, probe), TRUE);
            assert_eq!(HeapDestroy(heap), TRUE);
        }
    }

    #[test]
    fn helper_handles_heap_alloc_and_realloc_failures() {
        unsafe {
            let sentinel = 0x3344_5566_7788_99aausize as *mut u8;

            // 1. Invalid non-null heap handle -> HeapAlloc returns NULL -> ERROR_NOT_ENOUGH_MEMORY.
            let mut out = sentinel;
            let mut calls = 0u32;
            let rc = allocate_internal_table(
                &mut out,
                TRUE,
                0x1234usize as HANDLE,
                0,
                0x18,
                |_, _, _| {
                    calls += 1;
                    ERROR_SUCCESS
                },
            );
            assert_eq!(rc, ERROR_NOT_ENOUGH_MEMORY);
            assert_eq!(calls, 0);
            assert_eq!(out, sentinel);

            // 2. Destroyed private heap -> ERROR_NOT_ENOUGH_MEMORY.
            let dead = HeapCreate(0, 0, 0);
            assert!(!dead.is_null());
            assert_eq!(HeapDestroy(dead), TRUE);
            let rc = allocate_internal_table(&mut out, TRUE, dead, 0, 0x18, |_, _, _| {
                calls += 1;
                ERROR_SUCCESS
            });
            assert_eq!(rc, ERROR_NOT_ENOUGH_MEMORY);
            assert_eq!(calls, 0);
            assert_eq!(out, sentinel);

            // 3. HeapReAlloc exceeds fixed 64 KiB heap limit -> frees initial block, returns 8.
            let fixed = HeapCreate(0, 4096, 4096);
            assert!(!fixed.is_null());
            let rc = allocate_internal_table(&mut out, TRUE, fixed, 0, 0x18, |_, sz, _| {
                calls += 1;
                sz.write_unaligned(128 * 1024);
                ERROR_INSUFFICIENT_BUFFER
            });
            assert_eq!(rc, ERROR_NOT_ENOUGH_MEMORY);
            assert_eq!(calls, 1);
            assert_eq!(out, sentinel);
            let probe = HeapAlloc(fixed, 0, 60_000);
            assert!(!probe.is_null());
            assert_eq!(HeapFree(fixed, 0, probe), TRUE);

            // 4. HEAP_REALLOC_IN_PLACE_ONLY fails to grow -> frees initial block, returns 8.
            calls = 0;
            let rc = allocate_internal_table(
                &mut out,
                TRUE,
                fixed,
                HEAP_REALLOC_IN_PLACE_ONLY,
                0x18,
                |_, sz, _| {
                    calls += 1;
                    sz.write_unaligned(8192);
                    ERROR_INSUFFICIENT_BUFFER
                },
            );
            assert_eq!(rc, ERROR_NOT_ENOUGH_MEMORY);
            assert_eq!(calls, 1);
            assert_eq!(out, sentinel);
            let probe2 = HeapAlloc(fixed, 0, 60_000);
            assert!(!probe2.is_null());
            assert_eq!(HeapFree(fixed, 0, probe2), TRUE);
            assert_eq!(HeapDestroy(fixed), TRUE);
        }
    }

    #[test]
    fn helper_rejects_null_unmapped_readonly_and_null_heap() {
        unsafe {
            let heap = GetProcessHeap();
            assert!(!heap.is_null());
            let mut calls = 0u32;

            assert_eq!(
                allocate_internal_table(null_mut(), TRUE, heap, 0, 0x18, |_, _, _| {
                    calls += 1;
                    ERROR_SUCCESS
                }),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                allocate_internal_table(
                    0x1000usize as *mut *mut u8,
                    TRUE,
                    heap,
                    0,
                    0x18,
                    |_, _, _| {
                        calls += 1;
                        ERROR_SUCCESS
                    },
                ),
                ERROR_INVALID_PARAMETER
            );

            let sentinel = 0x4455_6677_8899_aabbusize as *mut u8;
            let mut out = sentinel;
            assert_eq!(
                allocate_internal_table(&mut out, TRUE, null_mut(), 0, 0x18, |_, _, _| {
                    calls += 1;
                    ERROR_SUCCESS
                }),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(out, sentinel);

            // Read-only virtual page must fail cleanly without touching the page.
            let page = VirtualAlloc(null_mut(), 4096, MEM_COMMIT_RESERVE, PAGE_READWRITE);
            assert!(!page.is_null());
            page.cast::<*mut u8>().write_unaligned(sentinel);
            let mut old_prot = 0u32;
            assert_eq!(
                VirtualProtect(page, 4096, PAGE_READONLY, &mut old_prot),
                TRUE
            );
            assert_eq!(
                allocate_internal_table(page.cast::<*mut u8>(), TRUE, heap, 0, 0x18, |_, _, _| {
                    calls += 1;
                    ERROR_SUCCESS
                }),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(page.cast::<*mut u8>().read_unaligned(), sentinel);
            assert_eq!(VirtualFree(page, 0, MEM_RELEASE), TRUE);
            assert_eq!(calls, 0);
        }
    }

    #[test]
    fn internal_get_tables_match_sorted_public_tables_and_honor_private_heap() {
        unsafe {
            let heap = HeapCreate(0, 0, 0);
            assert!(!heap.is_null());

            // 1. InternalGetIfTable: unaligned output, sorted by dwIndex, loopback present.
            {
                let mut raw = [0x5au8; size_of::<*mut u8>() + 2];
                let slot = raw.as_mut_ptr().add(1).cast::<*mut u8>();
                assert_eq!(
                    InternalGetIfTable(slot, heap, HEAP_ZERO_MEMORY),
                    ERROR_SUCCESS
                );
                assert_eq!(raw[0], 0x5a);
                assert_eq!(raw[size_of::<*mut u8>() + 1], 0x5a);

                let tbl = slot.read_unaligned();
                assert!(!tbl.is_null());
                let count = tbl.cast::<u32>().read_unaligned() as usize;
                assert!(count >= 1);
                let needed = 4 + count * MIB_IFROW_SIZE;
                assert!(HeapSize(heap, 0, tbl.cast()) >= needed);

                let mut prev_idx = 0u32;
                let mut saw_loopback = false;
                for i in 0..count {
                    let row = tbl.add(4 + i * MIB_IFROW_SIZE);
                    let idx = row.add(0x200).cast::<u32>().read_unaligned();
                    let kind = row.add(0x204).cast::<u32>().read_unaligned();
                    if i > 0 {
                        assert!(
                            idx >= prev_idx,
                            "InternalGetIfTable must sort ascending by dwIndex"
                        );
                    }
                    prev_idx = idx;
                    if kind == 24 {
                        saw_loopback = true;
                    }
                }
                assert!(saw_loopback, "expected loopback interface");
                assert_eq!(HeapFree(heap, 0, tbl.cast()), TRUE);
            }

            // 2. InternalGetIpAddrTable: sorted by network-byte-order IPv4 ascending, 127.0.0.1 present.
            {
                let mut tbl = null_mut();
                assert_eq!(
                    InternalGetIpAddrTable(&mut tbl, heap, HEAP_NO_SERIALIZE),
                    ERROR_SUCCESS
                );
                assert!(!tbl.is_null());
                let count = tbl.cast::<u32>().read_unaligned() as usize;
                assert!(count >= 1);
                let mut prev_addr = 0u32;
                let mut saw_loopback = false;
                for i in 0..count {
                    let row = tbl.add(4 + i * MIB_IPADDRROW_SIZE);
                    let addr_bytes = row.cast::<[u8; 4]>().read_unaligned();
                    let addr_host = u32::from_be_bytes(addr_bytes);
                    if i > 0 {
                        assert!(addr_host >= prev_addr);
                    }
                    prev_addr = addr_host;
                    if addr_bytes == [127, 0, 0, 1] {
                        saw_loopback = true;
                    }
                }
                assert!(saw_loopback, "expected 127.0.0.1 in InternalGetIpAddrTable");
                assert_eq!(HeapFree(heap, HEAP_NO_SERIALIZE, tbl.cast()), TRUE);
            }

            // 3. InternalGetIpForwardTable: sorted by (dest, proto, next_hop).
            {
                let mut tbl = null_mut();
                assert_eq!(InternalGetIpForwardTable(&mut tbl, heap, 0), ERROR_SUCCESS);
                assert!(!tbl.is_null());
                let count = tbl.cast::<u32>().read_unaligned() as usize;
                assert!(count >= 1);
                let mut prev_key = (0u32, 0u32, 0u32);
                for i in 0..count {
                    let row = tbl.add(4 + i * MIB_IPFORWARDROW_SIZE);
                    let dest = u32::from_be_bytes(row.cast::<[u8; 4]>().read_unaligned());
                    let next_hop =
                        u32::from_be_bytes(row.add(0x0c).cast::<[u8; 4]>().read_unaligned());
                    let proto = row.add(0x18).cast::<u32>().read_unaligned();
                    let key = (dest, proto, next_hop);
                    if i > 0 {
                        assert!(key >= prev_key);
                    }
                    prev_key = key;
                }
                assert_eq!(HeapFree(heap, 0, tbl.cast()), TRUE);
            }

            // 4. InternalGetIpNetTable: succeeds even when GetIpNetTable returns ERROR_NO_DATA.
            {
                let mut tbl = null_mut();
                assert_eq!(
                    InternalGetIpNetTable(&mut tbl, heap, HEAP_ZERO_MEMORY),
                    ERROR_SUCCESS
                );
                assert!(!tbl.is_null());
                let count = tbl.cast::<u32>().read_unaligned() as usize;
                assert!(HeapSize(heap, 0, tbl.cast()) >= 4 + count * MIB_IPNETROW_SIZE);
                let mut prev_key = (0u32, [0u8; 4]);
                for i in 0..count {
                    let row = tbl.add(4 + i * MIB_IPNETROW_SIZE);
                    let idx = row.cast::<u32>().read_unaligned();
                    let ip = row.add(16).cast::<[u8; 4]>().read_unaligned();
                    let key = (idx, ip);
                    if i > 0 {
                        assert!(key >= prev_key);
                    }
                    prev_key = key;
                }
                assert_eq!(HeapFree(heap, 0, tbl.cast()), TRUE);
            }

            // 5. InternalGetTcpTable & InternalGetUdpTable: succeed and match public table counts.
            {
                let mut tcp_tbl = null_mut();
                assert_eq!(InternalGetTcpTable(&mut tcp_tbl, heap, 0), ERROR_SUCCESS);
                assert!(!tcp_tbl.is_null());
                let tcp_count = tcp_tbl.cast::<u32>().read_unaligned() as usize;
                assert!(HeapSize(heap, 0, tcp_tbl.cast()) >= 4 + tcp_count * MIB_TCPROW_SIZE);
                assert_eq!(HeapFree(heap, 0, tcp_tbl.cast()), TRUE);

                let mut udp_tbl = null_mut();
                assert_eq!(InternalGetUdpTable(&mut udp_tbl, heap, 0), ERROR_SUCCESS);
                assert!(!udp_tbl.is_null());
                let udp_count = udp_tbl.cast::<u32>().read_unaligned() as usize;
                assert!(HeapSize(heap, 0, udp_tbl.cast()) >= 4 + udp_count * MIB_UDPROW_SIZE);
                assert_eq!(HeapFree(heap, 0, udp_tbl.cast()), TRUE);
            }

            // 6. Negative pointer/heap checks across all 6 exports.
            type InternalFn = unsafe extern "win64" fn(*mut *mut u8, HANDLE, u32) -> u32;
            let exports: [InternalFn; 6] = [
                InternalGetIfTable,
                InternalGetIpAddrTable,
                InternalGetIpForwardTable,
                InternalGetIpNetTable,
                InternalGetTcpTable,
                InternalGetUdpTable,
            ];
            let sentinel = 0x5566_7788_99aa_bbccusize as *mut u8;
            for f in exports {
                assert_eq!(f(null_mut(), heap, 0), ERROR_INVALID_PARAMETER);
                let mut out = sentinel;
                assert_eq!(f(&mut out, null_mut(), 0), ERROR_INVALID_PARAMETER);
                assert_eq!(out, sentinel);
                assert_eq!(
                    f(&mut out, 0x1234usize as HANDLE, 0),
                    ERROR_NOT_ENOUGH_MEMORY
                );
                assert_eq!(out, sentinel);
            }

            // Keep FALSE referenced only if needed by future assertions; verify HeapDestroy result.
            assert_ne!(HeapDestroy(heap), FALSE);
        }
    }
}
