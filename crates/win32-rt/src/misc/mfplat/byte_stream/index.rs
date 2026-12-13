//! The index is a suffix of its content stream. Only the index view is
//! closed by IMFByteStream::Close. The original stream remains usable.

use super::*;
use crate::misc::mferror::{MF_E_BYTESTREAM_NOT_SEEKABLE, MF_E_UNEXPECTED};

pub(super) struct Window {
    parent: ComPtr,
    base: u64,
    pub limit: u64,
    ranges: Option<RangeMap>,
}

// Logical stream offsets and their corresponding file offsets. A fragmented
// ASF media object spans packet headers, padding and possibly other streams.
// Retain these spans so reads fetch the requested bytes from the original
// IMFByteStream instead of duplicating every payload while parsing the file.
struct RangeMap {
    offsets: Vec<(u64, u64)>,
    size: u64,
}

pub(in crate::misc) struct Reader {
    window: Window,
    pub length: u64,
}

impl Reader {
    pub(in crate::misc) unsafe fn open(stream: *mut c_void) -> Result<Self, HRESULT> {
        let window = Window {
            parent: ComPtr::retain(stream).ok_or(E_POINTER)?,
            base: 0,
            limit: i64::MAX as u64,
            ranges: None,
        };
        let caps = window.capabilities()?;
        if caps & CAN_SEEK == 0 {
            return Err(MF_E_BYTESTREAM_NOT_SEEKABLE);
        }
        if caps & CAN_READ == 0 {
            return Err(crate::misc::mferror::MF_E_UNSUPPORTED_BYTESTREAM_TYPE);
        }
        let length = window.len()?;
        if length > window.limit {
            return Err(E_INVALIDARG);
        }
        Ok(Self { window, length })
    }

    pub(in crate::misc) unsafe fn read(
        &self,
        mut offset: u64,
        mut data: &mut [u8],
    ) -> Result<(), HRESULT> {
        use crate::misc::mferror::MF_E_INVALID_FILE_FORMAT;
        if offset
            .checked_add(data.len() as u64)
            .is_none_or(|n| n > self.length)
        {
            return Err(MF_E_INVALID_FILE_FORMAT);
        }
        while !data.is_empty() {
            let size = data.len().min(u32::MAX as usize) as u32;
            let n = self
                .window
                .transfer(offset, false, data.as_mut_ptr(), size)?;
            if n == 0 || n > size {
                return Err(MF_E_INVALID_FILE_FORMAT);
            }
            offset += u64::from(n);
            data = &mut data[n as usize..];
        }
        Ok(())
    }

    pub(in crate::misc) unsafe fn payload_stream(
        mut self,
        spans: Vec<(u64, u64)>,
    ) -> Result<ComPtr, HRESULT> {
        let mut size = 0u64;
        let mut offsets = spans;
        for (position, length) in &mut offsets {
            let end = position.checked_add(*length).ok_or(E_INVALIDARG)?;
            if *length == 0 || end > self.length {
                return Err(E_INVALIDARG);
            }
            let physical = *position;
            *position = size;
            size = size.checked_add(*length).ok_or(E_INVALIDARG)?;
            *length = physical;
        }
        if size > self.length {
            return Err(E_INVALIDARG);
        }
        self.window.ranges = Some(RangeMap { offsets, size });
        crate::misc::mf::receive_com(|out| create(Source::Index(self.window), null(), None, out))
    }
}

impl Window {
    unsafe fn native(&self) -> Result<Option<&ByteStream>, HRESULT> {
        let object = self.parent.as_ptr();
        if object.cast::<*const usize>().read_unaligned() == stream_vtable().as_ptr() {
            ByteStream::from_stream(object).map(Some)
        } else {
            Ok(None)
        }
    }

    pub(super) unsafe fn capabilities(&self) -> Result<u32, HRESULT> {
        let mut caps = 0;
        check(com_call_slot(
            self.parent.as_ptr(),
            3,
            addr_of_mut!(caps) as u64,
            0,
            0,
        ))?;
        Ok(if self.ranges.is_some() {
            caps & !CAN_WRITE
        } else {
            caps
        })
    }

