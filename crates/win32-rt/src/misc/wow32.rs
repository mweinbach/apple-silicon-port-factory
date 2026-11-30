// Ported from Wine 11.23 dlls/wow32/ and dlls/krnl386.exe16/wowthunk.c (LGPL-2.1-or-later)
//! `wow32.dll`: Windows-on-Windows 16-bit generic thunking layer.
//!
//! Implements tracked 16-bit global memory handles (`WOWGlobalAlloc16`, `WOWGlobalFree16`,
//! `WOWGlobalLock16`, `WOWGlobalLockSize16`, `WOWGlobalUnlock16`, `WOWGlobalAllocLock16`,
//! `WOWGlobalUnlockFree16`), VDM pointer & LDT descriptor queries (`WOWGetVDMPointer`,
//! `WOWGetVDMPointerFix`, `WOWGetVDMPointerUnfix`, `WOWGetDescriptor`), bidirectional
//! 16/32 handle translation (`WOWHandle16`, `WOWHandle32`), task yielding (`WOWYield16`,
//! `WOWDirectedYield16`), and honest unsupported returns for 16-bit NTVDM callbacks
//! (`WOWCallback16`, `WOWCallback16Ex`).

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

use crate::teb::set_last_error;
use crate::types::err::*;
use crate::types::*;

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[(1, "WOWGetDescriptor")];

// ---------------------------------------------------------------------------
// Constants & ABI structures (winnt.h / wownt32.h)
// ---------------------------------------------------------------------------

pub const GMEM_ZEROINIT: u16 = 0x0040;

/// Windows `LDT_ENTRY` / `WOW64_LDT_ENTRY` (8 bytes).
#[repr(C)]
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct LDT_ENTRY {
    pub LimitLow: WORD,
    pub BaseLow: WORD,
    pub BaseMid: BYTE,
    pub Flags1: BYTE,
    pub Flags2: BYTE,
    pub BaseHi: BYTE,
}
const _: () = assert!(std::mem::size_of::<LDT_ENTRY>() == 8);

// ---------------------------------------------------------------------------
// Tracked 16-bit Global Memory Table & Handle Translation Table
// ---------------------------------------------------------------------------

struct Global16Block {
    data: Box<[u8]>,
    lock_count: u32,
}

struct Global16Table {
    next_sel: u16,
    blocks: HashMap<u16, Global16Block>,
}

impl Global16Table {
    fn new() -> Self {
        Self {
            next_sel: 0x0107, // Ring-3 LDT-style selector pattern
            blocks: HashMap::new(),
        }
    }

    fn alloc_selector(&mut self) -> Option<u16> {
        for _ in 0..8000 {
            let sel = self.next_sel;
            self.next_sel = self.next_sel.wrapping_add(8);
            if self.next_sel < 0x0107 {
                self.next_sel = 0x0107;
            }
            if sel != 0 && !self.blocks.contains_key(&sel) {
                return Some(sel);
            }
        }
        None
    }
}

fn global16_table() -> &'static Mutex<Global16Table> {
    static TABLE: OnceLock<Mutex<Global16Table>> = OnceLock::new();
    TABLE.get_or_init(|| Mutex::new(Global16Table::new()))
}

struct HandleMap {
    next_h16: u16,
    to_16: HashMap<(u32, usize), u16>,
    to_32: HashMap<(u32, u16), usize>,
}

impl HandleMap {
    fn new() -> Self {
        Self {
            next_h16: 0x0200,
            to_16: HashMap::new(),
            to_32: HashMap::new(),
        }
    }

