//! SetupAPI's UTF-16 string table, including its observable byte-offset IDs.
//! Adapted from Wine 12.0-rc2 dlls/setupapi/stringtable.c and setupapi.spec.
//! Copyright 2005 Eric Kohl, 2014 Nikolay Sivov for CodeWeavers.
//! Tests informed by dlls/setupapi/tests/stringtable.c, copyright 2005
//! Steven Edwards for ReactOS. SPDX-License-Identifier: LGPL-2.1-or-later
use crate::kernel32::string::GetThreadLocale;
use crate::ntdll::RtlDowncaseUnicodeChar;
use crate::strings::wide_vec_unaligned;
use crate::types::*;
use std::alloc::{alloc_zeroed, Layout};
use std::collections::HashMap;
use std::ptr::{copy, null_mut};
use std::sync::{Mutex, OnceLock};

// setupapi.spec forwards pSetupStringTableLookUpStringEx to the same
// implementation. Use the canonical C signature and Wine tests for its
// final ULONG byte count, despite the alias's final "ptr" token.
pub use self::{
    StringTableAddString as pSetupStringTableAddString,
    StringTableAddStringEx as pSetupStringTableAddStringEx,
    StringTableDestroy as pSetupStringTableDestroy,
    StringTableDuplicate as pSetupStringTableDuplicate,
    StringTableGetExtraData as pSetupStringTableGetExtraData,
    StringTableInitialize as pSetupStringTableInitialize,
    StringTableInitializeEx as pSetupStringTableInitializeEx,
    StringTableLookUpString as pSetupStringTableLookUpString,
    StringTableLookUpStringEx as pSetupStringTableLookUpStringEx,
    StringTableSetExtraData as pSetupStringTableSetExtraData,
};

const BUCKETS: u32 = 509;
const FIRST_ID: u32 = BUCKETS * 4;
const END: u32 = u32::MAX;
const CASE_SENSITIVE: u32 = 1;

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Header {
    data: usize,
    next: u32,
    allocated: u32,
    reserved: [usize; 2],
    extra: u32,
    locale: u32,
}
const _: () = assert!(std::mem::size_of::<Header>() == 40);

// The header and the arena are guest-visible. Keep ownership, allocation
// bounds, and exact start offsets private. A fabricated ID must never select
// arbitrary text or run past an entry looking for a terminator.
struct Table {
    header: Box<Header>,
    data: Vec<u8>,
    next: u32,
    extra: u32,
    text_bytes: HashMap<u32, u32>,
    empty: Box<u16>,
}

// Reservations can include a large amount of unused per-string extra data.
// Request demand-zeroed memory directly, so growing a table does not dirty
// every page of the new reservation. Use the global allocator with the
// exact Vec<u8> layout, and return failure on an allocation error.
fn arena(bytes: u32) -> Option<Vec<u8>> {
    let size = bytes as usize;
    if size == 0 {
        return None;
    }
    let layout = Layout::array::<u8>(size).ok()?;
    unsafe {
        let buffer = std::ptr::NonNull::new(alloc_zeroed(layout))?;
        Some(Vec::from_raw_parts(buffer.as_ptr(), size, size))
    }
}

fn tables() -> &'static Mutex<HashMap<usize, Table>> {
    static TABLES: OnceLock<Mutex<HashMap<usize, Table>>> = OnceLock::new();
    TABLES.get_or_init(Default::default)
}

pub(in crate::misc::setupapi) struct EnumEntry {
    pub id: u32,
    pub text: Vec<u8>,
    pub extra: Vec<u8>,
}

