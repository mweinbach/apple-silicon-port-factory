//! DPA stream format and callback protocol from Wine 12.0-rc2
//! dlls/comctl32/dpa.c and include/commctrl.h.
//! Copyright 1998 Eric Kohl, 1998 Juergen Schmied, 2000 Eric Kohl for CodeWeavers.
//! LGPL-2.1-or-later.

use super::super::comctl32_v6::{DPA_Create, DPA_Destroy, DPA_GetPtr, DPA_Grow, DPA_SetPtr};
use crate::types::*;
use std::ffi::c_void;
use std::ptr::null_mut;

const HEADER_SIZE: u32 = std::mem::size_of::<[u32; 3]>() as u32;
const MAX_ITEMS: u32 = u32::MAX / 2 / std::mem::size_of::<*mut c_void>() as u32;
const STG_E_MEDIUMFULL: HRESULT = 0x8003_0070u32 as i32;

#[repr(C)]
struct StreamInfo {
    index: i32,
    item: *mut c_void,
}
const _: () = assert!(std::mem::size_of::<StreamInfo>() == 16);

// The stream and callback can both be guest implementations. Keep the native DPA
// unborrowed while calling either of them.
pub(super) struct Stream(pub(super) *mut c_void);

impl Stream {
    unsafe fn call(&self, slot: usize, args: &[u64]) -> Result<(), HRESULT> {
        let readable = |ptr: *const c_void| {
            crate::kernel32::memory::IsBadReadPtr(ptr, std::mem::size_of::<usize>()) == FALSE
        };
        if !readable(self.0) {
            return Err(E_NOINTERFACE);
        }
        let table = self.0.cast::<*const usize>().read_unaligned();
        if table.is_null() || !readable(table.wrapping_add(slot).cast()) {
            return Err(E_NOINTERFACE);
        }
        match crate::com::com_call_slot_raw(self.0, slot, args) {
            Some(hr) if hr as HRESULT == S_OK => Ok(()),
            Some(hr) => Err(hr as HRESULT),
            None => Err(E_NOINTERFACE),
        }
    }

    pub(super) unsafe fn read_exact(&self, bytes: &mut [u8]) -> Option<()> {
        let size = u32::try_from(bytes.len()).ok()?;
        let mut read = 0u32;
        self.call(
            3,
            &[
                bytes.as_mut_ptr() as u64,
                size as u64,
                &mut read as *mut u32 as u64,
            ],
        )
        .ok()?;
        (read == size).then_some(())
    }

    pub(super) unsafe fn write_all(&self, bytes: &[u8]) -> Option<()> {
        let size = u32::try_from(bytes.len()).ok()?;
        let mut written = 0u32;
        self.call(
            4,
            &[
                bytes.as_ptr() as u64,
                size as u64,
                &mut written as *mut u32 as u64,
            ],
        )
        .ok()?;
        (written == size).then_some(())
    }

    pub(super) unsafe fn position(&self) -> Result<u64, HRESULT> {
        let mut pos = 0u64;
        self.call(5, &[0, 1, &mut pos as *mut u64 as u64])?;
        Ok(pos)
    }

    pub(super) unsafe fn seek(&self, pos: u64) -> Result<(), HRESULT> {
        self.call(5, &[pos, 0, 0])
    }

    unsafe fn write_header(&self, size: u32, count: u32) -> Result<(), HRESULT> {
        let header = [size, 1, count];
        let mut written = 0u32;
        self.call(
            4,
            &[
                header.as_ptr() as u64,
                HEADER_SIZE as u64,
                &mut written as *mut u32 as u64,
            ],
        )?;
        if written == HEADER_SIZE {
            Ok(())
        } else {
            Err(STG_E_MEDIUMFULL)
        }
    }

    unsafe fn callback(&self, proc: usize, info: &mut StreamInfo, data: *mut c_void) -> HRESULT {
        crate::call_guest8(
            proc,
            info as *mut StreamInfo as u64,
            self.0 as u64,
            data as u64,
            0,
            0,
            0,
            0,
            0,
        ) as HRESULT
    }

