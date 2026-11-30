// Ported from Wine 11.23 dlls/atlthunk/ (LGPL-2.1-or-later)
//! `atlthunk.dll` — W^X-safe ATL Window Procedure Thunk Pool.
//!
//! Allocates paired read-execute (RX) x86-64 thunk code pages and strictly
//! separate read-write (RW) data pages aligned to the 16 KiB Apple Silicon
//! host page boundary so `AtlThunk_InitData` never writes to executable pages
//! and never triggers W^X faults or Rosetta self-modifying-code stalls.

use crate::kernel32::memory::{
    MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_EXECUTE_READ, PAGE_READWRITE, VirtualAlloc,
    VirtualFree, VirtualProtect,
};
use std::ffi::c_void;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, Ordering};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

/// Host page size boundary shared across x86-64 (4 KiB) and Apple Silicon (16 KiB).
const CODE_REGION_SIZE: usize = 0x4000;
const THUNK_CODE_SIZE: usize = 16;
const THUNK_POOL_SLOTS: usize = CODE_REGION_SIZE / THUNK_CODE_SIZE; // 1024

/// Per-thunk RW data record (`AtlThunkData_t`), stored strictly on RW pages.
#[repr(C)]
pub struct AtlThunkData {
    pool: *mut ThunkPool,
    proc: *mut c_void,
    arg: usize,
}

/// 16-byte x86-64 thunk stub:
/// ```text
/// 48 8B 0D <disp32>   mov rcx, qword ptr [rip + disp32]  ; &pool.data[i].arg
/// FF 25    <disp32>   jmp qword ptr [rip + disp32]       ; &pool.data[i].proc
/// CC CC CC            int3 padding
/// ```
#[repr(C)]
#[derive(Clone, Copy)]
struct ThunkCode {
    bytes: [u8; THUNK_CODE_SIZE],
}

const _: () = assert!(std::mem::size_of::<ThunkCode>() == THUNK_CODE_SIZE);

/// Split-page thunk pool:
/// - `[0x0000..0x4000)`: `thunks` (transitioned once to `PAGE_EXECUTE_READ`)
/// - `[0x4000..]`: metadata + `data` array (permanently `PAGE_READWRITE`)
#[repr(C)]
struct ThunkPool {
    thunks: [ThunkCode; THUNK_POOL_SLOTS],
    first_free: u32,
    free_count: AtomicU32,
    _pad: [u64; 1],
    data: [AtlThunkData; THUNK_POOL_SLOTS],
}

const _: () = assert!(std::mem::offset_of!(ThunkPool, first_free) == CODE_REGION_SIZE);

/// Active pool pointer (`0` when a new pool must be allocated on next call).
static CURRENT_POOL: Mutex<usize> = Mutex::new(0);

unsafe fn alloc_thunk_pool() -> *mut ThunkPool {
    let total_size = std::mem::size_of::<ThunkPool>();
    let raw = VirtualAlloc(
        std::ptr::null_mut(),
        total_size,
        MEM_COMMIT | MEM_RESERVE,
        PAGE_READWRITE,
    );
    if raw.is_null() {
        return std::ptr::null_mut();
    }
    let pool = raw as *mut ThunkPool;
    let thunks_base = std::ptr::addr_of_mut!((*pool).thunks) as *mut ThunkCode;
    let data_base = std::ptr::addr_of_mut!((*pool).data) as *mut AtlThunkData;

    for i in 0..THUNK_POOL_SLOTS {
        let code_ptr = thunks_base.add(i);
        let code_addr = code_ptr as usize;
        let entry_ptr = data_base.add(i);
        let arg_addr = std::ptr::addr_of!((*entry_ptr).arg) as usize;
        let proc_addr = std::ptr::addr_of!((*entry_ptr).proc) as usize;

        let mov_disp = (arg_addr as isize - (code_addr + 7) as isize) as i32;
        let jmp_disp = (proc_addr as isize - (code_addr + 13) as isize) as i32;

        let mut stub = [0xCCu8; THUNK_CODE_SIZE];
        stub[0] = 0x48;
        stub[1] = 0x8B;
        stub[2] = 0x0D;
        stub[3..7].copy_from_slice(&mov_disp.to_le_bytes());
        stub[7] = 0xFF;
        stub[8] = 0x25;
        stub[9..13].copy_from_slice(&jmp_disp.to_le_bytes());
        std::ptr::write_unaligned(code_ptr, ThunkCode { bytes: stub });
    }

    std::ptr::write_unaligned(std::ptr::addr_of_mut!((*pool).first_free), 0u32);
    std::ptr::write(std::ptr::addr_of_mut!((*pool).free_count), AtomicU32::new(0));

    let mut old_protect: u32 = 0;
    if VirtualProtect(
        raw,
        CODE_REGION_SIZE,
        PAGE_EXECUTE_READ,
        &mut old_protect,
    ) == 0
    {
        let _ = VirtualFree(raw, 0, MEM_RELEASE);
        return std::ptr::null_mut();
    }

    pool
}

