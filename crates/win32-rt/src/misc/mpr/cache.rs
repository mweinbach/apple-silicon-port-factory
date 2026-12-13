//! Legacy WNet byte cache. ABI and status behavior from Wine 12.0-rc2
//! include/winnetwk.h and dlls/mpr/pwcache.c (Copyright 1999 Ulrich
//! Weigand, 2003, 2004 Mike McCormack for CodeWeavers, LGPL-2.1-or-later).
//! Only bytes explicitly passed by this guest process exist here. Never
//! read host stores, write a registry value, persist, log, or authenticate.

use super::*;
use crate::kernel32::threadpool::valid_callback;
use crate::misc::mswsock::storage::{readable, writable};
use std::sync::{Arc, LazyLock};

const WN_ACCESS_DENIED: DWORD = 5;
const HEADER: usize = 8; // offsetof(PASSWORD_CACHE_ENTRY, abResource)

struct Entry(Vec<u8>);

impl Drop for Entry {
    fn drop(&mut self) {
        for byte in &mut self.0 {
            unsafe {
                std::ptr::write_volatile(byte, 0);
            }
        }
        std::sync::atomic::compiler_fence(std::sync::atomic::Ordering::SeqCst);
    }
}

impl Entry {
    fn kind(&self) -> u8 {
        self.0[7]
    }
    fn resource(&self) -> &[u8] {
        let len = u16::from_ne_bytes([self.0[2], self.0[3]]) as usize;
        &self.0[HEADER..HEADER + len]
    }
    fn data(&self) -> &[u8] {
        &self.0[HEADER + self.resource().len()..]
    }
    fn matches(&self, kind: u8, name: &[u8]) -> bool {
        self.kind() == kind && self.resource() == name
    }
}

static ENTRIES: LazyLock<Mutex<Vec<Arc<Entry>>>> = LazyLock::new(Default::default);

unsafe fn bytes<'a>(p: LPCSTR, n: WORD) -> Result<&'a [u8], DWORD> {
    if n == 0 {
        return Ok(&[]);
    }
    readable(p, n.into()).map_err(|_| WN_BAD_POINTER)?;
    Ok(std::slice::from_raw_parts(p, n as usize))
}

pub unsafe extern "win64" fn WNetCachePassword(
    name: LPCSTR,
    name_size: WORD,
    value: LPCSTR,
    value_size: WORD,
    kind: u8,
    _reserved: WORD,
) -> DWORD {
    let size = HEADER + name_size as usize + value_size as usize;
    if size > WORD::MAX as usize {
        return WN_BAD_VALUE;
    }
    let (Ok(name), Ok(value)) = (bytes(name, name_size), bytes(value, value_size)) else {
        return WN_BAD_POINTER;
    };
    let mut data = Vec::new();
    if data.try_reserve_exact(size).is_err() {
        return WN_OUT_OF_MEMORY;
    }
    data.extend_from_slice(&(size as WORD).to_ne_bytes());
    data.extend_from_slice(&name_size.to_ne_bytes());
    data.extend_from_slice(&value_size.to_ne_bytes());
    data.extend_from_slice(&[0, kind]);
    data.extend_from_slice(name);
    data.extend_from_slice(value);
    let entry = Arc::new(Entry(data));
    let mut entries = ENTRIES.lock().unwrap();
    if let Some(old) = entries.iter_mut().find(|old| old.matches(kind, name)) {
        *old = entry;
    } else {
        if entries.try_reserve(1).is_err() {
            return WN_OUT_OF_MEMORY;
        }
        entries.push(entry);
    }
    WN_SUCCESS
}

pub unsafe extern "win64" fn WNetRemoveCachedPassword(name: LPCSTR, size: WORD, kind: u8) -> DWORD {
    let Ok(name) = bytes(name, size) else {
        return WN_BAD_POINTER;
    };
    let mut entries = ENTRIES.lock().unwrap();
    let Some(position) = entries.iter().position(|row| row.matches(kind, name)) else {
        return WN_ACCESS_DENIED;
    };
    entries.remove(position);
    WN_SUCCESS
}

pub unsafe extern "win64" fn WNetGetCachedPassword(
    name: LPCSTR,
    name_size: WORD,
    output: LPSTR,
    size: *mut WORD,
    kind: u8,
) -> DWORD {
    if writable(size, 1).is_err() {
        return WN_BAD_POINTER;
    }
    let Ok(name) = bytes(name, name_size) else {
        return WN_BAD_POINTER;
    };
    let entry = ENTRIES
        .lock()
        .unwrap()
        .iter()
        .find(|row| row.matches(kind, name))
        .cloned();
    let Some(entry) = entry else {
        return WN_CANCEL;
    };
    let data = entry.data();
    let capacity = size.read_unaligned() as usize;
    if capacity < data.len() {
        size.write_unaligned(data.len() as WORD);
        return WN_CANCEL;
    }
    if !data.is_empty() {
        if writable(output, data.len()).is_err() {
            return WN_BAD_POINTER;
        }
        std::ptr::copy_nonoverlapping(data.as_ptr(), output, data.len());
    }
    size.write_unaligned(data.len() as WORD);
    WN_SUCCESS
}

