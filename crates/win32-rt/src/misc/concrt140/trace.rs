//! Classic ETW provider for ConcRT. The event flags and trace-info record are
//! in MSVC 14.16 include/concrt.h. The published GUIDs, payload ABIs and
//! compatibility behavior are from crt/src/concrt/Trace.h and Trace.cpp.
//! All logging goes through the same guest ETW sessions as RegisterTraceGuidsA.

use crate::advapi32::{
    classic_register_host, classic_unregister, GetTraceEnableFlags, GetTraceEnableLevel,
    GetTraceLoggerHandle, TraceEvent,
};
use crate::types::S_OK;
use std::ffi::c_void;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicU32, AtomicU64, AtomicU8, Ordering};
use std::sync::Mutex;

const WMI_ENABLE_EVENTS: u32 = 4;
const WMI_DISABLE_EVENTS: u32 = 5;
const WNODE_FLAG_TRACED_GUID: u32 = 0x20000;
const INFORMATION: u8 = 4;
const PPL: u32 = 0x10;
const AGENTS: u32 = 0x20;

// The first three Windows GUID fields are stored little-endian.
const fn guid(id: u128) -> [u8; 16] {
    let b = id.to_be_bytes();
    [
        b[3], b[2], b[1], b[0], b[5], b[4], b[7], b[6], b[8], b[9], b[10], b[11], b[12], b[13],
        b[14], b[15],
    ]
}

static PROVIDER: [u8; 16] = guid(0xf7b697a3_4db5_4d3b_be71_c4d284e6592f);
const AGENT_EVENT: [u8; 16] = guid(0xb9b5b78c_0713_4898_a21a_c67949dced07);
static CLASSES: [[u8; 16]; 7] = [
    guid(0x72b14a7d_704c_423e_92f8_7e6d64bcb92a), // ConcRT
    guid(0xe2091f8a_1e0a_4731_84a2_0dd57c8a5261), // scheduler
    guid(0xe8a3bf1f_a86b_4390_9c60_5390b969d22c), // schedule group
    guid(0x5727a00f_50be_4519_8256_f7699871fecb), // context
    guid(0x7e854ec7_cdc4_405a_b5b2_aaf7c9e7d40c), // chore
    guid(0x79a60dc6_5fc8_4952_a41c_1163aeec5eb8), // lock
    guid(0x2718d25b_5bf5_4479_8e88_babc64bdbfca), // resource manager
];

#[repr(C)]
struct Registration {
    guid: *const u8,
    handle: u64,
}

#[repr(C)]
pub(super) struct TraceInfo {
    flags: AtomicU32,
    level: AtomicU8,
    padding: [u8; 3],
}

static INFO: TraceInfo = TraceInfo {
    flags: AtomicU32::new(0),
    level: AtomicU8::new(0),
    padding: [0; 3],
};
static SESSION: Mutex<u64> = Mutex::new(0);
static REGISTRATION: AtomicU64 = AtomicU64::new(0);

// VC10 explicitly registers and unregisters the classic provider. Its
// level filter and session are independent of the auto-registered provider
// used by VC11 and later. Keep lifetime and synchronous callback locks
// separate so a pre-enabled session can immediately update its settings.
static LEGACY_SESSION: Mutex<u64> = Mutex::new(0);
static LEGACY_INFO: TraceInfo = TraceInfo {
    flags: AtomicU32::new(0),
    level: AtomicU8::new(0),
    padding: [0; 3],
};
static LEGACY_REGISTRATION: Mutex<(u32, u64)> = Mutex::new((0, 0));

unsafe extern "win64" fn control<const VC10: bool>(
    request: u32,
    _ctx: *mut c_void,
    _length: *mut u32,
    node: *const u8,
) -> u32 {
    let (session, flags, level) = match request {
        WMI_ENABLE_EVENTS => {
            let logger = GetTraceLoggerHandle(node);
            if logger == u64::MAX {
                return crate::types::err::ERROR_INVALID_HANDLE;
            }
            let flags = GetTraceEnableFlags(logger);
            let level = GetTraceEnableLevel(logger);
            (
                logger,
                if flags == 0 { u32::MAX } else { flags },
                if level == 0 { INFORMATION } else { level },
            )
        }
        WMI_DISABLE_EVENTS => (0, 0, 0),
        _ => return crate::types::err::ERROR_INVALID_PARAMETER,
    };
    let (target, info) = if VC10 {
        (&LEGACY_SESSION, &LEGACY_INFO)
    } else {
        (&SESSION, &INFO)
    };
    let mut current = target.lock().unwrap_or_else(|e| e.into_inner());
    *current = session;
    info.flags.store(flags, Ordering::Release);
    info.level.store(level, Ordering::Release);
    0
}

