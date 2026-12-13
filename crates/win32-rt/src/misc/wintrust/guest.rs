//! Checked, unaligned accesses to caller-owned WinTrust records. Staging
//! matters for a 4 KiB guest page sharing a protected host page.

use crate::kernel32::memory::{guest_io_accessible, read_guest_io_bytes, write_guest_io_bytes};
use crate::types::err;
use std::ffi::c_void;

pub(in crate::misc) type Result<T> = std::result::Result<T, u32>;
pub(in crate::misc) const INVALID: u32 = err::ERROR_INVALID_PARAMETER;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::misc) struct Guest(pub usize);

impl Guest {
    pub fn new<T>(p: *const T) -> Self {
        Self(p as usize)
    }

    pub fn ptr(self) -> *mut c_void {
        self.0 as *mut c_void
    }

    pub fn add(self, offset: usize) -> Result<Self> {
        if self.0 == 0 {
            return Err(INVALID);
        }
        Ok(Self(self.0.checked_add(offset).ok_or(INVALID)?))
    }

    pub fn span(self, len: usize, write: bool) -> Result<()> {
        if !guest_io_accessible(self.0, len, write)
            || (len != 0 && unsafe { crate::heap::size(self.ptr()) }.is_some_and(|size| size < len))
        {
            Err(INVALID)
        } else {
            Ok(())
        }
    }

    pub unsafe fn read<const N: usize>(self, offset: usize) -> Result<[u8; N]> {
        let mut bytes = [0; N];
        self.span(offset.checked_add(N).ok_or(INVALID)?, false)?;
        read_guest_io_bytes(self.add(offset)?.ptr().cast(), &mut bytes).map_err(|_| INVALID)?;
        Ok(bytes)
    }

    pub unsafe fn bytes(self, len: usize, max: usize) -> Result<Vec<u8>> {
        if len > max {
            return Err(INVALID);
        }
        self.span(len, false)?;
        let mut bytes = vec![0; len];
        read_guest_io_bytes(self.ptr().cast(), &mut bytes).map_err(|_| INVALID)?;
        Ok(bytes)
    }

    pub unsafe fn u32(self, offset: usize) -> Result<u32> {
        Ok(u32::from_le_bytes(self.read(offset)?))
    }

    pub unsafe fn pointer(self, offset: usize) -> Result<Self> {
        Ok(Self(usize::from_le_bytes(self.read(offset)?)))
    }

    pub unsafe fn wide(self) -> Result<String> {
        if self.0 == 0 {
            return Err(INVALID);
        }
        super::guest_wide_string(self.ptr().cast()).map_err(|_| INVALID)
    }

    pub unsafe fn ascii(self, limit: usize) -> Result<String> {
        let mut text = String::new();
        for i in 0..limit {
            match self.read::<1>(i)?[0] {
                0 => return Ok(text),
                b @ 0x20..=0x7e => text.push(b as char),
                _ => return Err(INVALID),
            }
        }
        Err(INVALID)
    }

    pub unsafe fn write(self, offset: usize, bytes: &[u8]) -> Result<()> {
        self.span(offset.checked_add(bytes.len()).ok_or(INVALID)?, true)?;
        write_guest_io_bytes(self.add(offset)?.ptr().cast(), bytes).map_err(|_| INVALID)
    }

    pub unsafe fn put_u32(self, offset: usize, value: u32) -> Result<()> {
        self.write(offset, &value.to_le_bytes())
    }

    pub unsafe fn put_ptr(self, offset: usize, value: Guest) -> Result<()> {
        self.write(offset, &value.0.to_le_bytes())
    }
}

pub(super) fn boolean(result: Result<()>) -> i32 {
    match result {
        Ok(()) => 1,
        Err(error) => {
            crate::teb::set_last_error(error);
            0
        }
    }
}
