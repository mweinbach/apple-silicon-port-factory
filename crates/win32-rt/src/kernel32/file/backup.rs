//! Win32 BackupRead, BackupWrite and BackupSeek for a guest VFS file's unnamed data
//! stream. The wire header ends at offsetof(WIN32_STREAM_ID, cStreamName)
//! in winbase.h. Wine 12.0-rc2 dlls/kernel32/tape.c has only stubs for
//! these APIs. The stream contract here follows the Windows SDK, including
//! BackupSeek's short-seek outputs and BackupRead's explicit abort lifetime.

use super::{
    get_file, io_err, read_full_at, set_err, FileKind, FileObj, FILE_READ_DATA, GENERIC_ALL,
    GENERIC_READ,
};
use crate::kernel32::memory::{guest_io_accessible, read_guest_io_bytes, write_guest_io_bytes};
use crate::thread::defer_lock;
use crate::types::{err, BOOL, FALSE, HANDLE, LPVOID, TRUE};
use std::collections::BTreeMap;
use std::os::unix::fs::MetadataExt;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, Weak};

mod restore;
pub use restore::BackupWrite;

const HEADER: usize = 20;
const BACKUP_DATA: u32 = 1;
const ERROR_SEEK: u32 = 25;
const FILE_FLAG_OVERLAPPED: u32 = 0x4000_0000;
const FILE_FLAG_NO_BUFFERING: u32 = 0x2000_0000;
const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;

struct Stream {
    file: Weak<FileObj>,
    size: u64,
    position: u64,
    closed: bool,
    restore: Option<[u8; HEADER]>,
}

type Context = Arc<Mutex<Stream>>;
static CONTEXTS: Mutex<BTreeMap<usize, Context>> = Mutex::new(BTreeMap::new());
static NEXT: AtomicUsize = AtomicUsize::new(0x424b_5000_0000_0001);

impl Stream {
    fn open(file: &Arc<FileObj>, writing: bool) -> Result<Self, u32> {
        // Use only the descriptor held by an ordinary, local CreateFile
        // handle. Never reopen a path or read native forks, ACLs or xattrs.
        if file.kind != FileKind::Disk
            || file.host_path.is_none()
            || file.share.is_none()
            || !file.owned
            || crate::path::is_unc_path(&file.win_path)
            || file.flags & FILE_FLAG_OPEN_REPARSE_POINT != 0
        {
            log::warn!("Backup streams require an ordinary local guest file handle");
            return Err(err::ERROR_NOT_SUPPORTED);
        }
        if file.flags & (FILE_FLAG_OVERLAPPED | FILE_FLAG_NO_BUFFERING) != 0 {
            return Err(err::ERROR_INVALID_PARAMETER);
        }
        let access = if writing {
            super::GENERIC_WRITE | GENERIC_ALL | super::FILE_WRITE_DATA
        } else {
            GENERIC_READ | GENERIC_ALL | FILE_READ_DATA
        };
        if file.access & access == 0 || (writing && file.append) || file.is_protected_native() {
            return Err(err::ERROR_ACCESS_DENIED);
        }
        let metadata = file.file().metadata().map_err(|e| io_err(&e))?;
        if !metadata.is_file() || metadata.nlink() != 1 {
            // The guest has no stream encoding for links or special files.
            log::warn!("Backup streams cannot encode linked or special files");
            return Err(err::ERROR_NOT_SUPPORTED);
        }
        Ok(Self {
            file: Arc::downgrade(file),
            size: if writing { 0 } else { metadata.len() },
            position: 0,
            closed: false,
            restore: writing.then_some([0; HEADER]),
        })
    }

    fn check_file(&self, file: &Arc<FileObj>) -> Result<(), u32> {
        if self.closed || !self.file.ptr_eq(&Arc::downgrade(file)) {
            return Err(err::ERROR_INVALID_HANDLE);
        }
        Ok(())
    }

    fn header(&self) -> [u8; HEADER] {
        let mut bytes = [0u8; HEADER];
        bytes[..4].copy_from_slice(&BACKUP_DATA.to_le_bytes());
        bytes[8..16].copy_from_slice(&self.size.to_le_bytes());
        bytes
    }

    fn remaining(&self) -> u64 {
        self.size + HEADER as u64 - self.position
    }

    fn skip(&mut self, distance: u64) -> u64 {
        if self.position < HEADER as u64 {
            return 0;
        }
        let amount = distance.min(self.remaining());
        self.position += amount;
        amount
    }