/// `AtlThunkData_t* WINAPI AtlThunk_AllocateData(void)`
pub unsafe extern "win64" fn AtlThunk_AllocateData() -> *mut AtlThunkData {
    let mut cur = CURRENT_POOL.lock().unwrap_or_else(|e| e.into_inner());
    let mut pool = *cur as *mut ThunkPool;
    if pool.is_null() {
        pool = alloc_thunk_pool();
        if pool.is_null() {
            return std::ptr::null_mut();
        }
        *cur = pool as usize;
    }

    let idx = std::ptr::read_unaligned(std::ptr::addr_of!((*pool).first_free)) as usize;
    let data_base = std::ptr::addr_of_mut!((*pool).data) as *mut AtlThunkData;
    let thunk = data_base.add(idx);
    std::ptr::write_unaligned(
        thunk,
        AtlThunkData {
            pool,
            proc: std::ptr::null_mut(),
            arg: 0,
        },
    );

    let next = idx + 1;
    std::ptr::write_unaligned(std::ptr::addr_of_mut!((*pool).first_free), next as u32);
    if next == THUNK_POOL_SLOTS {
        *cur = 0;
    }
    thunk
}

/// `void WINAPI AtlThunk_InitData(AtlThunkData_t *thunk, void *proc, SIZE_T arg)`
pub unsafe extern "win64" fn AtlThunk_InitData(
    thunk: *mut AtlThunkData,
    proc: *mut c_void,
    arg: usize,
) {
    if thunk.is_null() {
        return;
    }
    std::ptr::write_unaligned(std::ptr::addr_of_mut!((*thunk).proc), proc);
    std::ptr::write_unaligned(std::ptr::addr_of_mut!((*thunk).arg), arg);
}

/// `WNDPROC WINAPI AtlThunk_DataToCode(AtlThunkData_t *thunk)`
pub unsafe extern "win64" fn AtlThunk_DataToCode(thunk: *mut AtlThunkData) -> *mut c_void {
    if thunk.is_null() {
        return std::ptr::null_mut();
    }
    let pool = std::ptr::read_unaligned(std::ptr::addr_of!((*thunk).pool));
    if pool.is_null() {
        return std::ptr::null_mut();
    }
    let data_base = std::ptr::addr_of!((*pool).data) as usize;
    let thunk_addr = thunk as usize;
    if thunk_addr < data_base {
        return std::ptr::null_mut();
    }
    let offset = thunk_addr - data_base;
    let elem_size = std::mem::size_of::<AtlThunkData>();
    if offset % elem_size != 0 {
        return std::ptr::null_mut();
    }
    let idx = offset / elem_size;
    if idx >= THUNK_POOL_SLOTS {
        return std::ptr::null_mut();
    }
    let thunks_base = std::ptr::addr_of!((*pool).thunks) as *const ThunkCode;
    thunks_base.add(idx) as *mut c_void
}

