//! Read-only `mmap` helper for large trace files, with `std::fs::read` fallback for
//! empty, non-regular, or unmappable files.

use std::ffi::c_void;
use std::fs::File;
use std::io::{self, Read};
use std::ops::Deref;
use std::os::fd::AsRawFd;
use std::path::Path;

const PROT_READ: i32 = 0x01;
const MAP_PRIVATE: i32 = 0x0002;
const MADV_SEQUENTIAL: i32 = 2;

extern "C" {
    fn mmap(addr: *mut c_void, len: usize, prot: i32, flags: i32, fd: i32, offset: i64) -> *mut c_void;
    fn munmap(addr: *mut c_void, len: usize) -> i32;
    fn madvise(addr: *mut c_void, len: usize, advice: i32) -> i32;
}

/// Safe RAII read-only view of a file backed by `MAP_PRIVATE` `mmap` or an owned buffer.
pub enum MappedFile {
    Mmap { ptr: *mut c_void, len: usize },
    Owned(Vec<u8>),
}

// SAFETY: The mapping is read-only (`PROT_READ | MAP_PRIVATE`) and unmapped only on `Drop`.
unsafe impl Send for MappedFile {}
unsafe impl Sync for MappedFile {}

impl MappedFile {
    /// Open `path` read-only using `mmap` when possible, falling back to reading into a `Vec<u8>`
    /// for empty, non-regular, or non-mmap-able files (e.g. pipes/FIFOs).
    pub fn open(path: impl AsRef<Path>) -> io::Result<Self> {
        let path = path.as_ref();
        let mut file = File::open(path)?;
        let meta = file.metadata()?;
        if !meta.is_file() {
            let mut buf = Vec::new();
            file.read_to_end(&mut buf)?;
            return Ok(Self::Owned(buf));
        }
        let len = meta.len();
        if len == 0 {
            return Ok(Self::Owned(Vec::new()));
        }
        let Some(len_usize) = usize::try_from(len).ok().filter(|&n| n <= isize::MAX as usize) else {
            return std::fs::read(path).map(Self::Owned);
        };
        let ptr = unsafe {
            mmap(
                std::ptr::null_mut(),
                len_usize,
                PROT_READ,
                MAP_PRIVATE,
                file.as_raw_fd(),
                0,
            )
        };
        if ptr == usize::MAX as *mut c_void || ptr.is_null() {
            let mut buf = Vec::new();
            file.read_to_end(&mut buf)?;
            return Ok(Self::Owned(buf));
        }
        unsafe {
            madvise(ptr, len_usize, MADV_SEQUENTIAL);
        }
        Ok(Self::Mmap { ptr, len: len_usize })
    }
}

impl Deref for MappedFile {
    type Target = [u8];

    fn deref(&self) -> &[u8] {
        match self {
            // SAFETY: `ptr` is non-null, valid for `len` bytes, read-only, and lives until `Drop`.
            Self::Mmap { ptr, len } => unsafe { std::slice::from_raw_parts(ptr.cast::<u8>(), *len) },
            Self::Owned(buf) => buf.as_slice(),
        }
    }
}

impl AsRef<[u8]> for MappedFile {
    fn as_ref(&self) -> &[u8] {
        self
    }
}

impl Drop for MappedFile {
    fn drop(&mut self) {
        if let Self::Mmap { ptr, len } = *self {
            unsafe {
                munmap(ptr, len);
            }
        }
    }
}
