//! Windows 11 I/O Ring API (`api-ms-win-core-ioring-l1-1-0.dll` / `kernelbase.dll`).
//!
//! Provides a real POSIX `pread`-backed submission/completion ring with registered
//! buffer tables and `SetIoRingCompletionEvent` event signaling, matching the Win64
//! `ioringapi.h` / `ntioring_x.h` ABI.

use crate::handles;
use crate::kernel32::file::{get_file, FileKind};
use crate::types::*;
use std::collections::{HashMap, VecDeque};
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

pub type HIORING = *mut c_void;

pub const IORING_VERSION_INVALID: u32 = 0;
pub const IORING_VERSION_1: u32 = 1;
pub const IORING_VERSION_2: u32 = 2;
pub const IORING_VERSION_3: u32 = 300;

pub const IORING_FEATURE_FLAGS_NONE: u32 = 0;
pub const IORING_FEATURE_UM_EMULATION: u32 = 0x0000_0001;
pub const IORING_FEATURE_SET_COMPLETION_EVENT: u32 = 0x0000_0002;

pub const IORING_REF_RAW: u32 = 0;
pub const IORING_REF_REGISTERED: u32 = 1;

pub const IOSQE_FLAGS_NONE: u32 = 0;
pub const IOSQE_FLAGS_DRAIN_PRECEDING_OPS: u32 = 0x0000_0001;

pub const IORING_E_REQUIRED_FLAG_NOT_SUPPORTED: HRESULT = 0x8046_0001u32 as i32;
pub const IORING_E_SUBMISSION_QUEUE_FULL: HRESULT = 0x8046_0002u32 as i32;
pub const IORING_E_VERSION_NOT_SUPPORTED: HRESULT = 0x8046_0003u32 as i32;
pub const IORING_E_SUBMISSION_QUEUE_TOO_BIG: HRESULT = 0x8046_0004u32 as i32;
pub const IORING_E_COMPLETION_QUEUE_TOO_BIG: HRESULT = 0x8046_0005u32 as i32;
pub const IORING_E_SUBMIT_IN_PROGRESS: HRESULT = 0x8046_0006u32 as i32;
pub const IORING_E_CORRUPT: HRESULT = 0x8046_0007u32 as i32;
pub const IORING_E_COMPLETION_QUEUE_TOO_FULL: HRESULT = 0x8046_0008u32 as i32;

const E_ACCESSDENIED: HRESULT = 0x8007_0005u32 as i32;
const E_HANDLE: HRESULT = 0x8007_0006u32 as i32;
const HRESULT_ERROR_HANDLE_EOF: HRESULT = 0x8007_0026u32 as i32;
const HRESULT_WAIT_TIMEOUT: HRESULT = 0x8007_0102u32 as i32;
const ERROR_IO_DEVICE: u32 = 1117;

const MAX_SQ_SIZE: u32 = 0x1_0000;
const MAX_CQ_SIZE: u32 = 0x2_0000;
const DEFAULT_SQ_SIZE: u32 = 64;
const MAX_REGISTERED_BUFFERS: u32 = 0x1_0000;

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IORING_CAPABILITIES {
    pub max_version: u32,
    pub max_submission_queue_size: u32,
    pub max_completion_queue_size: u32,
    pub feature_flags: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IORING_CQE {
    pub user_data: usize,
    pub result_code: HRESULT,
    pub information: usize,
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct IORING_BUFFER_INFO {
    pub address: *mut c_void,
    pub length: u32,
}

/// 16-byte `IORING_HANDLE_REF` passed by hidden pointer in Win64 ABI.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct IORING_HANDLE_REF {
    pub kind: u32,
    pub _pad: u32,
    pub handle_or_index: usize,
}

/// 16-byte `IORING_BUFFER_REF` passed by hidden pointer in Win64 ABI.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct IORING_BUFFER_REF {
    pub kind: u32,
    pub _pad: u32,
    pub raw_or_registered: u64,
}

#[derive(Clone, Copy)]
struct RegisteredBuffer {
    address: usize,
    length: u32,
}

#[derive(Clone, Copy)]
enum FileRef {
    Raw(usize),
    Registered,
}

#[derive(Clone, Copy)]
enum BufferRef {
    Raw(usize),
    Registered { index: u32, offset: u32 },
}

enum SqEntry {
    RegisterBuffers {
        buffers: Vec<RegisteredBuffer>,
        user_data: usize,
    },
    ReadFile {
        file_ref: FileRef,
        data_ref: BufferRef,
        len: u32,
        offset: u64,
        user_data: usize,
    },
}

