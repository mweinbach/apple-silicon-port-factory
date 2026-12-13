//! Incremental WIN32_STREAM_ID decoder for BackupWrite. Preserve the
//! original bytes on a malformed or unsupported stream header. Never
//! interpret a stream name as a path, and never reopen the target by name.

use super::*;
use crate::kernel32::file::{ranges, write_file_from_guest};

impl Stream {
    pub(super) fn finish_restore(&self, file: &FileObj) -> Result<(), u32> {
        let old = file.file().metadata().map_err(|e| io_err(&e))?.len();
        if old != self.size {
            let _guard = ranges::access(
                file,
                Some(old.min(self.size)),
                old.abs_diff(self.size) as usize,
                true,
            )?;
            file.file().set_len(self.size).map_err(|e| io_err(&e))?;
        }
        Ok(())
    }

    unsafe fn restore_data(
        &mut self,
        file: &FileObj,
        buffer: *const u8,
        n: usize,
    ) -> Result<(), u32> {
        let mut copied = 0;
        if self.position < HEADER as u64 {
            let start = self.position as usize;
            copied = n.min(HEADER - start);
            let mut header = self.restore.ok_or(err::ERROR_INVALID_PARAMETER)?;
            if copied != 0 {
                read_guest_io_bytes(buffer, &mut header[start..start + copied])
                    .map_err(|_| err::ERROR_NOACCESS)?;
            }
            if start + copied == HEADER {
                if header[..4] != BACKUP_DATA.to_le_bytes()
                    || header[4..8] != [0; 4]
                    || header[16..] != [0; 4]
                {
                    return Err(err::ERROR_NOT_SUPPORTED);
                }
                let length = i64::from_le_bytes(header[8..16].try_into().unwrap());
                if length < 0 {
                    return Err(err::ERROR_INVALID_DATA);
                }
                if (n - copied) as u64 > length as u64 {
                    return Err(err::ERROR_NOT_SUPPORTED);
                }
                self.size = length as u64;
            }
            self.restore = Some(header);
            self.position += copied as u64;
        }
        if (n - copied) as u64 > self.remaining() {
            return Err(err::ERROR_NOT_SUPPORTED);
        }
        while copied < n {
            let offset = self.position - HEADER as u64;
            let len = (n - copied).min(64 * 1024);
            let written = ranges::transfer(file, Some(offset), len, true, || {
                write_file_from_guest(file, buffer.wrapping_add(copied), len, Some(offset))
            })?;
            if written == 0 {
                return Err(err::ERROR_GEN_FAILURE);
            }
            copied += written;
            self.position += written as u64;
        }
        if self.remaining() == 0 {
            self.finish_restore(file)?;
        }
        Ok(())
    }
}

unsafe fn restore_stream(
    handle: HANDLE,
    buffer: *const u8,
    amount: u32,
    transferred: *mut u32,
    abort: BOOL,
    security: BOOL,
    slot: *mut LPVOID,
) -> Result<(), u32> {
    let id = read_id(slot)?;
    writable(slot as usize, 8)?;
    if abort != FALSE {
        return close(id, slot, true);
    }
    writable(transferred as usize, 4)?;
    if overlaps(slot as usize, 8, transferred as usize, 4) {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    let n = amount as usize;
    if n != 0 && (buffer.is_null() || !guest_io_accessible(buffer as usize, n, false)) {
        return Err(err::ERROR_NOACCESS);
    }
    if overlaps(slot as usize, 8, buffer as usize, n)
        || overlaps(transferred as usize, 4, buffer as usize, n)
    {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    write(transferred.cast(), &0u32.to_le_bytes())?;
    if security != FALSE {
        return Err(err::ERROR_NOT_SUPPORTED);
    }
    let file = get_file(handle).ok_or(err::ERROR_INVALID_HANDLE)?;
    let context = if id == 0 {
        Arc::new(Mutex::new(Stream::open(&file, true)?))
    } else {
        find(id)?
    };
    let mut stream = defer_lock(&context);
    stream.check_file(&file)?;
    if stream.restore.is_none() {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    publish(id, slot, &context)?;
    let start = stream.position;
    let result = stream.restore_data(&file, buffer, n);
    write(
        transferred.cast(),
        &((stream.position - start) as u32).to_le_bytes(),
    )?;
    result
}

pub unsafe extern "win64" fn BackupWrite(
    handle: HANDLE,
    buffer: *const u8,
    amount: u32,
    transferred: *mut u32,
    abort: BOOL,
    security: BOOL,
    context: *mut LPVOID,
) -> BOOL {
    finish(restore_stream(
        handle,
        buffer,
        amount,
        transferred,
        abort,
        security,
        context,
    ))
}
