//! Caller-owned winedmo_stream callbacks from Wine 12.0-rc2 include/wine/winedmo.h.
use super::*;

pub(super) struct Input {
    stream: usize,
    seek: usize,
    read: usize,
    pub(super) length: Option<u64>,
    pub(super) position: u64,
}
impl Input {
    pub(super) unsafe fn new(stream: Object, size: u64) -> Result<Self> {
        if stream.is_null() || inaccessible(stream as usize, 16, false).is_some() {
            return Err(INVALID);
        }
        let [seek, read] = stream.cast::<[usize; 2]>().read_unaligned();
        if !crate::kernel32::threadpool::valid_callback(read)
            || (seek != 0 && !crate::kernel32::threadpool::valid_callback(seek))
        {
            return Err(INVALID);
        }
        let length = match size {
            u64::MAX => None,
            len if len <= i64::MAX as u64 => Some(len),
            _ => return Err(INVALID),
        };
        Ok(Self {
            stream: stream as usize,
            seek,
            read,
            length,
            position: 0,
        })
    }
    pub(super) fn seekable(&self) -> bool {
        self.seek != 0
    }
    unsafe fn invoke(&self, target: usize, b: u64, c: u64) -> Result<()> {
        if !crate::kernel32::threadpool::valid_callback(target)
            || inaccessible(self.stream, 16, false).is_some()
        {
            return Err(INVALID);
        }
        let error = crate::teb::last_error();
        let status = crate::call_guest8(target, self.stream as u64, b, c, 0, 0, 0, 0, 0) as i32;
        crate::teb::set_last_error(error);
        if status != OK {
            return Err(status);
        }
        Ok(())
    }
    pub(super) unsafe fn read(&mut self, out: *mut u8, len: u32) -> Result<u32> {
        let max = self.length.map_or(len, |n| {
            n.saturating_sub(self.position).min(len as u64) as u32
        });
        if max == 0 {
            return Ok(0);
        }
        let mut size = max;
        self.invoke(self.read, out as u64, (&mut size as *mut u32) as u64)?;
        if size > max {
            return Err(FAILED);
        }
        self.position = self.position.checked_add(size as u64).ok_or(FAILED)?;
        Ok(size)
    }
    pub(super) unsafe fn exact(&mut self, mut out: &mut [u8]) -> Result<()> {
        while !out.is_empty() {
            let n = self.read(out.as_mut_ptr(), out.len() as u32)?;
            if n == 0 {
                return Err(FAILED);
            }
            out = &mut out[n as usize..];
        }
        Ok(())
    }
    pub(super) unsafe fn seek(&mut self, position: u64) -> Result<u64> {
        if position == self.position {
            return Ok(position);
        }
        if self.seek == 0 {
            return Err(UNSUPPORTED);
        }
        if self.length.is_some_and(|n| position > n) || position > i64::MAX as u64 {
            return Err(INVALID);
        }
        let mut actual = position;
        self.invoke(self.seek, (&mut actual as *mut u64) as u64, 0)?;
        if actual > i64::MAX as u64 || self.length.is_some_and(|n| actual > n) {
            return Err(FAILED);
        }
        self.position = actual;
        Ok(actual)
    }
    pub(super) unsafe fn skip(&mut self, mut bytes: u64) -> Result<()> {
        if self.seekable() {
            let to = self.position.checked_add(bytes).ok_or(INVALID)?;
            return if self.seek(to)? == to {
                Ok(())
            } else {
                Err(FAILED)
            };
        }
        if bytes > 16 * 1024 * 1024 {
            return Err(UNSUPPORTED);
        }
        let mut storage = [0u8; 4096];
        while bytes > 0 {
            let n = bytes.min(storage.len() as u64);
            self.exact(&mut storage[..n as usize])?;
            bytes -= n;
        }
        Ok(())
    }
}