    unsafe fn read(&mut self, file: &FileObj, buffer: *mut u8, amount: usize) -> Result<(), u32> {
        let mut copied = 0usize;
        if self.position < HEADER as u64 {
            let start = self.position as usize;
            copied = amount.min(HEADER - start);
            write(buffer, &self.header()[start..start + copied])?;
            self.position += copied as u64;
        }

        // The stream cursor belongs to this context. Positioned reads
        // avoid racing other users of a duplicate descriptor's file offset.
        let mut scratch = vec![0; (amount - copied).min(64 * 1024)];
        while copied < amount {
            let chunk = (amount - copied).min(scratch.len());
            let offset = self.position - HEADER as u64;
            let n = super::ranges::transfer(file, Some(offset), chunk, false, || {
                read_full_at(file.file(), &mut scratch[..chunk], offset)
            })?;
            write(buffer.wrapping_add(copied), &scratch[..n])?;
            copied += n;
            self.position += n as u64;
            if n < chunk {
                // A concurrent truncate cannot silently shorten the data
                // promised in a header already handed to the caller.
                return Err(err::ERROR_HANDLE_EOF);
            }
        }
        Ok(())
    }
}

fn writable(ptr: usize, bytes: usize) -> Result<(), u32> {
    if bytes != 0 && ptr == 0 {
        Err(err::ERROR_INVALID_PARAMETER)
    } else if !guest_io_accessible(ptr, bytes, true) {
        Err(err::ERROR_NOACCESS)
    } else {
        Ok(())
    }
}

fn overlaps(a: usize, size: usize, b: usize, len: usize) -> bool {
    size != 0 && len != 0 && a < b + len && b < a + size
}

unsafe fn write(out: *mut u8, bytes: &[u8]) -> Result<(), u32> {
    write_guest_io_bytes(out, bytes).map_err(|_| err::ERROR_NOACCESS)
}

