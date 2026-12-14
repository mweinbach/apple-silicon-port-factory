//! ESE tracing controller (`JetTracing`) and WinDbg extension version handshake
//! (`DebugExtensionInitialize`).
//!
//! ABI and tag/op numbering follow Microsoft's open-source ESE
//! (`jethdr.w`, `jetapi.cxx`, `trace.cxx`, and `edbg.cxx`).

use super::*;
use std::cell::Cell;

const JET_TRACEOP_SET_GLOBAL: u32 = 1;
const JET_TRACEOP_SET_TAG: u32 = 2;
const JET_TRACEOP_SET_ALL_TAGS: u32 = 3;
const JET_TRACEOP_SET_MESSAGE_PREFIX: u32 = 4;
const JET_TRACEOP_REGISTER_TAG: u32 = 5;
const JET_TRACEOP_REGISTER_ALL_TAGS: u32 = 6;
const JET_TRACEOP_SET_EMIT_CALLBACK: u32 = 7;
const JET_TRACEOP_SET_THREADID_FILTER: u32 = 8;
const JET_TRACEOP_SET_DBID_FILTER: u32 = 9;

pub(super) const JET_TRACETAG_API: u32 = 4;
pub(super) const JET_TRACETAG_DDL_WRITE: u32 = 15;
pub(super) const JET_TRACETAG_INSTANCES: u32 = 19;
pub(super) const JET_TRACETAG_DATABASES: u32 = 20;
pub(super) const JET_TRACETAG_SESSIONS: u32 = 21;
pub(super) const JET_TRACETAG_TRANSACTIONS: u32 = 28;
pub(super) const JET_TRACETAG_BACKUP: u32 = 31;
const JET_TRACETAG_MAX: usize = 60;

const DBID_FILTER_ALL: u32 = 0x7fff_ffff;
const E_INVALIDARG: i32 = 0x8007_0057u32 as i32;

// Exact order from Microsoft ESE jethdr.w (JET_TRACETAG 0..JET_tracetagMax).
// Each string is NUL-terminated so it can be passed directly as JET_PCSTR.
static TRACE_DESCS: [&[u8]; JET_TRACETAG_MAX] = [
    b"Null\0",
    b"Information\0",
    b"Errors\0",
    b"Asserts\0",
    b"API\0",
    b"InitTerm\0",
    b"BufferManager\0",
    b"BufferManagerHashedLatches\0",
    b"IO\0",
    b"Memory\0",
    b"VersionStore\0",
    b"VersionStoreOOM\0",
    b"VersionCleanup\0",
    b"Catalog\0",
    b"DDLRead\0",
    b"DDLWrite\0",
    b"DMLRead\0",
    b"DMLWrite\0",
    b"DMLConflicts\0",
    b"Instances\0",
    b"Databases\0",
    b"Sessions\0",
    b"Cursors\0",
    b"CursorNavigation\0",
    b"CursorPageRefs\0",
    b"Btree\0",
    b"Space\0",
    b"FCBs\0",
    b"Transactions\0",
    b"Logging\0",
    b"Recovery\0",
    b"Backup\0",
    b"Restore\0",
    b"OLD\0",
    b"Eventlog\0",
    b"BufferManagerMaintTasks\0",
    b"SpaceManagement\0",
    b"SpaceInternal\0",
    b"IOQueue\0",
    b"DiskVolumeManagement\0",
    b"Callbacks\0",
    b"IOProblems\0",
    b"Upgrade\0",
    b"RecoveryValidation\0",
    b"BufferManagerBufferCacheState\0",
    b"BufferManagerBufferDirtyState\0",
    b"TimerQueue\0",
    b"SortPerf\0",
    b"OLDRegistration\0",
    b"OLDWork\0",
    b"SysInitTerm\0",
    b"VersionAndStagingChecks\0",
    b"File\0",
    b"FlushFileBuffers\0",
    b"CheckpointUpdate\0",
    b"Diagnostics\0",
    b"BlockCache\0",
    b"RBS\0",
    b"RBSCleaner\0",
    b"BlockCacheOperations\0",
];

struct TracingState {
    global_enabled: bool,
    tag_enabled: [bool; JET_TRACETAG_MAX],
    tag_data: [usize; JET_TRACETAG_MAX],
    emit_callback: usize,
    threadid_filter: u32,
    dbid_filter: u32,
    prefix: Option<Vec<u8>>,
}

