//! Verified guest-local Windows x64 `rpcrt4.dll` ETW event logging export
//! (`rpcrt4::wmi182`):
//! - `I_RpcLogEvent` (backed by guest `Microsoft-Windows-RPC` ETW provider
//!   `RpcEtwGuid` `{6ad52b32-d609-4be9-ae07-ce8dae937e39}`).
//!
//! # Primary factual ABI & behavior evidence (static read-only PE + PDB inspection)
//! Verified against three retail Windows x64 `rpcrt4.dll` binaries paired with
//! their exact CodeView `S_PUB32` PDBs (no execution):
//! - Retail Windows 10 RTM `10.0.10240.17643` x64 `rpcrt4.dll` (SHA-256
//!   `0cdb3622f1d6eb28574174839627f736f98202230241b09373db1950c2db20ca`,
//!   `rpcrt4.pdb` GUID/age `6668A296015745D48B7B5E4F267281BC1`):
//!   - `I_RpcLogEvent`: ord `#1079`, RVA `0xb830` -> cold `0x7cbd0` ->
//!     `LogEventToEtw` `0x79bfc`.
//!   - `RpcEtwGuid` RVA `0xe7b18`, `EtwEventSubjectFilter` RVA `0xf4ea4`,
//!     `RPCLogEvent` RVA `0xf3eb8`, `RpcHttpLogEventStartEvent` RVA `0xf3e98`,
//!     `RpcHttpLogEventStopEvent` RVA `0xf3ea8`.
//!   - `I_RpcEnableWmiTrace`: ord `#1066`, RVA `0xb0c60`: stores `rcx` into dead
//!     BSS `?WmiTraceFn@@3P6AKIPEBU_GUID@@_KZZEA` (RVA `0x1102b8`, 0 other xrefs),
//!     writes `&WmiTraceData` (`?WmiTraceData@@3U_WMILIB_REG_STRUCT@@A`, RVA
//!     `0x110270`, 32 zeroed BSS bytes, 0 other xrefs) to `*rdx`, returns `0`.
//! - Retail Windows 10 `10.0.19041.508` x64 `rpcrt4.dll` (SHA-256
//!   `c81b48fd6c9a69c5b1e9f3aff0deed60455ec6a2b026385e1ef1c244f78b48ab`,
//!   `rpcrt4.pdb` GUID/age `A7C4DF1018334B21D2FE221D3FBF28EE1`):
//!   - `I_RpcLogEvent`: ord `#1082`, RVA `0x36500` -> cold `0x85d3a` ->
//!     `LogEventToEtw` `0xa1d10` (`McTemplateU0uuxxx_EtwEventWriteTransfer`
//!     `0xa2ef0`, `McTemplateU0qqxx_EtwEventWriteTransfer` `0xa2e54`).
//!   - `RpcEtwGuid` RVA `0xf05a8`, `EtwEventSubjectFilter` RVA `0xf3e24`,
//!     `RPCLogEvent` RVA `0xf3dd8`, `RpcHttpLogEventStartEvent` RVA `0xf3db8`,
//!     `RpcHttpLogEventStopEvent` RVA `0xf3dc8`.
//!   - `I_RpcEnableWmiTrace`: ord `#1066`, RVA `0xa48d0`: `WmiTraceFn` removed;
//!     4-instruction inert stub `lea rax, [WmiTraceData (0x10e440)]; mov [rdx], rax;
//!     xor eax, eax; ret` (32 zeroed BSS bytes, 0 other xrefs).
//! - Retail Windows 11 `10.0.26100.268` x64 `rpcrt4.dll` (SHA-256
//!   `159a1b38ef60eaf292240b91d2ffe9787dd8e62d78c4e5de46021613680db004`,
//!   `rpcrt4.pdb` GUID/age `441BD359451B82AFBF0374F5081345E31`):
//!   - `I_RpcLogEvent`: ord `#1082`, RVA `0xa0a10` -> `?LogEvent@@YAXEEPEAX0_KHH@Z`
//!     `0x34250`, `?LogRpcHttpEvent@@YAX_J00@Z` `0xa5468`,
//!     `McTemplateU0qqxx_EtwEventWriteTransfer` `0xaf9b8`,
//!     `McGenEventWrite_EtwEventWriteTransfer` `0x34e50`.
//!   - `RpcEtwGuid` RVA `0xec318`, `EtwEventSubjectFilter` RVA `0xea880`,
//!     `RPCLogEvent` RVA `0xea888`, `RpcHttpLogEventStartEvent` RVA `0xecf50`,
//!     `RpcHttpLogEventStopEvent` RVA `0xecf60`.
//!   - `I_RpcEnableWmiTrace`: ord `#1066`, RVA `0xb1240`: identical 4-instruction
//!     inert stub (`WmiTraceData` RVA `0x102ee0`, 0 other xrefs).
//!
//! # Verified `I_RpcLogEvent` contract
//! - Win64 x64 ABI: `void RPC_ENTRY I_RpcLogEvent(u8 subject, u8 verb, const void
//!   *subject_pointer, const void *object_pointer, u32 data)`. All three retail
//!   builds explicitly zero-extend the 5th argument from 32-bit `DWORD` to `u64`
//!   (`mov eax, dword ptr [rsp+0x28]; mov qword ptr [rsp+0x28], rax`) before
//!   forwarding to `LogEvent`/`LogEventToEtw`.
//! - Registers `RpcEtwGuid` (`{6ad52b32-d609-4be9-ae07-ce8dae937e39}`) once with
//!   the guest ETW runtime (`advapi32::EventRegister`).
//! - Drops events whose `subject` is in `EtwEventSubjectFilter` (`b'H'`, `b'b'`,
//!   `b'B'`, `b'r'`).
//! - Special-cases `(subject == b'2' (0x32), verb == b'o' (0x6f))` via
//!   `LogRpcHttpEvent`: selects `RpcHttpLogEventStartEvent` (id `12`, opcode `1`)
//!   when `(object_pointer as u64) & 0xffff_ffff_ff00_0000 != 0` and
//!   `RpcHttpLogEventStopEvent` (id `13`, opcode `2`) otherwise, emitting 24 bytes
//!   (`u32 (obj & 0xffff)`, `u32 ((obj >> 16) & 0xff)`, `u64 subject_pointer`,
//!   `u64 data`).
//! - All other `(subject, verb)` pairs emit `RPCLogEvent` (id `4`, opcode `0`),
//!   26 bytes (`u8 subject`, `u8 verb`, `u64 subject_pointer`, `u64 object_pointer`,
//!   `u64 data`).
//! - Both descriptors use version `1`, channel `17`, level `5` (`VERBOSE`), task
//!   `3`, keyword `0x4000_0000_0000_0000`, and gate emission on active guest ETW
//!   listeners (`advapi32::EventEnabled`). Pointers are logged as opaque 64-bit
//!   values and never dereferenced. `LastError` is preserved.
//!
//! # Intentionally withheld
//! - `I_RpcEnableWmiTrace` (ord `#1066`): retired legacy WPP/WMI hook whose
//!   retail Win10/11 body is a 4-instruction inert constant stub returning `0` and
//!   the address of a dead, zero-filled 32-byte `_WMILIB_REG_STRUCT` BSS buffer
//!   with zero readers or writers anywhere in `rpcrt4.dll` and no connection to
//!   `RpcEtwGuid` or any ETW session. Withheld rather than emitting a retired
//!   no-op/constant stub.
//!
//! SPDX-License-Identifier: LGPL-2.1-or-later