struct IoRingQueues {
    sq: VecDeque<SqEntry>,
    cq: VecDeque<IORING_CQE>,
    registered_buffers: Vec<RegisteredBuffer>,
    completion_event: Option<Arc<handles::Event>>,
}

struct IoRingState {
    sq_cap: usize,
    cq_cap: usize,
    submitting: AtomicBool,
    queues: Mutex<IoRingQueues>,
}

struct SubmitGuard<'a>(&'a AtomicBool);
impl Drop for SubmitGuard<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

static NEXT_RING_HANDLE: AtomicUsize = AtomicUsize::new(0x494F_0008);

fn ring_table() -> &'static Mutex<HashMap<usize, Arc<IoRingState>>> {
    static TABLE: OnceLock<Mutex<HashMap<usize, Arc<IoRingState>>>> = OnceLock::new();
    TABLE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn lookup_ring(io_ring: HIORING) -> Option<Arc<IoRingState>> {
    if io_ring.is_null() {
        return None;
    }
    ring_table()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&(io_ring as usize))
        .cloned()
}

fn hresult_from_win32(code: u32) -> HRESULT {
    if code == 0 {
        S_OK
    } else {
        (0x8007_0000u32 | (code & 0xFFFF)) as i32
    }
}

fn hresult_from_errno(errno: i32) -> HRESULT {
    let win32 = match errno {
        libc::ENOENT => err::ERROR_FILE_NOT_FOUND,
        libc::EACCES | libc::EPERM => err::ERROR_ACCESS_DENIED,
        libc::EBADF => err::ERROR_INVALID_HANDLE,
        libc::ENOMEM => err::ERROR_NOT_ENOUGH_MEMORY,
        libc::EINVAL | libc::ESPIPE | libc::EISDIR => err::ERROR_INVALID_PARAMETER,
        _ => ERROR_IO_DEVICE,
    };
    hresult_from_win32(win32)
}

fn round_queue_size(requested: u32, max: u32) -> u32 {
    if requested == 0 {
        return DEFAULT_SQ_SIZE.min(max);
    }
    requested.checked_next_power_of_two().unwrap_or(max).min(max)
}

unsafe fn execute_read(
    file_ref: FileRef,
    data_ref: BufferRef,
    len: u32,
    offset: u64,
    registered_buffers: &[RegisteredBuffer],
) -> (HRESULT, usize) {
    let dst = match data_ref {
        BufferRef::Raw(addr) => {
            if len > 0 && addr == 0 {
                return (E_INVALIDARG, 0);
            }
            addr as *mut u8
        }
        BufferRef::Registered { index, offset: buf_off } => {
            let Some(reg) = registered_buffers.get(index as usize) else {
                return (E_INVALIDARG, 0);
            };
            let Some(end) = (buf_off as u64).checked_add(len as u64) else {
                return (E_INVALIDARG, 0);
            };
            if end > reg.length as u64 {
                return (E_INVALIDARG, 0);
            }
            if len > 0 && reg.address == 0 {
                return (E_INVALIDARG, 0);
            }
            (reg.address as *mut u8).add(buf_off as usize)
        }
    };

    let h = match file_ref {
        FileRef::Raw(raw) => raw as HANDLE,
        FileRef::Registered => return (E_INVALIDARG, 0),
    };
    let Some(file_obj) = get_file(h) else {
        return (E_HANDLE, 0);
    };
    match file_obj.kind {
        FileKind::Null => {
            return if len == 0 {
                (S_OK, 0)
            } else {
                (HRESULT_ERROR_HANDLE_EOF, 0)
            };
        }
        FileKind::Disk => {}
        _ => return (E_HANDLE, 0),
    }
    let fd = file_obj.fd();
    if fd < 0 {
        return (E_HANDLE, 0);
    }
    let accmode = libc::fcntl(fd, libc::F_GETFL);
    if accmode < 0 {
        return (E_HANDLE, 0);
    }
    if (accmode & libc::O_ACCMODE) == libc::O_WRONLY {
        return (E_ACCESSDENIED, 0);
    }
    if offset > i64::MAX as u64 {
        return (E_INVALIDARG, 0);
    }
    if len == 0 {
        return (S_OK, 0);
    }

    let mut total = 0usize;
    let want = len as usize;
    while total < want {
        let Some(cur_off) = offset.checked_add(total as u64) else {
            return (E_INVALIDARG, total);
        };
        if cur_off > i64::MAX as u64 {
            return (E_INVALIDARG, total);
        }
        let n = libc::pread(
            fd,
            dst.add(total) as *mut c_void,
            want - total,
            cur_off as libc::off_t,
        );
        if n > 0 {
            total += n as usize;
        } else if n == 0 {
            break;
        } else {
            let e = std::io::Error::last_os_error()
                .raw_os_error()
                .unwrap_or(libc::EIO);
            if e == libc::EINTR {
                continue;
            }
            return (hresult_from_errno(e), total);
        }
    }

    if total == 0 {
        (HRESULT_ERROR_HANDLE_EOF, 0)
    } else {
        (S_OK, total)
    }
}

