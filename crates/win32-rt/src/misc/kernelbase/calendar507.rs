//! AMD64 KernelBase 10240.18485 and 26100.863. Gregorian CALINFO is
//! shared with RtlGetLocaleFileMappingAddress. Other calendars can need a
//! build-specific LOC_HASH or the Japanese era heap, neither of which is
//! represented by a Wine locale token.

use crate::kernel32::memory;
use std::ffi::c_void;
use std::ptr::null;

struct Gregorian {
    record: usize,
    pool: usize,
    info: &'static [u8],
    strings: &'static [u8],
}

fn dword(bytes: &[u8], offset: usize) -> Option<usize> {
    Some(u32::from_le_bytes(bytes.get(offset..offset + 4)?.try_into().ok()?) as usize)
}

impl Gregorian {
    unsafe fn mapped() -> Option<Self> {
        let (base, _, table) = crate::ntdll::language::generated_locale_table()?;
        let cal = dword(table, 0x3c)?;
        let pool = dword(table, 0x40)?;
        Some(Self {
            record: base.checked_add(cal)?,
            pool: base.checked_add(pool)?,
            info: table.get(cal..pool)?,
            strings: table.get(pool..)?,
        })
    }

    fn era(&self, field: usize) -> Option<usize> {
        // GetStringFromArrayInPool (26100: 87000). Read offsets from the
        // producer's bytes, never from a pointer supplied by the caller.
        let array = 2 * dword(self.info, field)?;
        if self.strings.get(array..array + 2)? != [1, 0] {
            return None;
        }
        let text = 2 * dword(self.strings, array + 2)?;
        let count = u16::from_le_bytes(self.strings.get(text..text + 2)?.try_into().ok()?);
        self.strings.get(text..text + 4 + 2 * usize::from(count))?;
        self.pool.checked_add(text)
    }
}

pub(super) unsafe fn string_pool() -> Option<usize> {
    Some(Gregorian::mapped()?.pool)
}

// dad0 / 56760: only Hijri and Um Al Qura follow the locale hash.
pub unsafe extern "win64" fn GetCalendar(_hash: *const c_void, cal: u32) -> *const u8 {
    if cal != 1 {
        return null();
    }
    Gregorian::mapped().map_or(null(), |g| g.record as *const u8)
}

// 26100: 870fa..87122, non-Japanese/non-Taiwan branch. Use the Win11
// CALTYPE contract; the earlier BOOL selector is not interchangeable.
pub unsafe extern "win64" fn GetEraNameCountedString(
    cal: u32,
    info: *const u8,
    era: u32,
    kind: u32,
) -> *const u16 {
    if cal != 1 || era != 1 || info.is_null() {
        return null();
    }
    let field = match kind {
        4 => 0x10,
        0x39 => 0x30,
        _ => return null(),
    };
    Gregorian::mapped()
        .filter(|g| g.record == info as usize)
        .and_then(|g| g.era(field))
        .map_or(null(), |p| p as *const u16)
}

fn read<const N: usize>(addr: usize) -> Option<[u8; N]> {
    let mut bytes = [0; N];
    (memory::guest_io_accessible(addr, N, false)
        && crate::crash::safe_read(addr as u64, &mut bytes))
    .then_some(bytes)
}

fn pool_address(cal: u32, pool: *const u16, offset: u32) -> Option<usize> {
    if !matches!(cal, 1..=2 | 4..=23) || pool.is_null() {
        return None;
    }
    let addr = (pool as usize).checked_add(2 * offset as usize)?;
    memory::guest_io_accessible(addr, 2, false).then_some(addr)
}

// a0940 / 887d0: offsets are WCHAR units. The returned array starts at
// the WORD count, not at the first (often unaligned) DWORD.
pub unsafe extern "win64" fn GetPtrCalDataArray(
    cal: u32,
    pool: *const u16,
    offset: u32,
) -> *const u16 {
    pool_address(cal, pool, offset).unwrap_or(0) as *const u16
}

// a0910 / 11fa00: the caller advances past the count before passing
// the offset vector. Restrict reads to counted, one-based entries.
pub unsafe extern "win64" fn GetPtrCalData(
    cal: u32,
    pool: *const u16,
    offsets: *const u32,
    index: u16,
) -> *const u16 {
    let entry = || {
        let vector = offsets as usize;
        let count = u16::from_le_bytes(read(vector.checked_sub(2)?)?);
        if index == 0 || index > count {
            return None;
        }
        let slot = vector.checked_add(4 * usize::from(index - 1))?;
        pool_address(cal, pool, u32::from_le_bytes(read(slot)?))
    };
    entry().unwrap_or(0) as *const u16
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counted_offsets_are_unaligned_one_based_word_indices() {
        let mut bytes = [0u8; 40];
        bytes[5..7].copy_from_slice(&2u16.to_le_bytes());
        bytes[7..11].copy_from_slice(&11u32.to_le_bytes());
        bytes[11..15].copy_from_slice(&8u32.to_le_bytes());
        let pool = bytes.as_ptr().wrapping_add(1).cast::<u16>();
        unsafe {
            let table = GetPtrCalDataArray(6, pool, 2);
            assert_eq!(table, pool.add(2));
            let vector = table.add(1).cast();
            assert_eq!(GetPtrCalData(6, pool, vector, 1), pool.add(11));
            assert_eq!(GetPtrCalData(6, pool, vector, 2), pool.add(8));
            assert!(GetPtrCalData(6, pool, vector, 0).is_null());
            assert!(GetPtrCalData(6, pool, vector, 3).is_null());
            assert!(GetPtrCalData(6, pool, 1usize as _, 1).is_null());
            assert!(GetPtrCalDataArray(3, pool, 2).is_null());
            assert!(GetPtrCalDataArray(6, usize::MAX as _, 2).is_null());
        }
    }

    #[test]
    fn gregorian_era_resolves_only_the_live_calendar_record() {
        unsafe {
            let info = GetCalendar(null(), 1);
            assert!(!info.is_null());
            assert_eq!(info, GetCalendar(1usize as _, 1));
            assert!(GetCalendar(null(), 3).is_null());
            let pool = string_pool().unwrap() as *const u16;
            for (kind, field) in [(4, 0x10), (0x39, 0x30)] {
                let array =
                    GetPtrCalDataArray(1, pool, info.add(field).cast::<u32>().read_unaligned());
                assert!(!array.is_null());
                let era = GetEraNameCountedString(1, info, 1, kind);
                assert!(!era.is_null() && era.read_unaligned() > 0);
                assert_eq!(era, GetPtrCalData(1, pool, array.add(1).cast(), 1));
                assert!(GetEraNameCountedString(1, info.add(1), 1, kind).is_null());
            }
        }
    }
}