use crate::advapi32;
use std::ffi::c_void;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicU64, Ordering};

/// `Microsoft-Windows-RPC` (`RpcEtwGuid`):
/// `{6ad52b32-d609-4be9-ae07-ce8dae937e39}` (Windows little-endian GUID bytes).
const RPC_ETW_PROVIDER_GUID: [u8; 16] = [
    0x32, 0x2b, 0xd5, 0x6a, 0x09, 0xd6, 0xe9, 0x4b, 0xae, 0x07, 0xce, 0x8d, 0xae, 0x93, 0x7e, 0x39,
];

/// Debug channel keyword verified in `RpcEtwGuid_Context` bit 3 and all three
/// `I_RpcLogEvent` descriptors across Win10 RTM, Win10 2004, and Win11 24H2.
const RPC_ETW_DEBUG_KEYWORD: u64 = 0x4000_0000_0000_0000;

/// Retail `EtwEventSubjectFilter` byte array (`"HbBr"`).
const FILTERED_SUBJECTS: [u8; 4] = [b'H', b'b', b'B', b'r'];

const SUBJECT_HTTP: u8 = b'2';
const VERB_HTTP_IO: u8 = b'o';
const HTTP_START_MASK: u64 = 0xffff_ffff_ff00_0000;

const fn event_descriptor(
    id: u16,
    version: u8,
    channel: u8,
    level: u8,
    opcode: u8,
    task: u16,
    keyword: u64,
) -> [u8; 16] {
    let id_b = id.to_le_bytes();
    let task_b = task.to_le_bytes();
    let kw_b = keyword.to_le_bytes();
    [
        id_b[0], id_b[1], version, channel, level, opcode, task_b[0], task_b[1], kw_b[0], kw_b[1],
        kw_b[2], kw_b[3], kw_b[4], kw_b[5], kw_b[6], kw_b[7],
    ]
}