pub unsafe extern "win64" fn QueryIoRingCapabilities(
    capabilities: *mut IORING_CAPABILITIES,
) -> HRESULT {
    if capabilities.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(
        capabilities,
        IORING_CAPABILITIES {
            max_version: IORING_VERSION_3,
            max_submission_queue_size: MAX_SQ_SIZE,
            max_completion_queue_size: MAX_CQ_SIZE,
            feature_flags: IORING_FEATURE_SET_COMPLETION_EVENT,
        },
    );
    S_OK
}

/// `CreateIoRing(IORING_VERSION, IORING_CREATE_FLAGS, UINT32 sq, UINT32 cq, HIORING* h)`.
/// `IORING_CREATE_FLAGS` is an 8-byte struct (`Required: u32`, `Advisory: u32`) passed
/// by value in a single 64-bit register on both Win64 and AAPCS64.
pub unsafe extern "win64" fn CreateIoRing(
    ioring_version: u32,
    flags: u64,
    submission_queue_size: u32,
    completion_queue_size: u32,
    h: *mut HIORING,
) -> HRESULT {
    if h.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(h, std::ptr::null_mut());

    if !matches!(
        ioring_version,
        IORING_VERSION_1 | IORING_VERSION_2 | IORING_VERSION_3
    ) {
        return IORING_E_VERSION_NOT_SUPPORTED;
    }
    let required_flags = flags as u32;
    if required_flags != 0 {
        return IORING_E_REQUIRED_FLAG_NOT_SUPPORTED;
    }
    if submission_queue_size > MAX_SQ_SIZE {
        return IORING_E_SUBMISSION_QUEUE_TOO_BIG;
    }
    if completion_queue_size > MAX_CQ_SIZE {
        return IORING_E_COMPLETION_QUEUE_TOO_BIG;
    }

    let sq_cap = round_queue_size(submission_queue_size, MAX_SQ_SIZE);
    let min_cq = sq_cap.saturating_mul(2).min(MAX_CQ_SIZE);
    let cq_req = completion_queue_size.max(min_cq);
    let cq_cap = round_queue_size(cq_req, MAX_CQ_SIZE);

    let state = Arc::new(IoRingState {
        sq_cap: sq_cap as usize,
        cq_cap: cq_cap as usize,
        submitting: AtomicBool::new(false),
        queues: Mutex::new(IoRingQueues {
            sq: VecDeque::new(),
            cq: VecDeque::new(),
            registered_buffers: Vec::new(),
            completion_event: None,
        }),
    });

    let token = NEXT_RING_HANDLE.fetch_add(8, Ordering::Relaxed);
    ring_table()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(token, state);
    std::ptr::write_unaligned(h, token as HIORING);
    S_OK
}

pub unsafe extern "win64" fn SetIoRingCompletionEvent(
    io_ring: HIORING,
    h_event: HANDLE,
) -> HRESULT {
    let Some(ring) = lookup_ring(io_ring) else {
        return E_HANDLE;
    };
    let ev = if h_event.is_null() {
        None
    } else {
        let Some(e) = handles::get_as::<handles::Event>(h_event) else {
            return E_HANDLE;
        };
        Some(e)
    };
    let mut q = ring.queues.lock().unwrap_or_else(|e| e.into_inner());
    q.completion_event = ev;
    S_OK
}