impl TracingState {
    fn new() -> Self {
        Self {
            global_enabled: false,
            tag_enabled: [false; JET_TRACETAG_MAX],
            tag_data: [0; JET_TRACETAG_MAX],
            emit_callback: 0,
            threadid_filter: 0,
            dbid_filter: DBID_FILTER_ALL,
            prefix: None,
        }
    }
}

fn tracing_state() -> &'static Mutex<TracingState> {
    static STATE: OnceLock<Mutex<TracingState>> = OnceLock::new();
    STATE.get_or_init(|| Mutex::new(TracingState::new()))
}

thread_local! {
    static IN_EMIT: Cell<bool> = const { Cell::new(false) };
}

struct EmitGuard;
impl Drop for EmitGuard {
    fn drop(&mut self) {
        IN_EMIT.with(|flag| flag.set(false));
    }
}

/// Emit a trace message to the registered guest `JET_PFNTRACEEMIT` callback if
/// tracing is enabled and the tag, thread ID, and DBID filters all pass.
/// Callers must NOT hold `esent_state()` while invoking this helper.
pub(super) fn emit(tag: u32, dbid: Option<JET_DBID>, message: &str) {
    let idx = tag as usize;
    if idx == 0 || idx >= JET_TRACETAG_MAX {
        return;
    }
    if IN_EMIT.with(Cell::get) {
        return;
    }
    let (cb, ul, prefix) = {
        let st = tracing_state().lock().unwrap_or_else(|e| e.into_inner());
        if !st.global_enabled || !st.tag_enabled[idx] || st.emit_callback == 0 {
            return;
        }
        if st.threadid_filter != 0 {
            if st.threadid_filter == u32::MAX || st.threadid_filter != crate::teb::current_tid() {
                return;
            }
        }
        if let Some(id) = dbid {
            if st.dbid_filter != DBID_FILTER_ALL
                && (st.dbid_filter == JET_dbidNil || st.dbid_filter != id)
            {
                return;
            }
        }
        (st.emit_callback, st.tag_data[idx], st.prefix.clone())
    };
    if !callbacks::valid_callback(cb) {
        return;
    }
    let mut msg_buf = Vec::with_capacity(message.len() + 1);
    msg_buf.extend_from_slice(message.as_bytes());
    msg_buf.push(0);
    let prefix_ptr = prefix
        .as_ref()
        .map_or(0u64, |buf| buf.as_ptr() as usize as u64);

    IN_EMIT.with(|flag| flag.set(true));
    let _guard = EmitGuard;
    unsafe {
        let _ = crate::call_guest8(
            cb,
            tag as u64,
            prefix_ptr,
            msg_buf.as_ptr() as usize as u64,
            ul as u64,
            0,
            0,
            0,
            0,
        );
    }
}

unsafe fn register_single_tag(tag: u32, cb: usize) -> JET_ERR {
    let idx = tag as usize;
    if idx == 0 || idx >= JET_TRACETAG_MAX || !callbacks::valid_callback(cb) {
        return JET_errInvalidParameter;
    }
    let desc = TRACE_DESCS[idx];
    let mut registered: usize = 0;
    let _ = crate::call_guest8(
        cb,
        tag as u64,
        desc.as_ptr() as usize as u64,
        std::ptr::addr_of_mut!(registered) as usize as u64,
        0,
        0,
        0,
        0,
        0,
    );
    let mut st = tracing_state().lock().unwrap_or_else(|e| e.into_inner());
    st.tag_data[idx] = registered;
    JET_errSuccess
}