    fn map_to_16(&mut self, ty: u32, h32: usize) -> u16 {
        if h32 == 0 {
            return 0;
        }
        if let Some(&existing) = self.to_16.get(&(ty, h32)) {
            return existing;
        }
        // Preserve identity for handles that already fit in a non-zero u16 and are unused.
        if h32 <= u16::MAX as usize {
            let candidate = h32 as u16;
            if let std::collections::hash_map::Entry::Vacant(slot) = self.to_32.entry((ty, candidate))
            {
                slot.insert(h32);
                self.to_16.insert((ty, h32), candidate);
                return candidate;
            }
        }
        for _ in 0..60000 {
            let h16 = self.next_h16;
            self.next_h16 = self.next_h16.wrapping_add(1);
            if self.next_h16 < 0x0200 {
                self.next_h16 = 0x0200;
            }
            if h16 != 0 && !self.to_32.contains_key(&(ty, h16)) {
                self.to_32.insert((ty, h16), h32);
                self.to_16.insert((ty, h32), h16);
                return h16;
            }
        }
        (h32 & 0xFFFF) as u16
    }

    fn map_to_32(&self, ty: u32, h16: u16) -> usize {
        if h16 == 0 {
            return 0;
        }
        self.to_32
            .get(&(ty, h16))
            .copied()
            .unwrap_or(h16 as usize)
    }
}

fn handle_map() -> &'static Mutex<HandleMap> {
    static MAP: OnceLock<Mutex<HandleMap>> = OnceLock::new();
    MAP.get_or_init(|| Mutex::new(HandleMap::new()))
}

// ---------------------------------------------------------------------------
// Win64 Exports (wow32.spec)
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn WOWGetDescriptor(segptr: DWORD, ldtent: *mut LDT_ENTRY) -> BOOL {
    if ldtent.is_null() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let sel = (segptr >> 16) as u16;
    let table = global16_table().lock().unwrap_or_else(|e| e.into_inner());
    let Some(block) = table.blocks.get(&sel) else {
        set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    };
    let base = block.data.as_ptr() as usize as u32;
    let limit = block.data.len().saturating_sub(1).min(0x000F_FFFF) as u32;
    let entry = LDT_ENTRY {
        LimitLow: (limit & 0xFFFF) as u16,
        BaseLow: (base & 0xFFFF) as u16,
        BaseMid: ((base >> 16) & 0xFF) as u8,
        Flags1: 0xF2, // Present, DPL=3, RW data segment
        Flags2: 0x40 | (((limit >> 16) & 0x0F) as u8),
        BaseHi: ((base >> 24) & 0xFF) as u8,
    };
    drop(table);
    std::ptr::write_unaligned(ldtent, entry);
    TRUE
}

pub unsafe extern "win64" fn WOWGetVDMPointer(
    vp: DWORD,
    dwBytes: DWORD,
    fProtectedMode: BOOL,
) -> LPVOID {
    if fProtectedMode == 0 {
        set_last_error(ERROR_NOT_SUPPORTED);
        return std::ptr::null_mut();
    }
    let sel = (vp >> 16) as u16;
    let off = (vp & 0xFFFF) as usize;
    let mut table = global16_table().lock().unwrap_or_else(|e| e.into_inner());
    let Some(block) = table.blocks.get_mut(&sel) else {
        set_last_error(ERROR_INVALID_ADDRESS);
        return std::ptr::null_mut();
    };
    if off
        .checked_add(dwBytes as usize)
        .is_none_or(|end| end > block.data.len())
    {
        set_last_error(ERROR_INVALID_ADDRESS);
        return std::ptr::null_mut();
    }
    block.data.as_mut_ptr().add(off) as LPVOID
}

pub unsafe extern "win64" fn WOWGetVDMPointerFix(
    vp: DWORD,
    dwBytes: DWORD,
    fProtectedMode: BOOL,
) -> LPVOID {
    WOWGetVDMPointer(vp, dwBytes, fProtectedMode)
}

pub unsafe extern "win64" fn WOWGetVDMPointerUnfix(_vp: DWORD) {}

pub unsafe extern "win64" fn WOWGlobalAlloc16(_wFlags: WORD, cb: DWORD) -> WORD {
    let size = (cb as usize).max(1);
    if size > 64 * 1024 * 1024 {
        set_last_error(ERROR_NOT_ENOUGH_MEMORY);
        return 0;
    }
    let buf = vec![0u8; size].into_boxed_slice();
    let mut table = global16_table().lock().unwrap_or_else(|e| e.into_inner());
    let Some(sel) = table.alloc_selector() else {
        set_last_error(ERROR_NOT_ENOUGH_MEMORY);
        return 0;
    };
    table.blocks.insert(
        sel,
        Global16Block {
            data: buf,
            lock_count: 0,
        },
    );
    sel
}

