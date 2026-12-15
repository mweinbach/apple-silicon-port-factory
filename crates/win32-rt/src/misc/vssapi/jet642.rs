//! AMD64 vssapi 10.0.10586.0, CVssJetWriter base hooks (2d4d0..2de90).
//! The hooks trace the call itself, not a snapshot or a successful backup.
//! VssTrace 10.0.10586.589, default settings, WRITER module only.

use crate::advapi32::{ClassicLogger, EnablePolicy, TraceEvent};
use crate::com::guid;
use crate::kernel32::time::GetTickCount;
use crate::strings::to_wide_z;
use crate::types::LPVOID;
use std::sync::{Arc, Mutex, Weak};

const CONTROL: [u8; 16] = guid("9138500e-3648-4edb-aa4c-859e9f7b7c38").to_bytes();
const EVENT: [u8; 16] = guid("77d8f687-8130-4a14-b8a6-3b922e05b99c").to_bytes();
const LEVEL: u8 = 0xa0;
const WRITER: u32 = 4;

// CVssWriter::Initialize (2aa60 -> 2a995) creates a CVssWriterImpl.
// Its ctor (141cf) retains VssTrace until the last implementation goes
// away. Loading vssapi or constructing a detached Jet writer isn't enough.
static ACTIVE: Mutex<Weak<Provider>> = Mutex::new(Weak::new());

pub(super) struct Provider(ClassicLogger);

impl Provider {
    pub(super) fn acquire() -> Arc<Self> {
        let provider = {
            let mut active = ACTIVE.lock().unwrap_or_else(|e| e.into_inner());
            active.upgrade().unwrap_or_else(|| {
                let provider = Arc::new(Self(ClassicLogger::new()));
                *active = Arc::downgrade(&provider);
                provider
            })
        };
        // ControlCallbackInternal (40e4) ignores subsequent enables until
        // disabled. A failed registration can retry on the next Initialize.
        if let Err(status) = provider
            .0
            .register(CONTROL, EVENT, EnablePolicy::FirstUntilDisable)
        {
            log::warn!("VssTraceInitialize: classic provider registration returned {status}");
        }
        provider
    }

    fn logger(&self) -> Option<u64> {
        let (h, level, flags) = self.0.current()?;
        (level >= LEVEL && flags & (1 << WRITER) != 0).then_some(h)
    }
}

// EtwTraceMessage (435c..4528): EVENT_TRACE_HEADER + eight MOF_FIELDs.
// TraceEvent copies their bytes synchronously. The base methods make no
// nested calls into guest code, so their top-level indentation is zero.
unsafe fn emit(logger: u64, line: u32, function: &str, kind: &str, message: &str) {
    let file = to_wide_z(r"base\stor\vss\modules\vssapi\jetwriter.cpp");
    let tag = to_wide_z("WSHJTWRC");
    let function = to_wide_z(function);
    let kind = to_wide_z(kind);
    let message = to_wide_z(message);
    let string = |s: &[u16]| [s.as_ptr() as usize, s.len() * 2];
    let numbers = [line, 0, WRITER];
    let number = |i: usize| [&numbers[i] as *const u32 as usize, 4];
    let fields = [
        string(&file),
        string(&tag),
        number(0),
        number(1),
        number(2),
        string(&function),
        string(&kind),
        string(&message),
    ];
    let mut header = [0u8; 0xb0];
    header[..2].copy_from_slice(&0xb0u16.to_le_bytes());
    header[5] = LEVEL;
    header[24..40].copy_from_slice(&EVENT);
    header[44..48].copy_from_slice(&0x120000u32.to_le_bytes());
    for (field, [ptr, size]) in header[48..].chunks_exact_mut(16).zip(fields) {
        field[..8].copy_from_slice(&ptr.to_le_bytes());
        field[8..12].copy_from_slice(&(size as u32).to_le_bytes());
    }
    let _ = TraceEvent(logger, header.as_ptr());
}

fn elapsed(ms: u32) -> String {
    // CVssFunctionTracer::~CVssFunctionTracer (8920). MSVC %#x formats
    // zero without the prefix. The tracer HRESULT is independent of Jet.
    let total = if ms == 0 {
        "0".to_owned()
    } else {
        format!("{ms:#x}")
    };
    format!(
        "Time spent: {:02}:{:02}:{:02}-{:04}; total: {total}; HRESULT: 0",
        ms / 3_600_000 % 60,
        ms / 60_000 % 60,
        ms / 1000 % 60,
        ms % 1000
    )
}