/// `void WINAPI AtlThunk_FreeData(AtlThunkData_t *thunk)`
pub unsafe extern "win64" fn AtlThunk_FreeData(thunk: *mut AtlThunkData) {
    if thunk.is_null() {
        return;
    }
    let pool = std::ptr::read_unaligned(std::ptr::addr_of!((*thunk).pool));
    if pool.is_null() {
        return;
    }
    let freed = (*pool).free_count.fetch_add(1, Ordering::AcqRel) + 1;
    if freed as usize == THUNK_POOL_SLOTS {
        // Pool is only reachable from `CURRENT_POOL` before slot `THUNK_POOL_SLOTS`
        // was allocated, so `CURRENT_POOL` has already moved on.
        let _ = VirtualFree(pool as *mut c_void, 0, MEM_RELEASE);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn atlthunk_allocate_init_code_and_wx_separation() {
        unsafe {
            let t1 = AtlThunk_AllocateData();
            let t2 = AtlThunk_AllocateData();
            assert!(!t1.is_null());
            assert!(!t2.is_null());
            assert_ne!(t1, t2);

            let fake_proc = 0x0000_0001_4000_1234usize as *mut c_void;
            let fake_arg = 0x0000_0000_CAFE_BABEusize;
            AtlThunk_InitData(t1, fake_proc, fake_arg);

            let code = AtlThunk_DataToCode(t1);
            assert!(!code.is_null());
            // Code page and data record must be strictly separated by >= 16 KiB.
            let code_addr = code as usize;
            let data_addr = t1 as usize;
            assert!(
                data_addr >= code_addr + CODE_REGION_SIZE || (data_addr & !(CODE_REGION_SIZE - 1)) != (code_addr & !(CODE_REGION_SIZE - 1)),
                "code page ({code_addr:#x}) and data record ({data_addr:#x}) must lie on separate 16 KiB pages"
            );

            // Verify exact x86-64 machine code: mov rcx, [rip+disp32]; jmp [rip+disp32]
            let mut bytes = [0u8; THUNK_CODE_SIZE];
            std::ptr::copy_nonoverlapping(code as *const u8, bytes.as_mut_ptr(), THUNK_CODE_SIZE);
            assert_eq!(&bytes[0..3], &[0x48, 0x8B, 0x0D]);
            assert_eq!(&bytes[7..9], &[0xFF, 0x25]);
            assert_eq!(&bytes[13..16], &[0xCC, 0xCC, 0xCC]);

            let mov_disp = i32::from_le_bytes(bytes[3..7].try_into().unwrap());
            let jmp_disp = i32::from_le_bytes(bytes[9..13].try_into().unwrap());
            let resolved_arg_ptr = (code_addr as isize + 7 + mov_disp as isize) as usize;
            let resolved_proc_ptr = (code_addr as isize + 13 + jmp_disp as isize) as usize;
            assert_eq!(std::ptr::read_unaligned(resolved_arg_ptr as *const usize), fake_arg);
            assert_eq!(std::ptr::read_unaligned(resolved_proc_ptr as *const usize), fake_proc as usize);

            // Re-initializing updates RW data without touching the RX code page.
            let new_proc = 0x0000_0001_4000_5678usize as *mut c_void;
            let new_arg = 0x0000_0000_DEAD_BEEFusize;
            AtlThunk_InitData(t1, new_proc, new_arg);
            assert_eq!(std::ptr::read_unaligned(resolved_arg_ptr as *const usize), new_arg);
            assert_eq!(std::ptr::read_unaligned(resolved_proc_ptr as *const usize), new_proc as usize);

            AtlThunk_FreeData(t1);
            AtlThunk_FreeData(t2);
        }
    }

    #[test]
    fn atlthunk_null_safety() {
        unsafe {
            AtlThunk_InitData(std::ptr::null_mut(), std::ptr::null_mut(), 0);
            assert!(AtlThunk_DataToCode(std::ptr::null_mut()).is_null());
            AtlThunk_FreeData(std::ptr::null_mut());
        }
    }
}