pub unsafe extern "win64" fn WNetEnumCachedPasswords(
    prefix: LPCSTR,
    prefix_size: WORD,
    kind: u8,
    callback: usize,
    parameter: DWORD,
) -> DWORD {
    if !valid_callback(callback) {
        return WN_BAD_POINTER;
    }
    let Ok(prefix) = bytes(prefix, prefix_size) else {
        return WN_BAD_POINTER;
    };
    // Snapshot handles only. Callbacks can delete or replace their own
    // entries. Each receives an independent temporary copy for this call.
    let mut rows = Vec::new();
    {
        let entries = ENTRIES.lock().unwrap();
        if rows.try_reserve(entries.len()).is_err() {
            return WN_OUT_OF_MEMORY;
        }
        for (index, entry) in entries.iter().enumerate() {
            if entry.kind() == kind && entry.resource().starts_with(prefix) {
                rows.push((index as u8, entry.clone()));
            }
        }
    }
    for (index, entry) in rows {
        if !valid_callback(callback) {
            return WN_BAD_POINTER;
        }
        let mut copy = Entry(Vec::new());
        if copy.0.try_reserve_exact(entry.0.len()).is_err() {
            return WN_OUT_OF_MEMORY;
        }
        copy.0.extend_from_slice(&entry.0);
        copy.0[6] = index;
        if crate::call_guest8(
            callback,
            copy.0.as_mut_ptr() as u64,
            parameter.into(),
            0,
            0,
            0,
            0,
            0,
            0,
        ) as DWORD
            == 0
        {
            break;
        }
    }
    WN_SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::null;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static VISITS: AtomicUsize = AtomicUsize::new(0);
    const KEY: &[u8] = b"test\0key";
    const MARKER: &[u8] = &[0, 0x55, 0xaa];

    unsafe extern "win64" fn visit(entry: *mut u8, parameter: DWORD) -> BOOL {
        if parameter == 0x4567
            && entry.cast::<WORD>().read_unaligned() == 19
            && entry.add(2).cast::<WORD>().read_unaligned() == 8
            && entry.add(4).cast::<WORD>().read_unaligned() == 3
            && entry.add(7).read() == 254
            && std::slice::from_raw_parts(entry.add(8), 8) == KEY
            && std::slice::from_raw_parts(entry.add(16), 3) == MARKER
            && WNetRemoveCachedPassword(KEY.as_ptr(), 8, 254) == WN_SUCCESS
        {
            VISITS.fetch_add(1, Ordering::Relaxed);
        }
        TRUE
    }

    #[test]
    fn opaque_marker_is_counted_and_can_be_removed_inside_its_own_callback() {
        unsafe {
            let cb = visit as *const () as usize;
            VISITS.store(0, Ordering::Relaxed);
            assert_eq!(
                WNetCachePassword(KEY.as_ptr(), 8, null(), 1, 254, 0),
                WN_BAD_POINTER
            );
            assert_eq!(
                WNetCachePassword(KEY.as_ptr(), 8, null(), WORD::MAX, 254, 0),
                WN_BAD_VALUE
            );
            assert_eq!(
                WNetCachePassword(KEY.as_ptr(), 8, null(), 0, 254, 0),
                WN_SUCCESS
            );
            assert_eq!(
                WNetCachePassword(KEY.as_ptr(), 8, MARKER.as_ptr(), 3, 254, 0),
                WN_SUCCESS
            );
            let mut sizes = [0x5au8; 4];
            let size = sizes.as_mut_ptr().add(1).cast::<WORD>();
            size.write_unaligned(2);
            let mut bytes = [0x5a; 5];
            let out = bytes.as_mut_ptr().add(1);
            assert_eq!(
                WNetGetCachedPassword(KEY.as_ptr(), 8, out, size, 253),
                WN_CANCEL
            );
            assert_eq!(size.read_unaligned(), 2);
            assert_eq!(
                WNetGetCachedPassword(KEY.as_ptr(), 8, out, size, 254),
                WN_CANCEL
            );
            assert_eq!(size.read_unaligned(), 3);
            assert_eq!(bytes, [0x5a; 5]);
            assert_eq!(
                WNetGetCachedPassword(KEY.as_ptr(), 8, out, size, 254),
                WN_SUCCESS
            );
            assert_eq!(bytes, [0x5a, 0, 0x55, 0xaa, 0x5a]);
            assert_eq!(sizes, [0x5a, 3, 0, 0x5a]);
            assert_eq!(
                WNetEnumCachedPasswords(KEY.as_ptr(), 5, 254, 0, 0x4567),
                WN_BAD_POINTER
            );
            assert_eq!(
                WNetEnumCachedPasswords(KEY.as_ptr(), 5, 254, cb, 0x4567),
                WN_SUCCESS
            );
            assert_eq!(VISITS.load(Ordering::Relaxed), 1);
            assert_eq!(
                WNetRemoveCachedPassword(KEY.as_ptr(), 8, 254),
                WN_ACCESS_DENIED
            );
            assert_eq!(
                WNetGetCachedPassword(KEY.as_ptr(), 8, out, size, 254),
                WN_CANCEL
            );
        }
    }
}