// Guest callbacks can grow or destroy the table. Use only the private arena
// bounds and retain the bytes independently until enumeration finishes.
pub(in crate::misc::setupapi) fn enum_entries(
    handle: HANDLE,
    capacity: Option<u32>,
) -> Option<Vec<EnumEntry>> {
    let tables = tables().lock().unwrap();
    let t = tables.get(&(handle as usize))?;
    if capacity.is_some_and(|n| n < t.extra) || t.next > 64 * 1024 * 1024 {
        return None;
    }
    let mut result = Vec::new();
    let mut seen = std::collections::HashSet::new();
    result.try_reserve_exact(t.text_bytes.len()).ok()?;
    seen.try_reserve(t.text_bytes.len()).ok()?;
    for bucket in 0..BUCKETS {
        let mut link = (bucket * 4) as usize;
        loop {
            let id = u32::from_le_bytes(t.data.get(link..link + 4)?.try_into().ok()?);
            if id == END {
                break;
            }
            if id as usize <= link || !seen.insert(id) {
                return None;
            }
            let end = t.extra_start(id)?;
            link = id as usize;
            let text = t.data.get(link + 4..end)?;
            if !text.ends_with(&[0, 0]) {
                return None;
            }
            let extra = if capacity.is_some() {
                t.data.get(end..end + t.extra as usize)?.to_vec()
            } else {
                Vec::new()
            };
            result.push(EnumEntry {
                id,
                text: text.to_vec(),
                extra,
            });
        }
    }
    (result.len() == t.text_bytes.len()).then_some(result)
}

fn register(mut table: Table) -> HANDLE {
    table.refresh_header();
    let handle = std::ptr::from_mut(table.header.as_mut()).cast();
    tables().lock().unwrap().insert(handle as usize, table);
    handle
}

enum Search {
    Found(u32),
    Vacant(usize),
}

fn lowercase(unit: u16) -> u16 {
    unsafe { RtlDowncaseUnicodeChar(unit) }
}

unsafe fn key(text: LPCWSTR, flags: u32) -> Vec<u16> {
    let mut units = wide_vec_unaligned(text);
    if flags & CASE_SENSITIVE == 0 {
        for unit in &mut units {
            *unit = lowercase(*unit);
        }
    }
    units
}

impl Table {
    fn refresh_header(&mut self) {
        self.header.data = self.data.as_mut_ptr() as usize;
        self.header.allocated = self.data.len() as u32;
        self.header.next = self.next;
        self.header.extra = self.extra;
    }

    fn copy_arena(&self, capacity: u32) -> Option<Vec<u8>> {
        let mut data = arena(capacity)?;
        let used = self.next as usize;
        data[..used].copy_from_slice(&self.data[..used]);
        Some(data)
    }

    fn duplicate(&self) -> Option<Self> {
        let mut text_bytes = HashMap::new();
        text_bytes.try_reserve(self.text_bytes.len()).ok()?;
        text_bytes.extend(&self.text_bytes);
        Some(Self {
            header: self.header.clone(),
            data: self.copy_arena(self.data.len() as u32)?,
            next: self.next,
            extra: self.extra,
            text_bytes,
            empty: Box::default(),
        })
    }

    fn search(&self, key: &[u16], flags: u32) -> Option<Search> {
        let mut hash = 0u32;
        for &unit in key {
            hash = hash.wrapping_add(unit as u32);
            if unit > 0xff {
                hash |= 1;
            }
        }
        let mut link = (hash % BUCKETS * 4) as usize;
        loop {
            let id = u32::from_le_bytes(self.data[link..link + 4].try_into().unwrap());
            if id == END {
                return Some(Search::Vacant(link));
            }
            // Links always point forward. Stop on a corrupted or cyclic list.
            if id as usize <= link {
                return None;
            }
            let bytes = *self.text_bytes.get(&id)? as usize;
            link = id as usize;
            let text = &self.data[link + 4..link + 4 + bytes - 2];
            if key.len() * 2 == text.len()
                && text.chunks_exact(2).zip(key).all(|(pair, &want)| {
                    let unit = u16::from_le_bytes([pair[0], pair[1]]);
                    if flags & CASE_SENSITIVE != 0 {
                        unit == want
                    } else {
                        lowercase(unit) == want
                    }
                })
            {
                return Some(Search::Found(id));
            }
        }
    }

    fn extra_start(&self, id: u32) -> Option<usize> {
        Some(id as usize + 4 + *self.text_bytes.get(&id)? as usize)
    }