pub unsafe extern "win64" fn BuildIoRingRegisterBuffers(
    io_ring: HIORING,
    count: u32,
    buffers: *const IORING_BUFFER_INFO,
    user_data: usize,
) -> HRESULT {
    let Some(ring) = lookup_ring(io_ring) else {
        return E_HANDLE;
    };
    if count > MAX_REGISTERED_BUFFERS {
        return E_INVALIDARG;
    }
    if count > 0 && buffers.is_null() {
        return E_POINTER;
    }

    let mut snapshot = Vec::with_capacity(count as usize);
    for i in 0..count as usize {
        let info = std::ptr::read_unaligned(buffers.add(i));
        snapshot.push(RegisteredBuffer {
            address: info.address as usize,
            length: info.length,
        });
    }

    let mut q = ring.queues.lock().unwrap_or_else(|e| e.into_inner());
    if q.sq.len() >= ring.sq_cap {
        return IORING_E_SUBMISSION_QUEUE_FULL;
    }
    q.sq.push_back(SqEntry::RegisterBuffers {
        buffers: snapshot,
        user_data,
    });
    S_OK
}

/// `BuildIoRingReadFile(HIORING, IORING_HANDLE_REF, IORING_BUFFER_REF, UINT32, UINT64, UINT_PTR, IORING_SQE_FLAGS)`.
/// Both `IORING_HANDLE_REF` and `IORING_BUFFER_REF` are 16-byte structs, so Win64 passes
/// them by hidden pointer in `rdx` and `r8` (mapped 1:1 to `x1` and `x2` on ARM64).
pub unsafe extern "win64" fn BuildIoRingReadFile(
    io_ring: HIORING,
    file_ref: *const IORING_HANDLE_REF,
    data_ref: *const IORING_BUFFER_REF,
    number_of_bytes_to_read: u32,
    file_offset: u64,
    user_data: usize,
    sqe_flags: u32,
) -> HRESULT {
    let Some(ring) = lookup_ring(io_ring) else {
        return E_HANDLE;
    };
    if file_ref.is_null() || data_ref.is_null() {
        return E_POINTER;
    }
    if (sqe_flags & !IOSQE_FLAGS_DRAIN_PRECEDING_OPS) != 0 {
        return IORING_E_REQUIRED_FLAG_NOT_SUPPORTED;
    }

    let fref = std::ptr::read_unaligned(file_ref);
    let parsed_file = match fref.kind {
        IORING_REF_RAW => FileRef::Raw(fref.handle_or_index),
        IORING_REF_REGISTERED => FileRef::Registered,
        _ => return E_INVALIDARG,
    };

    let dref = std::ptr::read_unaligned(data_ref);
    let parsed_data = match dref.kind {
        IORING_REF_RAW => BufferRef::Raw(dref.raw_or_registered as usize),
        IORING_REF_REGISTERED => BufferRef::Registered {
            index: dref.raw_or_registered as u32,
            offset: (dref.raw_or_registered >> 32) as u32,
        },
        _ => return E_INVALIDARG,
    };

    let mut q = ring.queues.lock().unwrap_or_else(|e| e.into_inner());
    if q.sq.len() >= ring.sq_cap {
        return IORING_E_SUBMISSION_QUEUE_FULL;
    }
    q.sq.push_back(SqEntry::ReadFile {
        file_ref: parsed_file,
        data_ref: parsed_data,
        len: number_of_bytes_to_read,
        offset: file_offset,
        user_data,
    });
    S_OK
}