const RPC_LOG_EVENT_DESC: [u8; 16] =
    event_descriptor(4, 1, 17, 5, 0, 3, RPC_ETW_DEBUG_KEYWORD);
const RPC_HTTP_START_DESC: [u8; 16] =
    event_descriptor(12, 1, 17, 5, 1, 3, RPC_ETW_DEBUG_KEYWORD);
const RPC_HTTP_STOP_DESC: [u8; 16] =
    event_descriptor(13, 1, 17, 5, 2, 3, RPC_ETW_DEBUG_KEYWORD);

#[repr(C)]
#[derive(Clone, Copy)]
struct EventDataDescriptor {
    ptr: u64,
    size: u32,
    data_type: u8,
    reserved1: u8,
    reserved2: u16,
}

impl EventDataDescriptor {
    fn from_bytes(bytes: &[u8]) -> Self {
        Self {
            ptr: bytes.as_ptr() as u64,
            size: bytes.len() as u32,
            data_type: 0,
            reserved1: 0,
            reserved2: 0,
        }
    }
}

const _: () = assert!(std::mem::size_of::<EventDataDescriptor>() == 16);

static RPC_ETW_REG_HANDLE: AtomicU64 = AtomicU64::new(0);

unsafe fn ensure_rpc_provider() -> u64 {
    let existing = RPC_ETW_REG_HANDLE.load(Ordering::Acquire);
    if existing != 0 {
        return existing;
    }
    let mut handle = 0u64;
    if advapi32::EventRegister(
        RPC_ETW_PROVIDER_GUID.as_ptr(),
        null(),
        null_mut(),
        &mut handle,
    ) != 0
        || handle == 0
    {
        return 0;
    }
    match RPC_ETW_REG_HANDLE.compare_exchange(0, handle, Ordering::AcqRel, Ordering::Acquire) {
        Ok(_) => handle,
        Err(winner) => {
            let _ = advapi32::EventUnregister(handle);
            winner
        }
    }
}