    unsafe fn read_extra(&self, id: u32, out: LPVOID, count: u32) -> BOOL {
        let Some(start) = self.extra_start(id) else {
            return FALSE;
        };
        if count > 0 {
            if out.is_null() {
                return FALSE;
            }
            copy(
                self.data.as_ptr().add(start),
                out.cast(),
                count.min(self.extra) as usize,
            );
        }
        TRUE
    }

    unsafe fn add(&mut self, key: &[u16], flags: u32, extra: LPCVOID, size: u32) -> Option<u32> {
        let link = match self.search(key, flags)? {
            Search::Found(id) => return Some(id),
            Search::Vacant(link) => link,
        };
        if size > self.extra || (size != 0 && extra.is_null()) {
            return None;
        }
        let bytes = u32::try_from(key.len())
            .ok()?
            .checked_add(1)?
            .checked_mul(2)?;
        let id = self.next;
        let next = id
            .checked_add(4)?
            .checked_add(bytes)?
            .checked_add(self.extra)?;
        let mut capacity = self.data.len() as u32;
        while next >= capacity {
            capacity = capacity.checked_mul(2)?;
        }
        self.text_bytes.try_reserve(1).ok()?;
        let start = id as usize + 4;
        let end = start + bytes as usize;
        let mut grown = if capacity as usize > self.data.len() {
            Some(self.copy_arena(capacity)?)
        } else {
            None
        };
        // Input can point at a string in the current arena. Keep it alive
        // until all caller bytes have been copied, even on reallocation.
        if size != 0 {
            let data = grown.as_mut().unwrap_or(&mut self.data);
            copy(
                extra.cast::<u8>(),
                data.as_mut_ptr().add(end),
                size as usize,
            );
        }
        if let Some(new_data) = grown {
            self.data = new_data;
        }
        self.data[link..link + 4].copy_from_slice(&id.to_le_bytes());
        self.data[id as usize..start].copy_from_slice(&END.to_le_bytes());
        for (dst, unit) in self.data[start..end]
            .chunks_exact_mut(2)
            .zip(key.iter().copied().chain([0]))
        {
            dst.copy_from_slice(&unit.to_le_bytes());
        }
        self.text_bytes.insert(id, bytes);
        self.next = next;
        self.refresh_header();
        Some(id)
    }
}

pub unsafe extern "win64" fn StringTableInitializeEx(extra: u32, _reserved: u32) -> HANDLE {
    let Some(mut data) = arena((FIRST_ID + 4096 + 15) & !15) else {
        return null_mut();
    };
    data[..FIRST_ID as usize].fill(0xff);
    register(Table {
        header: Box::new(Header {
            locale: GetThreadLocale(),
            ..Header::default()
        }),
        data,
        next: FIRST_ID,
        extra,
        text_bytes: HashMap::new(),
        empty: Box::default(),
    })
}

pub unsafe extern "win64" fn StringTableInitialize() -> HANDLE {
    StringTableInitializeEx(0, 0)
}

pub unsafe extern "win64" fn StringTableDestroy(table: HANDLE) {
    tables().lock().unwrap().remove(&(table as usize));
}

pub unsafe extern "win64" fn StringTableDuplicate(table: HANDLE) -> HANDLE {
    let duplicate = tables()
        .lock()
        .unwrap()
        .get(&(table as usize))
        .and_then(Table::duplicate);
    duplicate.map_or(null_mut(), register)
}

pub unsafe extern "win64" fn StringTableTrim(table: HANDLE) {
    let mut guard = tables().lock().unwrap();
    if let Some(table) = guard.get_mut(&(table as usize)) {
        table.data.truncate(((table.next + 15) & !15) as usize);
        table.data.shrink_to_fit();
        table.refresh_header();
    }
}

pub unsafe extern "win64" fn StringTableAddStringEx(
    table: HANDLE,
    text: LPCWSTR,
    flags: u32,
    extra: LPCVOID,
    size: u32,
) -> u32 {
    if text.is_null() {
        return END;
    }
    let mut guard = tables().lock().unwrap();
    let Some(table) = guard.get_mut(&(table as usize)) else {
        return END;
    };
    table
        .add(&key(text, flags), flags, extra, size)
        .unwrap_or(END)
}

