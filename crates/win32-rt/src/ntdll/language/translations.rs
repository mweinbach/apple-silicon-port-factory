//! Process-local NLS tables. The guest passes raw pointers to variable-length
//! data. Copy and validate whole tables before publishing them so later
//! conversions cannot read a released or concurrently unmapped guest view.
//!
//! Adapted from Wine 12.0-rc2 dlls/ntdll/{locale.c,locale_private.h},
//! Alexandre Julliard and the Wine project. SPDX-License-Identifier: LGPL-2.1-or-later

use super::super::custom_cp::{self, CpTableInfo, NlsTableInfo};
use super::super::registry::read;
use crate::kernel32::memory::{guest_io_accessible, read_guest_io_bytes};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, RwLock};

#[derive(Default)]
struct Tables {
    ansi: Option<Arc<CodePage>>,
    oem: Option<Arc<CodePage>>,
    uppercase: Box<[u16]>,
    lowercase: Box<[u16]>,
}

struct CodePage {
    multibyte: Box<[u16]>,
    dbcs: Box<[u16]>,
    wide: Box<[u16]>,
}

static ACTIVE: AtomicBool = AtomicBool::new(false);
static TRANSLATIONS: RwLock<Option<Arc<Tables>>> = RwLock::new(None);

unsafe fn bytes(ptr: *const u8, size: usize) -> Option<Vec<u8>> {
    if ptr.is_null()
        || !guest_io_accessible(ptr as usize, size, false)
        || crate::heap::size(ptr.cast_mut().cast()).is_some_and(|len| len < size)
    {
        return None;
    }
    let mut result = vec![0; size];
    read_guest_io_bytes(ptr, &mut result).ok()?;
    Some(result)
}

unsafe fn words(ptr: *const u16, size: usize) -> Option<Box<[u16]>> {
    let data = bytes(ptr.cast(), size.checked_mul(2)?)?;
    Some(
        data.chunks_exact(2)
            .map(|p| u16::from_le_bytes([p[0], p[1]]))
            .collect(),
    )
}

// A case table is a three-level 8:4:4 trie of WORD offsets with signed
// deltas at its leaves. The API supplies no length, so probe each reachable
// level using the fixed-width offsets and recheck against the final copy.
unsafe fn case_table(ptr: *const u16) -> Option<Box<[u16]>> {
    let high = words(ptr, 256)?;
    let mid_len = usize::from(*high.iter().max()?) + 16;
    let middle = words(ptr, mid_len)?;
    let mut extent = mid_len;
    for &start in high.iter() {
        let start = usize::from(start);
        if start < 256 {
            return None;
        }
        for &last in middle.get(start..start + 16)? {
            extent = extent.max(usize::from(last) + 16);
        }
    }
    let data = words(ptr, extent)?;
    let mut mapped = Vec::with_capacity(65536);
    for i in 0..65536usize {
        let row = usize::from(*data.get(i >> 8)?);
        let last = usize::from(*data.get(row + ((i >> 4) & 15))?);
        mapped.push((i as u16).wrapping_add(*data.get(last + (i & 15))?));
    }
    Some(mapped.into_boxed_slice())
}

impl CodePage {
    // CP_UTF8 deliberately has no SBCS/DBCS lookup tables.
    unsafe fn copy(info: &CpTableInfo) -> Option<Option<Arc<Self>>> {
        if info.code_page == 65001 && info.dbcs == 0 {
            return Some(None);
        }
        if info.code_page == 0 || info.dbcs > 1 || info.max_char_size != 1 + info.dbcs {
            return None;
        }
        let multibyte = words(info.multi_byte, 256)?;
        let (dbcs, wide) = if info.dbcs == 0 {
            let singles = bytes(info.wide_char, 65536)?;
            (
                Box::<[u16]>::default(),
                singles.into_iter().map(u16::from).collect(),
            )
        } else {
            let leads = words(info.dbcs_offsets, 256)?;
            let extent = usize::from(*leads.iter().max()?) + 256;
            let dbcs = words(info.dbcs_offsets, extent)?;
            if dbcs[..256].iter().any(|&offset| {
                offset != 0 && (offset < 256 || usize::from(offset) + 256 > dbcs.len())
            }) {
                return None;
            }
            (dbcs, words(info.wide_char.cast(), 65536)?)
        };
        Some(Some(Arc::new(Self {
            multibyte,
            dbcs,
            wide,
        })))
    }

    unsafe fn next(&self, src: *const u8, remaining: usize) -> (u16, usize) {
        let byte = usize::from(src.read());
        if remaining >= 2 && !self.dbcs.is_empty() {
            let offset = usize::from(self.dbcs[byte]);
            if offset != 0 {
                return (self.dbcs[offset + usize::from(src.add(1).read())], 2);
            }
        }
        (self.multibyte[byte], 1)
    }
}