pub unsafe extern "win64" fn WOWGlobalFree16(hMem: WORD) -> WORD {
    if hMem == 0 {
        return 0;
    }
    let mut table = global16_table().lock().unwrap_or_else(|e| e.into_inner());
    if table.blocks.remove(&hMem).is_some() {
        0
    } else {
        set_last_error(ERROR_INVALID_HANDLE);
        hMem
    }
}

pub unsafe extern "win64" fn WOWGlobalLock16(hMem: WORD) -> DWORD {
    if hMem == 0 {
        return 0;
    }
    let mut table = global16_table().lock().unwrap_or_else(|e| e.into_inner());
    let Some(block) = table.blocks.get_mut(&hMem) else {
        set_last_error(ERROR_INVALID_HANDLE);
        return 0;
    };
    block.lock_count = block.lock_count.saturating_add(1);
    (hMem as DWORD) << 16
}

pub unsafe extern "win64" fn WOWGlobalLockSize16(hMem: WORD, pcb: *mut DWORD) -> DWORD {
    let mut table = global16_table().lock().unwrap_or_else(|e| e.into_inner());
    let Some(block) = table.blocks.get_mut(&hMem) else {
        if !pcb.is_null() {
            std::ptr::write_unaligned(pcb, 0);
        }
        set_last_error(ERROR_INVALID_HANDLE);
        return 0;
    };
    let len = block.data.len() as DWORD;
    block.lock_count = block.lock_count.saturating_add(1);
    drop(table);
    if !pcb.is_null() {
        std::ptr::write_unaligned(pcb, len);
    }
    (hMem as DWORD) << 16
}

pub unsafe extern "win64" fn WOWGlobalUnlock16(hMem: WORD) -> BOOL {
    if hMem == 0 {
        return FALSE;
    }
    let mut table = global16_table().lock().unwrap_or_else(|e| e.into_inner());
    let Some(block) = table.blocks.get_mut(&hMem) else {
        set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    };
    if block.lock_count > 0 {
        block.lock_count -= 1;
        TRUE
    } else {
        FALSE
    }
}

pub unsafe extern "win64" fn WOWGlobalAllocLock16(
    wFlags: WORD,
    cb: DWORD,
    phMem: *mut WORD,
) -> DWORD {
    let hmem = WOWGlobalAlloc16(wFlags, cb);
    if !phMem.is_null() {
        std::ptr::write_unaligned(phMem, hmem);
    }
    if hmem == 0 {
        return 0;
    }
    WOWGlobalLock16(hmem)
}

pub unsafe extern "win64" fn WOWGlobalUnlockFree16(vpMem: DWORD) -> WORD {
    let hmem = (vpMem >> 16) as WORD;
    if WOWGlobalUnlock16(hmem) == FALSE {
        return hmem;
    }
    WOWGlobalFree16(hmem)
}

pub unsafe extern "win64" fn WOWHandle16(h32: HANDLE, ty: UINT) -> WORD {
    handle_map()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .map_to_16(ty, h32 as usize)
}

pub unsafe extern "win64" fn WOWHandle32(h16: WORD, ty: UINT) -> HANDLE {
    handle_map()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .map_to_32(ty, h16) as HANDLE
}

pub unsafe extern "win64" fn WOWYield16() {
    std::thread::yield_now();
}

pub unsafe extern "win64" fn WOWDirectedYield16(_htask16: WORD) {
    std::thread::yield_now();
}

pub unsafe extern "win64" fn WOWCallback16(_vpfn16: DWORD, _dwParam: DWORD) -> DWORD {
    set_last_error(ERROR_NOT_SUPPORTED);
    0
}