unsafe fn trace(function: &str, line: u32) {
    let saved = crate::teb::last_error();
    let start = GetTickCount();
    let provider = super::live_writers()
        .values()
        .find_map(|s| s.tracing.clone());
    if let Some(provider) = provider {
        if let Some(h) = provider.logger() {
            emit(h, line, function, "ENTER", "");
        }
        let ms = GetTickCount().wrapping_sub(start);
        if let Some(h) = provider.logger() {
            emit(h, line, function, "EXIT", &elapsed(ms));
        }
    }
    crate::teb::set_last_error(saved);
}

// Each debug site supplies its own source line. Only FreezeEnd,
// PrepareSnapshotEnd, ThawEnd (DL) and PrepareBackupEnd (R8B) forward
// the result byte. No hook dereferences this, components or metadata.
macro_rules! hook {
    ($name:ident, $line:literal, ($($arg:ident: $ty:ty),*) -> $ret:ty, $result:expr) => {
        pub(super) unsafe extern "win64" fn $name(_writer: LPVOID, $($arg: $ty),*) -> $ret {
            trace(concat!("CVssJetWriter::", stringify!($name)), $line);
            $result
        }
    };
}

hook!(OnIdentify, 188, (_metadata: LPVOID) -> u8, 1);
hook!(OnPrepareBackupBegin, 196, (_components: LPVOID) -> u8, 1);
hook!(OnPrepareBackupEnd, 205, (_components: LPVOID, result: u8) -> u8, result);
hook!(OnPrepareSnapshotBegin, 211, () -> u8, 1);
hook!(OnPrepareSnapshotEnd, 218, (result: u8) -> u8, result);
hook!(OnFreezeBegin, 224, () -> u8, 1);
hook!(OnFreezeEnd, 231, (result: u8) -> u8, result);
hook!(OnThawBegin, 237, () -> u8, 1);
hook!(OnThawEnd, 244, (result: u8) -> u8, result);
hook!(OnPostSnapshot, 252, (_components: LPVOID) -> u8, 1);
hook!(OnAbortBegin, 259, () -> (), ());
hook!(OnAbortEnd, 264, () -> (), ());
hook!(OnBackupCompleteBegin, 271, (_components: LPVOID) -> u8, 1);
hook!(OnBackupCompleteEnd, 281, (_components: LPVOID, _result: u8) -> u8, 1);
hook!(OnPreRestoreBegin, 289, (_components: LPVOID) -> u8, 1);
hook!(OnPreRestoreEnd, 299, (_components: LPVOID, _result: u8) -> u8, 1);
hook!(OnPostRestoreBegin, 308, (_components: LPVOID) -> u8, 1);
hook!(OnPostRestoreEnd, 318, (_components: LPVOID, _result: u8) -> u8, 1);

#[cfg(test)]
mod tests {
    use super::super::{cvss_writer_ctor, cvss_writer_get_current_level, cvss_writer_initialize};
    use super::*;
    use crate::kernel32::memory::{
        VirtualAlloc, VirtualFree, MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_READWRITE,
    };
    use std::ptr::null;

    #[test]
    fn reused_writer_address_cannot_keep_the_provider_registered() {
        unsafe {
            let page = VirtualAlloc(
                std::ptr::null_mut(),
                0x4000,
                MEM_COMMIT | MEM_RESERVE,
                PAGE_READWRITE,
            );
            assert!(!page.is_null());
            let writer = page.cast::<u8>().add(1).cast();
            assert_eq!(cvss_writer_ctor(writer), writer);
            let id = guid("aca0c65a-b401-498a-9ee4-c369994ad681");
            let name = to_wide_z("TraceOwner");
            let init =
                || cvss_writer_initialize(writer, &id, name.as_ptr(), 1, 2, 3, 60000, 0, 0, null());
            assert_eq!(init(), 0);
            let original = ACTIVE.lock().unwrap().clone();
            assert!(original.upgrade().is_some());
            assert_ne!(VirtualFree(page, 0, MEM_RELEASE), 0);
            assert_eq!(
                VirtualAlloc(page, 0x4000, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE),
                page
            );
            assert_eq!(cvss_writer_get_current_level(writer), u32::MAX);
            // The supplied "this" is opaque even on the retirement path.
            assert_eq!(OnFreezeBegin(1usize as LPVOID), 1);
            assert!(original.upgrade().is_none());
            assert_eq!(init(), crate::types::E_FAIL);
            assert_ne!(VirtualFree(page, 0, MEM_RELEASE), 0);
        }
    }

    #[test]
    fn exit_formats_zero_and_elapsed_time_with_msvc_hex_prefixes() {
        assert_eq!(
            elapsed(0),
            "Time spent: 00:00:00-0000; total: 0; HRESULT: 0"
        );
        assert_eq!(
            elapsed(3_723_004),
            "Time spent: 01:02:03-0004; total: 0x38cefc; HRESULT: 0"
        );
    }
}