pub unsafe extern "win64" fn JetTracing(
    traceop: u32,
    tracetag: u32,
    ul: usize,
) -> JET_ERR {
    match traceop {
        JET_TRACEOP_SET_GLOBAL => {
            let mut st = tracing_state().lock().unwrap_or_else(|e| e.into_inner());
            st.global_enabled = ul != 0;
            JET_errSuccess
        }
        JET_TRACEOP_SET_TAG => {
            let idx = tracetag as usize;
            if idx == 0 || idx >= JET_TRACETAG_MAX {
                return JET_errInvalidParameter;
            }
            let mut st = tracing_state().lock().unwrap_or_else(|e| e.into_inner());
            st.tag_enabled[idx] = ul != 0;
            JET_errSuccess
        }
        JET_TRACEOP_SET_ALL_TAGS => {
            let mut st = tracing_state().lock().unwrap_or_else(|e| e.into_inner());
            for enabled in &mut st.tag_enabled[1..JET_TRACETAG_MAX] {
                *enabled = ul != 0;
            }
            JET_errSuccess
        }
        JET_TRACEOP_SET_MESSAGE_PREFIX => {
            let prefix = if ul == 0 {
                None
            } else {
                let Ok(text) = crate::kernel32::memory::read_terminated_text(ul, false, 256) else {
                    return JET_errInvalidParameter;
                };
                let mut bytes = text.into_bytes();
                bytes.push(0);
                Some(bytes)
            };
            let mut st = tracing_state().lock().unwrap_or_else(|e| e.into_inner());
            st.prefix = prefix;
            JET_errSuccess
        }
        JET_TRACEOP_REGISTER_TAG => register_single_tag(tracetag, ul),
        JET_TRACEOP_REGISTER_ALL_TAGS => {
            if !callbacks::valid_callback(ul) {
                return JET_errInvalidParameter;
            }
            for tag in 1..JET_TRACETAG_MAX as u32 {
                let rc = register_single_tag(tag, ul);
                if rc < 0 {
                    return rc;
                }
            }
            JET_errSuccess
        }
        JET_TRACEOP_SET_EMIT_CALLBACK => {
            if ul != 0 && !callbacks::valid_callback(ul) {
                return JET_errInvalidParameter;
            }
            let mut st = tracing_state().lock().unwrap_or_else(|e| e.into_inner());
            st.emit_callback = ul;
            JET_errSuccess
        }
        JET_TRACEOP_SET_THREADID_FILTER => {
            let mut st = tracing_state().lock().unwrap_or_else(|e| e.into_inner());
            st.threadid_filter = ul as u32;
            JET_errSuccess
        }
        JET_TRACEOP_SET_DBID_FILTER => {
            let mut st = tracing_state().lock().unwrap_or_else(|e| e.into_inner());
            st.dbid_filter = ul as u32;
            JET_errSuccess
        }
        _ => JET_errInvalidParameter,
    }
}