/// Logs an RPC runtime diagnostic event to the guest `Microsoft-Windows-RPC`
/// ETW provider (`RpcEtwGuid`) when an active guest ETW session enables the
/// verbose debug keyword (`level == 0 || level >= 5`, keyword
/// `0x4000_0000_0000_0000`).
pub unsafe extern "win64" fn I_RpcLogEvent(
    subject: u8,
    verb: u8,
    subject_pointer: *const c_void,
    object_pointer: *const c_void,
    data: u32,
) {
    let reg = ensure_rpc_provider();
    if reg == 0 {
        return;
    }
    if FILTERED_SUBJECTS.contains(&subject) {
        return;
    }

    let subject_val = subject_pointer as usize as u64;
    let object_val = object_pointer as usize as u64;
    let data_val = u64::from(data);

    if subject == SUBJECT_HTTP && verb == VERB_HTTP_IO {
        let desc = if object_val & HTTP_START_MASK != 0 {
            &RPC_HTTP_START_DESC
        } else {
            &RPC_HTTP_STOP_DESC
        };
        if advapi32::EventEnabled(reg, desc.as_ptr().cast()) == 0 {
            return;
        }
        let field0 = ((object_val & 0xffff) as u32).to_le_bytes();
        let field1 = (((object_val >> 16) & 0xff) as u32).to_le_bytes();
        let field2 = subject_val.to_le_bytes();
        let field3 = data_val.to_le_bytes();
        let descriptors = [
            EventDataDescriptor::from_bytes(&field0),
            EventDataDescriptor::from_bytes(&field1),
            EventDataDescriptor::from_bytes(&field2),
            EventDataDescriptor::from_bytes(&field3),
        ];
        let _ = advapi32::EventWriteTransfer(
            reg,
            desc.as_ptr().cast(),
            null(),
            null(),
            descriptors.len() as u32,
            descriptors.as_ptr().cast(),
        );
        return;
    }

    if advapi32::EventEnabled(reg, RPC_LOG_EVENT_DESC.as_ptr().cast()) == 0 {
        return;
    }
    let subj_b = [subject];
    let verb_b = [verb];
    let subj_ptr_b = subject_val.to_le_bytes();
    let obj_ptr_b = object_val.to_le_bytes();
    let data_b = data_val.to_le_bytes();
    let descriptors = [
        EventDataDescriptor::from_bytes(&subj_b),
        EventDataDescriptor::from_bytes(&verb_b),
        EventDataDescriptor::from_bytes(&subj_ptr_b),
        EventDataDescriptor::from_bytes(&obj_ptr_b),
        EventDataDescriptor::from_bytes(&data_b),
    ];
    let _ = advapi32::EventWriteTransfer(
        reg,
        RPC_LOG_EVENT_DESC.as_ptr().cast(),
        null(),
        null(),
        descriptors.len() as u32,
        descriptors.as_ptr().cast(),
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::advapi32::{
        CloseTrace, EnableTraceEx2, EnumerateTraceGuidsEx, EventActivityIdControl, FlushTraceW,
        OpenTraceW, ProcessTrace, StartTraceW, StopTraceW,
    };
    use crate::kernel32::memory::{
        VirtualAlloc, VirtualFree, MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_NOACCESS,
    };
    use crate::kernel32::process::{GetLastError, SetLastError};

    const TRACE_REALTIME: u32 = 0x100;
    const TRACE_EVENT_RECORD: u32 = 0x1000_0000;
    const WNODE_FLAG_TRACED_GUID: u32 = 0x0002_0000;
    const EVENT_CONTROL_CODE_DISABLE_PROVIDER: u32 = 0;
    const EVENT_CONTROL_CODE_ENABLE_PROVIDER: u32 = 1;
    const EVENT_ACTIVITY_CTRL_GET_ID: u32 = 1;
    const EVENT_ACTIVITY_CTRL_SET_ID: u32 = 2;
    const TRACE_GUID_QUERY_INFO: u32 = 1;
    const ERROR_INSUFFICIENT_BUFFER: u32 = 122;

    #[derive(Debug, Clone, PartialEq, Eq)]
    struct CapturedEvent {
        provider: [u8; 16],
        id: u16,
        version: u8,
        channel: u8,
        level: u8,
        opcode: u8,
        task: u16,
        keyword: u64,
        activity: [u8; 16],
        data: Vec<u8>,
    }

    #[derive(Default)]
    struct CaptureLog {
        events: Vec<CapturedEvent>,
        reenter_once: bool,
    }

    unsafe fn rd_unaligned<T: Copy>(base: *const u8, off: usize) -> T {
        base.add(off).cast::<T>().read_unaligned()
    }

    unsafe fn wr_unaligned<T: Copy>(base: *mut u8, off: usize, val: T) {
        base.add(off).cast::<T>().write_unaligned(val);
    }

    fn wide_nul(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    unsafe fn init_props(buf: &mut [u8; 512]) -> *mut u8 {
        buf.fill(0);
        let p = buf.as_mut_ptr();
        wr_unaligned(p, 0, buf.len() as u32); // Wnode.BufferSize
        wr_unaligned(p, 44, WNODE_FLAG_TRACED_GUID); // Wnode.Flags
        wr_unaligned(p, 48, 64u32); // BufferSize (KB)
        wr_unaligned(p, 64, TRACE_REALTIME); // LogFileMode
        wr_unaligned(p, 116, 120u32); // LoggerNameOffset
        p
    }

    unsafe extern "win64" fn capture_callback(
        record: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
        _: u64,
    ) -> u64 {
        let p = record as *const u8;
        let log = &mut *rd_unaligned::<*mut CaptureLog>(p, 104);
        let provider: [u8; 16] = rd_unaligned(p, 24);
        let id: u16 = rd_unaligned(p, 40);
        let version: u8 = rd_unaligned(p, 42);
        let channel: u8 = rd_unaligned(p, 43);
        let level: u8 = rd_unaligned(p, 44);
        let opcode: u8 = rd_unaligned(p, 45);
        let task: u16 = rd_unaligned(p, 46);
        let keyword: u64 = rd_unaligned(p, 48);
        let activity: [u8; 16] = rd_unaligned(p, 64);
        let data_len: u16 = rd_unaligned(p, 86);
        let data_ptr: *const u8 = rd_unaligned(p, 96);
        let data = if data_len == 0 || data_ptr.is_null() {
            Vec::new()
        } else {
            std::slice::from_raw_parts(data_ptr, data_len as usize).to_vec()
        };
        log.events.push(CapturedEvent {
            provider,
            id,
            version,
            channel,
            level,
            opcode,
            task,
            keyword,
            activity,
            data,
        });
        if log.reenter_once {
            log.reenter_once = false;
            I_RpcLogEvent(
                b'R',
                b'e',
                0x0000_0000_0000_1820usize as *const c_void,
                0x0000_0000_0000_1821usize as *const c_void,
                0x1822_1823,
            );
        }
        0
    }

    struct SessionCapture {
        name: Vec<u16>,
        props_buf: [u8; 512],
        session: u64,
        reader: u64,
        log: Box<CaptureLog>,
    }

    impl SessionCapture {
        unsafe fn start(name: &str, enable: Option<(u8, u64, u64)>) -> Self {
            let wide = wide_nul(name);
            let mut props_buf = [0u8; 512];
            let props = init_props(&mut props_buf);
            let mut session = 0u64;
            assert_eq!(StartTraceW(&mut session, wide.as_ptr(), props), 0);
            assert_ne!(session, 0);

            if let Some((level, any_kw, all_kw)) = enable {
                assert_eq!(
                    EnableTraceEx2(
                        session,
                        RPC_ETW_PROVIDER_GUID.as_ptr(),
                        EVENT_CONTROL_CODE_ENABLE_PROVIDER,
                        level,
                        any_kw,
                        all_kw,
                        0,
                        null(),
                    ),
                    0
                );
            }

            let mut log = Box::new(CaptureLog::default());
            let mut logfile = [0u8; 448];
            let lf = logfile.as_mut_ptr();
            wr_unaligned(lf, 8, wide.as_ptr());
            wr_unaligned(lf, 28, TRACE_REALTIME | TRACE_EVENT_RECORD);
            wr_unaligned(lf, 424, capture_callback as *const ());
            wr_unaligned(lf, 440, (&mut *log as *mut CaptureLog) as u64);
            let reader = OpenTraceW(lf);
            assert_ne!(reader, u64::MAX);

            Self {
                name: wide,
                props_buf,
                session,
                reader,
                log,
            }
        }

        unsafe fn drain(mut self) -> Vec<CapturedEvent> {
            let props = init_props(&mut self.props_buf);
            assert_eq!(StopTraceW(self.session, null(), props), 0);
            assert_eq!(ProcessTrace(&self.reader, 1, null(), null()), 0);
            assert_eq!(CloseTrace(self.reader), 0);
            let _ = &self.name;
            self.log.events
        }
    }

    fn expected_general_payload(
        subject: u8,
        verb: u8,
        subj_ptr: u64,
        obj_ptr: u64,
        data: u32,
    ) -> Vec<u8> {
        let mut out = Vec::with_capacity(26);
        out.push(subject);
        out.push(verb);
        out.extend_from_slice(&subj_ptr.to_le_bytes());
        out.extend_from_slice(&obj_ptr.to_le_bytes());
        out.extend_from_slice(&u64::from(data).to_le_bytes());
        out
    }

    fn expected_http_payload(field0: u32, field1: u32, subj_ptr: u64, data: u32) -> Vec<u8> {
        let mut out = Vec::with_capacity(24);
        out.extend_from_slice(&field0.to_le_bytes());
        out.extend_from_slice(&field1.to_le_bytes());
        out.extend_from_slice(&subj_ptr.to_le_bytes());
        out.extend_from_slice(&u64::from(data).to_le_bytes());
        out
    }

    #[test]
    fn general_rpc_log_event_emits_schema_payload_activity_and_opaque_pointers() {
        unsafe {
            let mut prev_act = [0u8; 16];
            assert_eq!(EventActivityIdControl(EVENT_ACTIVITY_CTRL_GET_ID, prev_act.as_mut_ptr()), 0);
            let mut custom_act = [
                0x18, 0x20, 0xaa, 0xbb, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88, 0x99, 0x00,
                0xee, 0xff,
            ];
            assert_eq!(
                EventActivityIdControl(EVENT_ACTIVITY_CTRL_SET_ID, custom_act.as_mut_ptr()),
                0
            );

            let cap = SessionCapture::start(
                "rpc-wmi182-general",
                Some((5, RPC_ETW_DEBUG_KEYWORD, 0)),
            );

            // Guard page verifies opaque pointer values are never dereferenced.
            let noaccess = VirtualAlloc(null_mut(), 0x10000, MEM_RESERVE | MEM_COMMIT, PAGE_NOACCESS);
            assert!(!noaccess.is_null());

            SetLastError(0x1820_5a5a);
            I_RpcLogEvent(
                b'I',
                b'c',
                0x0000_1234_5678_9abcu64 as usize as *const c_void,
                noaccess.cast_const(),
                0x89ab_cdef,
            );
            // Case-sensitive non-filtered subjects ('h', 'R') and boundary bytes (0x00, 0xFF).
            I_RpcLogEvent(b'h', b'o', null(), usize::MAX as *const c_void, 0);
            I_RpcLogEvent(b'R', b'x', (1usize) as *const c_void, null(), u32::MAX);
            I_RpcLogEvent(0x00, 0xff, null(), null(), 0x0000_0042);
            // Subject '2' with verb != 'o', and subject != '2' with verb == 'o' stay RPCLogEvent.
            I_RpcLogEvent(b'2', b'O', (0x100usize) as *const c_void, (0x200usize) as *const c_void, 7);
            I_RpcLogEvent(b'3', b'o', (0x300usize) as *const c_void, (0x400usize) as *const c_void, 8);
            assert_eq!(GetLastError(), 0x1820_5a5a);

            // Registered RpcEtwGuid is visible to EnumerateTraceGuidsEx.
            let mut needed = 0u32;
            assert_eq!(
                EnumerateTraceGuidsEx(
                    TRACE_GUID_QUERY_INFO,
                    RPC_ETW_PROVIDER_GUID.as_ptr(),
                    16,
                    null_mut(),
                    0,
                    &mut needed,
                ),
                ERROR_INSUFFICIENT_BUFFER
            );
            assert!(needed >= 24);

            let events = cap.drain();
            assert_ne!(VirtualFree(noaccess, 0, MEM_RELEASE), 0);
            assert_eq!(
                EventActivityIdControl(EVENT_ACTIVITY_CTRL_SET_ID, prev_act.as_mut_ptr()),
                0
            );

            assert_eq!(events.len(), 6);
            for ev in &events {
                assert_eq!(ev.provider, RPC_ETW_PROVIDER_GUID);
                assert_eq!(ev.id, 4);
                assert_eq!(ev.version, 1);
                assert_eq!(ev.channel, 17);
                assert_eq!(ev.level, 5);
                assert_eq!(ev.opcode, 0);
                assert_eq!(ev.task, 3);
                assert_eq!(ev.keyword, RPC_ETW_DEBUG_KEYWORD);
                assert_eq!(ev.activity, custom_act);
                assert_eq!(ev.data.len(), 26);
            }

            assert_eq!(
                events[0].data,
                expected_general_payload(
                    b'I',
                    b'c',
                    0x0000_1234_5678_9abc,
                    noaccess as usize as u64,
                    0x89ab_cdef,
                )
            );
            assert_eq!(
                events[1].data,
                expected_general_payload(b'h', b'o', 0, usize::MAX as u64, 0)
            );
            assert_eq!(
                events[2].data,
                expected_general_payload(b'R', b'x', 1, 0, u32::MAX)
            );
            assert_eq!(
                events[3].data,
                expected_general_payload(0x00, 0xff, 0, 0, 0x42)
            );
            assert_eq!(
                events[4].data,
                expected_general_payload(b'2', b'O', 0x100, 0x200, 7)
            );
            assert_eq!(
                events[5].data,
                expected_general_payload(b'3', b'o', 0x300, 0x400, 8)
            );
        }
    }

    #[test]
    fn rpc_http_special_case_routes_start_and_stop_events_with_exact_fields() {
        unsafe {
            let cap = SessionCapture::start(
                "rpc-wmi182-http",
                Some((5, RPC_ETW_DEBUG_KEYWORD, 0)),
            );

            SetLastError(0x0018_2022);
            // Low 24 bits only -> RpcHttpLogEventStopEvent (id=13, op=2).
            I_RpcLogEvent(b'2', b'o', (0x1111usize) as *const c_void, null(), 0x10);
            I_RpcLogEvent(
                b'2',
                b'o',
                (0x2222usize) as *const c_void,
                (0x0080_1234usize) as *const c_void,
                0x20,
            );
            I_RpcLogEvent(
                b'2',
                b'o',
                (0x3333usize) as *const c_void,
                (0x00ff_ffffusize) as *const c_void,
                0x30,
            );
            // Any bit in 24..=63 set -> RpcHttpLogEventStartEvent (id=12, op=1).
            I_RpcLogEvent(
                b'2',
                b'o',
                (0x4444usize) as *const c_void,
                (0x0100_0000usize) as *const c_void,
                0x40,
            );
            I_RpcLogEvent(
                b'2',
                b'o',
                (0x5555_6666_7777_8888u64 as usize) as *const c_void,
                (0x8000_0000_00ab_cdefu64 as usize) as *const c_void,
                0xfedc_ba98,
            );
            assert_eq!(GetLastError(), 0x0018_2022);

            let events = cap.drain();
            assert_eq!(events.len(), 5);

            for (idx, (exp_id, exp_op, f0, f1, subj, data)) in [
                (13u16, 2u8, 0x0000u32, 0x00u32, 0x1111u64, 0x10u32),
                (13, 2, 0x1234, 0x80, 0x2222, 0x20),
                (13, 2, 0xffff, 0xff, 0x3333, 0x30),
                (12, 1, 0x0000, 0x00, 0x4444, 0x40),
                (12, 1, 0xcdef, 0xab, 0x5555_6666_7777_8888, 0xfedc_ba98),
            ]
            .into_iter()
            .enumerate()
            {
                let ev = &events[idx];
                assert_eq!(ev.provider, RPC_ETW_PROVIDER_GUID);
                assert_eq!(ev.id, exp_id);
                assert_eq!(ev.version, 1);
                assert_eq!(ev.channel, 17);
                assert_eq!(ev.level, 5);
                assert_eq!(ev.opcode, exp_op);
                assert_eq!(ev.task, 3);
                assert_eq!(ev.keyword, RPC_ETW_DEBUG_KEYWORD);
                assert_eq!(ev.data, expected_http_payload(f0, f1, subj, data));
            }
        }
    }

    #[test]
    fn subject_filter_suppresses_h_b_cap_b_and_r_even_when_enabled() {
        unsafe {
            let cap = SessionCapture::start(
                "rpc-wmi182-filter",
                Some((5, u64::MAX, 0)),
            );

            SetLastError(0x7777_1820);
            for &subj in &FILTERED_SUBJECTS {
                I_RpcLogEvent(subj, b'a', (0x10usize) as *const c_void, (0x20usize) as *const c_void, 1);
                I_RpcLogEvent(subj, b'o', (0x30usize) as *const c_void, (0x0100_0040usize) as *const c_void, 2);
            }
            I_RpcLogEvent(b'A', b'z', (0x99usize) as *const c_void, (0x88usize) as *const c_void, 0x77);
            assert_eq!(GetLastError(), 0x7777_1820);

            let events = cap.drain();
            assert_eq!(events.len(), 1);
            assert_eq!(events[0].id, 4);
            assert_eq!(events[0].data, expected_general_payload(b'A', b'z', 0x99, 0x88, 0x77));
        }
    }

    #[test]
    fn listener_gating_level_keyword_and_disable_control_emission() {
        unsafe {
            // 1. Session without RpcEtwGuid enabled writes zero buffers.
            let mut props_buf = [0u8; 512];
            let props = init_props(&mut props_buf);
            let name = wide_nul("rpc-wmi182-gating");
            let mut session = 0u64;
            assert_eq!(StartTraceW(&mut session, name.as_ptr(), props), 0);

            I_RpcLogEvent(b'C', b's', null(), null(), 1);
            I_RpcLogEvent(b'2', b'o', null(), (0x0100_0001usize) as *const c_void, 2);
            assert_eq!(FlushTraceW(session, null(), props), 0);
            assert_eq!(rd_unaligned::<u32>(props, 92), 0); // BuffersWritten

            // 2. Level 4 (INFORMATION < 5 VERBOSE) suppresses both event types.
            assert_eq!(
                EnableTraceEx2(
                    session,
                    RPC_ETW_PROVIDER_GUID.as_ptr(),
                    EVENT_CONTROL_CODE_ENABLE_PROVIDER,
                    4,
                    u64::MAX,
                    0,
                    0,
                    null(),
                ),
                0
            );
            I_RpcLogEvent(b'C', b's', null(), null(), 3);
            I_RpcLogEvent(b'2', b'o', null(), null(), 4);
            assert_eq!(FlushTraceW(session, null(), props), 0);
            assert_eq!(rd_unaligned::<u32>(props, 92), 0);

            // 3. Wrong match_any keyword bit suppresses emission.
            assert_eq!(
                EnableTraceEx2(
                    session,
                    RPC_ETW_PROVIDER_GUID.as_ptr(),
                    EVENT_CONTROL_CODE_ENABLE_PROVIDER,
                    5,
                    0x8000_0000_0000_0000,
                    0,
                    0,
                    null(),
                ),
                0
            );
            I_RpcLogEvent(b'C', b's', null(), null(), 5);
            assert_eq!(FlushTraceW(session, null(), props), 0);
            assert_eq!(rd_unaligned::<u32>(props, 92), 0);

            // 4. Unmet match_all keyword bit suppresses emission.
            assert_eq!(
                EnableTraceEx2(
                    session,
                    RPC_ETW_PROVIDER_GUID.as_ptr(),
                    EVENT_CONTROL_CODE_ENABLE_PROVIDER,
                    5,
                    RPC_ETW_DEBUG_KEYWORD,
                    RPC_ETW_DEBUG_KEYWORD | 1,
                    0,
                    null(),
                ),
                0
            );
            I_RpcLogEvent(b'C', b's', null(), null(), 6);
            assert_eq!(FlushTraceW(session, null(), props), 0);
            assert_eq!(rd_unaligned::<u32>(props, 92), 0);

            // 5. Wildcard (level=0, any=0) accepts, then disable stops emission.
            assert_eq!(
                EnableTraceEx2(
                    session,
                    RPC_ETW_PROVIDER_GUID.as_ptr(),
                    EVENT_CONTROL_CODE_ENABLE_PROVIDER,
                    0,
                    0,
                    0,
                    0,
                    null(),
                ),
                0
            );
            I_RpcLogEvent(b'C', b's', null(), null(), 7);
            assert_eq!(FlushTraceW(session, null(), props), 0);
            assert_eq!(rd_unaligned::<u32>(props, 92), 1);

            assert_eq!(
                EnableTraceEx2(
                    session,
                    RPC_ETW_PROVIDER_GUID.as_ptr(),
                    EVENT_CONTROL_CODE_DISABLE_PROVIDER,
                    0,
                    0,
                    0,
                    0,
                    null(),
                ),
                0
            );
            I_RpcLogEvent(b'C', b's', null(), null(), 8);
            assert_eq!(FlushTraceW(session, null(), props), 0);
            assert_eq!(rd_unaligned::<u32>(props, 92), 1);

            assert_eq!(StopTraceW(session, null(), props), 0);
        }
    }

    #[test]
    fn reentrant_log_event_inside_consumer_callback_does_not_deadlock() {
        unsafe {
            let mut primary = SessionCapture::start(
                "rpc-wmi182-reenter-primary",
                Some((5, RPC_ETW_DEBUG_KEYWORD, 0)),
            );
            primary.log.reenter_once = true;
            I_RpcLogEvent(b'P', b'1', (0x1001usize) as *const c_void, (0x1002usize) as *const c_void, 0x1003);

            // Start a second session to receive the event emitted inside primary's ProcessTrace callback.
            let secondary = SessionCapture::start(
                "rpc-wmi182-reenter-secondary",
                Some((5, RPC_ETW_DEBUG_KEYWORD, 0)),
            );
            let primary_events = primary.drain();
            let secondary_events = secondary.drain();

            assert_eq!(primary_events.len(), 1);
            assert_eq!(
                primary_events[0].data,
                expected_general_payload(b'P', b'1', 0x1001, 0x1002, 0x1003)
            );
            assert_eq!(secondary_events.len(), 1);
            assert_eq!(
                secondary_events[0].data,
                expected_general_payload(b'R', b'e', 0x1820, 0x1821, 0x1822_1823)
            );
        }
    }

    #[test]
    fn export_resolution_and_withheld_wmi_trace_boundary() {
        let log_fn: unsafe extern "win64" fn(u8, u8, *const c_void, *const c_void, u32) =
            I_RpcLogEvent;
        let resolved = crate::lookup("rpcrt4.dll", "I_RpcLogEvent")
            .expect("I_RpcLogEvent must be exported on rpcrt4.dll");
        assert_eq!(resolved, log_fn as *const ());
        assert!(!crate::is_wine_stub(resolved));

        // I_RpcEnableWmiTrace is retired to an inert 4-instruction constant stub in
        // retail Win10/11 and stays withheld as a Wine stub.
        let wmi_stub = crate::lookup("rpcrt4.dll", "I_RpcEnableWmiTrace")
            .expect("I_RpcEnableWmiTrace stub entry");
        assert!(crate::is_wine_stub(wmi_stub));
    }
}