    unsafe fn load(
        &self,
        out: *mut *mut c_void,
        proc: usize,
        data: *mut c_void,
    ) -> Result<(), HRESULT> {
        let start = self.position()?;
        let mut header = [0u32; 3];
        let mut read = 0u32;
        self.call(
            3,
            &[
                header.as_mut_ptr() as u64,
                HEADER_SIZE as u64,
                &mut read as *mut u32 as u64,
            ],
        )?;
        let [size, version, count] = header;
        if read < HEADER_SIZE || size < HEADER_SIZE || version != 1 {
            let _ = self.seek(start);
            return Err(E_FAIL);
        }
        if count > MAX_ITEMS {
            return Err(E_OUTOFMEMORY);
        }
        // The common DPA allocator also enforces the runtime's allocation limit.
        let array = DPA_Create(count as i32);
        if array.is_null() || DPA_Grow(array, count as i32) == FALSE {
            DPA_Destroy(array);
            return Err(E_OUTOFMEMORY);
        }
        for index in 0..count as i32 {
            let mut info = StreamInfo {
                index,
                item: null_mut(),
            };
            if self.callback(proc, &mut info, data) != S_OK {
                out.write_unaligned(array);
                return Err(S_FALSE);
            }
            if DPA_SetPtr(array, index, info.item) == FALSE {
                DPA_Destroy(array);
                return Err(E_OUTOFMEMORY);
            }
        }
        out.write_unaligned(array);
        Ok(())
    }

    unsafe fn save(
        &self,
        array: *mut c_void,
        proc: usize,
        data: *mut c_void,
    ) -> Result<(), HRESULT> {
        // DPA_GetPtrCount is a macro over the first signed DWORD of an HDPA.
        // Take a snapshot before calling guest code that could resize the array.
        let count = array.cast::<i32>().read_unaligned();
        if count < 0 || count as u32 > MAX_ITEMS {
            return Err(E_INVALIDARG);
        }
        let mut items = Vec::new();
        items
            .try_reserve_exact(count as usize)
            .map_err(|_| E_OUTOFMEMORY)?;
        for i in 0..count {
            items.push(DPA_GetPtr(array, i as isize));
        }
        let start = self.position()?;
        if let Err(hr) = self.write_header(HEADER_SIZE, 0) {
            let _ = self.seek(start);
            return Err(hr);
        }
        if items.is_empty() {
            return Ok(());
        }

        let mut completed = 0;
        for item in items {
            let mut info = StreamInfo {
                index: completed,
                item,
            };
            if self.callback(proc, &mut info, data) != S_OK {
                break;
            }
            completed += 1;
        }
        let end = self.position()?;
        let size = end
            .checked_sub(start)
            .and_then(|n| u32::try_from(n).ok())
            .filter(|&n| n >= HEADER_SIZE)
            .ok_or(E_FAIL)?;
        self.seek(start)?;
        let update = self.write_header(size, completed as u32);
        let restore = self.seek(end);
        update?;
        restore?;
        if completed == count {
            Ok(())
        } else {
            Err(S_FALSE)
        }
    }
}

pub unsafe extern "win64" fn DPA_LoadStream(
    out: *mut *mut c_void,
    proc: usize,
    stream: *mut c_void,
    data: *mut c_void,
) -> HRESULT {
    if out.is_null() || proc == 0 || stream.is_null() {
        return E_INVALIDARG;
    }
    out.write_unaligned(null_mut());
    Stream(stream).load(out, proc, data).err().unwrap_or(S_OK)
}