unsafe fn read_id(slot: *mut LPVOID) -> Result<usize, u32> {
    if slot.is_null() {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    let mut raw = [0u8; 8];
    if !guest_io_accessible(slot as usize, raw.len(), false)
        || read_guest_io_bytes(slot.cast(), &mut raw).is_err()
    {
        return Err(err::ERROR_NOACCESS);
    }
    Ok(usize::from_le_bytes(raw))
}

fn find(id: usize) -> Result<Context, u32> {
    defer_lock(&CONTEXTS)
        .get(&id)
        .cloned()
        .ok_or(err::ERROR_INVALID_PARAMETER)
}

unsafe fn close(id: usize, slot: *mut LPVOID, writing: bool) -> Result<(), u32> {
    if id == 0 {
        return Ok(());
    }
    let context = find(id)?;
    let mut stream = defer_lock(&context);
    if stream.closed || stream.restore.is_some() != writing {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    write(slot.cast(), &0usize.to_le_bytes())?;
    stream.closed = true;
    defer_lock(&CONTEXTS).remove(&id);
    Ok(())
}

unsafe fn publish(id: usize, slot: *mut LPVOID, context: &Context) -> Result<(), u32> {
    if id == 0 {
        let next = NEXT
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |id| id.checked_add(1))
            .map_err(|_| err::ERROR_NOT_ENOUGH_MEMORY)?;
        defer_lock(&CONTEXTS).insert(next, context.clone());
        if let Err(error) = write(slot.cast(), &next.to_le_bytes()) {
            defer_lock(&CONTEXTS).remove(&next);
            return Err(error);
        }
    }
    Ok(())
}

unsafe fn read(
    handle: HANDLE,
    buffer: *mut u8,
    capacity: u32,
    transferred: *mut u32,
    abort: BOOL,
    security: BOOL,
    slot: *mut LPVOID,
) -> Result<(), u32> {
    let id = read_id(slot)?;
    writable(slot as usize, 8)?;
    if abort != FALSE {
        // Even an already closed file is valid for context cleanup.
        return close(id, slot, false);
    }
    writable(transferred as usize, 4)?;
    if overlaps(slot as usize, 8, transferred as usize, 4) {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    write(transferred.cast(), &0u32.to_le_bytes())?;
    if security != FALSE {
        log::warn!("BackupRead cannot encode security streams");
        return Err(err::ERROR_NOT_SUPPORTED);
    }
    let file = get_file(handle).ok_or(err::ERROR_INVALID_HANDLE)?;
    let context = if id == 0 {
        Arc::new(Mutex::new(Stream::open(&file, false)?))
    } else {
        find(id)?
    };
    let mut stream = defer_lock(&context);
    stream.check_file(&file)?;
    if stream.restore.is_some() {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    let amount = stream.remaining().min(u64::from(capacity)) as usize;
    writable(buffer as usize, amount)?;
    if overlaps(slot as usize, 8, buffer as usize, amount)
        || overlaps(transferred as usize, 4, buffer as usize, amount)
    {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    publish(id, slot, &context)?;
    let start = stream.position;
    let result = stream.read(&file, buffer, amount);
    let count = (stream.position - start) as u32;
    write(transferred.cast(), &count.to_le_bytes())?;
    result
}

unsafe fn seek(
    handle: HANDLE,
    distance: u64,
    low: *mut u32,
    high: *mut u32,
    slot: *mut LPVOID,
) -> Result<(), u32> {
    let id = read_id(slot)?;
    writable(low as usize, 4)?;
    writable(high as usize, 4)?;
    if overlaps(low as usize, 4, high as usize, 4)
        || overlaps(slot as usize, 8, low as usize, 4)
        || overlaps(slot as usize, 8, high as usize, 4)
    {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    let file = get_file(handle).ok_or(err::ERROR_INVALID_HANDLE)?;
    let context = find(id)?;
    let mut stream = defer_lock(&context);
    stream.check_file(&file)?;
    let skipped = stream.skip(distance);
    if stream.restore.is_some() && stream.remaining() == 0 {
        stream.finish_restore(&file)?;
    }
    write(low.cast(), &(skipped as u32).to_le_bytes())?;
    write(high.cast(), &((skipped >> 32) as u32).to_le_bytes())?;
    if skipped != distance {
        return Err(ERROR_SEEK);
    }
    Ok(())
}

fn finish(result: Result<(), u32>) -> BOOL {
    match result {
        Ok(()) => TRUE,
        Err(e) => {
            set_err(e);
            FALSE
        }
    }
}

pub unsafe extern "win64" fn BackupRead(
    file: HANDLE,
    buffer: *mut u8,
    capacity: u32,
    transferred: *mut u32,
    abort: BOOL,
    security: BOOL,
    context: *mut LPVOID,
) -> BOOL {
    finish(read(
        file,
        buffer,
        capacity,
        transferred,
        abort,
        security,
        context,
    ))
}

pub unsafe extern "win64" fn BackupSeek(
    file: HANDLE,
    seek_low: u32,
    seek_high: u32,
    skipped_low: *mut u32,
    skipped_high: *mut u32,
    context: *mut LPVOID,
) -> BOOL {
    let distance = u64::from(seek_low) | (u64::from(seek_high) << 32);
    finish(seek(file, distance, skipped_low, skipped_high, context))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kernel32::file::{create_file, wrap_owned_fd, INVALID_HANDLE_VALUE, OPEN_EXISTING};
    use crate::{handles, path, teb};
    use std::ptr::null_mut;

    struct Fixture {
        dir: std::path::PathBuf,
        _mount: path::tests::ScopedMountGuard,
    }

    impl Fixture {
        fn new(data: &[u8]) -> Self {
            let dir = std::env::temp_dir().join(format!("port-backup-{}", std::process::id()));
            std::fs::create_dir(&dir).unwrap();
            std::fs::write(dir.join("bytes"), data).unwrap();
            let mount = path::tests::scoped_mount_for_test(r"Q:\backup", &dir);
            Self { dir, _mount: mount }
        }

        fn open(&self, access: u32, flags: u32) -> HANDLE {
            create_file(r"Q:\backup\bytes", access, OPEN_EXISTING, flags).unwrap()
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            std::fs::remove_file(self.dir.join("bytes")).unwrap();
            std::fs::remove_dir(&self.dir).unwrap();
        }
    }

    #[test]
    fn restore_roundtrips_split_data_and_rejects_foreign_streams() {
        let fixture = Fixture::new(b"original bytes");
        let file = fixture.open(super::super::GENERIC_WRITE, 0);
        let mut blob = [0u8; HEADER + 4];
        blob[0] = 2;
        blob[8] = 4;
        blob[HEADER..].copy_from_slice(b"data");
        let mut slot = null_mut();
        let mut n = 9;
        let contents = || std::fs::read(fixture.dir.join("bytes")).unwrap();
        unsafe {
            assert_eq!(
                BackupWrite(file, blob.as_ptr(), 24, &mut n, FALSE, FALSE, &mut slot),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_NOT_SUPPORTED);
            assert_eq!(n, 0);
            assert_eq!(contents(), b"original bytes");
            blob[0] = 1;
            assert_eq!(
                BackupWrite(file, blob.as_ptr(), 11, &mut n, FALSE, FALSE, &mut slot),
                TRUE
            );
            assert_eq!(n, 11);
            assert_eq!(contents(), b"original bytes");
            assert_eq!(
                BackupRead(file, null_mut(), 0, &mut n, FALSE, FALSE, &mut slot),
                FALSE
            );
            assert_eq!(
                BackupWrite(
                    file,
                    blob.as_ptr().add(11),
                    11,
                    &mut n,
                    FALSE,
                    FALSE,
                    &mut slot
                ),
                TRUE
            );
            assert_eq!(n, 11);
            assert_eq!(
                BackupWrite(
                    file,
                    blob.as_ptr().add(22),
                    2,
                    &mut n,
                    FALSE,
                    FALSE,
                    &mut slot
                ),
                TRUE
            );
            assert_eq!(n, 2);
            assert_eq!(contents(), b"data");
            assert!(handles::close(file));
            assert_eq!(
                BackupWrite(
                    INVALID_HANDLE_VALUE,
                    null_mut(),
                    0,
                    null_mut(),
                    TRUE,
                    FALSE,
                    &mut slot
                ),
                TRUE
            );
            assert!(slot.is_null());
        }
    }

    #[test]
    fn streams_use_packed_headers_and_context_lifetime_is_explicit() {
        let read: unsafe extern "win64" fn(
            HANDLE,
            *mut u8,
            u32,
            *mut u32,
            BOOL,
            BOOL,
            *mut LPVOID,
        ) -> BOOL = BackupRead;
        let seek: unsafe extern "win64" fn(
            HANDLE,
            u32,
            u32,
            *mut u32,
            *mut u32,
            *mut LPVOID,
        ) -> BOOL = BackupSeek;
        for name in ["BackupRead", "BackupSeek"] {
            assert!(crate::lookup("kernel32.dll", name).is_some());
        }
        let fixture = Fixture::new(b"0123456789abcdef");
        let file = fixture.open(GENERIC_READ, 0);
        let other = fixture.open(GENERIC_READ, 0);
        unsafe {
            let mut outputs = [0xccu8; 24];
            let slot = outputs.as_mut_ptr().add(1).cast::<LPVOID>();
            let lo = outputs.as_mut_ptr().add(11).cast::<u32>();
            let hi = outputs.as_mut_ptr().add(17).cast::<u32>();
            slot.write_unaligned(null_mut());
            let mut bytes = [0xa5u8; 40];
            let data = bytes.as_mut_ptr().add(1);
            assert_eq!(read(file, data, 9, lo, FALSE, FALSE, slot), TRUE);
            assert_eq!(lo.read_unaligned(), 9);
            let mut stale = slot.read_unaligned();
            assert!(!stale.is_null());
            assert_eq!(seek(file, 1, 0, lo, hi, slot), FALSE);
            assert_eq!(teb::last_error(), ERROR_SEEK);
            assert_eq!((lo.read_unaligned(), hi.read_unaligned()), (0, 0));
            assert_eq!(read(other, data, 10, lo, FALSE, FALSE, slot), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_HANDLE);
            assert_eq!(read(file, data.add(9), 13, lo, FALSE, FALSE, slot), TRUE);
            assert_eq!(lo.read_unaligned(), 13);
            assert_eq!(data.cast::<u32>().read_unaligned(), BACKUP_DATA);
            assert_eq!(data.add(4).cast::<u32>().read_unaligned(), 0);
            assert_eq!(data.add(8).cast::<u64>().read_unaligned(), 16);
            assert_eq!(data.add(16).cast::<u32>().read_unaligned(), 0);
            assert_eq!(&bytes[21..24], b"01\xa5");
            assert_eq!(seek(file, 4, 0, lo, hi, slot), TRUE);
            assert_eq!((lo.read_unaligned(), hi.read_unaligned()), (4, 0));
            assert_eq!(read(file, data.add(22), 3, lo, FALSE, FALSE, slot), TRUE);
            assert_eq!(&bytes[23..27], b"678\xa5");
            assert_eq!(seek(file, 0, 1, lo, hi, slot), FALSE);
            assert_eq!(teb::last_error(), ERROR_SEEK);
            assert_eq!((lo.read_unaligned(), hi.read_unaligned()), (7, 0));
            assert_eq!(read(file, data, u32::MAX, lo, FALSE, FALSE, slot), TRUE);
            assert_eq!(lo.read_unaligned(), 0);
            assert!(handles::close(file));
            assert_eq!(
                read(
                    INVALID_HANDLE_VALUE,
                    null_mut(),
                    1,
                    null_mut(),
                    TRUE,
                    TRUE,
                    slot
                ),
                TRUE
            );
            assert!(slot.read_unaligned().is_null());
            assert_eq!(read(other, data, 3, lo, FALSE, FALSE, &mut stale), FALSE);
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);
            for i in [0, 9, 10, 15, 16, 21, 22, 23] {
                assert_eq!(outputs[i], 0xcc);
            }
            assert_eq!(bytes[0], 0xa5);
        }
        assert!(handles::close(other));
    }

    #[test]
    fn unsupported_scopes_and_bad_buffers_do_not_create_contexts() {
        let fixture = Fixture::new(b"abc");
        let mut slot = null_mut();
        let mut transferred = 0;
        let mut data = [0xadu8; 64];
        let native = std::fs::File::open(fixture.dir.join("bytes")).unwrap();
        let native = wrap_owned_fd(native.into(), FileKind::Disk, String::new(), GENERIC_READ);
        unsafe {
            for (file, security, expected) in [
                (
                    fixture.open(GENERIC_READ, 0),
                    TRUE,
                    err::ERROR_NOT_SUPPORTED,
                ),
                (fixture.open(0, 0), FALSE, err::ERROR_ACCESS_DENIED),
                (
                    fixture.open(GENERIC_READ, FILE_FLAG_OVERLAPPED),
                    FALSE,
                    err::ERROR_INVALID_PARAMETER,
                ),
                (
                    fixture.open(GENERIC_READ, FILE_FLAG_NO_BUFFERING),
                    FALSE,
                    err::ERROR_INVALID_PARAMETER,
                ),
                (native, FALSE, err::ERROR_NOT_SUPPORTED),
            ] {
                assert_eq!(
                    BackupRead(
                        file,
                        data.as_mut_ptr(),
                        64,
                        &mut transferred,
                        FALSE,
                        security,
                        &mut slot
                    ),
                    FALSE
                );
                assert_eq!(teb::last_error(), expected);
                assert_eq!(transferred, 0);
                assert!(slot.is_null());
                assert!(handles::close(file));
            }
            let file = fixture.open(GENERIC_READ, 0);
            assert_eq!(
                BackupRead(
                    file,
                    usize::MAX as *mut u8,
                    64,
                    &mut transferred,
                    FALSE,
                    FALSE,
                    &mut slot
                ),
                FALSE
            );
            assert_eq!(teb::last_error(), err::ERROR_NOACCESS);
            assert!(slot.is_null());
            assert_eq!(data, [0xad; 64]);
            assert_eq!(
                BackupRead(
                    file,
                    data.as_mut_ptr(),
                    u32::MAX,
                    &mut transferred,
                    FALSE,
                    FALSE,
                    &mut slot
                ),
                TRUE
            );
            assert_eq!(transferred, 23);
            assert_eq!(&data[20..24], b"abc\xad");
            assert_eq!(
                BackupRead(file, null_mut(), 0, null_mut(), TRUE, FALSE, &mut slot),
                TRUE
            );
            assert!(handles::close(file));
        }
    }

    #[test]
    fn stream_seek_keeps_high_word_and_never_crosses_the_header() {
        let mut stream = Stream {
            file: Weak::new(),
            size: (3u64 << 32) + 19,
            position: 0,
            closed: false,
            restore: None,
        };
        assert_eq!(stream.skip(u64::MAX), 0);
        assert_eq!(stream.position, 0);
        stream.position = HEADER as u64;
        assert_eq!(stream.skip((1u64 << 32) + 7), (1u64 << 32) + 7);
        assert_eq!(stream.skip(u64::MAX), (2u64 << 32) + 12);
        assert_eq!(stream.remaining(), 0);
    }
}