pub(super) unsafe fn reset(info: *const NlsTableInfo) -> Option<()> {
    let data = read::<144>(info.cast()).ok()?;
    let table = data.as_ptr().cast::<NlsTableInfo>().read_unaligned();
    let new = Arc::new(Tables {
        ansi: CodePage::copy(&table.ansi)?,
        oem: CodePage::copy(&table.oem)?,
        uppercase: case_table(table.upper)?,
        lowercase: case_table(table.lower)?,
    });
    let mut guard = crate::thread::defer_write(&TRANSLATIONS);
    *guard = Some(new);
    custom_cp::NLS_ANSI.store(table.ansi.code_page.into(), Ordering::Release);
    custom_cp::NLS_ANSI_DBCS.store(table.ansi.dbcs as u8, Ordering::Release);
    custom_cp::NLS_OEM_DBCS.store(table.oem.dbcs as u8, Ordering::Release);
    ACTIVE.store(true, Ordering::Release);
    Some(())
}

#[inline]
pub(in crate::ntdll) fn case_unit(unit: u16, upper: bool) -> Option<u16> {
    if !ACTIVE.load(Ordering::Acquire) {
        return None;
    }
    let guard = crate::thread::defer_read(&TRANSLATIONS);
    let tables = guard.as_ref()?;
    let case = if upper {
        &tables.uppercase
    } else {
        &tables.lowercase
    };
    Some(case[usize::from(unit)])
}

fn active() -> Option<Arc<Tables>> {
    if !ACTIVE.load(Ordering::Acquire) {
        return None;
    }
    crate::thread::defer_read(&TRANSLATIONS).clone()
}

pub(in crate::ntdll) unsafe fn ansi_char(src: *const u8) -> Option<(u16, usize)> {
    let tables = active()?;
    Some(tables.ansi.as_ref()?.next(src, 2))
}

// Pin a single version for counted conversions that must size a buffer
// before writing it. A concurrent reset cannot change the second pass.
pub(in crate::ntdll) struct Codec {
    tables: Arc<Tables>,
    cp: Arc<CodePage>,
}

impl Codec {
    pub(in crate::ntdll) fn new(oem: bool) -> Option<Self> {
        let tables = active()?;
        let cp = if oem { &tables.oem } else { &tables.ansi }.clone()?;
        Some(Self { tables, cp })
    }

    pub(in crate::ntdll) unsafe fn strict_size(&self, src: *const u16, bytes: u32) -> Option<u32> {
        let mut needed = 0;
        for i in 0..bytes as usize / 2 {
            let unit = src.add(i).read_unaligned();
            let code = self.cp.wide[usize::from(unit)];
            let pair = code.to_be_bytes();
            let input = if code > 255 { &pair[..] } else { &pair[1..] };
            if self.cp.next(input.as_ptr(), input.len()) != (unit, input.len()) {
                return None;
            }
            needed += input.len() as u32;
        }
        Some(needed)
    }

    pub(in crate::ntdll) unsafe fn decode(
        &self,
        dst: *mut u16,
        capacity: u32,
        src: *const u8,
        len: u32,
    ) -> u32 {
        let cp = &self.cp;
        let mut read = 0;
        let mut out = 0;
        let limit = if dst.is_null() {
            u32::MAX / 2
        } else {
            capacity / 2
        } as usize;
        while read < len as usize && out < limit {
            let (value, consumed) = cp.next(src.add(read), len as usize - read);
            if !dst.is_null() {
                dst.add(out).write_unaligned(value);
            }
            read += consumed;
            out += 1;
        }
        (out * 2) as u32
    }

    pub(in crate::ntdll) unsafe fn encode(
        &self,
        dst: *mut u8,
        capacity: u32,
        src: *const u16,
        bytes: u32,
        upper: bool,
    ) -> u32 {
        let cp = &self.cp;
        let mut out = 0usize;
        let limit = if dst.is_null() { u32::MAX } else { capacity } as usize;
        for i in 0..bytes as usize / 2 {
            if out >= limit {
                break;
            }
            let mut unit = src.add(i).read_unaligned();
            if upper {
                unit = self.tables.uppercase[usize::from(unit)];
            }
            let code = cp.wide[usize::from(unit)];
            if code > 255 {
                if out + 2 > limit {
                    break;
                }
                if !dst.is_null() {
                    dst.add(out).write((code >> 8) as u8)
                }
                out += 1;
            }
            if !dst.is_null() {
                dst.add(out).write(code as u8)
            }
            out += 1;
        }
        out as u32
    }
}

#[cfg(test)]
pub(super) fn saved_tables() -> impl Drop {
    struct Restore {
        active: bool,
        tables: Option<Arc<Tables>>,
        ansi: u32,
        ansi_dbcs: u8,
        oem_dbcs: u8,
    }
    impl Drop for Restore {
        fn drop(&mut self) {
            let mut guard = crate::thread::defer_write(&TRANSLATIONS);
            *guard = self.tables.take();
            custom_cp::NLS_ANSI.store(self.ansi, Ordering::Release);
            custom_cp::NLS_ANSI_DBCS.store(self.ansi_dbcs, Ordering::Release);
            custom_cp::NLS_OEM_DBCS.store(self.oem_dbcs, Ordering::Release);
            ACTIVE.store(self.active, Ordering::Release);
        }
    }
    Restore {
        active: ACTIVE.load(Ordering::Acquire),
        tables: active(),
        ansi: custom_cp::NLS_ANSI.load(Ordering::Acquire),
        ansi_dbcs: custom_cp::NLS_ANSI_DBCS.load(Ordering::Acquire),
        oem_dbcs: custom_cp::NLS_OEM_DBCS.load(Ordering::Acquire),
    }
}