pub unsafe extern "win64" fn DPA_SaveStream(
    array: *mut c_void,
    proc: usize,
    stream: *mut c_void,
    data: *mut c_void,
) -> HRESULT {
    if array.is_null() || proc == 0 || stream.is_null() {
        return E_INVALIDARG;
    }
    Stream(stream).save(array, proc, data).err().unwrap_or(S_OK)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::shlwapi::SHCreateMemStream;

    unsafe extern "win64" fn write_item(
        info: *mut StreamInfo,
        stream: *mut c_void,
        stop_at: usize,
    ) -> HRESULT {
        let index = std::ptr::addr_of!((*info).index).read_unaligned();
        if index as usize == stop_at {
            return E_FAIL;
        }
        let item = std::ptr::addr_of!((*info).item).read_unaligned() as u64;
        Stream(stream)
            .call(4, &[&item as *const u64 as u64, 8, 0])
            .err()
            .unwrap_or(S_OK)
    }

    unsafe extern "win64" fn read_item(
        info: *mut StreamInfo,
        stream: *mut c_void,
        stop_at: usize,
    ) -> HRESULT {
        let index = std::ptr::addr_of!((*info).index).read_unaligned();
        if index as usize == stop_at {
            return E_FAIL;
        }
        let out = std::ptr::addr_of_mut!((*info).item);
        Stream(stream)
            .call(3, &[out as u64, 8, 0])
            .err()
            .unwrap_or(S_OK)
    }

    fn callback(fn_ptr: *const ()) -> usize {
        crate::register_native_va(fn_ptr as u64, fn_ptr as usize);
        fn_ptr as usize
    }

    #[test]
    fn dpa_stream_preserves_offset_pointers_and_partial_results() {
        unsafe {
            let save = callback(write_item as *const ());
            let load = callback(read_item as *const ());
            let array = DPA_Create(0);
            let items = [0usize, 0x1234_5678_9abcusize, 73];
            for (i, &item) in items.iter().enumerate() {
                assert_eq!(DPA_SetPtr(array, i as i32, item as *mut c_void), TRUE);
            }
            for (save_limit, load_limit) in [(3, 3), (2, 3), (3, 1), (0, 3)] {
                let prefix = [0x5a_u8; 5];
                let stream = Stream(SHCreateMemStream(prefix.as_ptr(), 5));
                assert!(!stream.0.is_null());
                stream.seek(5).unwrap();
                let hr = DPA_SaveStream(array, save, stream.0, save_limit as *mut c_void);
                assert_eq!(hr, if save_limit == 3 { S_OK } else { S_FALSE });
                let end = 5 + 12 + 8 * save_limit;
                assert_eq!(stream.position(), Ok(end as u64));
                stream.seek(0).unwrap();
                let mut raw = [0u8; 17];
                stream.call(3, &[raw.as_mut_ptr() as u64, 17, 0]).unwrap();
                assert_eq!(&raw[..5], &prefix);
                let header = raw.as_ptr().add(5).cast::<[u32; 3]>().read_unaligned();
                assert_eq!(header, [(end - 5) as u32, 1, save_limit as u32]);
                stream.seek(5).unwrap();
                let mut out_bytes = [0x81u8; 10];
                let out = out_bytes.as_mut_ptr().add(1).cast::<*mut c_void>();
                let hr = DPA_LoadStream(out, load, stream.0, load_limit as *mut c_void);
                assert_eq!(
                    hr,
                    if load_limit < save_limit {
                        S_FALSE
                    } else {
                        S_OK
                    }
                );
                assert_eq!((out_bytes[0], out_bytes[9]), (0x81, 0x81));
                let loaded = out.read_unaligned();
                assert!(!loaded.is_null());
                let count = save_limit.min(load_limit);
                assert_eq!(loaded.cast::<i32>().read_unaligned(), count);
                for i in 0..count {
                    assert_eq!(DPA_GetPtr(loaded, i as isize) as usize, items[i as usize]);
                }
                assert_eq!(stream.position(), Ok((17 + count * 8) as u64));
                assert_eq!(DPA_Destroy(loaded), TRUE);
                assert_eq!(crate::com::com_call_release(stream.0), 0);
            }
            assert_eq!(DPA_Destroy(array), TRUE);
        }
    }

    #[test]
    fn dpa_stream_rejects_invalid_headers_and_handles_empty_arrays() {
        unsafe {
            let load = callback(read_item as *const ());
            let save = callback(write_item as *const ());
            let array = DPA_Create(0);
            let stream = Stream(SHCreateMemStream(std::ptr::null(), 0));
            let mut loaded = array;
            assert_eq!(
                DPA_LoadStream(&mut loaded, 0, stream.0, null_mut()),
                E_INVALIDARG
            );
            assert_eq!(loaded, array);
            assert_eq!(DPA_SaveStream(array, 0, stream.0, null_mut()), E_INVALIDARG);
            assert_eq!(DPA_SaveStream(array, save, stream.0, null_mut()), S_OK);
            assert_eq!(stream.position(), Ok(12));
            stream.seek(0).unwrap();
            assert_eq!(
                DPA_LoadStream(&mut loaded, load, stream.0, null_mut()),
                S_OK
            );
            assert_ne!(loaded, array);
            assert_eq!(loaded.cast::<i32>().read_unaligned(), 0);
            assert_eq!(DPA_Destroy(loaded), TRUE);
            assert_eq!(DPA_Destroy(array), TRUE);
            assert_eq!(crate::com::com_call_release(stream.0), 0);

            for (header, hr, offset) in [
                ([11u32, 1, 0], E_FAIL, 0),
                ([12, 2, 0], E_FAIL, 0),
                ([12, 1, MAX_ITEMS + 1], E_OUTOFMEMORY, 12),
                ([12, 1, MAX_ITEMS], E_OUTOFMEMORY, 12),
            ] {
                let stream = Stream(SHCreateMemStream(header.as_ptr().cast(), 12));
                let mut out = std::ptr::dangling_mut::<u8>().cast();
                assert_eq!(DPA_LoadStream(&mut out, load, stream.0, null_mut()), hr);
                assert!(out.is_null());
                assert_eq!(stream.position(), Ok(offset));
                assert_eq!(crate::com::com_call_release(stream.0), 0);
            }
            // A short read from this IStream returns S_FALSE directly.
            let short = Stream(SHCreateMemStream([0u8; 11].as_ptr(), 11));
            assert_eq!(
                DPA_LoadStream(&mut loaded, load, short.0, null_mut()),
                S_FALSE
            );
            assert!(loaded.is_null());
            assert_eq!(short.position(), Ok(11));
            assert_eq!(crate::com::com_call_release(short.0), 0);
        }
    }
}