pub unsafe extern "win64" fn StringTableAddString(table: HANDLE, text: LPCWSTR, flags: u32) -> u32 {
    StringTableAddStringEx(table, text, flags, std::ptr::null(), 0)
}

pub unsafe extern "win64" fn StringTableLookUpStringEx(
    table: HANDLE,
    text: LPCWSTR,
    flags: u32,
    extra: LPVOID,
    size: u32,
) -> u32 {
    if text.is_null() {
        return END;
    }
    let guard = tables().lock().unwrap();
    let Some(table) = guard.get(&(table as usize)) else {
        return END;
    };
    let Some(Search::Found(id)) = table.search(&key(text, flags), flags) else {
        return END;
    };
    if !extra.is_null() {
        table.read_extra(id, extra, size);
    }
    id
}

pub unsafe extern "win64" fn StringTableLookUpString(
    table: HANDLE,
    text: LPCWSTR,
    flags: u32,
) -> u32 {
    StringTableLookUpStringEx(table, text, flags, null_mut(), 0)
}

pub unsafe extern "win64" fn StringTableGetExtraData(
    table: HANDLE,
    id: u32,
    extra: LPVOID,
    size: u32,
) -> BOOL {
    let guard = tables().lock().unwrap();
    let Some(table) = guard.get(&(table as usize)) else {
        return FALSE;
    };
    if size < table.extra {
        return FALSE;
    }
    table.read_extra(id, extra, table.extra)
}

pub unsafe extern "win64" fn StringTableSetExtraData(
    table: HANDLE,
    id: u32,
    extra: LPCVOID,
    size: u32,
) -> BOOL {
    let mut guard = tables().lock().unwrap();
    let Some(table) = guard.get_mut(&(table as usize)) else {
        return FALSE;
    };
    let Some(start) = table.extra_start(id) else {
        return FALSE;
    };
    if size > table.extra || (size != 0 && extra.is_null()) {
        return FALSE;
    }
    if size != 0 {
        copy(
            extra.cast::<u8>(),
            table.data.as_mut_ptr().add(start),
            size as usize,
        );
    }
    table.data[start + size as usize..start + table.extra as usize].fill(0);
    TRUE
}

pub unsafe extern "win64" fn StringTableStringFromId(table: HANDLE, id: u32) -> LPWSTR {
    let mut guard = tables().lock().unwrap();
    let Some(table) = guard.get_mut(&(table as usize)) else {
        return null_mut();
    };
    if !table.text_bytes.contains_key(&id) {
        *table.empty = 0;
        return table.empty.as_mut();
    }
    table.data.as_mut_ptr().add(id as usize + 4).cast()
}