unsafe fn register<const VC10: bool>() -> Result<u64, u32> {
    let callback = control::<VC10> as *const ();
    crate::register_native_va(callback as u64, callback as usize);
    let mut classes = CLASSES.each_ref().map(|entry| Registration {
        guid: entry.as_ptr(),
        handle: 0,
    });
    let mut registration = 0;
    // A pre-enabled session causes a synchronous callback. Do not hold the
    // session lock here, and release any duplicate racing registration.
    // This control thunk belongs to the runtime. The public API accepts only
    // guest callbacks while guest dispatch is active.
    let rc = classic_register_host(
        control::<VC10>,
        null_mut(),
        PROVIDER.as_ptr(),
        classes.len() as u32,
        classes.as_mut_ptr().cast(),
        null(),
        null(),
        &mut registration,
    );
    if rc != 0 {
        if registration != 0 {
            classic_unregister(registration);
        }
        return Err(rc);
    }
    Ok(registration)
}

unsafe fn ensure_provider() {
    if REGISTRATION.load(Ordering::Acquire) != 0 {
        return;
    }
    match register::<false>() {
        Ok(handle) => {
            if REGISTRATION
                .compare_exchange(0, handle, Ordering::AcqRel, Ordering::Acquire)
                .is_err()
            {
                classic_unregister(handle);
            }
        }
        Err(rc) => log::warn!("concrt140: ETW registration failed with {rc}"),
    }
}

fn hresult(rc: u32) -> i32 {
    if rc as i32 <= 0 {
        rc as i32
    } else {
        (0x8007_0000 | (rc & 0xffff)) as i32
    }
}

pub(in crate::misc) unsafe extern "win64" fn vc10_enable() -> i32 {
    let mut state = LEGACY_REGISTRATION
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if state.0 == 0 {
        match register::<true>() {
            Ok(handle) => state.1 = handle,
            Err(rc) => return hresult(rc),
        }
    }
    let Some(next) = state.0.checked_add(1) else {
        return hresult(534); // ERROR_ARITHMETIC_OVERFLOW
    };
    state.0 = next;
    S_OK
}

pub(in crate::misc) unsafe extern "win64" fn vc10_disable() -> i32 {
    let mut state = LEGACY_REGISTRATION
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if state.0 == 0 {
        return S_OK;
    }
    state.0 -= 1;
    if state.0 != 0 {
        return S_OK;
    }
    let rc = classic_unregister(std::mem::take(&mut state.1));
    control::<true>(WMI_DISABLE_EVENTS, null_mut(), null_mut(), null());
    hresult(rc)
}

// The VC10 PPL path tests only the active session and event level.
// Later versions additionally require the PPL keyword in the ETW mask.
pub(in crate::misc) unsafe extern "win64" fn vc10_ppl(id: *const u8, level: u8, opcode: i32) {
    let handle = *LEGACY_SESSION.lock().unwrap_or_else(|e| e.into_inner());
    if handle != 0 && level <= LEGACY_INFO.level.load(Ordering::Acquire) && !id.is_null() {
        let record = event::<64>(id.cast::<[u8; 16]>().read_unaligned(), level, opcode);
        TraceEvent(handle, record.as_ptr());
    }
}

pub(super) unsafe extern "win64" fn info() -> *const TraceInfo {
    ensure_provider();
    &raw const INFO
}

pub(super) unsafe extern "win64" fn deprecated_toggle() -> i32 {
    // Since VC11 these are compatibility exports. Trace.cpp:376-393
    // explicitly specifies S_OK for both calls. Neither call changes the
    // controller's active session, level or mask. ETW controls those.
    S_OK
}

unsafe fn logger(flag: u32, level: u8) -> Option<u64> {
    ensure_provider();
    let session = SESSION.lock().unwrap_or_else(|e| e.into_inner());
    (*session != 0
        && level <= INFO.level.load(Ordering::Acquire)
        && INFO.flags.load(Ordering::Acquire) & flag != 0)
        .then_some(*session)
}

fn event<const N: usize>(id: [u8; 16], level: u8, opcode: i32) -> [u8; N] {
    let mut data = [0u8; N];
    data[0..2].copy_from_slice(&(N as u16).to_le_bytes());
    data[4] = opcode as u8;
    data[5] = level;
    data[24..40].copy_from_slice(&id);
    data[44..48].copy_from_slice(&WNODE_FLAG_TRACED_GUID.to_le_bytes());
    data
}

pub(super) unsafe extern "win64" fn ppl(id: *const u8, level: u8, opcode: i32) {
    let Some(handle) = logger(PPL, level) else {
        return;
    };
    if !id.is_null() {
        // The common PPL event has a 48-byte EVENT_TRACE_HEADER followed
        // by four reserved DWORDs, initialized to zero for this trace hook.
        let record = event::<64>(id.cast::<[u8; 16]>().read_unaligned(), level, opcode);
        TraceEvent(handle, record.as_ptr());
    }
}