pub unsafe extern "win64" fn SubmitIoRing(
    io_ring: HIORING,
    wait_operations: u32,
    _milliseconds: u32,
    submitted_entries: *mut u32,
) -> HRESULT {
    if !submitted_entries.is_null() {
        std::ptr::write_unaligned(submitted_entries, 0);
    }
    let Some(ring) = lookup_ring(io_ring) else {
        return E_HANDLE;
    };
    if wait_operations as usize > ring.cq_cap {
        return E_INVALIDARG;
    }
    if ring
        .submitting
        .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
        .is_err()
    {
        return IORING_E_SUBMIT_IN_PROGRESS;
    }
    let _guard = SubmitGuard(&ring.submitting);

    let (batch, mut reg_bufs) = {
        let mut q = ring.queues.lock().unwrap_or_else(|e| e.into_inner());
        let free_cq = ring.cq_cap.saturating_sub(q.cq.len());
        if q.sq.len() > free_cq {
            return IORING_E_COMPLETION_QUEUE_TOO_FULL;
        }
        let batch: Vec<SqEntry> = q.sq.drain(..).collect();
        (batch, q.registered_buffers.clone())
    };

    let submitted = batch.len() as u32;
    let mut reg_updated = false;
    let mut completions = Vec::with_capacity(batch.len());

    for entry in batch {
        match entry {
            SqEntry::RegisterBuffers { buffers, user_data } => {
                let valid = buffers.iter().all(|b| b.length == 0 || b.address != 0);
                if valid {
                    reg_bufs = buffers;
                    reg_updated = true;
                    completions.push(IORING_CQE {
                        user_data,
                        result_code: S_OK,
                        information: 0,
                    });
                } else {
                    completions.push(IORING_CQE {
                        user_data,
                        result_code: E_INVALIDARG,
                        information: 0,
                    });
                }
            }
            SqEntry::ReadFile {
                file_ref,
                data_ref,
                len,
                offset,
                user_data,
            } => {
                let (result_code, information) =
                    execute_read(file_ref, data_ref, len, offset, &reg_bufs);
                completions.push(IORING_CQE {
                    user_data,
                    result_code,
                    information,
                });
            }
        }
    }

    let (ev_to_signal, cq_len) = {
        let mut q = ring.queues.lock().unwrap_or_else(|e| e.into_inner());
        if reg_updated {
            q.registered_buffers = reg_bufs;
        }
        let was_empty = q.cq.is_empty();
        for cqe in completions {
            q.cq.push_back(cqe);
        }
        let sig = if was_empty && !q.cq.is_empty() {
            q.completion_event.clone()
        } else {
            None
        };
        (sig, q.cq.len())
    };

    if let Some(ev) = ev_to_signal {
        ev.set_with_context(crate::wait_trace::SignalContext::file_io(0));
    }

    if !submitted_entries.is_null() {
        std::ptr::write_unaligned(submitted_entries, submitted);
    }

    if wait_operations > 0 && cq_len < wait_operations as usize {
        HRESULT_WAIT_TIMEOUT
    } else {
        S_OK
    }
}

pub unsafe extern "win64" fn PopIoRingCompletion(
    io_ring: HIORING,
    cqe: *mut IORING_CQE,
) -> HRESULT {
    let Some(ring) = lookup_ring(io_ring) else {
        return E_HANDLE;
    };
    if cqe.is_null() {
        return E_POINTER;
    }
    let mut q = ring.queues.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(entry) = q.cq.pop_front() {
        std::ptr::write_unaligned(cqe, entry);
        S_OK
    } else {
        S_FALSE
    }
}