pub unsafe extern "win64" fn StringTableStringFromIdEx(
    table: HANDLE,
    id: u32,
    buffer: LPWSTR,
    buffer_bytes: *mut u32,
) -> BOOL {
    if buffer_bytes.is_null() {
        return FALSE;
    }
    let guard = tables().lock().unwrap();
    let Some((table, bytes)) = guard
        .get(&(table as usize))
        .and_then(|t| t.text_bytes.get(&id).map(|&bytes| (t, bytes)))
    else {
        buffer_bytes.write_unaligned(0);
        return FALSE;
    };
    let fits = !buffer.is_null() && buffer_bytes.read_unaligned() >= bytes;
    if fits {
        copy(
            table.data.as_ptr().add(id as usize + 4),
            buffer.cast(),
            bytes as usize,
        );
    }
    buffer_bytes.write_unaligned(bytes);
    fits as BOOL
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::strings::{from_wide, to_wide_z};

    #[test]
    fn ids_are_offsets_and_copies_keep_their_own_arena() {
        unsafe {
            let table = StringTableInitializeEx(3, 0);
            let header = table.cast::<Header>();
            assert_eq!(header.read_unaligned().next, 509 * 4);
            assert_eq!(header.read_unaligned().locale, GetThreadLocale());
            assert_eq!(header.read_unaligned().extra, 3);
            let key = to_wide_z("Élan");
            let id = StringTableAddString(table, key.as_ptr(), 0);
            assert_eq!(id, FIRST_ID);
            assert_eq!(
                StringTableStringFromId(table, id) as usize,
                header.read_unaligned().data + id as usize + 4
            );
            assert_eq!(from_wide(StringTableStringFromId(table, id)), "élan");
            assert_eq!(
                StringTableLookUpString(table, key.as_ptr(), CASE_SENSITIVE),
                END
            );
            let mixed = StringTableAddString(table, key.as_ptr(), CASE_SENSITIVE);
            assert_eq!(mixed, id + 4 + 10 + 3);
            assert_eq!(from_wide(StringTableStringFromId(table, mixed)), "Élan");
            assert_eq!(StringTableLookUpString(table, key.as_ptr(), 0), id);
            let copy = pSetupStringTableDuplicate(table);
            assert_ne!(copy, table);
            assert_ne!(
                copy.cast::<Header>().read_unaligned().data,
                header.read_unaligned().data
            );
            StringTableDestroy(table);
            assert!(StringTableDuplicate(table).is_null());
            assert_eq!(StringTableLookUpString(table, key.as_ptr(), 0), END);
            assert_eq!(pSetupStringTableLookUpString(copy, key.as_ptr(), 1), mixed);
            assert_eq!(from_wide(StringTableStringFromId(copy, id)), "élan");
            pSetupStringTableDestroy(copy);
        }
    }

    #[test]
    fn extra_data_is_bounded_and_readding_does_not_overwrite() {
        unsafe {
            let table = pSetupStringTableInitializeEx(4, 0);
            let key = to_wide_z("UILEVEL");
            let data = [1u8, 2, 3, 4];
            let id = pSetupStringTableAddStringEx(table, key.as_ptr(), 5, data.as_ptr().cast(), 4);
            assert_ne!(id, END);
            assert_eq!(pSetupStringTableAddString(table, key.as_ptr(), 1), id);
            let mut out = [0x55u8; 8];
            let dst = out.as_mut_ptr().add(1).cast();
            assert_eq!(
                pSetupStringTableLookUpStringEx(table, key.as_ptr(), 1, dst, 2),
                id
            );
            assert_eq!(out, [0x55, 1, 2, 0x55, 0x55, 0x55, 0x55, 0x55]);
            assert_eq!(StringTableGetExtraData(table, id, dst, 3), FALSE);
            assert_eq!(StringTableGetExtraData(table, id + 1, dst, 4), FALSE);
            assert_eq!(
                StringTableSetExtraData(table, id, data.as_ptr().cast(), 5),
                FALSE
            );
            assert_eq!(pSetupStringTableGetExtraData(table, id, dst, 7), TRUE);
            assert_eq!(out, [0x55, 1, 2, 3, 4, 0x55, 0x55, 0x55]);
            let copy = StringTableDuplicate(table);
            assert_eq!(
                pSetupStringTableSetExtraData(table, id, data.as_ptr().add(2).cast(), 2),
                TRUE
            );
            assert_eq!(StringTableGetExtraData(table, id, dst, 4), TRUE);
            assert_eq!(&out[1..5], &[3, 4, 0, 0]);
            assert_eq!(StringTableGetExtraData(copy, id, dst, 4), TRUE);
            assert_eq!(&out[1..5], &data);
            StringTableDestroy(table);
            StringTableDestroy(copy);
        }
    }

    #[test]
    fn string_from_id_ex_counts_bytes_and_handles_odd_addresses() {
        unsafe {
            let table = pSetupStringTableInitialize();
            let mut raw = [0x77u8; 7];
            let src = raw.as_mut_ptr().add(1).cast::<u16>();
            src.write_unaligned(0xd800);
            src.add(1).write_unaligned(0);
            let id = StringTableAddString(table, src, 0);
            let mut count = [0xa5u8; 6];
            let bytes = count.as_mut_ptr().add(1).cast::<u32>();
            let mut output = [0xccu8; 6];
            let buf = output.as_mut_ptr().add(1).cast::<u16>();
            bytes.write_unaligned(3);
            assert_eq!(StringTableStringFromIdEx(table, id, buf, bytes), FALSE);
            assert_eq!(bytes.read_unaligned(), 4);
            assert_eq!(output, [0xccu8; 6]);
            assert_eq!(StringTableStringFromIdEx(table, id, buf, bytes), TRUE);
            assert_eq!(output, [0xcc, 0, 0xd8, 0, 0, 0xcc]);
            assert_eq!(StringTableStringFromIdEx(table, id + 1, buf, bytes), FALSE);
            assert_eq!(count, [0xa5, 0, 0, 0, 0, 0xa5]);
            assert_eq!(StringTableStringFromId(table, END).read_unaligned(), 0);
            assert_eq!(StringTableAddString(table, std::ptr::null(), 0), END);
            StringTableDestroy(table);
            assert!(StringTableStringFromId(table, id).is_null());
        }
    }

    #[test]
    fn collisions_survive_growth_and_trim_and_sizes_cannot_wrap() {
        unsafe {
            let table = StringTableInitialize();
            let one = to_wide_z("abc");
            let two = to_wide_z("cab");
            let first = StringTableAddString(table, one.as_ptr(), 0);
            let second = StringTableAddString(table, two.as_ptr(), 0);
            assert_ne!(first, second);
            let long = to_wide_z(&"Ω".repeat(15000));
            let last = StringTableAddString(table, long.as_ptr(), 0);
            assert_ne!(last, END);
            let before = table.cast::<Header>().read_unaligned().allocated;
            StringTableTrim(table);
            assert!(table.cast::<Header>().read_unaligned().allocated < before);
            assert_eq!(StringTableLookUpString(table, two.as_ptr(), 0), second);
            assert_eq!(StringTableLookUpString(table, one.as_ptr(), 0), first);
            assert_eq!(StringTableLookUpString(table, long.as_ptr(), 0), last);
            let after = StringTableAddString(table, to_wide_z("abcde").as_ptr(), 0);
            assert!(after > last && after < END);
            StringTableDestroy(table);

            let overflow = StringTableInitializeEx(u32::MAX, 0);
            assert_eq!(StringTableAddString(overflow, one.as_ptr(), 0), END);
            assert_eq!(overflow.cast::<Header>().read_unaligned().next, FIRST_ID);
            StringTableDestroy(overflow);
        }
    }

    #[test]
    fn growing_an_arena_preserves_input_borrowed_from_an_earlier_entry() {
        unsafe {
            let table = StringTableInitializeEx(8, 0);
            let name = to_wide_z("data");
            let old = StringTableAddString(table, name.as_ptr(), CASE_SENSITIVE);
            let input = StringTableStringFromId(table, old);
            let large = to_wide_z(&"x".repeat(20_000));
            let new = StringTableAddStringEx(table, large.as_ptr(), 0, input.cast(), 6);
            assert_ne!(new, END);
            assert_eq!(
                StringTableLookUpString(table, name.as_ptr(), CASE_SENSITIVE),
                old
            );
            let mut copied = [0xffu8; 8];
            assert_eq!(
                StringTableGetExtraData(table, new, copied.as_mut_ptr().cast(), 8),
                TRUE
            );
            assert_eq!(copied, [b'd', 0, b'a', 0, b't', 0, 0, 0]);
            StringTableDestroy(table);
        }
    }

    #[test]
    fn private_names_share_the_canonical_handlers_and_argument_widths() {
        let _: unsafe extern "win64" fn(HANDLE, LPCWSTR, u32, LPVOID, u32) -> u32 =
            pSetupStringTableLookUpStringEx;
        let _: unsafe extern "win64" fn(HANDLE, LPCWSTR, u32, LPCVOID, u32) -> u32 =
            pSetupStringTableAddStringEx;
        for name in [
            "StringTableInitialize",
            "StringTableInitializeEx",
            "StringTableAddString",
            "StringTableAddStringEx",
            "StringTableLookUpString",
            "StringTableLookUpStringEx",
            "StringTableGetExtraData",
            "StringTableSetExtraData",
            "StringTableDuplicate",
            "StringTableDestroy",
        ] {
            let target = crate::lookup("setupapi.dll", name).unwrap();
            assert_eq!(
                crate::lookup("setupapi.dll", &format!("pSetup{name}")),
                Some(target),
                "{name}"
            );
        }
    }
}