pub unsafe extern "win64" fn WOWCallback16Ex(
    _vpfn16: DWORD,
    _dwFlags: DWORD,
    _cbArgs: DWORD,
    _pArgs: LPVOID,
    pdwRetCode: *mut DWORD,
) -> BOOL {
    if !pdwRetCode.is_null() {
        std::ptr::write_unaligned(pdwRetCode, 0);
    }
    set_last_error(ERROR_NOT_SUPPORTED);
    FALSE
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wow32_global_memory_vdm_descriptor_and_handles() {
        unsafe {
            let mut hmem: u16 = 0;
            let vp = WOWGlobalAllocLock16(GMEM_ZEROINIT, 256, &mut hmem);
            assert_ne!(hmem, 0);
            assert_eq!(vp, (hmem as u32) << 16);

            let mut sz = 0u32;
            let vp2 = WOWGlobalLockSize16(hmem, &mut sz);
            assert_eq!(vp2, vp);
            assert_eq!(sz, 256);
            assert_eq!(WOWGlobalUnlock16(hmem), TRUE);

            let ptr = WOWGetVDMPointerFix(vp, 256, TRUE) as *mut u8;
            assert!(!ptr.is_null());
            std::ptr::write_unaligned(ptr, 0x5A);
            assert_eq!(std::ptr::read_unaligned(WOWGetVDMPointer(vp, 1, TRUE) as *const u8), 0x5A);
            WOWGetVDMPointerUnfix(vp);

            // Real-mode pointer rejected honestly
            assert!(WOWGetVDMPointer(vp, 1, FALSE).is_null());

            // LDT descriptor lookup
            let mut ldt = LDT_ENTRY::default();
            assert_eq!(WOWGetDescriptor(vp, &mut ldt), TRUE);
            assert_eq!(ldt.LimitLow, 255);
            assert_eq!(ldt.Flags1, 0xF2);
            assert_eq!(WOWGetDescriptor(vp, std::ptr::null_mut()), FALSE);

            // Unlock + free
            assert_eq!(WOWGlobalUnlockFree16(vp), 0);
            assert!(WOWGetVDMPointer(vp, 1, TRUE).is_null());
            assert_eq!(WOWGetDescriptor(vp, &mut ldt), FALSE);

            // Bidirectional 16/32 handle mapping (including >16-bit handles)
            let big_h = 0x0000_7FF0_1234_5678usize as HANDLE;
            let h16 = WOWHandle16(big_h, 0);
            assert_ne!(h16, 0);
            assert_eq!(WOWHandle32(h16, 0), big_h);
            assert_eq!(WOWHandle16(std::ptr::null_mut(), 0), 0);
            assert!(WOWHandle32(0, 0).is_null());

            // 16-bit callbacks honestly report unsupported
            let mut ret_code = 0xDEAD_BEEFu32;
            assert_eq!(
                WOWCallback16Ex(0x1000_0000, 0, 0, std::ptr::null_mut(), &mut ret_code),
                FALSE
            );
            assert_eq!(ret_code, 0);
            assert_eq!(WOWCallback16(0x1000_0000, 0), 0);
            WOWYield16();
            WOWDirectedYield16(0);
        }
    }

    #[test]
    fn wow32_exports_and_ordinal_present() {
        assert_eq!(ORDINALS, &[(1, "WOWGetDescriptor")]);
        for sym in [
            "WOWGetDescriptor",
            "WOWCallback16",
            "WOWCallback16Ex",
            "WOWDirectedYield16",
            "WOWGetVDMPointer",
            "WOWGetVDMPointerFix",
            "WOWGetVDMPointerUnfix",
            "WOWGlobalAlloc16",
            "WOWGlobalAllocLock16",
            "WOWGlobalFree16",
            "WOWGlobalLock16",
            "WOWGlobalLockSize16",
            "WOWGlobalUnlock16",
            "WOWGlobalUnlockFree16",
            "WOWHandle16",
            "WOWHandle32",
            "WOWYield16",
        ] {
            assert!(
                crate::lookup("wow32.dll", sym).is_some(),
                "missing export wow32.dll!{sym}"
            );
        }
    }
}