pub unsafe extern "win64" fn CloseIoRing(io_ring: HIORING) -> HRESULT {
    if io_ring.is_null() {
        return E_HANDLE;
    }
    let removed = ring_table()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&(io_ring as usize));
    if removed.is_some() {
        S_OK
    } else {
        E_HANDLE
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kernel32::file::CreateFileW;
    use crate::kernel32::threads::{CloseHandle, CreateEventW, ResetEvent, WaitForSingleObject};

    const TEST_GENERIC_READ: u32 = 0x8000_0000;
    const TEST_GENERIC_WRITE: u32 = 0x4000_0000;
    const TEST_OPEN_EXISTING: u32 = 3;

    #[test]
    fn ioring_capabilities_validation_and_file_reads() {
        unsafe {
            // Verify API-set resolution for all 8 IoRing exports.
            for sym in [
                "QueryIoRingCapabilities",
                "CreateIoRing",
                "BuildIoRingRegisterBuffers",
                "BuildIoRingReadFile",
                "SetIoRingCompletionEvent",
                "SubmitIoRing",
                "PopIoRingCompletion",
                "CloseIoRing",
            ] {
                assert!(
                    crate::lookup("api-ms-win-core-ioring-l1-1-0.dll", sym).is_some(),
                    "missing api-ms-win-core-ioring-l1-1-0.dll!{sym}"
                );
            }

            // Capabilities check (including unaligned output pointer).
            assert_eq!(QueryIoRingCapabilities(std::ptr::null_mut()), E_POINTER);
            let mut raw_caps = [0u8; std::mem::size_of::<IORING_CAPABILITIES>() + 1];
            let unaligned_caps = raw_caps.as_mut_ptr().add(1) as *mut IORING_CAPABILITIES;
            assert_eq!(QueryIoRingCapabilities(unaligned_caps), S_OK);
            let caps = std::ptr::read_unaligned(unaligned_caps);
            assert_eq!(caps.max_version, IORING_VERSION_3);
            assert!(caps.max_submission_queue_size >= 64);
            assert!(caps.max_completion_queue_size >= 64);
            assert_ne!(caps.feature_flags & IORING_FEATURE_SET_COMPLETION_EVENT, 0);

            // Version and flag validation.
            let mut ring: HIORING = 0x1234usize as HIORING;
            assert_eq!(CreateIoRing(IORING_VERSION_INVALID, 0, 8, 16, &mut ring), IORING_E_VERSION_NOT_SUPPORTED);
            assert!(ring.is_null());
            assert_eq!(CreateIoRing(IORING_VERSION_3, 1, 8, 16, &mut ring), IORING_E_REQUIRED_FLAG_NOT_SUPPORTED);
            assert_eq!(CreateIoRing(IORING_VERSION_3, 0, MAX_SQ_SIZE + 1, 16, &mut ring), IORING_E_SUBMISSION_QUEUE_TOO_BIG);
            assert_eq!(CreateIoRing(IORING_VERSION_3, 0, 8, MAX_CQ_SIZE + 1, &mut ring), IORING_E_COMPLETION_QUEUE_TOO_BIG);

            // Create valid ring (advisory flags in upper 32 bits accepted).
            assert_eq!(CreateIoRing(IORING_VERSION_3, 1u64 << 32, 4, 8, &mut ring), S_OK);
            assert!(!ring.is_null());

            // Attach completion event.
            let ev = CreateEventW(std::ptr::null_mut(), TRUE, FALSE, std::ptr::null());
            assert!(!ev.is_null());
            assert_eq!(SetIoRingCompletionEvent(ring, ev), S_OK);
            assert_eq!(WaitForSingleObject(ev, 0), WAIT_TIMEOUT);

            // Mount a temp directory and open a real file handle via CreateFileW.
            let tmp_dir = std::env::temp_dir().join(format!("port_ioring_dir_{}", std::process::id()));
            std::fs::create_dir_all(&tmp_dir).unwrap();
            let tmp = tmp_dir.join("sample.bin");
            let payload = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ";
            std::fs::write(&tmp, payload).unwrap();
            crate::path::add_mount("R:\\IoRingTest", &tmp_dir);
            let wpath = crate::strings::to_wide_z("R:\\IoRingTest\\sample.bin");
            let fh = CreateFileW(
                wpath.as_ptr(),
                TEST_GENERIC_READ,
                1 | 2, // FILE_SHARE_READ | FILE_SHARE_WRITE
                std::ptr::null_mut(),
                TEST_OPEN_EXISTING,
                0,
                std::ptr::null_mut(),
            );
            assert_ne!(fh, INVALID_HANDLE_VALUE);

            // Queue RegisterBuffers + Registered ReadFile + Raw ReadFile + EOF ReadFile in one batch!
            let mut reg_buf = [0u8; 32];
            let mut raw_buf = [0u8; 16];
            let mut eof_buf = [0u8; 8];
            let reg_infos = [IORING_BUFFER_INFO {
                address: reg_buf.as_mut_ptr() as *mut c_void,
                length: reg_buf.len() as u32,
            }];
            assert_eq!(
                BuildIoRingRegisterBuffers(ring, 1, reg_infos.as_ptr(), 0x1001),
                S_OK
            );

            let fref = IORING_HANDLE_REF {
                kind: IORING_REF_RAW,
                _pad: 0,
                handle_or_index: fh as usize,
            };
            let dref_reg = IORING_BUFFER_REF {
                kind: IORING_REF_REGISTERED,
                _pad: 0,
                // index = 0 (lo32), offset = 4 (hi32)
                raw_or_registered: (4u64 << 32) | 0u64,
            };
            assert_eq!(
                BuildIoRingReadFile(ring, &fref, &dref_reg, 10, 10, 0x1002, IOSQE_FLAGS_DRAIN_PRECEDING_OPS),
                S_OK
            );

            let dref_raw = IORING_BUFFER_REF {
                kind: IORING_REF_RAW,
                _pad: 0,
                raw_or_registered: raw_buf.as_mut_ptr() as u64,
            };
            assert_eq!(
                BuildIoRingReadFile(ring, &fref, &dref_raw, 10, 0, 0x1003, IOSQE_FLAGS_NONE),
                S_OK
            );

            let dref_eof = IORING_BUFFER_REF {
                kind: IORING_REF_RAW,
                _pad: 0,
                raw_or_registered: eof_buf.as_mut_ptr() as u64,
            };
            assert_eq!(
                BuildIoRingReadFile(ring, &fref, &dref_eof, 8, 1024, 0x1004, IOSQE_FLAGS_NONE),
                S_OK
            );

            // 5th SQE overflows sq_cap == 4!
            assert_eq!(
                BuildIoRingReadFile(ring, &fref, &dref_raw, 4, 0, 0x1005, IOSQE_FLAGS_NONE),
                IORING_E_SUBMISSION_QUEUE_FULL
            );

            let mut submitted = 0u32;
            assert_eq!(SubmitIoRing(ring, 4, u32::MAX, &mut submitted), S_OK);
            assert_eq!(submitted, 4);
            // Completion event must be signaled on empty -> non-empty transition.
            assert_eq!(WaitForSingleObject(ev, 0), WAIT_OBJECT_0);
            assert_eq!(ResetEvent(ev), TRUE);

            let mut cqe = IORING_CQE {
                user_data: 0,
                result_code: -1,
                information: 0,
            };
            // CQE 1: RegisterBuffers
            assert_eq!(PopIoRingCompletion(ring, &mut cqe), S_OK);
            assert_eq!(cqe.user_data, 0x1001);
            assert_eq!(cqe.result_code, S_OK);

            // CQE 2: Registered ReadFile at buffer offset 4, file offset 10 ("ABCDEFGHIJ")
            assert_eq!(PopIoRingCompletion(ring, &mut cqe), S_OK);
            assert_eq!(cqe.user_data, 0x1002);
            assert_eq!(cqe.result_code, S_OK);
            assert_eq!(cqe.information, 10);
            assert_eq!(&reg_buf[..4], &[0, 0, 0, 0]);
            assert_eq!(&reg_buf[4..14], b"ABCDEFGHIJ");

            // CQE 3: Raw ReadFile at file offset 0 ("0123456789")
            assert_eq!(PopIoRingCompletion(ring, &mut cqe), S_OK);
            assert_eq!(cqe.user_data, 0x1003);
            assert_eq!(cqe.result_code, S_OK);
            assert_eq!(cqe.information, 10);
            assert_eq!(&raw_buf[..10], b"0123456789");

            // CQE 4: Past-EOF ReadFile returns HRESULT_ERROR_HANDLE_EOF with 0 bytes.
            assert_eq!(PopIoRingCompletion(ring, &mut cqe), S_OK);
            assert_eq!(cqe.user_data, 0x1004);
            assert_eq!(cqe.result_code, HRESULT_ERROR_HANDLE_EOF);
            assert_eq!(cqe.information, 0);

            // Queue now empty -> S_FALSE without modifying CQE.
            cqe.user_data = 0xDEAD;
            assert_eq!(PopIoRingCompletion(ring, &mut cqe), S_FALSE);
            assert_eq!(cqe.user_data, 0xDEAD);

            // Registered buffer out-of-bounds read fails cleanly in CQE.
            let dref_oob = IORING_BUFFER_REF {
                kind: IORING_REF_REGISTERED,
                _pad: 0,
                raw_or_registered: (30u64 << 32) | 0u64,
            };
            assert_eq!(
                BuildIoRingReadFile(ring, &fref, &dref_oob, 10, 0, 0x2001, 0),
                S_OK
            );
            assert_eq!(SubmitIoRing(ring, 1, 0, &mut submitted), S_OK);
            assert_eq!(submitted, 1);
            assert_eq!(WaitForSingleObject(ev, 0), WAIT_OBJECT_0);
            assert_eq!(PopIoRingCompletion(ring, &mut cqe), S_OK);
            assert_eq!(cqe.user_data, 0x2001);
            assert_eq!(cqe.result_code, E_INVALIDARG);

            // Write-only handle fails with E_ACCESSDENIED (even for 0-byte read).
            let fh_wo = CreateFileW(
                wpath.as_ptr(),
                TEST_GENERIC_WRITE,
                1 | 2,
                std::ptr::null_mut(),
                TEST_OPEN_EXISTING,
                0,
                std::ptr::null_mut(),
            );
            assert_ne!(fh_wo, INVALID_HANDLE_VALUE);
            let fref_wo = IORING_HANDLE_REF {
                kind: IORING_REF_RAW,
                _pad: 0,
                handle_or_index: fh_wo as usize,
            };
            assert_eq!(BuildIoRingReadFile(ring, &fref_wo, &dref_raw, 0, 0, 0x2002, 0), S_OK);
            // Unregistering buffers with count=0 clears the registered table.
            assert_eq!(BuildIoRingRegisterBuffers(ring, 0, std::ptr::null(), 0x2003), S_OK);
            assert_eq!(BuildIoRingReadFile(ring, &fref, &dref_reg, 4, 0, 0x2004, 0), S_OK);
            assert_eq!(SubmitIoRing(ring, 3, 0, &mut submitted), S_OK);
            assert_eq!(submitted, 3);
            assert_eq!(PopIoRingCompletion(ring, &mut cqe), S_OK);
            assert_eq!((cqe.user_data, cqe.result_code), (0x2002, E_ACCESSDENIED));
            assert_eq!(PopIoRingCompletion(ring, &mut cqe), S_OK);
            assert_eq!((cqe.user_data, cqe.result_code), (0x2003, S_OK));
            assert_eq!(PopIoRingCompletion(ring, &mut cqe), S_OK);
            assert_eq!((cqe.user_data, cqe.result_code), (0x2004, E_INVALIDARG));

            // Partial CQ space must reject the whole batch without mutating SQ:
            // with sq_cap=4, cq_cap=8, leave 7 unconsumed completions (free_cq=1), queue 4 reads ->
            // SubmitIoRing must return IORING_E_COMPLETION_QUEUE_TOO_FULL with submitted=0 and keep all 4 queued.
            for i in 0..4usize {
                assert_eq!(BuildIoRingReadFile(ring, &fref, &dref_raw, 4, 0, 0x3000 + i, 0), S_OK);
            }
            assert_eq!(SubmitIoRing(ring, 4, 0, &mut submitted), S_OK);
            assert_eq!(submitted, 4);
            for i in 0..3usize {
                assert_eq!(BuildIoRingReadFile(ring, &fref, &dref_raw, 4, 0, 0x3100 + i, 0), S_OK);
            }
            assert_eq!(SubmitIoRing(ring, 3, 0, &mut submitted), S_OK);
            assert_eq!(submitted, 3);
            // CQ now holds 7 of 8 entries (1 free slot). Queue a full batch of 4 reads.
            for i in 0..4usize {
                assert_eq!(BuildIoRingReadFile(ring, &fref, &dref_raw, 4, 0, 0x3200 + i, 0), S_OK);
            }
            submitted = 99;
            assert_eq!(SubmitIoRing(ring, 0, 0, &mut submitted), IORING_E_COMPLETION_QUEUE_TOO_FULL);
            assert_eq!(submitted, 0);
            // SQ must still be full (none of the 4 entries were consumed).
            assert_eq!(
                BuildIoRingReadFile(ring, &fref, &dref_raw, 4, 0, 0x3299, 0),
                IORING_E_SUBMISSION_QUEUE_FULL
            );
            // Pop 3 entries (leaving 4 in CQ -> 4 free slots), then resubmit all 4 cleanly.
            for _ in 0..3 {
                assert_eq!(PopIoRingCompletion(ring, &mut cqe), S_OK);
            }
            assert_eq!(SubmitIoRing(ring, 4, 0, &mut submitted), S_OK);
            assert_eq!(submitted, 4);
            // Drain remaining 4 + 4 = 8 completions and verify the 4 batch entries arrived intact.
            for _ in 0..4 {
                assert_eq!(PopIoRingCompletion(ring, &mut cqe), S_OK);
            }
            for i in 0..4usize {
                assert_eq!(PopIoRingCompletion(ring, &mut cqe), S_OK);
                assert_eq!((cqe.user_data, cqe.result_code, cqe.information), (0x3200 + i, S_OK, 4));
            }
            assert_eq!(PopIoRingCompletion(ring, &mut cqe), S_FALSE);

            // Explicit small completionQueueSize must still enforce cq_cap >= 2 * sq_cap.
            let mut small_cq_ring: HIORING = std::ptr::null_mut();
            assert_eq!(CreateIoRing(IORING_VERSION_3, 0, 8, 1, &mut small_cq_ring), S_OK);
            for round in 0..2usize {
                for i in 0..8usize {
                    assert_eq!(
                        BuildIoRingReadFile(small_cq_ring, &fref, &dref_raw, 2, 0, 0x4000 + round * 16 + i, 0),
                        S_OK
                    );
                }
                assert_eq!(SubmitIoRing(small_cq_ring, 8, 0, &mut submitted), S_OK);
                assert_eq!(submitted, 8);
            }
            assert_eq!(CloseIoRing(small_cq_ring), S_OK);

            // Clean up handles and ring; double close returns E_HANDLE.
            assert_eq!(CloseIoRing(ring), S_OK);
            assert_eq!(CloseIoRing(ring), E_HANDLE);
            assert_eq!(CloseHandle(fh_wo), TRUE);
            assert_eq!(CloseHandle(fh), TRUE);
            assert_eq!(CloseHandle(ev), TRUE);
            let _ = std::fs::remove_dir_all(&tmp_dir);
        }
    }
}