// The UCRT declaration is variadic. Each event has at most one additional
// integer, identity or wide string in the Win64 R8 slot.
pub(super) unsafe extern "win64" fn agents(opcode: i32, id: i64, extra: usize) {
    let Some(handle) = logger(AGENTS, INFORMATION) else {
        return;
    };
    let mut record = event::<120>(AGENT_EVENT, INFORMATION, opcode);
    record[48..56].copy_from_slice(&id.to_le_bytes());
    match opcode {
        0 | 5 | 6 => record[56..64].copy_from_slice(&extra.to_le_bytes()),
        2 => record[56..60].copy_from_slice(&(extra as i32).to_le_bytes()),
        7 if extra != 0 => {
            // The fixed 32-WCHAR name includes a terminating NUL.
            for i in 0..31 {
                let ch = (extra as *const u16).add(i).read_unaligned();
                if ch == 0 {
                    break;
                }
                record[56 + i * 2..58 + i * 2].copy_from_slice(&ch.to_le_bytes());
            }
        }
        _ => (),
    }
    TraceEvent(handle, record.as_ptr());
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::advapi32::{
        CloseTrace, EnableTraceEx2, OpenTraceA, ProcessTrace, StartTraceA, StopTraceA,
    };

    #[derive(Debug)]
    struct Captured {
        kind: [u8; 16],
        level: u8,
        opcode: u8,
        data: Vec<u8>,
    }

    unsafe extern "win64" fn capture(event: *const u8) {
        // EVENT_RECORD::UserContext, UserData and UserDataLength.
        let events = event.add(104).cast::<*mut Vec<Captured>>().read_unaligned();
        let bytes = event.add(96).cast::<*const u8>().read_unaligned();
        let len = event.add(86).cast::<u16>().read_unaligned() as usize;
        (*events).push(Captured {
            kind: event.add(24).cast::<[u8; 16]>().read_unaligned(),
            level: event.add(44).read(),
            opcode: event.add(45).read(),
            data: std::slice::from_raw_parts(bytes, len).to_vec(),
        });
    }

    #[test]
    fn etw_controller_changes_filters_and_replays_guest_trace_payloads() {
        unsafe {
            let resolve =
                |name| crate::lookup("concrt140.dll", name).unwrap_or_else(|| panic!("{name}"));
            let info: unsafe extern "win64" fn() -> *const TraceInfo = std::mem::transmute(
                resolve("?_GetConcRTTraceInfo@Concurrency@@YAPEBU_CONCRT_TRACE_INFO@details@1@XZ"),
            );
            let enable: unsafe extern "win64" fn() -> i32 =
                std::mem::transmute(resolve("?EnableTracing@Concurrency@@YAJXZ"));
            let disable: unsafe extern "win64" fn() -> i32 =
                std::mem::transmute(resolve("?DisableTracing@Concurrency@@YAJXZ"));
            let agent: unsafe extern "win64" fn(i32, i64, usize) = std::mem::transmute(resolve(
                "?_Trace_agents@Concurrency@@YAXW4Agents_EventType@1@_JZZ",
            ));
            let ppl: unsafe extern "win64" fn(*const u8, u8, i32) = std::mem::transmute(resolve(
                "?_Trace_ppl_function@Concurrency@@YAXAEBU_GUID@@EW4ConcRT_EventType@1@@Z",
            ));
            assert_eq!(size_of::<TraceInfo>(), 8);
            assert_eq!(std::mem::offset_of!(TraceInfo, level), 4);
            let name = b"concrt140-etw-lifecycle\0";
            let mut properties = [0u8; 256];
            let props = properties.as_mut_ptr();
            props.cast::<u32>().write_unaligned(256);
            props
                .add(44)
                .cast::<u32>()
                .write_unaligned(WNODE_FLAG_TRACED_GUID);
            props.add(48).cast::<u32>().write_unaligned(4);
            props.add(64).cast::<u32>().write_unaligned(0x100);
            props.add(116).cast::<u32>().write_unaligned(120);
            let mut session = 0;
            assert_eq!(StartTraceA(&mut session, name.as_ptr(), props), 0);
            let configure = |operation, level, flags| {
                EnableTraceEx2(
                    session,
                    PROVIDER.as_ptr(),
                    operation,
                    level,
                    flags,
                    0,
                    u32::MAX,
                    null(),
                )
            };
            // Registering against a running session delivers the settings
            // before the first trace-info lookup returns.
            assert_eq!(configure(1, 0, 0), 0);
            let settings = info();
            assert!(!settings.is_null());
            let registered = REGISTRATION.load(Ordering::Acquire);
            assert_ne!(registered, 0);
            let snapshot = || {
                (
                    (*settings).flags.load(Ordering::Acquire),
                    (*settings).level.load(Ordering::Acquire),
                )
            };
            assert_eq!(snapshot(), (u32::MAX, INFORMATION));
            assert_eq!(configure(1, 3, PPL.into()), 0);
            assert_eq!((enable(), disable()), (0, 0));
            assert_eq!(settings, info());
            assert_eq!(REGISTRATION.load(Ordering::Acquire), registered);
            assert_eq!(snapshot(), (PPL, 3));

            let mut events = Vec::<Captured>::new();
            let mut logfile = [0u8; 449];
            let log = logfile.as_mut_ptr().add(1);
            let callback = capture as *const () as usize;
            crate::register_native_va(callback as u64, callback);
            log.add(8)
                .cast::<*const u8>()
                .write_unaligned(name.as_ptr());
            log.add(28).cast::<u32>().write_unaligned(0x1000_0100);
            log.add(424).cast::<usize>().write_unaligned(callback);
            log.add(440)
                .cast::<*mut Vec<Captured>>()
                .write_unaligned(&mut events);
            let reader = OpenTraceA(log);
            assert_ne!(reader, u64::MAX);
            let mut unique = [0x9e; 17];
            unique[1] = 0x77;
            let guid = unique.as_ptr().add(1);
            let vc10_enable: unsafe extern "win64" fn() -> i32 = std::mem::transmute(
                crate::lookup("msvcr100.dll", "?EnableTracing@Concurrency@@YAJXZ").unwrap(),
            );
            assert_eq!((vc10_enable(), vc10_enable()), (0, 0));
            assert_eq!(LEGACY_REGISTRATION.lock().unwrap().0, 2);
            assert_ne!(*LEGACY_SESSION.lock().unwrap(), 0);
            assert_eq!(LEGACY_INFO.level.load(Ordering::Acquire), 3);
            assert_eq!(vc10_disable(), 0);
            vc10_ppl(guid, 4, 20);
            vc10_ppl(guid, 3, 21);
            assert_eq!((vc10_disable(), vc10_disable()), (0, 0));
            assert_eq!(*LEGACY_REGISTRATION.lock().unwrap(), (0, 0));
            assert_eq!(*LEGACY_SESSION.lock().unwrap(), 0);
            vc10_ppl(guid, 1, 22);
            ppl(guid, 4, 1);
            agent(5, 11, 22);
            ppl(guid, 3, 2);
            assert_eq!(configure(1, 4, AGENTS.into()), 0);
            assert_eq!(snapshot(), (AGENTS, 4));
            ppl(guid, 3, 3);
            agent(5, -42, 0x0123_4567_89ab_cdef);
            agent(2, 94, usize::MAX);
            let mut text = [0u8; 81];
            for i in 0..40 {
                text[1 + 2 * i] = b'z';
            }
            agent(7, 77, text.as_ptr().add(1) as usize);
            text.fill(0);
            assert_eq!(configure(0, 0, 0), 0);
            assert_eq!(snapshot(), (0, 0));
            agent(1, 11, 0);
            assert_eq!(StopTraceA(session, null(), props), 0);
            assert_eq!(ProcessTrace(&reader, 1, null(), null()), 0);
            assert_eq!(CloseTrace(reader), 0);
            let registration = REGISTRATION.swap(0, Ordering::AcqRel);
            assert_ne!(registration, 0);
            assert_eq!(classic_unregister(registration), 0);

            assert_eq!(events.len(), 5);
            let legacy = events.remove(0);
            assert_eq!(
                (legacy.kind.as_slice(), legacy.level, legacy.opcode),
                (&unique[1..], 3, 21)
            );
            assert_eq!(legacy.data, vec![0; 16]);
            assert_eq!(events[0].kind, unique[1..]);
            assert_eq!((events[0].level, events[0].opcode), (3, 2));
            assert_eq!(events[0].data, vec![0; 16]);
            for e in &events[1..] {
                assert_eq!((e.kind, e.level, e.data.len()), (AGENT_EVENT, 4, 72));
            }
            assert_eq!(events[1].opcode, 5);
            assert_eq!(events[1].data[..8], (-42i64).to_le_bytes());
            assert_eq!(
                events[1].data[8..16],
                0x0123_4567_89ab_cdefu64.to_le_bytes()
            );
            assert_eq!(events[2].opcode, 2);
            assert_eq!(events[2].data[8..12], (-1i32).to_le_bytes());
            assert_eq!(events[2].data[12..16], [0; 4]);
            assert_eq!(events[3].opcode, 7);
            assert_eq!(events[3].data[8..70], [b'z', 0].repeat(31));
            assert_eq!(events[3].data[70..], [0; 2]);
        }
    }
}