    pub(super) unsafe fn len(&self) -> Result<u64, HRESULT> {
        if let Some(map) = &self.ranges {
            return Ok(map.size);
        }
        let mut length = 0u64;
        check(com_call_slot(
            self.parent.as_ptr(),
            4,
            addr_of_mut!(length) as u64,
            0,
            0,
        ))?;
        length.checked_sub(self.base).ok_or(MF_E_UNEXPECTED)
    }

    pub(super) unsafe fn set_len(&self, len: u64) -> Result<(), HRESULT> {
        if self.ranges.is_some() {
            return Err(MF_E_INVALIDREQUEST);
        }
        if len > self.limit {
            return Err(E_INVALIDARG);
        }
        check(com_call_slot(
            self.parent.as_ptr(),
            5,
            self.base + len,
            0,
            0,
        ))
    }

    pub(super) unsafe fn flush(&self) -> Result<(), HRESULT> {
        check(com_call_slot(self.parent.as_ptr(), 16, 0, 0, 0))
    }

    pub(super) unsafe fn transfer(
        &self,
        position: u64,
        write: bool,
        data: *mut u8,
        size: u32,
    ) -> Result<u32, HRESULT> {
        if let Some(map) = &self.ranges {
            if write {
                return Err(MF_E_INVALIDREQUEST);
            }
            let mut copied = 0u32;
            let mut pos = position;
            while copied < size && pos < map.size {
                let next = map.offsets.partition_point(|(logical, _)| *logical <= pos);
                let (logical, physical) = map.offsets[next - 1];
                let end = map.offsets.get(next).map_or(map.size, |e| e.0);
                let want = u64::from(size - copied).min(end - pos) as u32;
                let n = self.at(
                    physical + (pos - logical),
                    false,
                    data.add(copied as usize),
                    want,
                )?;
                if n == 0 || n > want {
                    return Err(E_FAIL);
                }
                copied += n;
                pos += u64::from(n);
            }
            return Ok(copied);
        }
        // Source::transfer already checked the entire range against limit.
        self.at(self.base + position, write, data, size)
    }

    unsafe fn at(
        &self,
        absolute: u64,
        write: bool,
        data: *mut u8,
        size: u32,
    ) -> Result<u32, HRESULT> {
        if let Some(native) = self.native()? {
            // Serialize against other users of our content stream without
            // moving its logical cursor or holding any locks across IStream.
            return native.with_cursor(None, |src, _| src.transfer(absolute, write, data, size));
        }
        // IMFByteStream has no positional read. On foreign implementations
        // save and restore the physical cursor even after a failed transfer.
        let parent = self.parent.as_ptr();
        let mut saved = 0u64;
        check(com_call_slot(parent, 6, addr_of_mut!(saved) as u64, 0, 0))?;
        check(com_call_slot(parent, 7, absolute, 0, 0))?;
        let mut done = 0u32;
        let hr = com_call_slot(
            parent,
            if write { 12 } else { 9 },
            data as u64,
            size as u64,
            addr_of_mut!(done) as u64,
        );
        let restore = com_call_slot(parent, 7, saved, 0, 0);
        check(hr)?;
        check(restore)?;
        if done > size {
            return Err(E_FAIL);
        }
        Ok(done)
    }
}

pub(in crate::misc) unsafe fn create_index(
    parent: *mut c_void,
    base: u64,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    out.write_unaligned(null_mut());
    let Some(parent) = ComPtr::retain(parent) else {
        return E_POINTER;
    };
    let result = (|| {
        let mut window = Window {
            parent,
            base,
            limit: 0,
            ranges: None,
        };
        let limit = match window.native()? {
            Some(stream) => stream.snapshot()?.0.limit(),
            None => i64::MAX as u64,
        };
        window.limit = limit.checked_sub(base).ok_or(MF_E_UNEXPECTED)?;
        if window.capabilities()? & CAN_SEEK == 0 {
            return Err(MF_E_BYTESTREAM_NOT_SEEKABLE);
        }
        // A position immediately after the data object is valid when a
        // caller wants to append the first index to a writable ASF stream.
        window.len()?;
        Ok(window)
    })();
    match result {
        Ok(window) => create(Source::Index(window), null(), None, out),
        Err(hr) => hr,
    }
}