/// Microsoft ESE `edbg.cxx`: WinDbg debugger extension initialization handshake.
/// Reports `DEBUG_EXTENSION_VERSION(10, 0)` and zero extension flags.
pub unsafe extern "win64" fn DebugExtensionInitialize(
    version: *mut u32,
    flags: *mut u32,
) -> i32 {
    if !valid_array(version, 1, true) || !valid_array(flags, 1, true) {
        return E_INVALIDARG;
    }
    version.write_unaligned((10u32 << 16) | 0u32);
    flags.write_unaligned(0u32);
    0 // S_OK
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::{null, null_mut};
    use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};

    static REG_COUNT: AtomicU32 = AtomicU32::new(0);
    static EMIT_COUNT: AtomicU32 = AtomicU32::new(0);
    static LAST_TAG: AtomicU32 = AtomicU32::new(0);
    static LAST_DATA: AtomicUsize = AtomicUsize::new(0);

    unsafe extern "win64" fn test_register_cb(
        tag: u32,
        desc: *const u8,
        pul: *mut usize,
    ) {
        if !desc.is_null() && !pul.is_null() && *desc != 0 {
            REG_COUNT.fetch_add(1, Ordering::SeqCst);
            pul.write_unaligned(0xA500_0000usize | (tag as usize));
        }
    }

    unsafe extern "win64" fn test_emit_cb(
        tag: u32,
        _prefix: *const u8,
        msg: *const u8,
        ul: usize,
    ) {
        if !msg.is_null() && *msg != 0 {
            EMIT_COUNT.fetch_add(1, Ordering::SeqCst);
            LAST_TAG.store(tag, Ordering::SeqCst);
            LAST_DATA.store(ul, Ordering::SeqCst);
        }
    }

    #[test]
    fn tracing_registers_filters_and_emits_and_dbgext_reports_version() {
        unsafe {
            // DebugExtensionInitialize: null rejection and unaligned output
            let mut raw = [0xAAu8; 12];
            let ver_ptr = raw.as_mut_ptr().add(1).cast::<u32>();
            let flg_ptr = raw.as_mut_ptr().add(5).cast::<u32>();
            assert_eq!(DebugExtensionInitialize(null_mut(), flg_ptr), E_INVALIDARG);
            assert_eq!(DebugExtensionInitialize(ver_ptr, null_mut()), E_INVALIDARG);
            assert_eq!(DebugExtensionInitialize(ver_ptr, flg_ptr), 0);
            assert_eq!(ver_ptr.read_unaligned(), 0x000A_0000);
            assert_eq!(flg_ptr.read_unaligned(), 0);
            assert_eq!((raw[0], raw[9]), (0xAA, 0xAA));

            // Negative checks for JetTracing
            assert_eq!(JetTracing(0, 0, 0), JET_errInvalidParameter);
            assert_eq!(JetTracing(10, 0, 0), JET_errInvalidParameter);
            assert_eq!(JetTracing(JET_TRACEOP_SET_TAG, 0, 1), JET_errInvalidParameter);
            assert_eq!(
                JetTracing(JET_TRACEOP_SET_TAG, JET_TRACETAG_MAX as u32, 1),
                JET_errInvalidParameter
            );
            assert_eq!(
                JetTracing(JET_TRACEOP_REGISTER_TAG, JET_TRACETAG_API, 0),
                JET_errInvalidParameter
            );
            assert_eq!(
                JetTracing(JET_TRACEOP_REGISTER_ALL_TAGS, 0, 0),
                JET_errInvalidParameter
            );

            let reg_cb = test_register_cb as *const () as usize;
            let emit_cb = test_emit_cb as *const () as usize;
            crate::register_native_va(reg_cb as u64, reg_cb);
            crate::register_native_va(emit_cb as u64, emit_cb);

            REG_COUNT.store(0, Ordering::SeqCst);
            EMIT_COUNT.store(0, Ordering::SeqCst);
            LAST_TAG.store(0, Ordering::SeqCst);
            LAST_DATA.store(0, Ordering::SeqCst);

            assert_eq!(JetTracing(JET_TRACEOP_REGISTER_ALL_TAGS, 0, reg_cb), 0);
            assert_eq!(REG_COUNT.load(Ordering::SeqCst), (JET_TRACETAG_MAX - 1) as u32);
            assert_eq!(JetTracing(JET_TRACEOP_SET_EMIT_CALLBACK, 0, emit_cb), 0);
            assert_eq!(JetTracing(JET_TRACEOP_SET_GLOBAL, 0, 1), 0);
            assert_eq!(JetTracing(JET_TRACEOP_SET_ALL_TAGS, 0, 0), 0);
            assert_eq!(JetTracing(JET_TRACEOP_SET_TAG, JET_TRACETAG_API, 1), 0);
            assert_eq!(
                JetTracing(JET_TRACEOP_SET_MESSAGE_PREFIX, 0, b"ESE:\0".as_ptr() as usize),
                0
            );

            // Emit via JetGetVersion on a real session
            let mut inst = JET_instanceNil;
            assert_eq!(JetCreateInstanceA(&mut inst, b"TraceInst\0".as_ptr()), 0);
            assert_eq!(JetInit(&mut inst), 0);
            let mut sid = JET_sesidNil;
            assert_eq!(JetBeginSessionA(inst, &mut sid, null(), null()), 0);
            let mut ver = 0u32;
            let before = EMIT_COUNT.load(Ordering::SeqCst);
            assert_eq!(JetGetVersion(sid, &mut ver), 0);
            assert!(EMIT_COUNT.load(Ordering::SeqCst) > before);
            assert_eq!(LAST_TAG.load(Ordering::SeqCst), JET_TRACETAG_API);
            assert_eq!(
                LAST_DATA.load(Ordering::SeqCst),
                0xA500_0000usize | (JET_TRACETAG_API as usize)
            );

            // Thread filter = -1 suppresses emission
            assert_eq!(
                JetTracing(JET_TRACEOP_SET_THREADID_FILTER, 0, u32::MAX as usize),
                0
            );
            let muted = EMIT_COUNT.load(Ordering::SeqCst);
            assert_eq!(JetGetVersion(sid, &mut ver), 0);
            assert_eq!(EMIT_COUNT.load(Ordering::SeqCst), muted);

            // Clean up global tracing state
            assert_eq!(JetTracing(JET_TRACEOP_SET_THREADID_FILTER, 0, 0), 0);
            assert_eq!(JetTracing(JET_TRACEOP_SET_DBID_FILTER, 0, DBID_FILTER_ALL as usize), 0);
            assert_eq!(JetTracing(JET_TRACEOP_SET_MESSAGE_PREFIX, 0, 0), 0);
            assert_eq!(JetTracing(JET_TRACEOP_SET_EMIT_CALLBACK, 0, 0), 0);
            assert_eq!(JetTracing(JET_TRACEOP_SET_ALL_TAGS, 0, 0), 0);
            assert_eq!(JetTracing(JET_TRACEOP_SET_GLOBAL, 0, 0), 0);
            assert_eq!(JetEndSession(sid, 0), 0);
            assert_eq!(JetTerm(inst), 0);
        }
    }
}
